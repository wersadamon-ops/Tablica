import { apiGet, apiPost, decodeBase64ToBytes, getStationName, showToast } from '../net/http';
import { sendWs } from '../net/wsTransport';
import { els, type FocusRenderItem, state } from '../state/store';
import {
  type ChatHistoryResponse,
  type ChatMessage,
  type ChatReadResponse,
  type ImageFormat,
  type InputEvent,
  parseTeacherBinaryFrame,
  type ScreenArrow,
  type TeacherWsEvent,
  type UpdateStage,
} from '../types/protocol';
import { applyTdt1TileBatch } from '../video/tileDelta';
import { enqueueGridFrame, getLatestGridFrameBlob, resolveImageMime } from './gridCanvas';

interface FocusHooks {
  onOtaTableRefresh?: () => void;
  onCollectedRefresh?: () => void;
  onCardChatBadgeRefresh?: (stationId: string) => void;
}

const focusHooks: FocusHooks = {};

export function registerFocusHooks(nextHooks: FocusHooks): void {
  Object.assign(focusHooks, nextHooks);
}

interface WebkitDocument extends Document {
  webkitFullscreenElement?: Element | null;
  webkitExitFullscreen?: () => Promise<void> | void;
}

interface WebkitElement extends HTMLElement {
  webkitRequestFullscreen?: () => Promise<void> | void;
}

export function clearFocusCanvas(): void {
  state.focusRenderQueue = [];
  state.focusHasFullFrame = false;
  const canvas = els.focusScreenCanvas;
  if (!canvas) return;
  const ctx = canvas.getContext('2d', { alpha: false });
  if (ctx && canvas.width > 0 && canvas.height > 0) {
    ctx.clearRect(0, 0, canvas.width, canvas.height);
  }
  canvas.width = 0;
  canvas.height = 0;
  canvas.hidden = true;
  if (els.focusScreenEmpty) {
    els.focusScreenEmpty.hidden = false;
  }
}

export function enqueueFocusRender(item: FocusRenderItem): void {
  if (!els.dialogFocus?.open || state.focusStationId !== item.stationId) {
    return;
  }
  if (item.kind === 'blob' && item.isFocusFull) {
    state.focusRenderQueue = [];
  } else if (item.kind === 'tiles') {
    const flags = item.payload[12] ?? 0;
    if (item.payload.length >= 13 && (flags & 1) !== 0) {
      state.focusRenderQueue = [];
    }
  }
  if (state.focusRenderQueue.length >= 12) {
    state.focusRenderQueue = state.focusRenderQueue.slice(-4);
  }
  state.focusRenderQueue.push(item);
  if (!state.focusRenderBusy) {
    void drainFocusRenderQueue();
  }
}

async function applyFocusBlobItem(item: Extract<FocusRenderItem, { kind: 'blob' }>): Promise<void> {
  if (!item.isFocusFull && state.focusHasFullFrame) {
    return;
  }
  const bitmap = await createImageBitmap(item.blob);
  try {
    if (!els.dialogFocus?.open || state.focusStationId !== item.stationId) {
      return;
    }
    if (!item.isFocusFull && state.focusHasFullFrame) {
      return;
    }
    const canvas = els.focusScreenCanvas;
    if (!canvas) return;
    const bw = bitmap.width || item.width || 1600;
    const bh = bitmap.height || item.height || 900;
    if (canvas.width !== bw || canvas.height !== bh) {
      canvas.width = bw;
      canvas.height = bh;
      canvas.style.aspectRatio = `${bw} / ${bh}`;
    }
    const ctx = canvas.getContext('2d', { alpha: false });
    if (ctx) {
      ctx.drawImage(bitmap, 0, 0, bw, bh);
    }
    if (item.isFocusFull) {
      state.focusHasFullFrame = true;
    }
    canvas.hidden = false;
    if (els.focusScreenEmpty) {
      els.focusScreenEmpty.hidden = true;
    }
  } finally {
    bitmap.close();
  }
}

async function applyFocusTileBatch(payload: Uint8Array, targetStationId: string): Promise<void> {
  const canvas = els.focusScreenCanvas;
  if (!canvas) return;

  const result = await applyTdt1TileBatch(payload, {
    canvas,
    hasFullFrame: state.focusHasFullFrame,
    isActive: () => Boolean(els.dialogFocus?.open && state.focusStationId === targetStationId),
  });

  if (!result.rendered) return;
  if (result.isKeyframe) {
    state.focusHasFullFrame = true;
  }
  canvas.hidden = false;
  if (els.focusScreenEmpty) {
    els.focusScreenEmpty.hidden = true;
  }
}

async function drainFocusRenderQueue(): Promise<void> {
  state.focusRenderBusy = true;
  try {
    while (state.focusRenderQueue.length > 0) {
      const item = state.focusRenderQueue.shift();
      if (!item || !els.dialogFocus?.open || state.focusStationId !== item.stationId) {
        continue;
      }
      try {
        if (item.kind === 'blob') {
          await applyFocusBlobItem(item);
        } else {
          await applyFocusTileBatch(item.payload, item.stationId);
        }
      } catch {
        // Ignoruj pojedynczą uszkodzoną klatkę lub paczkę TDT1
      }
    }
  } finally {
    state.focusRenderBusy = false;
  }
}

/**
 * Obsługuje binarną ramkę wideo `0x01` z `/ws/teacher/video` (lub awaryjnie z `/ws/teacher`).
 */
export function handleBinaryScreenFrame(buffer: ArrayBuffer): void {
  const parsed = parseTeacherBinaryFrame(buffer);
  if (!parsed) return;

  const { stationId, format, width, height, payload } = parsed;
  const isFocusTarget = state.focusStationId === stationId && Boolean(els.dialogFocus?.open);

  if (format === 'tile_delta') {
    if (isFocusTarget) {
      const payloadCopy = new Uint8Array(payload);
      enqueueFocusRender({ kind: 'tiles', payload: payloadCopy, stationId });
    }
    return;
  }

  const gridAllowed = state.livePreviewEnabled && !state.bgStreamPaused && !els.dialogFocus?.open;
  if (!isFocusTarget && !gridAllowed) {
    return;
  }

  const mime = format === 'web_p' ? 'image/webp' : 'image/jpeg';
  const blob = new Blob([new Uint8Array(payload)], { type: mime });

  if (isFocusTarget) {
    enqueueGridFrame(stationId, blob, width, height, true);
    enqueueFocusRender({ kind: 'blob', blob, width, height, isFocusFull: true, stationId });
    return;
  }

  enqueueGridFrame(stationId, blob, width, height, false);
}

export interface JsonScreenFrameInput {
  station_id: string;
  width: number;
  height: number;
  format: ImageFormat | string;
  data_base64: string;
  mime?: string | null;
}

export function handleScreenFrame(msg: JsonScreenFrameInput): void {
  const { station_id: stationId, mime, format, width, height, data_base64: b64 } = msg;
  if (!stationId || !b64) return;
  try {
    const bytes = decodeBase64ToBytes(b64);
    const blob = new Blob([bytes], { type: resolveImageMime(mime, format) });
    const isFocusTarget = state.focusStationId === stationId && Boolean(els.dialogFocus?.open);
    if (isFocusTarget) {
      enqueueGridFrame(stationId, blob, width, height, true);
      enqueueFocusRender({ kind: 'blob', blob, width, height, isFocusFull: true, stationId });
    } else {
      enqueueGridFrame(stationId, blob, width, height, false);
    }
  } catch {
    // ignoruj niepoprawne base64
  }
}

export function appendConsoleLine(
  container: HTMLElement | null,
  text: string,
  cssClass: string,
): void {
  if (!container) return;
  const line = document.createElement('div');
  line.className = `console-line ${cssClass}`;
  line.textContent = text;
  container.appendChild(line);

  while (container.childElementCount > 400) {
    container.firstElementChild?.remove();
  }
  container.scrollTop = container.scrollHeight;

  if (container === els.dockConsoleLog && els.dockLogCount && cssClass !== 'is-meta') {
    state.dockLogCount += 1;
    els.dockLogCount.textContent = String(state.dockLogCount);
    els.dockLogCount.hidden = false;
  }
}

export function pushStationTerminalLine(stationId: string, text: string, cssClass: string): void {
  let logArr = state.terminalLogs.get(stationId);
  if (!logArr) {
    logArr = [];
    state.terminalLogs.set(stationId, logArr);
  }
  logArr.push({ text, cssClass });
  if (logArr.length > 300) {
    logArr.shift();
  }

  if (state.focusStationId === stationId && els.dialogFocus?.open) {
    appendConsoleLine(els.focusTermOutput, text, cssClass);
  }
}

export function handleShellOutput(msg: Extract<TeacherWsEvent, { type: 'shell_output' }>): void {
  const stationId = msg.station_id || '?';
  const stationName = getStationName(stationId);
  const stream = msg.stream === 'stderr' ? 'stderr' : 'stdout';
  const cssClass = stream === 'stderr' ? 'is-stderr' : 'is-stdout';

  if (msg.chunk) {
    const cleanChunk = msg.chunk.replace(/\r\n/g, '\n').replace(/\n$/, '');
    if (cleanChunk) {
      appendConsoleLine(els.dockConsoleLog, `[${stationName} | ${stream}] ${cleanChunk}`, cssClass);
      pushStationTerminalLine(stationId, cleanChunk, cssClass);
    }
  }

  if (msg.finished) {
    const code = msg.exit_code !== null && msg.exit_code !== undefined ? msg.exit_code : '?';
    const finClass = code === 0 ? 'is-ok' : 'is-stderr';
    const finText = `[${stationName}] Zakończono (kod wyjścia: ${code})`;
    appendConsoleLine(els.dockConsoleLog, finText, finClass);
    pushStationTerminalLine(stationId, `Zakończono (kod wyjścia: ${code})`, finClass);
  }
}

export function handleFileStatus(
  msg: Extract<TeacherWsEvent, { type: 'file_transfer_status' }>,
): void {
  const stationName = getStationName(msg.station_id);
  if (msg.ok) {
    const text = `[${stationName}] Zapisano plik: ${msg.saved_path || 'OK'}`;
    appendConsoleLine(els.dockConsoleLog, text, 'is-ok');
    showToast(`${stationName}: zapisano plik (${msg.saved_path || 'OK'})`, 'success');
  } else {
    const text = `[${stationName}] Błąd transferu pliku: ${msg.error || 'nieznany błąd'}`;
    appendConsoleLine(els.dockConsoleLog, text, 'is-stderr');
    showToast(`${stationName}: ${msg.error || 'Błąd zapisu pliku'}`, 'error');
  }
}

export interface CollectedReadyPayload {
  station_id: string;
  batch_folder?: string;
  saved_files?: string[];
  file_count?: number;
  error?: string | null;
}

export function handleCollectedReady(msg: CollectedReadyPayload): void {
  const stationName = getStationName(msg.station_id);
  const count = Number(
    msg.file_count !== undefined
      ? msg.file_count
      : Array.isArray(msg.saved_files)
        ? msg.saved_files.length
        : 0,
  );
  const folder = msg.batch_folder ?? '';
  if (msg.error) {
    showToast(`${stationName}: błąd zbierania prac (${msg.error})`, 'error');
    appendConsoleLine(
      els.dockConsoleLog,
      `[${stationName}] Błąd zbierania prac: ${msg.error}`,
      'is-stderr',
    );
  } else {
    showToast(`${stationName}: zebrano ${count} plików (${folder})`, 'success');
    appendConsoleLine(
      els.dockConsoleLog,
      `[${stationName}] Zebrano ${count} plików do paczki "${folder}".`,
      'is-ok',
    );
  }
  focusHooks.onCollectedRefresh?.();
}

export function translateOtaStage(stage: UpdateStage | string): string {
  switch (String(stage || '').toLowerCase()) {
    case 'downloading':
      return 'Pobieranie';
    case 'verifying':
      return 'Weryfikacja';
    case 'applying':
      return 'Zapisywanie';
    case 'restarting':
      return 'Restartowanie';
    case 'completed':
      return 'Zaktualizowano';
    case 'failed':
      return 'Błąd';
    default:
      return stage || 'Gotowy';
  }
}

export function handleUpdateStatus(msg: Extract<TeacherWsEvent, { type: 'update_status' }>): void {
  state.otaStatuses.set(msg.station_id, {
    version: msg.version || '—',
    stage: msg.stage || '—',
    message: msg.message || '',
  });
  const stationName = getStationName(msg.station_id);
  const isErr = msg.stage === 'failed';
  const isCompleted = msg.stage === 'completed';
  const lineClass = isErr ? 'is-stderr' : isCompleted ? 'is-ok' : 'is-meta';
  appendConsoleLine(
    els.dockConsoleLog,
    `[OTA ${stationName}] v${msg.version || '?'} • ${translateOtaStage(msg.stage)}: ${msg.message || ''}`,
    lineClass,
  );
  if (isErr) {
    showToast(`OTA ${stationName}: ${msg.message}`, 'error');
  } else if (isCompleted) {
    showToast(`OTA ${stationName}: zaktualizowano do v${msg.version || '?'}`, 'success');
  }
  if (els.dialogOta?.open) {
    focusHooks.onOtaTableRefresh?.();
  }
}

/* --- Focus Modal + Zdalne sterowanie + Mini-terminal --- */

export function openFocusModal(stationId: string, focusTerminal = false, openChat = false): void {
  state.focusStationId = stationId;
  state.remoteControlEnabled = false;
  state.arrowModeEnabled = false;
  state.arrowDragStart = null;
  state.focusRenderQueue = [];
  state.focusHasFullFrame = false;
  state.lastSentMouseMove = null;
  cancelPendingMouseMove();

  if (els.focusControlToggle) els.focusControlToggle.checked = false;
  els.focusScreenStage?.classList.remove('is-controlling');
  if (els.focusControlBanner) els.focusControlBanner.hidden = true;
  setArrowModeActive(false);
  clearFocusArrowOverlay();

  updateFocusFullscreenUi();
  setFocusZoom1x1(false);
  if (els.focusMetricsBar) els.focusMetricsBar.hidden = true;
  if (els.btnFocusInfoToggle) {
    els.btnFocusInfoToggle.setAttribute('aria-pressed', 'false');
    els.btnFocusInfoToggle.classList.remove('is-active');
  }
  updateFocusModalHeaderAndMetrics();
  clearFocusCanvas();

  const st = state.snapshot.stations.find((s) => s.id === stationId);
  const shouldOpenChat = Boolean(openChat || (st && Number(st.unread_chat_count || 0) > 0));
  setFocusChatOpen(shouldOpenChat);
  void loadFocusChatHistory(stationId, shouldOpenChat);

  if (els.focusTermOutput) {
    els.focusTermOutput.replaceChildren();
    const logs = state.terminalLogs.get(stationId) ?? [];
    if (logs.length === 0) {
      appendConsoleLine(
        els.focusTermOutput,
        'Wpisz polecenie poniżej i naciśnij Enter. Strzałki ↑ / ↓ przywołują historię.',
        'is-meta',
      );
    } else {
      for (const entry of logs) {
        appendConsoleLine(els.focusTermOutput, entry.text, entry.cssClass);
      }
    }
  }

  sendWs({ type: 'watch_station', station_id: stationId });
  if (els.dialogFocus && !els.dialogFocus.open) {
    els.dialogFocus.showModal();
  }

  const cachedFrame = getLatestGridFrameBlob(stationId);
  if (cachedFrame) {
    enqueueFocusRender({
      kind: 'blob',
      blob: cachedFrame.blob,
      width: cachedFrame.width,
      height: cachedFrame.height,
      isFocusFull: false,
      stationId,
    });
  }

  const termDetails = els.focusTerminalDetails as HTMLDetailsElement | null;
  if (termDetails) {
    termDetails.hidden = !focusTerminal;
    termDetails.open = focusTerminal;
  }
  if (els.btnFocusTerminalToggle) {
    els.btnFocusTerminalToggle.setAttribute('aria-pressed', focusTerminal ? 'true' : 'false');
    els.btnFocusTerminalToggle.classList.toggle('is-active', focusTerminal);
  }
  if (focusTerminal && els.focusTermInput) {
    requestAnimationFrame(() => els.focusTermInput?.focus());
  }
}

export function setFocusZoom1x1(enabled: boolean): void {
  const next = Boolean(enabled);
  state.focusZoom1x1 = next;
  els.focusScreenStage?.classList.toggle('is-zoom-1x1', next);
  if (els.btnFocusZoom) {
    els.btnFocusZoom.setAttribute('aria-pressed', next ? 'true' : 'false');
    els.btnFocusZoom.classList.toggle('is-active', next);
    els.btnFocusZoom.title = next ? 'Powrót do widoku Dopasuj' : 'Przełącz podgląd: Dopasuj / 1:1';
    const zoomIn = els.btnFocusZoom.querySelector<HTMLElement>('.icon-zoom-in');
    const zoomOut = els.btnFocusZoom.querySelector<HTMLElement>('.icon-zoom-out');
    if (zoomIn) zoomIn.hidden = next;
    if (zoomOut) zoomOut.hidden = !next;
  }
}

export function toggleFocusInfoBar(): void {
  const bar = els.focusMetricsBar;
  if (!bar) return;
  const nextShow = bar.hidden;
  bar.hidden = !nextShow;
  if (els.btnFocusInfoToggle) {
    els.btnFocusInfoToggle.setAttribute('aria-pressed', nextShow ? 'true' : 'false');
    els.btnFocusInfoToggle.classList.toggle('is-active', nextShow);
  }
}

export function toggleFocusTerminal(): void {
  const term = els.focusTerminalDetails as HTMLDetailsElement | null;
  if (!term) return;
  const nextShow = term.hidden;
  term.hidden = !nextShow;
  term.open = nextShow;
  if (els.btnFocusTerminalToggle) {
    els.btnFocusTerminalToggle.setAttribute('aria-pressed', nextShow ? 'true' : 'false');
    els.btnFocusTerminalToggle.classList.toggle('is-active', nextShow);
  }
  if (nextShow && els.focusTermInput) {
    requestAnimationFrame(() => els.focusTermInput?.focus());
  }
}

export function navigateFocusStation(delta: -1 | 1): void {
  const online = state.snapshot.stations.filter((s) => s.online);
  if (online.length <= 1) return;
  const idx = online.findIndex((s) => s.id === state.focusStationId);
  const nextIdx = idx < 0 ? 0 : (idx + delta + online.length) % online.length;
  const target = online[nextIdx];
  if (target && target.id !== state.focusStationId) {
    openFocusModal(target.id, false, false);
  }
}

export async function handleFocusNextRaisedHand(
  lowerHandFn: (stationId: string) => Promise<void>,
): Promise<void> {
  const currentId = state.focusStationId;
  const current = state.snapshot.stations.find((s) => s.id === currentId);
  if (current?.hand_raised && currentId) {
    await lowerHandFn(currentId);
  }
  const next = state.snapshot.stations
    .filter((s) => s.online && s.hand_raised && s.id !== currentId)
    .sort((a, b) => (a.hand_raised_at_ms || 0) - (b.hand_raised_at_ms || 0))[0];
  if (next) {
    openFocusModal(next.id, false, false);
  } else {
    updateFocusModalHeaderAndMetrics();
  }
}

export function updateFocusModalHeaderAndMetrics(): void {
  if (!state.focusStationId) return;
  const st = state.snapshot.stations.find((s) => s.id === state.focusStationId);
  if (!st) return;

  if (els.focusTitle) els.focusTitle.textContent = st.name || st.id;
  if (els.focusFsTitle) els.focusFsTitle.textContent = st.name || st.id;
  if (els.focusSubtitle) {
    const winTitle = st.active_window?.trim() || '';
    const statusText = st.online ? 'ONLINE' : 'OFFLINE';
    els.focusSubtitle.textContent = [statusText, winTitle || st.hostname || st.ip || '']
      .filter(Boolean)
      .join(' • ');
    els.focusSubtitle.title = [
      st.hostname || '',
      st.ip || '',
      st.mac_addr ? `MAC ${st.mac_addr}` : '',
      st.agent_version ? `agent v${st.agent_version}` : '',
      statusText,
    ]
      .filter(Boolean)
      .join(' • ');
  }

  const onlineCount = state.snapshot.stations.filter((s) => s.online).length;
  if (els.btnFocusPrev) els.btnFocusPrev.disabled = onlineCount <= 1;
  if (els.btnFocusNext) els.btnFocusNext.disabled = onlineCount <= 1;

  if (els.btnFocusNextHand) {
    const otherRaisedCount = state.snapshot.stations.filter(
      (s) => s.online && s.hand_raised && s.id !== st.id,
    ).length;
    const showNextHand = Boolean(st.hand_raised) || otherRaisedCount > 0;
    els.btnFocusNextHand.hidden = !showNextHand;
    if (els.focusNextHandLabel) {
      if (st.hand_raised && otherRaisedCount > 0) {
        els.focusNextHandLabel.textContent = `Opuść i następny (${otherRaisedCount})`;
      } else if (st.hand_raised) {
        els.focusNextHandLabel.textContent = 'Opuść rękę';
      } else {
        els.focusNextHandLabel.textContent = `Następna ręka (${otherRaisedCount})`;
      }
    }
  }

  if (els.focusMetricWindow) els.focusMetricWindow.textContent = st.active_window || '—';
  if (els.focusMetricCpu) {
    els.focusMetricCpu.textContent = `${Math.round(Number(st.cpu_percent || 0))}%`;
  }
  if (els.focusMetricRam) {
    const ramPct = Math.round(Number(st.ram_percent || 0));
    const ramUsed = Number(st.ram_used_mb || 0);
    const ramTotal = Number(st.ram_total_mb || 0);
    els.focusMetricRam.textContent =
      ramTotal > 0 ? `${ramPct}% (${ramUsed}/${ramTotal} MB)` : `${ramPct}%`;
  }
  if (els.focusMetricUser) {
    els.focusMetricUser.textContent = `${st.os_user || '—'} (S${st.session_id || 0})`;
  }
  if (els.focusMetricStream) {
    els.focusMetricStream.textContent = `${st.helper_connected ? 'Helper OK' : 'Brak helpera'} • ${String(st.stream_mode || 'off').toUpperCase()}`;
  }

  if (els.focusBtnLock) {
    els.focusBtnLock.dataset.locked = st.locked ? 'true' : 'false';
    const focusLockLbl = els.focusBtnLock.querySelector('[data-btn-label]');
    if (focusLockLbl) {
      focusLockLbl.textContent = st.locked ? 'Wznów' : 'Pauza';
    }
  }
}

export const CODE_TO_VK: Record<string, number> = {
  Backspace: 8,
  Tab: 9,
  Enter: 13,
  NumpadEnter: 13,
  ShiftLeft: 16,
  ShiftRight: 16,
  ControlLeft: 17,
  ControlRight: 17,
  AltLeft: 18,
  AltRight: 18,
  Pause: 19,
  CapsLock: 20,
  Escape: 27,
  Space: 32,
  PageUp: 33,
  PageDown: 34,
  End: 35,
  Home: 36,
  ArrowLeft: 37,
  ArrowUp: 38,
  ArrowRight: 39,
  ArrowDown: 40,
  PrintScreen: 44,
  Insert: 45,
  Delete: 46,
  MetaLeft: 91,
  MetaRight: 92,
  ContextMenu: 93,
  NumpadMultiply: 106,
  NumpadAdd: 107,
  NumpadSubtract: 109,
  NumpadDecimal: 110,
  NumpadDivide: 111,
  NumLock: 144,
  ScrollLock: 145,
  Semicolon: 186,
  Equal: 187,
  Comma: 188,
  Minus: 189,
  Period: 190,
  Slash: 191,
  Backquote: 192,
  BracketLeft: 219,
  Backslash: 220,
  BracketRight: 221,
  Quote: 222,
};

export function keyboardEventToVk(e: KeyboardEvent): number {
  const mapped = CODE_TO_VK[e.code];
  if (mapped !== undefined) {
    return mapped;
  }
  if (/^Key([A-Z])$/.test(e.code)) {
    return e.code.charCodeAt(3);
  }
  if (/^Digit([0-9])$/.test(e.code)) {
    return e.code.charCodeAt(5);
  }
  if (/^Numpad([0-9])$/.test(e.code)) {
    return 96 + Number(e.code.slice(6));
  }
  if (/^F([1-9]|1[0-2])$/.test(e.code)) {
    return 111 + Number(e.code.slice(1));
  }
  return e.keyCode || 0;
}

export function sendRemoteInput(event: InputEvent): void {
  if (!state.focusStationId) return;
  sendWs({
    type: 'inject_input',
    station_id: state.focusStationId,
    event,
  });
}

export function cancelPendingMouseMove(): void {
  if (state.mouseMoveRafId) {
    cancelAnimationFrame(state.mouseMoveRafId);
    state.mouseMoveRafId = 0;
  }
  state.pendingMouseMove = null;
}

export function flushPendingMouseMove(): void {
  state.mouseMoveRafId = 0;
  if (!state.remoteControlEnabled || !state.focusStationId) {
    state.pendingMouseMove = null;
    return;
  }
  const coords = state.pendingMouseMove;
  state.pendingMouseMove = null;
  if (!coords) return;
  if (state.ws && state.ws.bufferedAmount >= 65536) return;

  const prev = state.lastSentMouseMove;
  if (
    prev &&
    Math.abs(coords.x_norm - prev.x_norm) < 0.0004 &&
    Math.abs(coords.y_norm - prev.y_norm) < 0.0004
  ) {
    return;
  }
  state.lastSentMouseMove = coords;
  sendRemoteInput({ kind: 'mouse_move', ...coords });
}

export function releaseAllPressedKeys(): void {
  for (const vk of state.pressedVks) {
    sendRemoteInput({ kind: 'key_event', vk, down: false });
  }
  state.pressedVks.clear();
  state.activeTextKeys.clear();
}

export function isFocusFullscreen(): boolean {
  const doc = document as WebkitDocument;
  const fsEl = document.fullscreenElement ?? doc.webkitFullscreenElement ?? null;
  return fsEl === els.focusScreenStage;
}

export function updateFocusFullscreenUi(): void {
  const active = isFocusFullscreen();
  if (els.focusFullscreenHud) {
    els.focusFullscreenHud.hidden = !active;
  }
  if (els.focusBtnFullscreen) {
    els.focusBtnFullscreen.setAttribute('aria-pressed', active ? 'true' : 'false');
    const lbl = els.focusBtnFullscreen.querySelector('[data-btn-label]');
    if (lbl) {
      lbl.textContent = active ? 'Zamknij pełny ekran' : 'Pełny ekran';
    }
  }
}

export async function exitFocusFullscreen(): Promise<void> {
  if (!isFocusFullscreen()) return;
  const doc = document as WebkitDocument;
  try {
    if (typeof document.exitFullscreen === 'function') {
      await document.exitFullscreen();
    } else if (typeof doc.webkitExitFullscreen === 'function') {
      await doc.webkitExitFullscreen();
    }
  } catch {
    // Ignoruj błąd przeglądarki przy wyjściu z pełnego ekranu
  }
}

export async function toggleFocusFullscreen(): Promise<void> {
  if (isFocusFullscreen()) {
    await exitFocusFullscreen();
    return;
  }
  const stage = els.focusScreenStage as WebkitElement | null;
  if (!stage) return;
  try {
    if (typeof stage.requestFullscreen === 'function') {
      await stage.requestFullscreen();
    } else if (typeof stage.webkitRequestFullscreen === 'function') {
      await stage.webkitRequestFullscreen();
    }
  } catch (err) {
    const msg = err instanceof Error ? err.message : 'brak obsługi przeglądarki';
    showToast(`Nie udało się włączyć pełnego ekranu: ${msg}`, 'error');
  }
}

export function setRemoteControlActive(enabled: boolean): void {
  if (enabled && state.arrowModeEnabled) {
    setArrowModeActive(false);
  }
  state.remoteControlEnabled = enabled;
  if (els.focusControlToggle) els.focusControlToggle.checked = enabled;
  els.focusScreenStage?.classList.toggle('is-controlling', enabled);
  if (els.focusControlBanner) els.focusControlBanner.hidden = !enabled;
  if (els.focusFsControlBtn) {
    els.focusFsControlBtn.classList.toggle('btn-success', enabled);
    els.focusFsControlBtn.classList.toggle('btn-secondary', !enabled);
    els.focusFsControlBtn.textContent = enabled ? 'Sterowanie: WŁ.' : 'Sterowanie';
    els.focusFsControlBtn.setAttribute('aria-pressed', enabled ? 'true' : 'false');
  }
  if (enabled) {
    els.focusScreenStage?.focus();
  } else {
    cancelPendingMouseMove();
    state.lastSentMouseMove = null;
    releaseAllPressedKeys();
  }
}

export function setArrowModeActive(enabled: boolean): void {
  const next = Boolean(enabled);
  if (next && state.remoteControlEnabled) {
    setRemoteControlActive(false);
  }
  state.arrowModeEnabled = next;
  state.arrowDragStart = null;
  if (els.btnFocusArrowMode) {
    els.btnFocusArrowMode.setAttribute('aria-pressed', next ? 'true' : 'false');
    els.btnFocusArrowMode.classList.toggle('is-active', next);
  }
  if (els.focusArrowBar) {
    els.focusArrowBar.hidden = !next;
  }
  els.focusScreenStage?.classList.toggle('is-arrow-mode', next);
}

export function clearFocusArrowOverlay(): void {
  if (!els.focusArrowOverlay) return;
  els.focusArrowOverlay.replaceChildren();
  els.focusArrowOverlay.setAttribute('hidden', '');
}

export function showFocusArrowPreview(arrow: ScreenArrow): void {
  const overlay = els.focusArrowOverlay;
  const canvas = els.focusScreenCanvas;
  if (!overlay || !canvas || canvas.hidden) return;

  overlay.style.left = `${canvas.offsetLeft}px`;
  overlay.style.top = `${canvas.offsetTop}px`;
  overlay.style.width = `${canvas.offsetWidth}px`;
  overlay.style.height = `${canvas.offsetHeight}px`;
  overlay.removeAttribute('hidden');

  const toX = Math.round((Number(arrow.to_x) || 0.5) * 1000);
  const toY = Math.round((Number(arrow.to_y) || 0.5) * 1000);
  let fromX = Math.round((Number(arrow.from_x) || 0.5) * 1000);
  let fromY = Math.round((Number(arrow.from_y) || 0.5) * 1000);
  if (Math.hypot(toX - fromX, toY - fromY) < 25) {
    fromX = Math.max(20, Math.min(980, toX + (toX > 150 ? -90 : 90)));
    fromY = Math.max(20, Math.min(980, toY + (toY > 150 ? -110 : 110)));
  }

  const color = arrow.color || '#f97316';
  const svgNs = 'http://www.w3.org/2000/svg';
  const g = document.createElementNS(svgNs, 'g');

  const ring = document.createElementNS(svgNs, 'circle');
  ring.setAttribute('cx', String(toX));
  ring.setAttribute('cy', String(toY));
  ring.setAttribute('r', '18');
  ring.setAttribute('fill', 'none');
  ring.setAttribute('stroke', color);
  ring.setAttribute('stroke-width', '4');

  const line = document.createElementNS(svgNs, 'line');
  line.setAttribute('x1', String(fromX));
  line.setAttribute('y1', String(fromY));
  line.setAttribute('x2', String(toX));
  line.setAttribute('y2', String(toY));
  line.setAttribute('stroke', color);
  line.setAttribute('stroke-width', '6');
  line.setAttribute('stroke-linecap', 'round');

  const dot = document.createElementNS(svgNs, 'circle');
  dot.setAttribute('cx', String(toX));
  dot.setAttribute('cy', String(toY));
  dot.setAttribute('r', '7');
  dot.setAttribute('fill', color);

  g.append(ring, line, dot);

  if (arrow.label && arrow.label.trim()) {
    const text = document.createElementNS(svgNs, 'text');
    text.setAttribute('x', String(Math.max(24, Math.min(960, fromX))));
    text.setAttribute('y', String(Math.max(28, fromY - 12)));
    text.setAttribute('fill', '#ffffff');
    text.setAttribute('stroke', '#0f172a');
    text.setAttribute('stroke-width', '4');
    text.setAttribute('paint-order', 'stroke');
    text.setAttribute('font-size', '22');
    text.setAttribute('font-weight', '700');
    text.textContent = arrow.label.trim();
    g.appendChild(text);
  }

  overlay.appendChild(g);

  const ttlMs = Math.max(2000, Math.min(30000, (Number(arrow.duration_secs) || 10) * 1000));
  window.setTimeout(() => {
    g.remove();
    if (overlay.childElementCount === 0) {
      overlay.setAttribute('hidden', '');
    }
  }, ttlMs);
}

export function setFocusChatOpen(open: boolean): void {
  const next = Boolean(open);
  state.focusChatOpen = next;
  if (els.focusChatPanel) {
    els.focusChatPanel.hidden = !next;
  }
  if (els.btnFocusChatToggle) {
    els.btnFocusChatToggle.setAttribute('aria-pressed', next ? 'true' : 'false');
    els.btnFocusChatToggle.classList.toggle('is-active', next);
  }
  if (next && state.focusStationId) {
    void markFocusChatRead(state.focusStationId);
    renderFocusChatMessages();
    if (els.inputFocusChat) {
      requestAnimationFrame(() => els.inputFocusChat?.focus());
    }
  }
}

export async function markFocusChatRead(stationId: string): Promise<void> {
  if (!stationId) return;
  const st = state.snapshot.stations.find((s) => s.id === stationId);
  if (st && st.unread_chat_count > 0) {
    st.unread_chat_count = 0;
  }
  updateFocusChatBadge(stationId);
  focusHooks.onCardChatBadgeRefresh?.(stationId);
  try {
    await apiPost<ChatReadResponse>('/api/chat/read', { station_id: stationId });
  } catch {
    // ignoruj błąd odświeżenia odczytu
  }
}

export function updateFocusChatBadge(stationId: string | null): void {
  if (!els.focusChatBadge || !stationId) return;
  const st = state.snapshot.stations.find((s) => s.id === stationId);
  const unread = st ? Number(st.unread_chat_count || 0) : 0;
  els.focusChatBadge.textContent = String(unread);
  els.focusChatBadge.hidden = unread <= 0;
}

export async function loadFocusChatHistory(stationId: string, markRead = false): Promise<void> {
  if (!stationId) return;
  updateFocusChatBadge(stationId);
  try {
    const res = await apiGet<ChatHistoryResponse>(`/api/chat/${encodeURIComponent(stationId)}`);
    if (Array.isArray(res.messages)) {
      state.chatThreads.set(stationId, res.messages);
      if (state.focusStationId === stationId) {
        renderFocusChatMessages();
      }
    }
    if (markRead) {
      await markFocusChatRead(stationId);
    }
  } catch {
    // ignoruj błąd pobierania historii czatu
  }
}

export function renderFocusChatMessages(): void {
  const box = els.focusChatMessages;
  if (!box || !state.focusStationId) return;
  const list = state.chatThreads.get(state.focusStationId) ?? [];
  box.replaceChildren();
  if (list.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'focus-chat-empty';
    empty.textContent = 'Brak wiadomości. Napisz pierwszą wskazówkę dla ucznia poniżej.';
    box.appendChild(empty);
    return;
  }

  for (const m of list) {
    const row = document.createElement('div');
    const isSelf = m.sender_role === 'teacher';
    const isMod = m.sender_role === 'moderator';
    row.className = `focus-chat-bubble ${isSelf ? 'is-self' : isMod ? 'is-mod' : 'is-student'}`;

    const meta = document.createElement('div');
    meta.className = 'focus-chat-meta';
    const ts = m.timestamp_ms
      ? new Date(m.timestamp_ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
      : '';
    meta.textContent = `${m.sender_name || m.sender_role} · ${ts}`;

    const body = document.createElement('div');
    body.className = 'focus-chat-text';
    body.textContent = m.text || '';

    row.append(meta, body);
    box.appendChild(row);
  }
  box.scrollTop = box.scrollHeight;
}

export function handleIncomingChatMessage(msg: ChatMessage): void {
  if (!msg || !msg.station_id) return;
  const list = state.chatThreads.get(msg.station_id) ?? [];
  if (!list.some((x) => x.id === msg.id)) {
    list.push(msg);
    if (list.length > 100) list.shift();
    state.chatThreads.set(msg.station_id, list);
  }
  if (els.dialogFocus?.open && state.focusStationId === msg.station_id) {
    renderFocusChatMessages();
    if (msg.sender_role === 'student') {
      if (!state.focusChatOpen) {
        setFocusChatOpen(true);
      } else {
        void markFocusChatRead(msg.station_id);
      }
    }
  } else if (msg.sender_role === 'student') {
    showToast(`Czat (${msg.sender_name || msg.station_id}): ${msg.text}`);
  }
  updateFocusChatBadge(state.focusStationId);
}

export function updateTermPrompt(): void {
  if (!els.focusTermContext || !els.focusTermShell || !els.focusTermPrompt) return;
  const ctx = els.focusTermContext.value === 'system' ? 'SYSTEM' : 'USER';
  const sh = els.focusTermShell.value === 'cmd' ? 'CMD' : 'PS';
  els.focusTermPrompt.textContent = `${sh} ${ctx}>`;
}
