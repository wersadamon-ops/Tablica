import { els, state } from '../state/store';
import type { ImageFormat, StationSummary } from '../types/protocol';

export interface GridFramePayload {
  blob: Blob;
  width: number;
  height: number;
}

interface StationDecodeSlot {
  decoding: boolean;
  pendingFrame: GridFramePayload | null;
  latestFrame: GridFramePayload | null;
}

const stationSlots = new Map<string, StationDecodeSlot>();

function getOrCreateSlot(stationId: string): StationDecodeSlot {
  let slot = stationSlots.get(stationId);
  if (!slot) {
    slot = {
      decoding: false,
      pendingFrame: null,
      latestFrame: null,
    };
    stationSlots.set(stationId, slot);
  }
  return slot;
}

export function resolveImageMime(
  mime?: string | null,
  format?: ImageFormat | string | null,
): string {
  if (mime) return mime;
  const f = String(format ?? '').toLowerCase();
  if (f === 'web_p' || f === 'webp') return 'image/webp';
  return 'image/jpeg';
}

export function getLatestGridFrameBlob(stationId: string): GridFramePayload | null {
  return stationSlots.get(stationId)?.latestFrame ?? null;
}

export function getGridPlaceholderMessage(st: StationSummary | undefined): string {
  if (!st || !st.online) {
    return 'Stanowisko offline';
  }
  if (st.screen_blanked) {
    return 'Ekran wygaszony';
  }
  if (!state.livePreviewEnabled) {
    return 'Podgląd wyłączony (tryb oszczędny)';
  }
  if (state.bgStreamPaused) {
    return 'Podgląd wstrzymany w tle';
  }
  return 'Oczekiwanie na podgląd ekranu...';
}

function isGridRenderAllowed(stationId: string): boolean {
  if (!state.livePreviewEnabled || state.bgStreamPaused) {
    return false;
  }
  if (els.dialogFocus?.open) {
    return false;
  }
  const st = state.snapshot.stations.find((s) => s.id === stationId);
  return Boolean(st && st.online);
}

async function drainStationSlot(stationId: string, slot: StationDecodeSlot): Promise<void> {
  if (slot.decoding) return;
  slot.decoding = true;
  try {
    while (slot.pendingFrame) {
      const frame = slot.pendingFrame;
      slot.pendingFrame = null;

      if (!isGridRenderAllowed(stationId)) {
        break;
      }

      const bitmap = await createImageBitmap(frame.blob);
      try {
        if (!isGridRenderAllowed(stationId)) {
          break;
        }
        const refs = state.cardRefs.get(stationId);
        if (!refs) {
          continue;
        }
        const canvas = refs.canvas;
        const targetW = bitmap.width || frame.width || 640;
        const targetH = bitmap.height || frame.height || 360;

        if (canvas.width !== targetW || canvas.height !== targetH) {
          canvas.width = targetW;
          canvas.height = targetH;
        }
        const ctx = canvas.getContext('2d', { alpha: false });
        if (ctx) {
          ctx.drawImage(bitmap, 0, 0, targetW, targetH);
        }
        canvas.hidden = false;
        refs.placeholder.hidden = true;
        if (refs.card.classList.contains('is-screen-blanked')) {
          refs.screenBlankedOverlay.hidden = false;
        }
      } finally {
        bitmap.close();
      }
    }
  } catch {
    // ignoruj pojedynczą uszkodzoną klatkę
  } finally {
    slot.decoding = false;
    if (slot.pendingFrame && isGridRenderAllowed(stationId)) {
      void drainStationSlot(stationId, slot);
    }
  }
}

/**
 * Kolejkuje klatkę ekranu dla karty w siatce z koalescencją 1:1 (bez budowania kolejki w pamięci).
 * Jeśli poprzednia klatka się dekoduje, nowsza nadpisuje `pendingFrame`.
 */
export function enqueueGridFrame(
  stationId: string,
  blob: Blob,
  width: number,
  height: number,
  cacheOnly = false,
): void {
  const slot = getOrCreateSlot(stationId);
  const payload: GridFramePayload = { blob, width, height };
  slot.latestFrame = payload;

  if (cacheOnly || !isGridRenderAllowed(stationId)) {
    return;
  }

  slot.pendingFrame = payload;
  if (!slot.decoding) {
    void drainStationSlot(stationId, slot);
  }
}

/**
 * Zwalnia pamięć GPU/2D dla pojedynczej karty stanowiska (`canvas.width = 0; canvas.height = 0`).
 */
export function releaseGridCanvas(stationId: string, removeSlot = true): void {
  const slot = stationSlots.get(stationId);
  if (slot) {
    slot.pendingFrame = null;
    if (removeSlot) {
      slot.latestFrame = null;
      stationSlots.delete(stationId);
    }
  }

  const refs = state.cardRefs.get(stationId);
  if (!refs) return;

  const canvas = refs.canvas;
  if (canvas.width !== 0 || canvas.height !== 0) {
    canvas.width = 0;
    canvas.height = 0;
  }
  canvas.hidden = true;
  refs.placeholder.hidden = false;
  const st = state.snapshot.stations.find((s) => s.id === stationId);
  refs.placeholderText.textContent = getGridPlaceholderMessage(st);
}

/**
 * Zwalnia zasoby wszystkich kafelków siatki (np. przy wyłączeniu podglądu lub przejściu karty w tło).
 */
export function releaseAllGridCanvases(clearStoredFrames = true): void {
  if (clearStoredFrames) {
    stationSlots.clear();
  } else {
    for (const slot of stationSlots.values()) {
      slot.pendingFrame = null;
    }
  }

  const stationsById = new Map(state.snapshot.stations.map((s) => [s.id, s]));
  for (const [sid, refs] of state.cardRefs.entries()) {
    const canvas = refs.canvas;
    if (canvas.width !== 0 || canvas.height !== 0) {
      canvas.width = 0;
      canvas.height = 0;
    }
    canvas.hidden = true;
    refs.placeholder.hidden = false;
    refs.placeholderText.textContent = getGridPlaceholderMessage(stationsById.get(sid));
  }
}

/**
 * Odświeża widoczne karty w siatce z ostatnich zachowanych klatek (np. po zamknięciu Focus 1:1).
 */
export function redrawCachedGridCanvases(): void {
  if (!state.livePreviewEnabled || state.bgStreamPaused || els.dialogFocus?.open) {
    return;
  }
  for (const [sid] of state.cardRefs.entries()) {
    const slot = stationSlots.get(sid);
    if (!slot?.latestFrame || !isGridRenderAllowed(sid)) continue;
    slot.pendingFrame = slot.latestFrame;
    if (!slot.decoding) {
      void drainStationSlot(sid, slot);
    }
  }
}

/**
 * Usuwa nieistniejące stanowiska ze slotów dekodowania.
 */
export function pruneGridFrameSlots(validIds: Set<string>): void {
  for (const sid of Array.from(stationSlots.keys())) {
    if (!validIds.has(sid)) {
      releaseGridCanvas(sid, true);
    }
  }
}
