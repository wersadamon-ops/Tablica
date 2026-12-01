const els = {
  revokedScreen: document.getElementById('mod-revoked-screen'),
  revokedReason: document.getElementById('mod-revoked-reason'),
  appShell: document.getElementById('mod-app-shell'),
  identityLabel: document.getElementById('mod-identity-label'),
  wsPill: document.getElementById('mod-ws-pill'),
  wsText: document.getElementById('mod-ws-text'),
  btnLogout: document.getElementById('btn-mod-logout'),

  raisedSection: document.getElementById('mod-raised-section'),
  raisedCount: document.getElementById('mod-raised-count'),
  raisedList: document.getElementById('mod-raised-list'),

  onlineCount: document.getElementById('mod-online-count'),
  searchInput: document.getElementById('mod-search-input'),
  studentsList: document.getElementById('mod-students-list'),

  broadcastScope: document.getElementById('mod-broadcast-scope'),
  formBroadcast: document.getElementById('form-mod-broadcast'),
  inputBroadcast: document.getElementById('input-mod-broadcast'),
  broadcastToast: document.getElementById('mod-broadcast-toast'),

  emptyStage: document.getElementById('mod-empty-stage'),
  workspace: document.getElementById('mod-workspace'),
  targetName: document.getElementById('mod-target-name'),
  targetWindow: document.getElementById('mod-target-window'),
  btnLowerHand: document.getElementById('btn-mod-lower-hand'),
  btnPreviewToggle: document.getElementById('btn-mod-preview-toggle'),

  btnArrowMode: document.getElementById('btn-mod-arrow-mode'),
  arrowLabel: document.getElementById('mod-arrow-label'),
  arrowColor: document.getElementById('mod-arrow-color'),
  btnArrowClear: document.getElementById('btn-mod-arrow-clear'),

  screenStage: document.getElementById('mod-screen-stage'),
  screenCanvas: document.getElementById('mod-screen-canvas'),
  arrowOverlay: document.getElementById('mod-arrow-overlay'),
  screenEmpty: document.getElementById('mod-screen-empty'),

  chatMessages: document.getElementById('mod-chat-messages'),
  formChat: document.getElementById('form-mod-chat'),
  inputChat: document.getElementById('input-mod-chat'),
  toastRegion: document.getElementById('mod-toast-region')
};

const modState = {
  myStationId: '',
  myName: '',
  stations: [],
  selectedIds: new Set(),
  targetStationId: null,
  previewEnabled: true,
  arrowModeEnabled: true,
  arrowDragStart: null,
  chatThreads: new Map(),
  ws: null,
  revoked: false,
  reconnectTimer: null,
  renderQueue: [],
  renderBusy: false,
  hasFullFrame: false
};

function showToast(msg, variant = 'info') {
  const el = document.createElement('div');
  el.className = 'mod-toast';
  if (variant === 'error') el.classList.add('is-error');
  if (variant === 'success') el.classList.add('is-success');
  el.textContent = msg;
  els.toastRegion.appendChild(el);
  setTimeout(() => el.remove(), 4200);
}

function showRevokedScreen(reason) {
  modState.revoked = true;
  if (modState.reconnectTimer) {
    clearTimeout(modState.reconnectTimer);
    modState.reconnectTimer = null;
  }
  if (modState.ws) {
    try {
      modState.ws.close();
    } catch {
      // ignoruj
    }
    modState.ws = null;
  }
  els.revokedReason.textContent = reason || 'Rola Moderatora została zakończona przez nauczyciela.';
  els.appShell.hidden = true;
  els.revokedScreen.hidden = false;
}

async function apiReq(url, options = {}) {
  const res = await fetch(url, {
    credentials: 'same-origin',
    headers: {
      'Content-Type': 'application/json',
      ...(options.headers || {})
    },
    ...options
  });
  let data = null;
  try {
    data = await res.json();
  } catch {
    data = null;
  }
  if (res.status === 401) {
    showRevokedScreen(data?.error || 'Sesja Moderatora wygasła lub uprawnienia zostały odebrane.');
    throw new Error(data?.error || 'Brak autoryzacji');
  }
  if (!res.ok) {
    throw new Error(data?.error || `Błąd serwera (${res.status})`);
  }
  return data;
}

function apiGet(url) {
  return apiReq(url, { method: 'GET' });
}

function apiPost(url, body) {
  return apiReq(url, { method: 'POST', body: JSON.stringify(body) });
}

function setWsUi(status, text) {
  els.wsPill.classList.remove('is-online', 'is-offline', 'is-connecting');
  els.wsPill.classList.add(`is-${status}`);
  els.wsText.textContent = text;
}

function sendWs(payload) {
  if (modState.ws && modState.ws.readyState === WebSocket.OPEN) {
    modState.ws.send(JSON.stringify(payload));
  }
}

function clearCanvas() {
  modState.renderQueue = [];
  modState.hasFullFrame = false;
  const c = els.screenCanvas;
  c.width = 0;
  c.height = 0;
  c.hidden = true;
  els.screenEmpty.hidden = false;
  els.screenEmpty.textContent = modState.previewEnabled
    ? 'Oczekiwanie na podgląd ekranu ucznia...'
    : 'Podgląd ekranu wyłączony.';
}

async function inflateZlib(compressedBytes) {
  const ds = new DecompressionStream('deflate');
  const writer = ds.writable.getWriter();
  const writePromise = writer.write(compressedBytes).then(() => writer.close());
  const abPromise = new Response(ds.readable).arrayBuffer();
  const [, ab] = await Promise.all([writePromise, abPromise]);
  return new Uint8Array(ab);
}

function enqueueFrame(item) {
  if (!modState.previewEnabled || modState.targetStationId !== item.stationId) return;
  if (item.kind === 'blob') {
    modState.renderQueue = [];
  } else if (item.kind === 'tiles' && item.payload.length >= 13 && (item.payload[12] & 1) !== 0) {
    modState.renderQueue = [];
  }
  if (modState.renderQueue.length >= 10) {
    modState.renderQueue = modState.renderQueue.slice(-3);
  }
  modState.renderQueue.push(item);
  if (!modState.renderBusy) {
    void drainRenderQueue();
  }
}

async function drainRenderQueue() {
  modState.renderBusy = true;
  try {
    while (modState.renderQueue.length > 0) {
      const item = modState.renderQueue.shift();
      if (!item || !modState.previewEnabled || modState.targetStationId !== item.stationId) continue;
      try {
        if (item.kind === 'blob') {
          const bmp = await createImageBitmap(item.blob);
          const canvas = els.screenCanvas;
          const ctx = canvas.getContext('2d', { alpha: false });
          if (ctx) {
            if (canvas.width !== bmp.width || canvas.height !== bmp.height) {
              canvas.width = bmp.width;
              canvas.height = bmp.height;
            }
            ctx.drawImage(bmp, 0, 0);
            modState.hasFullFrame = true;
            canvas.hidden = false;
            els.screenEmpty.hidden = true;
          }
          bmp.close();
        } else if (item.kind === 'tiles') {
          await renderTileBatch(item.payload);
        }
      } catch {
        // ignoruj uszkodzoną klatkę
      }
    }
  } finally {
    modState.renderBusy = false;
  }
}

async function renderTileBatch(payload) {
  if (payload.length < 18) return;
  if (payload[0] !== 0x54 || payload[1] !== 0x44 || payload[2] !== 0x54 || payload[3] !== 0x31) return;
  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  const w = view.getUint16(4, true);
  const h = view.getUint16(6, true);
  const flags = payload[12];
  const isKeyframe = (flags & 1) !== 0;
  const count = view.getUint16(13, true);
  if (!isKeyframe && !modState.hasFullFrame) return;

  const canvas = els.screenCanvas;
  const ctx = canvas.getContext('2d', { alpha: false });
  if (!ctx) return;
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
  }

  let offset = 18;
  for (let i = 0; i < count; i += 1) {
    if (offset + 9 > payload.length) break;
    const x = view.getUint16(offset, true);
    const y = view.getUint16(offset + 2, true);
    const tw = view.getUint16(offset + 4, true);
    const th = view.getUint16(offset + 6, true);
    const enc = payload[offset + 8];
    offset += 9;

    if (enc === 0) {
      if (offset + 4 > payload.length) break;
      const b = payload[offset];
      const g = payload[offset + 1];
      const r = payload[offset + 2];
      offset += 4;
      ctx.fillStyle = `rgb(${r},${g},${b})`;
      ctx.fillRect(x, y, tw, th);
    } else if (enc === 1 || enc === 2) {
      if (offset + 4 > payload.length) break;
      const len = view.getUint32(offset, true);
      offset += 4;
      if (offset + len > payload.length) break;
      const chunk = payload.subarray(offset, offset + len);
      offset += len;
      if (enc === 1) {
        const raw = await inflateZlib(chunk);
        const rgba = new Uint8ClampedArray(tw * th * 4);
        for (let p = 0; p < tw * th * 4; p += 4) {
          rgba[p] = raw[p + 2];
          rgba[p + 1] = raw[p + 1];
          rgba[p + 2] = raw[p];
          rgba[p + 3] = 255;
        }
        ctx.putImageData(new ImageData(rgba, tw, th), x, y);
      } else {
        const blob = new Blob([chunk], { type: 'image/jpeg' });
        const bmp = await createImageBitmap(blob);
        ctx.drawImage(bmp, x, y, tw, th);
        bmp.close();
      }
    }
  }
  modState.hasFullFrame = true;
  canvas.hidden = false;
  els.screenEmpty.hidden = true;
}

const textDecoder = new TextDecoder();

function handleBinaryFrame(buf) {
  const bytes = new Uint8Array(buf);
  if (bytes.length <= 8 || bytes[0] !== 0x01) return;
  const fmt = bytes[1];
  const sidLen = bytes[7];
  if (8 + sidLen > bytes.length) return;
  const stationId = textDecoder.decode(bytes.subarray(8, 8 + sidLen));
  if (stationId !== modState.targetStationId) return;
  const payload = bytes.subarray(8 + sidLen);
  if (fmt === 2) {
    enqueueFrame({ kind: 'tiles', payload, stationId });
  } else {
    const mime = fmt === 1 ? 'image/webp' : 'image/jpeg';
    enqueueFrame({ kind: 'blob', blob: new Blob([payload], { type: mime }), stationId });
  }
}

function renderSidebar() {
  const query = els.searchInput.value.trim().toLowerCase();
  const online = modState.stations.filter((s) => s.online);
  els.onlineCount.textContent = String(online.length);

  const raised = online
    .filter((s) => s.hand_raised)
    .sort((a, b) => (a.hand_queue_pos || 9999) - (b.hand_queue_pos || 9999));
  els.raisedCount.textContent = String(raised.length);
  els.raisedSection.hidden = raised.length === 0;
  els.raisedList.innerHTML = '';
  for (const st of raised) {
    const row = document.createElement('div');
    row.className = 'mod-raised-item';
    const info = document.createElement('div');
    info.className = 'mod-raised-info';
    const name = document.createElement('strong');
    const pos = st.hand_queue_pos ? `#${st.hand_queue_pos} ` : '';
    name.textContent = `${pos}${st.name || st.id}`;
    info.appendChild(name);
    if (st.hand_note) {
      const noteEl = document.createElement('div');
      noteEl.className = 'mod-raised-note';
      noteEl.textContent = st.hand_note;
      noteEl.title = st.hand_note;
      info.appendChild(noteEl);
    }
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'btn btn-sm btn-primary';
    btn.textContent = 'Pomóż';
    btn.addEventListener('click', () => selectTargetStation(st.id));
    row.append(info, btn);
    els.raisedList.appendChild(row);
  }

  const filtered = online.filter((st) => {
    if (!query) return true;
    return (
      (st.name || '').toLowerCase().includes(query) ||
      (st.os_user || '').toLowerCase().includes(query) ||
      (st.active_window || '').toLowerCase().includes(query)
    );
  });

  els.studentsList.innerHTML = '';
  for (const st of filtered) {
    const row = document.createElement('div');
    row.className = 'mod-student-row';
    if (modState.targetStationId === st.id) {
      row.classList.add('is-active');
    }

    const cb = document.createElement('input');
    cb.type = 'checkbox';
    cb.checked = modState.selectedIds.has(st.id);
    cb.setAttribute('aria-label', `Zaznacz ${st.name || st.id}`);
    cb.addEventListener('click', (e) => e.stopPropagation());
    cb.addEventListener('change', () => {
      if (cb.checked) modState.selectedIds.add(st.id);
      else modState.selectedIds.delete(st.id);
      updateBroadcastScope();
    });

    const main = document.createElement('div');
    main.className = 'mod-student-main';
    const name = document.createElement('div');
    name.className = 'mod-student-name';
    const handPrefix = st.hand_raised
      ? `✋ ${st.hand_queue_pos ? `#${st.hand_queue_pos} ` : ''}`
      : '';
    name.textContent = `${handPrefix}${st.name || st.id}`;
    if (st.unread_chat_count > 0) {
      const badge = document.createElement('span');
      badge.className = 'mod-unread-dot';
      badge.textContent = `💬 ${st.unread_chat_count}`;
      name.appendChild(badge);
    }
    const win = document.createElement('div');
    win.className = 'mod-student-win';
    win.textContent = st.active_window || 'Pulpit';

    main.append(name, win);
    row.append(cb, main);
    row.addEventListener('click', () => selectTargetStation(st.id));
    els.studentsList.appendChild(row);
  }

  updateBroadcastScope();
  updateTargetHeader();
}

function updateBroadcastScope() {
  const n = modState.selectedIds.size;
  els.broadcastScope.textContent = n > 0 ? `Zaznaczeni (${n})` : 'Cała klasa';
}

function updateTargetHeader() {
  if (!modState.targetStationId) {
    els.emptyStage.hidden = false;
    els.workspace.hidden = true;
    return;
  }
  const st = modState.stations.find((s) => s.id === modState.targetStationId);
  els.emptyStage.hidden = true;
  els.workspace.hidden = false;
  els.targetName.textContent = st ? (st.name || st.id) : modState.targetStationId;
  if (st && st.online && st.hand_raised && st.hand_note) {
    const pos = st.hand_queue_pos ? `#${st.hand_queue_pos}` : '';
    els.targetWindow.textContent = `✋ ${pos}: ${st.hand_note} · ${st.active_window || 'Pulpit'}`;
  } else {
    els.targetWindow.textContent = st
      ? (st.online ? (st.active_window || 'Pulpit') : 'Stanowisko offline')
      : '—';
  }
  els.btnLowerHand.hidden = !(st && st.online && st.hand_raised);
}

async function selectTargetStation(stationId) {
  modState.targetStationId = stationId;
  clearCanvas();
  els.arrowOverlay.innerHTML = '';
  els.arrowOverlay.hidden = true;
  renderSidebar();
  sendWs({
    type: 'watch_station',
    station_id: modState.previewEnabled ? stationId : ''
  });
  await loadChatHistory(stationId);
}

async function loadChatHistory(stationId) {
  try {
    const res = await apiGet(`/api/moderator/chat/${encodeURIComponent(stationId)}`);
    if (Array.isArray(res?.messages)) {
      modState.chatThreads.set(stationId, res.messages);
    }
    await apiPost('/api/moderator/chat/read', { station_id: stationId });
    const st = modState.stations.find((s) => s.id === stationId);
    if (st) st.unread_chat_count = 0;
    renderSidebar();
  } catch {
    // ignoruj
  }
  renderChat();
}

function renderChat() {
  if (!modState.targetStationId) return;
  const list = modState.chatThreads.get(modState.targetStationId) || [];
  els.chatMessages.innerHTML = '';
  for (const m of list) {
    const row = document.createElement('div');
    const cls = m.sender_role === 'moderator'
      ? 'is-self'
      : (m.sender_role === 'teacher' ? 'is-teacher' : 'is-student');
    row.className = `mod-chat-bubble ${cls}`;

    const meta = document.createElement('div');
    meta.className = 'mod-chat-meta';
    const ts = m.timestamp_ms ? new Date(m.timestamp_ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : '';
    meta.textContent = `${m.sender_name || m.sender_role} · ${ts}`;

    const body = document.createElement('div');
    body.className = 'mod-chat-text';
    body.textContent = m.text || '';

    row.append(meta, body);
    els.chatMessages.appendChild(row);
  }
  els.chatMessages.scrollTop = els.chatMessages.scrollHeight;
}

function showArrowPreview(arrow) {
  const overlay = els.arrowOverlay;
  const canvas = els.screenCanvas;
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
  const ns = 'http://www.w3.org/2000/svg';
  const g = document.createElementNS(ns, 'g');
  const ring = document.createElementNS(ns, 'circle');
  ring.setAttribute('cx', String(toX));
  ring.setAttribute('cy', String(toY));
  ring.setAttribute('r', '18');
  ring.setAttribute('fill', 'none');
  ring.setAttribute('stroke', color);
  ring.setAttribute('stroke-width', '4');

  const line = document.createElementNS(ns, 'line');
  line.setAttribute('x1', String(fromX));
  line.setAttribute('y1', String(fromY));
  line.setAttribute('x2', String(toX));
  line.setAttribute('y2', String(toY));
  line.setAttribute('stroke', color);
  line.setAttribute('stroke-width', '6');
  line.setAttribute('stroke-linecap', 'round');

  const dot = document.createElementNS(ns, 'circle');
  dot.setAttribute('cx', String(toX));
  dot.setAttribute('cy', String(toY));
  dot.setAttribute('r', '7');
  dot.setAttribute('fill', color);

  g.append(ring, line, dot);
  overlay.appendChild(g);
  setTimeout(() => {
    g.remove();
    if (overlay.childElementCount === 0) overlay.hidden = true;
  }, 10000);
}

function getNormalizedCanvasCoords(e) {
  const canvas = els.screenCanvas;
  const rect = canvas.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return null;
  let ox = rect.left;
  let oy = rect.top;
  let dw = rect.width;
  let dh = rect.height;
  if (canvas.width > 0 && canvas.height > 0) {
    const cr = canvas.width / canvas.height;
    const rr = rect.width / rect.height;
    if (rr > cr) {
      dh = rect.height;
      dw = rect.height * cr;
      ox = rect.left + (rect.width - dw) / 2;
    } else {
      dw = rect.width;
      dh = rect.width / cr;
      oy = rect.top + (rect.height - dh) / 2;
    }
  }
  return {
    x_norm: Math.max(0, Math.min(1, (e.clientX - ox) / dw)),
    y_norm: Math.max(0, Math.min(1, (e.clientY - oy) / dh))
  };
}

function connectModeratorWs() {
  if (modState.revoked) return;
  setWsUi('connecting', 'Łączenie...');
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const ws = new WebSocket(`${proto}//${location.host}/ws/moderator`);
  ws.binaryType = 'arraybuffer';
  modState.ws = ws;

  ws.addEventListener('open', () => {
    setWsUi('online', 'Połączono');
    if (modState.targetStationId && modState.previewEnabled) {
      sendWs({ type: 'watch_station', station_id: modState.targetStationId });
    }
  });

  ws.addEventListener('message', (event) => {
    if (event.data instanceof ArrayBuffer) {
      handleBinaryFrame(event.data);
      return;
    }
    try {
      const msg = JSON.parse(event.data);
      if (msg.type === 'moderator_revoked') {
        showRevokedScreen('Rola Moderatora została zakończona przez nauczyciela.');
        return;
      }
      if (msg.type === 'snapshot') {
        modState.myStationId = msg.moderator_station_id || modState.myStationId;
        modState.myName = msg.moderator_name || modState.myName;
        els.identityLabel.textContent = modState.myName || modState.myStationId;
        modState.stations = Array.isArray(msg.stations) ? msg.stations : [];
        if (msg.chat_threads && typeof msg.chat_threads === 'object') {
          for (const [sid, msgs] of Object.entries(msg.chat_threads)) {
            if (Array.isArray(msgs)) modState.chatThreads.set(sid, msgs);
          }
        }
        renderSidebar();
        renderChat();
      } else if (msg.type === 'station_upsert' && msg.station) {
        const idx = modState.stations.findIndex((s) => s.id === msg.station.id);
        if (idx >= 0) modState.stations[idx] = msg.station;
        else modState.stations.push(msg.station);
        renderSidebar();
      } else if (msg.type === 'station_offline' && msg.station_id) {
        const st = modState.stations.find((s) => s.id === msg.station_id);
        if (st) {
          st.online = false;
          renderSidebar();
        }
      } else if (msg.type === 'chat_message' && msg.message) {
        const m = msg.message;
        const list = modState.chatThreads.get(m.station_id) || [];
        if (!list.some((x) => x.id === m.id)) {
          list.push(m);
          modState.chatThreads.set(m.station_id, list);
        }
        if (modState.targetStationId === m.station_id) {
          renderChat();
          if (m.sender_role === 'student') {
            void apiPost('/api/moderator/chat/read', { station_id: m.station_id }).catch(() => {});
          }
        } else if (m.sender_role === 'student') {
          showToast(`Czat (${m.sender_name}): ${m.text}`);
        }
      }
    } catch {
      // ignoruj
    }
  });

  ws.addEventListener('close', () => {
    if (modState.ws !== ws) return;
    modState.ws = null;
    if (modState.revoked) return;
    setWsUi('offline', 'Rozłączono');
    modState.reconnectTimer = setTimeout(() => connectModeratorWs(), 2500);
  });
}

function bindEvents() {
  els.searchInput.addEventListener('input', () => renderSidebar());

  els.btnLogout.addEventListener('click', async () => {
    try {
      await apiPost('/api/moderator/logout', {});
    } catch {
      // ignoruj
    }
    showRevokedScreen('Wylogowano z panelu Moderatora.');
  });

  els.btnPreviewToggle.addEventListener('click', () => {
    modState.previewEnabled = !modState.previewEnabled;
    els.btnPreviewToggle.setAttribute('aria-pressed', modState.previewEnabled ? 'true' : 'false');
    els.btnPreviewToggle.textContent = modState.previewEnabled ? 'Podgląd: WŁ.' : 'Podgląd: WYŁ.';
    if (!modState.previewEnabled) {
      clearCanvas();
      sendWs({ type: 'watch_station', station_id: '' });
    } else if (modState.targetStationId) {
      sendWs({ type: 'watch_station', station_id: modState.targetStationId });
    }
  });

  els.btnLowerHand.addEventListener('click', async () => {
    if (!modState.targetStationId) return;
    try {
      await apiPost('/api/moderator/hand', { station_id: modState.targetStationId });
      showToast('Opuszczono podniesioną rękę.', 'success');
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  els.btnArrowMode.addEventListener('click', () => {
    modState.arrowModeEnabled = !modState.arrowModeEnabled;
    els.btnArrowMode.setAttribute('aria-pressed', modState.arrowModeEnabled ? 'true' : 'false');
    els.btnArrowMode.textContent = modState.arrowModeEnabled
      ? '↗ Wskazywanie strzałką: WŁ.'
      : '↗ Wskazywanie strzałką: WYŁ.';
    els.screenStage.classList.toggle('is-arrow-mode', modState.arrowModeEnabled);
  });
  els.screenStage.classList.add('is-arrow-mode');

  els.btnArrowClear.addEventListener('click', async () => {
    if (!modState.targetStationId) return;
    els.arrowOverlay.innerHTML = '';
    els.arrowOverlay.hidden = true;
    try {
      await apiPost('/api/moderator/pointer/clear', { station_id: modState.targetStationId });
      showToast('Wyczyszczono strzałki na ekranie ucznia.');
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  els.screenStage.addEventListener('pointerdown', (e) => {
    if (!modState.arrowModeEnabled || !modState.targetStationId || e.button !== 0 || els.screenCanvas.hidden) return;
    const coords = getNormalizedCanvasCoords(e);
    if (!coords) return;
    e.preventDefault();
    modState.arrowDragStart = coords;
  });

  els.screenStage.addEventListener('pointerup', async (e) => {
    if (!modState.arrowModeEnabled || !modState.targetStationId || !modState.arrowDragStart) return;
    const endCoords = getNormalizedCanvasCoords(e);
    const startCoords = modState.arrowDragStart;
    modState.arrowDragStart = null;
    if (!endCoords) return;
    e.preventDefault();
    try {
      const res = await apiPost('/api/moderator/pointer/arrow', {
        station_id: modState.targetStationId,
        from_x: startCoords.x_norm,
        from_y: startCoords.y_norm,
        to_x: endCoords.x_norm,
        to_y: endCoords.y_norm,
        label: els.arrowLabel.value.trim(),
        color: els.arrowColor.value,
        duration_secs: 10
      });
      if (res?.arrow) {
        showArrowPreview(res.arrow);
      }
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  els.formChat.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (!modState.targetStationId) return;
    const text = els.inputChat.value.trim();
    if (!text) return;
    try {
      await apiPost('/api/moderator/chat/send', {
        station_ids: [modState.targetStationId],
        text
      });
      els.inputChat.value = '';
      els.inputChat.focus();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  for (const btn of document.querySelectorAll('[data-quick-reply]')) {
    btn.addEventListener('click', async () => {
      if (!modState.targetStationId) return;
      const text = btn.getAttribute('data-quick-reply') || '';
      if (!text) return;
      try {
        await apiPost('/api/moderator/chat/send', {
          station_ids: [modState.targetStationId],
          text
        });
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  }

  els.formBroadcast.addEventListener('submit', async (e) => {
    e.preventDefault();
    const text = els.inputBroadcast.value.trim();
    if (!text) return;
    const selected = Array.from(modState.selectedIds);
    try {
      const res = await apiPost('/api/moderator/chat/send', {
        station_ids: selected,
        all: selected.length === 0,
        text,
        show_toast: els.broadcastToast.checked
      });
      els.inputBroadcast.value = '';
      showToast(`Wysłano instrukcję do ${res?.count || 0} uczniów.`, 'success');
    } catch (err) {
      showToast(err.message, 'error');
    }
  });
}

async function bootstrap() {
  bindEvents();
  const params = new URLSearchParams(window.location.search);
  const urlToken = params.get('token');
  if (urlToken) {
    try {
      await apiPost('/api/moderator/auth', { token: urlToken });
      window.history.replaceState({}, '', '/moderator');
    } catch {
      return;
    }
  }

  try {
    const me = await apiGet('/api/moderator/me');
    modState.myStationId = me.station_id || '';
    modState.myName = me.name || me.station_id || 'Moderator';
    els.identityLabel.textContent = modState.myName;
    connectModeratorWs();
  } catch {
    // apiGet obsłużyło już ekran 401
  }
}

void bootstrap();
