import { renderOtaTable } from './modals.js';
import { els, state } from './state.js';
import { apiGet, apiPost, getStationName, showToast } from './utils.js';
import { refreshStateSilently, sendWs } from './ws.js';

export const binaryTextDecoder = new TextDecoder();

const pendingGridUpdates = new Map();
let gridRafId = 0;

function flushPendingGridUpdates() {
  gridRafId = 0;
  if ((els.dialogFocus && els.dialogFocus.open) || !state.livePreviewEnabled || state.bgStreamPaused) {
    pendingGridUpdates.clear();
    return;
  }
  for (const [stationId, url] of pendingGridUpdates.entries()) {
    const refs = state.cardRefs.get(stationId);
    if (refs) {
      if (refs.img.dataset.frameUrl !== url) {
        refs.img.src = url;
        refs.img.dataset.frameUrl = url;
      }
      refs.img.hidden = false;
      refs.placeholder.hidden = true;
    }
  }
  pendingGridUpdates.clear();
}

function scheduleGridFrameUpdate(stationId, url) {
  pendingGridUpdates.set(stationId, url);
  if (gridRafId) return;
  if (typeof requestAnimationFrame === 'function') {
    gridRafId = requestAnimationFrame(flushPendingGridUpdates);
  } else {
    flushPendingGridUpdates();
  }
}

export function resolveImageMime(mime, format) {
  if (mime) return mime;
  const f = String(format || '').toLowerCase();
  if (f === 'web_p' || f === 'webp') return 'image/webp';
  return 'image/jpeg';
}

export function revokeStationFrame(stationId) {
  const prev = state.frames.get(stationId);
  if (prev && prev.url && prev.url.startsWith('blob:')) {
    URL.revokeObjectURL(prev.url);
  }
  state.frames.delete(stationId);
}

export function revokeAllFrames() {
  pendingGridUpdates.clear();
  for (const prev of state.frames.values()) {
    if (prev && prev.url && prev.url.startsWith('blob:')) {
      URL.revokeObjectURL(prev.url);
    }
  }
  state.frames.clear();
}

export function setStationFrameEntry(stationId, next) {
  const prev = state.frames.get(stationId);
  if (prev && prev.url && prev.url !== next.url && prev.url.startsWith('blob:')) {
    URL.revokeObjectURL(prev.url);
  }
  state.frames.set(stationId, next);
}

export function clearAllGridFrameVisuals() {
  revokeAllFrames();
  const stationsById = new Map((state.snapshot.stations || []).map((s) => [s.id, s]));
  for (const [sid, refs] of state.cardRefs.entries()) {
    const st = stationsById.get(sid);
    refs.img.removeAttribute('src');
    delete refs.img.dataset.frameUrl;
    refs.img.hidden = true;
    refs.placeholder.hidden = false;
    if (!st || !st.online) {
      refs.placeholderText.textContent = 'Stanowisko offline';
    } else if (!state.livePreviewEnabled) {
      refs.placeholderText.textContent = 'Podgląd wyłączony (tryb oszczędny)';
    } else if (state.bgStreamPaused) {
      refs.placeholderText.textContent = 'Podgląd wstrzymany w tle';
    } else {
      refs.placeholderText.textContent = 'Oczekiwanie na podgląd ekranu...';
    }
  }
}

export function clearFocusCanvas() {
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
  els.focusScreenEmpty.hidden = false;
}

export async function inflateZlib(compressedBytes) {
  const ds = new DecompressionStream('deflate');
  const writer = ds.writable.getWriter();
  const writePromise = writer.write(compressedBytes).then(() => writer.close());
  const abPromise = new Response(ds.readable).arrayBuffer();
  const [, ab] = await Promise.all([writePromise, abPromise]);
  return new Uint8Array(ab);
}

export function enqueueFocusRender(item) {
  if (!item || !els.dialogFocus.open || state.focusStationId !== item.stationId) {
    return;
  }
  if (item.kind === 'blob' && item.isFocusFull) {
    // Pełna klatka Focus zastępuje wszelkie wcześniejsze oczekujące delty i podglądy
    state.focusRenderQueue = [];
  } else if (item.kind === 'tiles') {
    const isKf = item.payload.length >= 13 && (item.payload[12] & 1) !== 0;
    if (isKf) {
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

export async function drainFocusRenderQueue() {
  state.focusRenderBusy = true;
  try {
    while (state.focusRenderQueue.length > 0) {
      const item = state.focusRenderQueue.shift();
      if (!item || !els.dialogFocus.open || state.focusStationId !== item.stationId) {
        continue;
      }
      try {
        if (item.kind === 'blob') {
          await applyFocusBlobItem(item);
        } else if (item.kind === 'tiles') {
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

export async function applyFocusBlobItem(item) {
  if (!item.blob) return;
  if (!item.isFocusFull && state.focusHasFullFrame) {
    return;
  }
  const bitmap = await createImageBitmap(item.blob);
  try {
    if (!els.dialogFocus.open || state.focusStationId !== item.stationId) {
      return;
    }
    if (!item.isFocusFull && state.focusHasFullFrame) {
      return;
    }
    const canvas = els.focusScreenCanvas;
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
    els.focusScreenEmpty.hidden = true;
  } finally {
    bitmap.close();
  }
}

export async function applyFocusTileBatch(payload, targetStationId) {
  if (!(payload instanceof Uint8Array) || payload.byteLength < 16) return;
  if (
    payload[0] !== 0x54 ||
    payload[1] !== 0x44 ||
    payload[2] !== 0x54 ||
    payload[3] !== 0x31
  ) {
    return;
  }

  const dv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  const canvasW = dv.getUint16(8, true);
  const canvasH = dv.getUint16(10, true);
  const isKeyframe = (payload[12] & 1) !== 0;
  const tileCount = dv.getUint16(14, true);
  if (canvasW <= 0 || canvasH <= 0 || tileCount === 0) return;

  const canvas = els.focusScreenCanvas;
  if (
    !isKeyframe &&
    (!state.focusHasFullFrame || canvas.width !== canvasW || canvas.height !== canvasH)
  ) {
    // Odrzuć osieroconą deltę przed pełną klatką kluczową
    return;
  }

  const parsedTiles = [];
  let offset = 16;
  for (let i = 0; i < tileCount; i += 1) {
    if (offset + 13 > payload.byteLength) return;
    const tx = dv.getUint16(offset, true);
    const ty = dv.getUint16(offset + 2, true);
    const tw = dv.getUint16(offset + 4, true);
    const th = dv.getUint16(offset + 6, true);
    const codec = payload[offset + 8];
    const dataLen = dv.getUint32(offset + 9, true);
    offset += 13;
    if (offset + dataLen > payload.byteLength || tw === 0 || th === 0) return;
    const data = payload.subarray(offset, offset + dataLen);
    offset += dataLen;
    parsedTiles.push({ tx, ty, tw, th, codec, data });
  }

  const bitmapsToClose = [];
  try {
    const decodedTasks = parsedTiles.map(async (tile) => {
      if (tile.codec === 0) {
        if (tile.data.length < 3) return null;
        return { kind: 'solid', tile, r: tile.data[0], g: tile.data[1], b: tile.data[2] };
      }
      if (tile.codec === 1) {
        const filtered = await inflateZlib(tile.data);
        const rowRgbLen = tile.tw * 3;
        const expectedLen = rowRgbLen * tile.th;
        if (filtered.length !== expectedLen) return null;
        const rgba = new Uint8ClampedArray(tile.tw * tile.th * 4);
        for (let row = 0; row < tile.th; row += 1) {
          const srcOff = row * rowRgbLen;
          const dstOff = row * tile.tw * 4;
          let r = filtered[srcOff];
          let g = filtered[srcOff + 1];
          let b = filtered[srcOff + 2];
          rgba[dstOff] = r;
          rgba[dstOff + 1] = g;
          rgba[dstOff + 2] = b;
          rgba[dstOff + 3] = 255;
          for (let col = 1; col < tile.tw; col += 1) {
            const s = srcOff + col * 3;
            const d = dstOff + col * 4;
            r = (filtered[s] + r) & 0xff;
            g = (filtered[s + 1] + g) & 0xff;
            b = (filtered[s + 2] + b) & 0xff;
            rgba[d] = r;
            rgba[d + 1] = g;
            rgba[d + 2] = b;
            rgba[d + 3] = 255;
          }
        }
        return { kind: 'rgba', tile, imgData: new ImageData(rgba, tile.tw, tile.th) };
      }
      if (tile.codec === 2) {
        const blob = new Blob([tile.data], { type: 'image/jpeg' });
        const bmp = await createImageBitmap(blob);
        bitmapsToClose.push(bmp);
        return { kind: 'bitmap', tile, bmp };
      }
      return null;
    });

    const ops = await Promise.all(decodedTasks);
    if (!els.dialogFocus.open || state.focusStationId !== targetStationId) {
      return;
    }
    if (
      !isKeyframe &&
      (!state.focusHasFullFrame || canvas.width !== canvasW || canvas.height !== canvasH)
    ) {
      return;
    }

    if (isKeyframe && (canvas.width !== canvasW || canvas.height !== canvasH)) {
      canvas.width = canvasW;
      canvas.height = canvasH;
      canvas.style.aspectRatio = `${canvasW} / ${canvasH}`;
    }
    const ctx = canvas.getContext('2d', { alpha: false });
    if (ctx) {
      for (const op of ops) {
        if (!op) continue;
        if (op.kind === 'solid') {
          ctx.fillStyle = `rgb(${op.r}, ${op.g}, ${op.b})`;
          ctx.fillRect(op.tile.tx, op.tile.ty, op.tile.tw, op.tile.th);
        } else if (op.kind === 'rgba') {
          ctx.putImageData(op.imgData, op.tile.tx, op.tile.ty);
        } else if (op.kind === 'bitmap') {
          ctx.drawImage(op.bmp, op.tile.tx, op.tile.ty, op.tile.tw, op.tile.th);
        }
      }
    }
    if (isKeyframe) {
      state.focusHasFullFrame = true;
    }
    canvas.hidden = false;
    els.focusScreenEmpty.hidden = true;
  } finally {
    for (const bmp of bitmapsToClose) {
      try {
        bmp.close();
      } catch {
        // Ignoruj
      }
    }
  }
}

export function refreshVisibleGridFrames() {
  for (const [stationId, refs] of state.cardRefs.entries()) {
    const st = (state.snapshot.stations || []).find((s) => s.id === stationId);
    const frame = state.frames.get(stationId);
    if (st && st.online && frame) {
      if (!frame.url && frame.blob) {
        frame.url = URL.createObjectURL(frame.blob);
      }
      if (frame.url) {
        refs.img.src = frame.url;
        refs.img.hidden = false;
        refs.placeholder.hidden = true;
      }
    }
  }
}

export function handleBinaryScreenFrame(buffer) {
  if (!(buffer instanceof ArrayBuffer) || buffer.byteLength < 9) return;
  const view = new DataView(buffer);
  if (view.getUint8(0) !== 0x01) return;

  const formatByte = view.getUint8(1);
  const width = view.getUint16(2, true);
  const height = view.getUint16(4, true);
  const flags = view.getUint8(6);
  const sidLen = view.getUint8(7);
  if (8 + sidLen >= buffer.byteLength) return;

  const stationId = binaryTextDecoder.decode(new Uint8Array(buffer, 8, sidLen));
  const isFocusTarget = state.focusStationId === stationId && els.dialogFocus.open;

  if (formatByte === 2) {
    if (isFocusTarget) {
      const payloadCopy = new Uint8Array(buffer.slice(8 + sidLen));
      enqueueFocusRender({ kind: 'tiles', payload: payloadCopy, stationId });
    }
    return;
  }

  if (!isFocusTarget && (!state.livePreviewEnabled || state.bgStreamPaused || (els.dialogFocus && els.dialogFocus.open))) {
    return;
  }

  const payload = new Uint8Array(buffer, 8 + sidLen);
  const mime = formatByte === 1 ? 'image/webp' : 'image/jpeg';
  const blob = new Blob([payload], { type: mime });

  if (isFocusTarget) {
    setStationFrameEntry(stationId, {
      url: null,
      blob,
      width,
      height,
      isKeyframe: (flags & 1) !== 0
    });
    enqueueFocusRender({ kind: 'blob', blob, width, height, isFocusFull: true, stationId });
    return;
  }

  const url = URL.createObjectURL(blob);
  setStationFrameEntry(stationId, {
    url,
    blob: null,
    width,
    height,
    isKeyframe: (flags & 1) !== 0
  });

  scheduleGridFrameUpdate(stationId, url);
}

export function handleScreenFrame(msg) {
  const { station_id: stationId, mime, format, width, height, data_base64: b64 } = msg;
  if (!stationId || !b64) return;
  const src = `data:${resolveImageMime(mime, format)};base64,${b64}`;
  setStationFrameEntry(stationId, { url: src, blob: null, width, height });

  if (!els.dialogFocus.open) {
    scheduleGridFrameUpdate(stationId, src);
  }

  if (state.focusStationId === stationId && els.dialogFocus.open) {
    void fetch(src)
      .then((res) => res.blob())
      .then((blob) => {
        enqueueFocusRender({ kind: 'blob', blob, width, height, isFocusFull: true, stationId });
      })
      .catch(() => {});
  }
}

export function appendConsoleLine(container, text, cssClass) {
  const line = document.createElement('div');
  line.className = `console-line ${cssClass}`;
  line.textContent = text;
  container.appendChild(line);

  // Limit bufora do 400 linii dla płynności przeglądarki
  while (container.childElementCount > 400) {
    container.firstElementChild.remove();
  }
  container.scrollTop = container.scrollHeight;

  if (container === els.dockConsoleLog && els.dockLogCount && cssClass !== 'is-meta') {
    state.dockLogCount += 1;
    els.dockLogCount.textContent = String(state.dockLogCount);
    els.dockLogCount.hidden = false;
  }
}

export function handleShellOutput(msg) {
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

export function pushStationTerminalLine(stationId, text, cssClass) {
  if (!state.terminalLogs.has(stationId)) {
    state.terminalLogs.set(stationId, []);
  }
  const logArr = state.terminalLogs.get(stationId);
  logArr.push({ text, cssClass });
  if (logArr.length > 300) {
    logArr.shift();
  }

  if (state.focusStationId === stationId && els.dialogFocus.open) {
    appendConsoleLine(els.focusTermOutput, text, cssClass);
  }
}

export function handleFileStatus(msg) {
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

export function handleCollectedReady(msg) {
  const stationName = getStationName(msg.station_id);
  const count = Number(
    msg.file_count !== undefined
      ? msg.file_count
      : (Array.isArray(msg.saved_files) ? msg.saved_files.length : 0)
  );
  const folder = msg.batch_folder || '';
  if (msg.error) {
    showToast(`${stationName}: błąd zbierania prac (${msg.error})`, 'error');
    appendConsoleLine(els.dockConsoleLog, `[${stationName}] Błąd zbierania prac: ${msg.error}`, 'is-stderr');
  } else {
    showToast(`${stationName}: zebrano ${count} plików (${folder})`, 'success');
    appendConsoleLine(els.dockConsoleLog, `[${stationName}] Zebrano ${count} plików do paczki "${folder}".`, 'is-ok');
  }
  refreshStateSilently();
}

export function handleUpdateStatus(msg) {
  state.otaStatuses.set(msg.station_id, {
    version: msg.version || '—',
    stage: msg.stage || '—',
    message: msg.message || ''
  });
  const stationName = getStationName(msg.station_id);
  const isErr = msg.stage === 'failed';
  const isCompleted = msg.stage === 'completed';
  const lineClass = isErr ? 'is-stderr' : (isCompleted ? 'is-ok' : 'is-meta');
  appendConsoleLine(
    els.dockConsoleLog,
    `[OTA ${stationName}] v${msg.version || '?'} • ${translateOtaStage(msg.stage)}: ${msg.message || ''}`,
    lineClass
  );
  if (isErr) {
    showToast(`OTA ${stationName}: ${msg.message}`, 'error');
  } else if (isCompleted) {
    showToast(`OTA ${stationName}: zaktualizowano do v${msg.version || '?'}`, 'success');
  }
  if (els.dialogOta.open) {
    renderOtaTable();
  }
}

export function translateOtaStage(stage) {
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


/* --- Focus Modal + Zdalne sterowanie + Mini-terminal --- */

export function openFocusModal(stationId, focusTerminal = false, openChat = false) {
  state.focusStationId = stationId;
  state.remoteControlEnabled = false;
  state.arrowModeEnabled = false;
  state.arrowDragStart = null;
  state.focusRenderQueue = [];
  state.focusHasFullFrame = false;
  state.lastSentMouseMove = null;
  cancelPendingMouseMove();
  els.focusControlToggle.checked = false;
  els.focusScreenStage.classList.remove('is-controlling');
  els.focusControlBanner.hidden = true;
  setArrowModeActive(false);
  clearFocusArrowOverlay();

  updateFocusFullscreenUi();
  updateFocusModalHeaderAndMetrics();
  clearFocusCanvas();

  const st = (state.snapshot.stations || []).find((s) => s.id === stationId);
  const shouldOpenChat = Boolean(openChat || (st && Number(st.unread_chat_count || 0) > 0));
  setFocusChatOpen(shouldOpenChat);
  void loadFocusChatHistory(stationId, shouldOpenChat);

  // Odtwórz historię logów terminala dla tego stanowiska
  els.focusTermOutput.innerHTML = '';
  const logs = state.terminalLogs.get(stationId) || [];
  if (logs.length === 0) {
    appendConsoleLine(
      els.focusTermOutput,
      'Wpisz polecenie poniżej i naciśnij Enter. Strzałki ↑ / ↓ przywołują historię.',
      'is-meta'
    );
  } else {
    for (const entry of logs) {
      appendConsoleLine(els.focusTermOutput, entry.text, entry.cssClass);
    }
  }

  sendWs({ type: 'watch_station', station_id: stationId });
  if (!els.dialogFocus.open) {
    els.dialogFocus.showModal();
  }

  const frame = state.frames.get(stationId);
  if (frame && frame.blob) {
    enqueueFocusRender({
      kind: 'blob',
      blob: frame.blob,
      width: frame.width,
      height: frame.height,
      isFocusFull: false,
      stationId
    });
  } else if (frame && (frame.url || frame.src)) {
    void fetch(frame.url || frame.src)
      .then((res) => res.blob())
      .then((blob) => {
        enqueueFocusRender({
          kind: 'blob',
          blob,
          width: frame.width,
          height: frame.height,
          isFocusFull: false,
          stationId
        });
      })
      .catch(() => {});
  }

  if (focusTerminal) {
    requestAnimationFrame(() => els.focusTermInput.focus());
  }
}

export function updateFocusModalHeaderAndMetrics() {
  if (!state.focusStationId) return;
  const st = (state.snapshot.stations || []).find((s) => s.id === state.focusStationId);
  if (!st) return;

  els.focusTitle.textContent = st.name || st.id;
  if (els.focusFsTitle) {
    els.focusFsTitle.textContent = st.name || st.id;
  }
  els.focusSubtitle.textContent = [
    st.hostname || '—',
    st.ip || '—',
    st.agent_version ? `agent v${st.agent_version}` : '',
    st.online ? 'ONLINE' : 'OFFLINE'
  ].filter(Boolean).join(' • ');

  els.focusMetricWindow.textContent = st.active_window || '—';
  els.focusMetricCpu.textContent = `${Math.round(Number(st.cpu_percent || 0))}%`;
  const ramPct = Math.round(Number(st.ram_percent || 0));
  const ramUsed = Number(st.ram_used_mb || 0);
  const ramTotal = Number(st.ram_total_mb || 0);
  els.focusMetricRam.textContent = ramTotal > 0 ? `${ramPct}% (${ramUsed}/${ramTotal} MB)` : `${ramPct}%`;
  els.focusMetricUser.textContent = `${st.os_user || '—'} (S${st.session_id || 0})`;
  els.focusMetricStream.textContent = `${st.helper_connected ? 'Helper OK' : 'Brak helpera'} • ${String(st.stream_mode || 'off').toUpperCase()}`;

  els.focusBtnLock.dataset.locked = st.locked ? 'true' : 'false';
  const focusLockLbl = els.focusBtnLock.querySelector('[data-btn-label]');
  if (focusLockLbl) {
    focusLockLbl.textContent = st.locked ? 'Odblokuj' : 'Zablokuj';
  }
}

export const CODE_TO_VK = {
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
  Quote: 222
};

export function keyboardEventToVk(e) {
  if (CODE_TO_VK[e.code] !== undefined) {
    return CODE_TO_VK[e.code];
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

export function sendRemoteInput(event) {
  if (!state.focusStationId) return;
  sendWs({
    type: 'inject_input',
    station_id: state.focusStationId,
    event
  });
}

export function cancelPendingMouseMove() {
  if (state.mouseMoveRafId) {
    cancelAnimationFrame(state.mouseMoveRafId);
    state.mouseMoveRafId = 0;
  }
  state.pendingMouseMove = null;
}

export function flushPendingMouseMove() {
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

export function releaseAllPressedKeys() {
  for (const vk of state.pressedVks) {
    sendRemoteInput({ kind: 'key_event', vk, down: false });
  }
  state.pressedVks.clear();
  state.activeTextKeys.clear();
}

export function isFocusFullscreen() {
  const fsEl = document.fullscreenElement || document.webkitFullscreenElement;
  return fsEl === els.focusScreenStage;
}

export function updateFocusFullscreenUi() {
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

export async function exitFocusFullscreen() {
  if (!isFocusFullscreen()) return;
  try {
    if (typeof document.exitFullscreen === 'function') {
      await document.exitFullscreen();
    } else if (typeof document.webkitExitFullscreen === 'function') {
      document.webkitExitFullscreen();
    }
  } catch {
    // Ignoruj błąd przeglądarki przy wyjściu z pełnego ekranu
  }
}

export async function toggleFocusFullscreen() {
  if (isFocusFullscreen()) {
    await exitFocusFullscreen();
    return;
  }
  const stage = els.focusScreenStage;
  if (!stage) return;
  try {
    if (typeof stage.requestFullscreen === 'function') {
      await stage.requestFullscreen();
    } else if (typeof stage.webkitRequestFullscreen === 'function') {
      stage.webkitRequestFullscreen();
    }
  } catch (err) {
    showToast(`Nie udało się włączyć pełnego ekranu: ${err?.message || 'brak obsługi przeglądarki'}`, 'error');
  }
}

export function setRemoteControlActive(enabled) {
  if (enabled && state.arrowModeEnabled) {
    setArrowModeActive(false);
  }
  state.remoteControlEnabled = enabled;
  els.focusControlToggle.checked = enabled;
  els.focusScreenStage.classList.toggle('is-controlling', enabled);
  els.focusControlBanner.hidden = !enabled;
  if (els.focusFsControlBtn) {
    els.focusFsControlBtn.classList.toggle('btn-success', enabled);
    els.focusFsControlBtn.classList.toggle('btn-secondary', !enabled);
    els.focusFsControlBtn.textContent = enabled ? 'Sterowanie: WŁ.' : 'Sterowanie';
    els.focusFsControlBtn.setAttribute('aria-pressed', enabled ? 'true' : 'false');
  }
  if (enabled) {
    els.focusScreenStage.focus();
  } else {
    cancelPendingMouseMove();
    state.lastSentMouseMove = null;
    releaseAllPressedKeys();
  }
}

export function setArrowModeActive(enabled) {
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
  if (els.focusScreenStage) {
    els.focusScreenStage.classList.toggle('is-arrow-mode', next);
  }
}

export function clearFocusArrowOverlay() {
  if (!els.focusArrowOverlay) return;
  els.focusArrowOverlay.innerHTML = '';
  els.focusArrowOverlay.hidden = true;
}

export function showFocusArrowPreview(arrow) {
  const overlay = els.focusArrowOverlay;
  const canvas = els.focusScreenCanvas;
  if (!overlay || !canvas || canvas.hidden) return;

  overlay.style.left = `${canvas.offsetLeft}px`;
  overlay.style.top = `${canvas.offsetTop}px`;
  overlay.style.width = `${canvas.offsetWidth}px`;
  overlay.style.height = `${canvas.offsetHeight}px`;
  overlay.hidden = false;

  const toX = Math.round((Number(arrow.to_x) || 0.5) * 1000);
  const toY = Math.round((Number(arrow.to_y) || 0.5) * 1000);
  let fromX = Math.round((Number(arrow.from_x) || 0.5) * 1000);
  let fromY = Math.round((Number(arrow.from_y) || 0.5) * 1000);
  if (Math.hypot(toX - fromX, toY - fromY) < 25) {
    fromX = Math.max(20, Math.min(980, toX + (toX > 150 ? -90 : 90)));
    fromY = Math.max(20, Math.min(980, toY + (toY > 150 ? -110 : 110)));
  }

  const color = String(arrow.color || '#f97316');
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
  overlay.appendChild(g);

  const ttlMs = Math.max(2000, Math.min(30000, (Number(arrow.duration_secs) || 10) * 1000));
  setTimeout(() => {
    g.remove();
    if (overlay.childElementCount === 0) {
      overlay.hidden = true;
    }
  }, ttlMs);
}

export function setFocusChatOpen(open) {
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
      requestAnimationFrame(() => els.inputFocusChat.focus());
    }
  }
}

export async function markFocusChatRead(stationId) {
  if (!stationId) return;
  const st = (state.snapshot.stations || []).find((s) => s.id === stationId);
  if (st && st.unread_chat_count > 0) {
    st.unread_chat_count = 0;
  }
  updateFocusChatBadge(stationId);
  try {
    await apiPost('/api/chat/read', { station_id: stationId });
  } catch {
    // ignoruj błąd odświeżenia odczytu
  }
}

export function updateFocusChatBadge(stationId) {
  if (!els.focusChatBadge) return;
  const st = (state.snapshot.stations || []).find((s) => s.id === stationId);
  const unread = st ? Number(st.unread_chat_count || 0) : 0;
  els.focusChatBadge.textContent = String(unread);
  els.focusChatBadge.hidden = unread <= 0;
}

export async function loadFocusChatHistory(stationId, markRead = false) {
  if (!stationId) return;
  updateFocusChatBadge(stationId);
  try {
    const res = await apiGet(`/api/chat/${encodeURIComponent(stationId)}`);
    if (Array.isArray(res?.messages)) {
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

export function renderFocusChatMessages() {
  const box = els.focusChatMessages;
  if (!box || !state.focusStationId) return;
  const list = state.chatThreads.get(state.focusStationId) || [];
  box.innerHTML = '';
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
    row.className = `focus-chat-bubble ${isSelf ? 'is-self' : (isMod ? 'is-mod' : 'is-student')}`;

    const meta = document.createElement('div');
    meta.className = 'focus-chat-meta';
    const ts = m.timestamp_ms ? new Date(m.timestamp_ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : '';
    meta.textContent = `${m.sender_name || m.sender_role} · ${ts}`;

    const body = document.createElement('div');
    body.className = 'focus-chat-text';
    body.textContent = m.text || '';

    row.append(meta, body);
    box.appendChild(row);
  }
  box.scrollTop = box.scrollHeight;
}

export function handleIncomingChatMessage(msg) {
  if (!msg || !msg.station_id) return;
  const list = state.chatThreads.get(msg.station_id) || [];
  if (!list.some((x) => x.id === msg.id)) {
    list.push(msg);
    if (list.length > 100) list.shift();
    state.chatThreads.set(msg.station_id, list);
  }
  if (els.dialogFocus && els.dialogFocus.open && state.focusStationId === msg.station_id) {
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

export function updateTermPrompt() {
  const ctx = els.focusTermContext.value === 'system' ? 'SYSTEM' : 'USER';
  const sh = els.focusTermShell.value === 'cmd' ? 'CMD' : 'PS';
  els.focusTermPrompt.textContent = `${sh} ${ctx}>`;
}

