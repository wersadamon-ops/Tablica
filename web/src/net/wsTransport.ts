import { els, state } from '../state/store';
import type { TeacherWsCommand } from '../types/protocol';
import { triggerUnauthorized } from './http';

export interface WsTransportHooks {
  onControlOpen: () => void;
  onControlJson: (raw: unknown) => void;
  onBinaryFrame: (buffer: ArrayBuffer) => void;
  onVoiceDisconnected: () => void;
}

let hooks: WsTransportHooks | null = null;
let authProbeInFlight = false;

export function registerWsTransportHooks(nextHooks: WsTransportHooks): void {
  hooks = nextHooks;
}

export function setWsStatus(status: 'connecting' | 'online' | 'offline', label: string): void {
  state.wsStatus = status;
  const pill = els.wsStatusPill;
  if (pill) {
    pill.classList.remove('is-online', 'is-offline', 'is-connecting');
    pill.classList.add(`is-${status}`);
    const ver = state.snapshot.server_version;
    pill.title = ver ? `${label} · v${ver}` : label;
  }
  if (els.wsStatusText) {
    els.wsStatusText.textContent = label;
  }
}

async function verifySessionOnWsDrop(): Promise<boolean> {
  if (!state.authenticated || authProbeInFlight) {
    return state.authenticated;
  }
  authProbeInFlight = true;
  try {
    const res = await fetch('/api/auth/me', { credentials: 'same-origin' });
    if (res.status === 401) {
      triggerUnauthorized('Sesja wygasła. Zaloguj się ponownie.');
      return false;
    }
    if (res.ok) {
      const body = (await res.json()) as { authenticated?: boolean };
      if (body && body.authenticated === false) {
        triggerUnauthorized('Sesja wygasła. Zaloguj się ponownie.');
        return false;
      }
    }
  } catch {
    // Błąd sieci (np. serwer w restarcie) — pozwól na reconnect z backoffem
  } finally {
    authProbeInFlight = false;
  }
  return state.authenticated;
}

export function sendWs(command: TeacherWsCommand): boolean {
  if (state.ws && state.ws.readyState === WebSocket.OPEN) {
    state.ws.send(JSON.stringify(command));
    return true;
  }
  return false;
}

export function sendWsBinary(buffer: ArrayBuffer): boolean {
  if (state.ws && state.ws.readyState === WebSocket.OPEN) {
    if (state.ws.bufferedAmount > 65536) {
      return false;
    }
    state.ws.send(buffer);
    return true;
  }
  return false;
}

export function closeVideoWebSocket(): void {
  if (state.videoWsReconnectTimer !== null) {
    window.clearTimeout(state.videoWsReconnectTimer);
    state.videoWsReconnectTimer = null;
  }
  if (state.videoWs) {
    const vws = state.videoWs;
    state.videoWs = null;
    try {
      vws.close();
    } catch {
      // ignoruj
    }
  }
}

export function closeWebSocket(): void {
  if (state.bgPauseTimer) {
    window.clearTimeout(state.bgPauseTimer);
    state.bgPauseTimer = 0;
  }
  hooks?.onVoiceDisconnected();

  if (state.wsReconnectTimer !== null) {
    window.clearTimeout(state.wsReconnectTimer);
    state.wsReconnectTimer = null;
  }
  if (state.ws) {
    const ws = state.ws;
    state.ws = null;
    try {
      ws.close();
    } catch {
      // ignoruj
    }
  }
  closeVideoWebSocket();
}

export function connectVideoWebSocket(): void {
  if (!state.authenticated) return;
  closeVideoWebSocket();

  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const previewQuery = state.livePreviewEnabled ? '' : '?preview=off';
  const vws = new WebSocket(`${proto}//${location.host}/ws/teacher/video${previewQuery}`);
  vws.binaryType = 'arraybuffer';
  state.videoWs = vws;

  vws.addEventListener('open', () => {
    state.videoWsReconnectDelayMs = 1000;
  });

  vws.addEventListener('message', (event: MessageEvent) => {
    if (state.videoWs !== vws) return;
    if (event.data instanceof ArrayBuffer) {
      hooks?.onBinaryFrame(event.data);
    }
  });

  vws.addEventListener('close', () => {
    if (state.videoWs !== vws) return;
    state.videoWs = null;
    if (!state.authenticated) return;

    void verifySessionOnWsDrop().then((stillAuthenticated) => {
      if (!stillAuthenticated || !state.authenticated || state.videoWs) return;
      const delay = state.videoWsReconnectDelayMs;
      state.videoWsReconnectDelayMs = Math.min(
        10000,
        Math.round(state.videoWsReconnectDelayMs * 1.6),
      );
      state.videoWsReconnectTimer = window.setTimeout(() => {
        state.videoWsReconnectTimer = null;
        connectVideoWebSocket();
      }, delay);
    });
  });

  vws.addEventListener('error', () => {
    // Obsługa rozłączenia nastąpi w zdarzeniu close
  });
}

export function connectControlWebSocket(): void {
  if (!state.authenticated) return;
  if (state.wsReconnectTimer !== null) {
    window.clearTimeout(state.wsReconnectTimer);
    state.wsReconnectTimer = null;
  }
  if (state.ws) {
    const prev = state.ws;
    state.ws = null;
    try {
      prev.close();
    } catch {
      // ignoruj
    }
  }

  setWsStatus('connecting', 'Łączenie...');

  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const previewParam = state.livePreviewEnabled ? '' : '&preview=off';
  const ws = new WebSocket(`${proto}//${location.host}/ws/teacher?video=separate${previewParam}`);
  ws.binaryType = 'arraybuffer';
  state.ws = ws;

  ws.addEventListener('open', () => {
    if (state.ws !== ws) return;
    state.wsReconnectDelayMs = 1000;
    state.lastSentVisibleKey = '';
    setWsStatus('online', 'Połączono');
    hooks?.onControlOpen();
  });

  ws.addEventListener('message', (event: MessageEvent) => {
    if (state.ws !== ws) return;
    if (event.data instanceof ArrayBuffer) {
      hooks?.onBinaryFrame(event.data);
      return;
    }
    if (typeof event.data === 'string') {
      try {
        const parsed = JSON.parse(event.data) as unknown;
        hooks?.onControlJson(parsed);
      } catch {
        // ignoruj niepoprawne ramki JSON
      }
    }
  });

  ws.addEventListener('close', () => {
    if (state.ws !== ws) return;
    state.ws = null;
    hooks?.onVoiceDisconnected();
    if (!state.authenticated) return;

    setWsStatus('offline', 'Rozłączono');
    void verifySessionOnWsDrop().then((stillAuthenticated) => {
      if (!stillAuthenticated || !state.authenticated || state.ws) return;
      const delay = state.wsReconnectDelayMs;
      state.wsReconnectDelayMs = Math.min(10000, Math.round(state.wsReconnectDelayMs * 1.6));
      state.wsReconnectTimer = window.setTimeout(() => {
        state.wsReconnectTimer = null;
        connectControlWebSocket();
      }, delay);
    });
  });

  ws.addEventListener('error', () => {
    // Obsługa rozłączenia nastąpi w zdarzeniu close
  });
}

export function connectWebSockets(): void {
  connectControlWebSocket();
  connectVideoWebSocket();
}
