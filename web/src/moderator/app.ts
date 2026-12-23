import {
  type ArrowResponse,
  type ChatHistoryResponse,
  type ChatReadResponse,
  type ChatSendResponse,
  type ClearArrowsResponse,
  type ModeratorAuthResponse,
  type ModeratorLowerHandResponse,
  type ModeratorMeResponse,
  type ModeratorStationSummary,
  type ModeratorWsCommand,
  type ModeratorWsEvent,
  type OkResponse,
  parseTeacherBinaryFrame,
  type ScreenArrow,
} from '../types/protocol';
import { createIcon } from '../ui/icons';
import { applyTdt1TileBatch } from '../video/tileDelta';
import { els, type ModNormalizedPoint, type ModRenderItem, modState } from './state';

type ToastKind = 'info' | 'success' | 'error';

function isRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === 'object' && val !== null;
}

function getErrMsg(err: unknown, fallback = 'Wystąpił błąd'): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === 'string' && err) return err;
  return fallback;
}

function showToast(msg: string, variant: ToastKind = 'info'): void {
  const region = els.toastRegion;
  if (!region) return;
  const el = document.createElement('div');
  el.className = 'mod-toast';
  if (variant === 'error') el.classList.add('is-error');
  if (variant === 'success') el.classList.add('is-success');
  el.textContent = msg;
  region.appendChild(el);
  window.setTimeout(() => el.remove(), 4200);
}

function showRevokedScreen(reason?: string): void {
  modState.revoked = true;
  if (modState.reconnectTimer !== null) {
    window.clearTimeout(modState.reconnectTimer);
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
  clearCanvas();
  if (els.revokedReason) {
    els.revokedReason.textContent =
      reason || 'Rola Moderatora została zakończona przez nauczyciela.';
  }
  if (els.appShell) els.appShell.hidden = true;
  if (els.revokedScreen) els.revokedScreen.hidden = false;
}

async function apiReq<TResponse>(url: string, options: RequestInit = {}): Promise<TResponse> {
  const baseHeaders: Record<string, string> = {
    'Content-Type': 'application/json',
  };
  if (options.headers && !(options.headers instanceof Headers) && !Array.isArray(options.headers)) {
    Object.assign(baseHeaders, options.headers);
  }
  const res = await fetch(url, {
    credentials: 'same-origin',
    ...options,
    headers: baseHeaders,
  });

  let parsed: unknown = null;
  try {
    parsed = (await res.json()) as unknown;
  } catch {
    parsed = null;
  }

  const errText = isRecord(parsed) && typeof parsed.error === 'string' ? parsed.error : null;

  if (res.status === 401) {
    showRevokedScreen(errText ?? 'Sesja Moderatora wygasła lub uprawnienia zostały odebrane.');
    throw new Error(errText ?? 'Brak autoryzacji');
  }
  if (!res.ok) {
    throw new Error(errText ?? `Błąd serwera (${res.status})`);
  }
  return parsed as TResponse;
}

function apiGet<TResponse>(url: string): Promise<TResponse> {
  return apiReq<TResponse>(url, { method: 'GET' });
}

function apiPost<TResponse, TBody = Record<string, unknown>>(
  url: string,
  body: TBody,
): Promise<TResponse> {
  return apiReq<TResponse>(url, { method: 'POST', body: JSON.stringify(body) });
}

function setWsUi(status: 'online' | 'offline' | 'connecting', text: string): void {
  if (els.wsPill) {
    els.wsPill.classList.remove('is-online', 'is-offline', 'is-connecting');
    els.wsPill.classList.add(`is-${status}`);
  }
  if (els.wsText) {
    els.wsText.textContent = text;
  }
}

function sendWs(payload: ModeratorWsCommand): void {
  if (modState.ws && modState.ws.readyState === WebSocket.OPEN) {
    modState.ws.send(JSON.stringify(payload));
  }
}

function clearCanvas(): void {
  modState.renderQueue = [];
  modState.hasFullFrame = false;
  const c = els.screenCanvas;
  if (c) {
    c.width = 0;
    c.height = 0;
    c.hidden = true;
  }
  if (els.screenEmpty) {
    els.screenEmpty.hidden = false;
    els.screenEmpty.textContent = modState.previewEnabled
      ? 'Oczekiwanie na podgląd ekranu ucznia...'
      : 'Podgląd ekranu wyłączony.';
  }
}

function enqueueFrame(item: ModRenderItem): void {
  if (!modState.previewEnabled || modState.targetStationId !== item.stationId) return;
  if (item.kind === 'blob') {
    modState.renderQueue = [];
  } else {
    const flags = item.payload[12] ?? 0;
    if (item.payload.length >= 13 && (flags & 1) !== 0) {
      modState.renderQueue = [];
    }
  }
  if (modState.renderQueue.length >= 10) {
    modState.renderQueue = modState.renderQueue.slice(-3);
  }
  modState.renderQueue.push(item);
  if (!modState.renderBusy) {
    void drainRenderQueue();
  }
}

async function drainRenderQueue(): Promise<void> {
  modState.renderBusy = true;
  try {
    while (modState.renderQueue.length > 0) {
      const item = modState.renderQueue.shift();
      if (!item || !modState.previewEnabled || modState.targetStationId !== item.stationId) {
        continue;
      }
      try {
        const canvas = els.screenCanvas;
        if (!canvas) continue;
        if (item.kind === 'blob') {
          const bmp = await createImageBitmap(item.blob);
          try {
            if (!modState.previewEnabled || modState.targetStationId !== item.stationId) {
              continue;
            }
            const ctx = canvas.getContext('2d', { alpha: false });
            if (ctx) {
              if (canvas.width !== bmp.width || canvas.height !== bmp.height) {
                canvas.width = bmp.width;
                canvas.height = bmp.height;
              }
              ctx.drawImage(bmp, 0, 0);
              modState.hasFullFrame = true;
              canvas.hidden = false;
              if (els.screenEmpty) els.screenEmpty.hidden = true;
            }
          } finally {
            bmp.close();
          }
        } else {
          const result = await applyTdt1TileBatch(item.payload, {
            canvas,
            hasFullFrame: modState.hasFullFrame,
            isActive: () => modState.previewEnabled && modState.targetStationId === item.stationId,
          });
          if (result.rendered) {
            if (result.isKeyframe) modState.hasFullFrame = true;
            canvas.hidden = false;
            if (els.screenEmpty) els.screenEmpty.hidden = true;
          }
        }
      } catch {
        // ignoruj uszkodzoną klatkę
      }
    }
  } finally {
    modState.renderBusy = false;
  }
}

function handleBinaryFrame(buf: ArrayBuffer): void {
  const parsed = parseTeacherBinaryFrame(buf);
  if (!parsed) return;
  if (parsed.stationId !== modState.targetStationId) return;

  if (parsed.format === 'tile_delta') {
    enqueueFrame({
      kind: 'tiles',
      payload: new Uint8Array(parsed.payload),
      stationId: parsed.stationId,
    });
  } else {
    const mime = parsed.format === 'web_p' ? 'image/webp' : 'image/jpeg';
    enqueueFrame({
      kind: 'blob',
      blob: new Blob([new Uint8Array(parsed.payload)], { type: mime }),
      stationId: parsed.stationId,
    });
  }
}

function formatModStationLabel(st: ModeratorStationSummary): string {
  const base = st.name || st.id;
  const student = st.student_name?.trim();
  return student ? `${student} (${base})` : base;
}

function renderSidebar(): void {
  const query = els.searchInput?.value.trim().toLowerCase() ?? '';
  const online = modState.stations.filter((s) => s.online);
  if (els.onlineCount) els.onlineCount.textContent = String(online.length);

  const raised = online
    .filter((s) => s.hand_raised)
    .sort((a, b) => (a.hand_queue_pos ?? 9999) - (b.hand_queue_pos ?? 9999));

  if (els.raisedCount) els.raisedCount.textContent = String(raised.length);
  if (els.raisedSection) els.raisedSection.hidden = raised.length === 0;
  if (els.raisedList) {
    els.raisedList.replaceChildren();
    for (const st of raised) {
      const row = document.createElement('div');
      row.className = 'mod-raised-item';
      const info = document.createElement('div');
      info.className = 'mod-raised-info';
      const name = document.createElement('strong');
      const pos = st.hand_queue_pos ? `#${st.hand_queue_pos} ` : '';
      name.textContent = `${pos}${formatModStationLabel(st)}`;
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
      btn.addEventListener('click', () => {
        void selectTargetStation(st.id);
      });
      row.append(info, btn);
      els.raisedList.appendChild(row);
    }
  }

  const filtered = online.filter((st) => {
    if (!query) return true;
    return (
      st.name.toLowerCase().includes(query) ||
      (st.student_name || '').toLowerCase().includes(query) ||
      st.os_user.toLowerCase().includes(query) ||
      st.active_window.toLowerCase().includes(query)
    );
  });

  if (els.studentsList) {
    els.studentsList.replaceChildren();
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
      cb.addEventListener('click', (e: MouseEvent) => e.stopPropagation());
      cb.addEventListener('change', () => {
        if (cb.checked) modState.selectedIds.add(st.id);
        else modState.selectedIds.delete(st.id);
        updateBroadcastScope();
      });

      const main = document.createElement('div');
      main.className = 'mod-student-main';
      const name = document.createElement('div');
      name.className = 'mod-student-name';
      if (st.hand_raised) {
        name.appendChild(createIcon('hand', 12));
        const posText = st.hand_queue_pos ? ` #${st.hand_queue_pos} ` : ' ';
        name.appendChild(document.createTextNode(posText));
      }
      name.appendChild(document.createTextNode(formatModStationLabel(st)));
      if (st.unread_chat_count > 0) {
        const badge = document.createElement('span');
        badge.className = 'mod-unread-dot';
        badge.replaceChildren(
          createIcon('messageSquare', 11),
          document.createTextNode(` ${st.unread_chat_count}`),
        );
        name.appendChild(badge);
      }
      const win = document.createElement('div');
      win.className = 'mod-student-win';
      win.textContent = st.active_window || 'Pulpit';

      main.append(name, win);
      row.append(cb, main);
      row.addEventListener('click', () => {
        void selectTargetStation(st.id);
      });
      els.studentsList.appendChild(row);
    }
  }

  updateBroadcastScope();
  updateTargetHeader();
}

function updateBroadcastScope(): void {
  if (!els.broadcastScope) return;
  const n = modState.selectedIds.size;
  els.broadcastScope.textContent = n > 0 ? `Zaznaczeni (${n})` : 'Cała klasa';
}

function updateTargetHeader(): void {
  if (!modState.targetStationId) {
    if (els.emptyStage) els.emptyStage.hidden = false;
    if (els.workspace) els.workspace.hidden = true;
    return;
  }
  const st = modState.stations.find((s) => s.id === modState.targetStationId);
  if (els.emptyStage) els.emptyStage.hidden = true;
  if (els.workspace) els.workspace.hidden = false;
  if (els.targetName) {
    els.targetName.textContent = st ? formatModStationLabel(st) : modState.targetStationId;
  }
  if (els.targetWindow) {
    if (st && st.online && st.hand_raised && st.hand_note) {
      const pos = st.hand_queue_pos ? `#${st.hand_queue_pos}` : '';
      els.targetWindow.replaceChildren(
        createIcon('hand', 12),
        document.createTextNode(` ${pos}: ${st.hand_note} · ${st.active_window || 'Pulpit'}`),
      );
    } else {
      els.targetWindow.textContent = st
        ? st.online
          ? st.active_window || 'Pulpit'
          : 'Stanowisko offline'
        : '—';
    }
  }
  if (els.btnLowerHand) {
    els.btnLowerHand.hidden = !(st && st.online && st.hand_raised);
  }
}

async function selectTargetStation(stationId: string): Promise<void> {
  modState.targetStationId = stationId;
  clearCanvas();
  if (els.arrowOverlay) {
    els.arrowOverlay.replaceChildren();
    els.arrowOverlay.setAttribute('hidden', '');
  }
  renderSidebar();
  sendWs({
    type: 'watch_station',
    station_id: modState.previewEnabled ? stationId : null,
  });
  await loadChatHistory(stationId);
}

async function loadChatHistory(stationId: string): Promise<void> {
  try {
    const res = await apiGet<ChatHistoryResponse>(
      `/api/moderator/chat/${encodeURIComponent(stationId)}`,
    );
    if (Array.isArray(res.messages)) {
      modState.chatThreads.set(stationId, res.messages);
    }
    await apiPost<ChatReadResponse>('/api/moderator/chat/read', { station_id: stationId });
    const st = modState.stations.find((s) => s.id === stationId);
    if (st) st.unread_chat_count = 0;
    renderSidebar();
  } catch {
    // ignoruj
  }
  renderChat();
}

function renderChat(): void {
  if (!modState.targetStationId || !els.chatMessages) return;
  const list = modState.chatThreads.get(modState.targetStationId) ?? [];
  els.chatMessages.replaceChildren();
  for (const m of list) {
    const row = document.createElement('div');
    const cls =
      m.sender_role === 'moderator'
        ? 'is-self'
        : m.sender_role === 'teacher'
          ? 'is-teacher'
          : 'is-student';
    row.className = `mod-chat-bubble ${cls}`;

    const meta = document.createElement('div');
    meta.className = 'mod-chat-meta';
    const ts = m.timestamp_ms
      ? new Date(m.timestamp_ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
      : '';
    meta.textContent = `${m.sender_name || m.sender_role} · ${ts}`;

    const body = document.createElement('div');
    body.className = 'mod-chat-text';
    body.textContent = m.text || '';

    row.append(meta, body);
    els.chatMessages.appendChild(row);
  }
  els.chatMessages.scrollTop = els.chatMessages.scrollHeight;
}

function showArrowPreview(arrow: ScreenArrow): void {
  const overlay = els.arrowOverlay;
  const canvas = els.screenCanvas;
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
  if (arrow.label && arrow.label.trim()) {
    const text = document.createElementNS(ns, 'text');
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
  window.setTimeout(() => {
    g.remove();
    if (overlay.childElementCount === 0) overlay.setAttribute('hidden', '');
  }, 10000);
}

function getNormalizedCanvasCoords(e: MouseEvent): ModNormalizedPoint | null {
  const canvas = els.screenCanvas;
  if (!canvas) return null;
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
  if (dw <= 0 || dh <= 0) return null;
  return {
    x_norm: Math.max(0, Math.min(1, (e.clientX - ox) / dw)),
    y_norm: Math.max(0, Math.min(1, (e.clientY - oy) / dh)),
  };
}

function handleModeratorEvent(raw: unknown): void {
  if (!isRecord(raw) || typeof raw.type !== 'string') return;
  const msg = raw as ModeratorWsEvent;

  switch (msg.type) {
    case 'moderator_revoked':
      showRevokedScreen('Rola Moderatora została zakończona przez nauczyciela.');
      return;

    case 'snapshot':
      modState.myStationId = msg.moderator_station_id || modState.myStationId;
      modState.myName = msg.moderator_name || modState.myName;
      if (els.identityLabel) {
        els.identityLabel.textContent = modState.myName || modState.myStationId;
      }
      modState.stations = Array.isArray(msg.stations) ? msg.stations : [];
      if (msg.chat_threads && typeof msg.chat_threads === 'object') {
        for (const [sid, msgs] of Object.entries(msg.chat_threads)) {
          if (Array.isArray(msgs)) modState.chatThreads.set(sid, msgs);
        }
      }
      renderSidebar();
      renderChat();
      return;

    case 'station_upsert': {
      const idx = modState.stations.findIndex((s) => s.id === msg.station.id);
      if (idx >= 0) modState.stations[idx] = msg.station;
      else modState.stations.push(msg.station);
      renderSidebar();
      return;
    }

    case 'station_offline': {
      const st = modState.stations.find((s) => s.id === msg.station_id);
      if (st) {
        st.online = false;
        renderSidebar();
      }
      return;
    }

    case 'chat_message': {
      const m = msg.message;
      const list = modState.chatThreads.get(m.station_id) ?? [];
      if (!list.some((x) => x.id === m.id)) {
        list.push(m);
        modState.chatThreads.set(m.station_id, list);
      }
      if (modState.targetStationId === m.station_id) {
        renderChat();
        if (m.sender_role === 'student') {
          void apiPost<ChatReadResponse>('/api/moderator/chat/read', {
            station_id: m.station_id,
          }).catch(() => {});
        }
      } else if (m.sender_role === 'student') {
        showToast(`Czat (${m.sender_name}): ${m.text}`);
      }
      return;
    }

    default:
      return;
  }
}

async function checkModSessionOnDrop(): Promise<boolean> {
  if (modState.revoked) return false;
  try {
    const res = await fetch('/api/moderator/me', { credentials: 'same-origin' });
    if (res.status === 401) {
      showRevokedScreen('Sesja Moderatora wygasła lub uprawnienia zostały odebrane.');
      return false;
    }
    if (res.ok) {
      const me = (await res.json()) as ModeratorMeResponse;
      if (!me.authenticated) {
        showRevokedScreen('Sesja Moderatora została zakończona.');
        return false;
      }
    }
  } catch {
    // pozwól na reconnect przy błędzie sieci
  }
  return !modState.revoked;
}

function connectModeratorWs(): void {
  if (modState.revoked) return;
  setWsUi('connecting', 'Łączenie...');
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const ws = new WebSocket(`${proto}//${location.host}/ws/moderator`);
  ws.binaryType = 'arraybuffer';
  modState.ws = ws;

  ws.addEventListener('open', () => {
    if (modState.ws !== ws) return;
    setWsUi('online', 'Połączono');
    if (modState.targetStationId && modState.previewEnabled) {
      sendWs({ type: 'watch_station', station_id: modState.targetStationId });
    }
  });

  ws.addEventListener('message', (event: MessageEvent) => {
    if (modState.ws !== ws) return;
    if (event.data instanceof ArrayBuffer) {
      handleBinaryFrame(event.data);
      return;
    }
    if (typeof event.data === 'string') {
      try {
        handleModeratorEvent(JSON.parse(event.data) as unknown);
      } catch {
        // ignoruj
      }
    }
  });

  ws.addEventListener('close', () => {
    if (modState.ws !== ws) return;
    modState.ws = null;
    if (modState.revoked) return;
    setWsUi('offline', 'Rozłączono');
    void checkModSessionOnDrop().then((ok) => {
      if (!ok || modState.revoked || modState.ws) return;
      modState.reconnectTimer = window.setTimeout(() => {
        modState.reconnectTimer = null;
        connectModeratorWs();
      }, 2500);
    });
  });
}

function bindEvents(): void {
  els.searchInput?.addEventListener('input', () => renderSidebar());

  els.btnLogout?.addEventListener('click', async () => {
    try {
      await apiPost<OkResponse>('/api/moderator/logout', {});
    } catch {
      // ignoruj
    }
    showRevokedScreen('Wylogowano z panelu Moderatora.');
  });

  els.btnPreviewToggle?.addEventListener('click', () => {
    modState.previewEnabled = !modState.previewEnabled;
    if (els.btnPreviewToggle) {
      els.btnPreviewToggle.setAttribute('aria-pressed', modState.previewEnabled ? 'true' : 'false');
      els.btnPreviewToggle.textContent = modState.previewEnabled ? 'Podgląd: WŁ.' : 'Podgląd: WYŁ.';
    }
    if (!modState.previewEnabled) {
      clearCanvas();
      sendWs({ type: 'watch_station', station_id: null });
    } else if (modState.targetStationId) {
      sendWs({ type: 'watch_station', station_id: modState.targetStationId });
    }
  });

  els.btnLowerHand?.addEventListener('click', async () => {
    if (!modState.targetStationId) return;
    try {
      await apiPost<ModeratorLowerHandResponse>('/api/moderator/hand', {
        station_id: modState.targetStationId,
      });
      showToast('Opuszczono podniesioną rękę.', 'success');
    } catch (err) {
      showToast(getErrMsg(err), 'error');
    }
  });

  els.btnArrowMode?.addEventListener('click', () => {
    modState.arrowModeEnabled = !modState.arrowModeEnabled;
    if (els.btnArrowMode) {
      els.btnArrowMode.setAttribute('aria-pressed', modState.arrowModeEnabled ? 'true' : 'false');
      els.btnArrowMode.textContent = modState.arrowModeEnabled
        ? '↗ Wskazywanie strzałką: WŁ.'
        : '↗ Wskazywanie strzałką: WYŁ.';
    }
    els.screenStage?.classList.toggle('is-arrow-mode', modState.arrowModeEnabled);
  });
  els.screenStage?.classList.add('is-arrow-mode');

  els.btnArrowClear?.addEventListener('click', async () => {
    if (!modState.targetStationId) return;
    if (els.arrowOverlay) {
      els.arrowOverlay.replaceChildren();
      els.arrowOverlay.setAttribute('hidden', '');
    }
    try {
      await apiPost<ClearArrowsResponse>('/api/moderator/pointer/clear', {
        station_id: modState.targetStationId,
      });
      showToast('Wyczyszczono strzałki na ekranie ucznia.');
    } catch (err) {
      showToast(getErrMsg(err), 'error');
    }
  });

  els.screenStage?.addEventListener('pointerdown', (e: PointerEvent) => {
    if (
      !modState.arrowModeEnabled ||
      !modState.targetStationId ||
      e.button !== 0 ||
      els.screenCanvas?.hidden
    ) {
      return;
    }
    const coords = getNormalizedCanvasCoords(e);
    if (!coords) return;
    e.preventDefault();
    modState.arrowDragStart = coords;
  });

  els.screenStage?.addEventListener('pointerup', async (e: PointerEvent) => {
    if (!modState.arrowModeEnabled || !modState.targetStationId || !modState.arrowDragStart) {
      return;
    }
    const endCoords = getNormalizedCanvasCoords(e);
    const startCoords = modState.arrowDragStart;
    modState.arrowDragStart = null;
    if (!endCoords) return;
    e.preventDefault();
    try {
      const res = await apiPost<ArrowResponse>('/api/moderator/pointer/arrow', {
        station_id: modState.targetStationId,
        from_x: startCoords.x_norm,
        from_y: startCoords.y_norm,
        to_x: endCoords.x_norm,
        to_y: endCoords.y_norm,
        label: els.arrowLabel?.value.trim() ?? '',
        color: els.arrowColor?.value ?? '#f97316',
        duration_secs: 10,
      });
      if (res.arrow) {
        showArrowPreview(res.arrow);
      }
    } catch (err) {
      showToast(getErrMsg(err), 'error');
    }
  });

  els.formChat?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    if (!modState.targetStationId || !els.inputChat) return;
    const text = els.inputChat.value.trim();
    if (!text) return;
    try {
      await apiPost<ChatSendResponse>('/api/moderator/chat/send', {
        station_ids: [modState.targetStationId],
        text,
      });
      els.inputChat.value = '';
      els.inputChat.focus();
    } catch (err) {
      showToast(getErrMsg(err), 'error');
    }
  });

  for (const btn of document.querySelectorAll<HTMLElement>('[data-quick-reply]')) {
    btn.addEventListener('click', async () => {
      if (!modState.targetStationId) return;
      const text = btn.getAttribute('data-quick-reply') ?? '';
      if (!text) return;
      try {
        await apiPost<ChatSendResponse>('/api/moderator/chat/send', {
          station_ids: [modState.targetStationId],
          text,
        });
      } catch (err) {
        showToast(getErrMsg(err), 'error');
      }
    });
  }

  els.formBroadcast?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    if (!els.inputBroadcast) return;
    const text = els.inputBroadcast.value.trim();
    if (!text) return;
    const selected = Array.from(modState.selectedIds);
    try {
      const res = await apiPost<ChatSendResponse>('/api/moderator/chat/send', {
        station_ids: selected,
        all: selected.length === 0,
        text,
        show_toast: Boolean(els.broadcastToast?.checked),
      });
      els.inputBroadcast.value = '';
      showToast(`Wysłano instrukcję do ${res.count || 0} uczniów.`, 'success');
    } catch (err) {
      showToast(getErrMsg(err), 'error');
    }
  });
}

export async function bootstrapModeratorApp(): Promise<void> {
  bindEvents();
  const params = new URLSearchParams(window.location.search);
  const urlToken = params.get('token');
  if (urlToken) {
    try {
      await apiPost<ModeratorAuthResponse>('/api/moderator/auth', { token: urlToken });
      window.history.replaceState({}, '', '/moderator');
    } catch {
      return;
    }
  }

  try {
    const me = await apiGet<ModeratorMeResponse>('/api/moderator/me');
    modState.myStationId = me.station_id || '';
    modState.myName = me.name || me.station_id || 'Moderator';
    if (els.identityLabel) {
      els.identityLabel.textContent = modState.myName;
    }
    connectModeratorWs();
  } catch {
    // apiGet obsłużyło już ekran 401
  }
}
