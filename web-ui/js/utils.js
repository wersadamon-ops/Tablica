import { revokeAllFrames } from './focus.js';
import { els, state } from './state.js';
import { releaseLocalVoicePipeline } from './voice_steps.js';
import { closeWebSocket } from './ws.js';

/* --- Narzędzia pomocnicze --- */

export function showToast(message, variant = 'info') {
  const el = document.createElement('div');
  el.className = 'toast';
  if (variant === 'error') el.classList.add('is-error');
  if (variant === 'success') el.classList.add('is-success');
  el.textContent = message;
  els.toastRegion.appendChild(el);
  setTimeout(() => {
    el.remove();
  }, 4500);
}

export function pluralizeStations(n) {
  if (n === 1) return '1 stanowisko';
  const mod10 = n % 10;
  const mod100 = n % 100;
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) {
    return `${n} stanowiska`;
  }
  return `${n} stanowisk`;
}

export function getTargetStationIds() {
  if (state.selectedIds.size > 0) {
    return Array.from(state.selectedIds);
  }
  return ['all'];
}

export function getTargetOnlineStations() {
  const stations = state.snapshot.stations || [];
  if (state.selectedIds.size > 0) {
    return stations.filter((s) => s.online && state.selectedIds.has(s.id));
  }
  return stations.filter((s) => s.online);
}


export function getScopeDescription() {
  if (state.selectedIds.size > 0) {
    return `Zaznaczone (${state.selectedIds.size})`;
  }
  const onlineCount = (state.snapshot.stations || []).filter((s) => s.online).length;
  const totalCount = (state.snapshot.stations || []).length;
  return totalCount > 0 ? `Cała klasa (${onlineCount}/${totalCount} online)` : 'Cała klasa';
}

export function getStationName(stationId) {
  const st = (state.snapshot.stations || []).find((s) => s.id === stationId);
  return st ? st.name : stationId;
}

export function escapePsSingle(str) {
  return String(str).replace(/'/g, "''");
}

export const SVG_NS = 'http://www.w3.org/2000/svg';

export const SVG_SHAPES = {
  monitor: [
    ['rect', { x: 2, y: 3, width: 20, height: 14, rx: 2 }],
    ['line', { x1: 8, y1: 21, x2: 16, y2: 21 }],
    ['line', { x1: 12, y1: 17, x2: 12, y2: 21 }]
  ],
  maximize: [
    ['polyline', { points: '15 3 21 3 21 9' }],
    ['polyline', { points: '9 21 3 21 3 15' }],
    ['line', { x1: 21, y1: 3, x2: 14, y2: 10 }],
    ['line', { x1: 3, y1: 21, x2: 10, y2: 14 }]
  ],
  terminal: [
    ['polyline', { points: '4 17 10 11 4 5' }],
    ['line', { x1: 12, y1: 19, x2: 20, y2: 19 }]
  ],
  lock: [
    ['rect', { x: 4, y: 11, width: 16, height: 10, rx: 2 }],
    ['path', { d: 'M8 11V7a4 4 0 0 1 8 0v4' }]
  ],
  unlock: [
    ['rect', { x: 4, y: 11, width: 16, height: 10, rx: 2 }],
    ['path', { d: 'M8 11V7a4 4 0 0 1 7.6-1.7' }]
  ],
  play: [
    ['polygon', { points: '6 4 20 12 6 20 6 4' }]
  ],
  youtube: [
    ['rect', { x: 2.5, y: 5, width: 19, height: 14, rx: 3.5 }],
    ['polygon', { points: '10 9 15.5 12 10 15 10 9' }]
  ],
  trash: [
    ['polyline', { points: '3 6 5 6 21 6' }],
    ['path', { d: 'M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6' }],
    ['path', { d: 'M10 11v6' }],
    ['path', { d: 'M14 11v6' }],
    ['path', { d: 'M9 6V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2' }]
  ],
  zap: [
    ['polygon', { points: '13 2 4 14 11 14 10 22 20 10 13 10 13 2' }]
  ],
  shield: [
    ['path', { d: 'M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z' }]
  ],
  globe: [
    ['circle', { cx: 12, cy: 12, r: 9 }],
    ['line', { x1: 3, y1: 12, x2: 21, y2: 12 }],
    ['path', { d: 'M12 3a14 14 0 0 1 0 18 14 14 0 0 1 0-18z' }]
  ],
  volumeX: [
    ['polygon', { points: '11 5 6 9 2 9 2 15 6 15 11 19 11 5' }],
    ['line', { x1: 22, y1: 9, x2: 16, y2: 15 }],
    ['line', { x1: 16, y1: 9, x2: 22, y2: 15 }]
  ],
  package: [
    ['path', { d: 'M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z' }],
    ['polyline', { points: '3.27 6.96 12 12.01 20.73 6.96' }],
    ['line', { x1: 12, y1: 22.08, x2: 12, y2: 12 }]
  ],
  folder: [
    ['path', { d: 'M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z' }]
  ],
  fileText: [
    ['path', { d: 'M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z' }],
    ['polyline', { points: '14 2 14 8 20 8' }],
    ['line', { x1: 8, y1: 13, x2: 16, y2: 13 }],
    ['line', { x1: 8, y1: 17, x2: 13, y2: 17 }]
  ],
  code: [
    ['polyline', { points: '16 18 22 12 16 6' }],
    ['polyline', { points: '8 6 2 12 8 18' }]
  ],
  grid: [
    ['rect', { x: 3, y: 3, width: 7, height: 7, rx: 1 }],
    ['rect', { x: 14, y: 3, width: 7, height: 7, rx: 1 }],
    ['rect', { x: 3, y: 14, width: 7, height: 7, rx: 1 }],
    ['rect', { x: 14, y: 14, width: 7, height: 7, rx: 1 }]
  ],
  alertTriangle: [
    ['path', { d: 'M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z' }],
    ['line', { x1: 12, y1: 9, x2: 12, y2: 13 }],
    ['line', { x1: 12, y1: 17, x2: 12.01, y2: 17 }]
  ],
  headphones: [
    ['path', { d: 'M3 18v-6a9 9 0 0 1 18 0v6' }],
    ['path', { d: 'M21 19a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3z' }],
    ['path', { d: 'M3 19a2 2 0 0 0 2 2h1a2 2 0 0 0 2-2v-3a2 2 0 0 0-2-2H3z' }]
  ],
  send: [
    ['path', { d: 'M22 2 11 13' }],
    ['path', { d: 'm22 2-7 20-4-9-9-4Z' }]
  ],
  moreHorizontal: [
    ['circle', { cx: 12, cy: 12, r: 1.4, fill: 'currentColor' }],
    ['circle', { cx: 19, cy: 12, r: 1.4, fill: 'currentColor' }],
    ['circle', { cx: 5, cy: 12, r: 1.4, fill: 'currentColor' }]
  ],
  power: [
    ['path', { d: 'M18.36 6.64a9 9 0 1 1-12.73 0' }],
    ['line', { x1: 12, y1: 2, x2: 12, y2: 12 }]
  ]
};

export function createSvgIcon(name, size = 16, className = '') {
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('width', String(size));
  svg.setAttribute('height', String(size));
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '1.8');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  svg.setAttribute('aria-hidden', 'true');
  if (className) svg.setAttribute('class', className);

  const shapes = SVG_SHAPES[name] || SVG_SHAPES.zap;
  for (const [tag, attrs] of shapes) {
    const el = document.createElementNS(SVG_NS, tag);
    for (const [k, v] of Object.entries(attrs)) {
      el.setAttribute(k, String(v));
    }
    svg.appendChild(el);
  }
  return svg;
}

export function resolveMacroIconName(macro) {
  const id = String(macro?.id || '').toLowerCase();
  const cat = String(macro?.category || '').toLowerCase();
  if (id.includes('ram') || cat.includes('diagnostyka')) return 'monitor';
  if (id.includes('browser') || id.includes('host') || cat.includes('sieć') || cat.includes('siec')) return 'globe';
  if (id.includes('block') || id.includes('game')) return 'shield';
  if (id.includes('mute')) return 'volumeX';
  if (id.includes('clean')) return 'trash';
  if (id.includes('python') || id.includes('winget') || cat.includes('oprogramowanie')) return 'package';
  return 'zap';
}

export function resolveQuickAppIconName(app) {
  const id = String(app?.id || '').toLowerCase();
  if (app?.kind === 'url') {
    if (id.includes('code') || id.includes('pixblocks') || id.includes('scratch')) return 'code';
    return 'globe';
  }
  if (id.includes('notepad') || id.includes('word')) return 'fileText';
  if (id.includes('calc') || id.includes('excel')) return 'grid';
  return 'monitor';
}

export function sanitizeMacroId(name) {
  const base = String(name || '')
    .toLowerCase()
    .normalize('NFD')
    .replace(/[\u0300-\u036f]/g, '')
    .replace(/ł/g, 'l')
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
    .slice(0, 32);
  const rand = Math.random().toString(36).slice(2, 6);
  return `${base || 'macro'}_${rand}`;
}

export function encodeUtf8Base64(text) {
  const bytes = new TextEncoder().encode(text);
  let binary = '';
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(binary);
}

export function readFileAsBase64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const res = String(reader.result || '');
      const idx = res.indexOf(',');
      resolve(idx >= 0 ? res.slice(idx + 1) : '');
    };
    reader.onerror = () => reject(reader.error || new Error('Błąd odczytu pliku'));
    reader.readAsDataURL(file);
  });
}

export async function copyToClipboard(text, successMsg) {
  try {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      await navigator.clipboard.writeText(text);
    } else {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.setAttribute('readonly', '');
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
    }
    showToast(successMsg || 'Skopiowano do schowka.', 'success');
  } catch {
    showToast('Nie udało się skopiować automatycznie — zaznacz tekst ręcznie.', 'error');
  }
}

/* --- Warstwa HTTP API i obsługa sesji --- */

export function closeAllOpenDialogs() {
  for (const dlg of document.querySelectorAll('dialog[open]')) {
    dlg.close();
  }
}

export function switchToAuthScreen(errorMessage = '') {
  state.authenticated = false;
  state.user = null;
  releaseLocalVoicePipeline();
  closeAllOpenDialogs();
  closeWebSocket();
  revokeAllFrames();
  els.bootScreen.hidden = true;
  els.appShell.hidden = true;
  els.authView.hidden = false;
  if (errorMessage) {
    els.loginError.textContent = errorMessage;
    els.loginError.hidden = false;
    els.loginPassword.setAttribute('aria-invalid', 'true');
  } else {
    els.loginError.hidden = true;
    els.loginPassword.removeAttribute('aria-invalid');
  }
  requestAnimationFrame(() => {
    els.loginPassword.focus();
  });
}

export function switchToAppShell() {
  state.authenticated = true;
  els.bootScreen.hidden = true;
  els.authView.hidden = true;
  els.appShell.hidden = false;
}

export async function apiFetch(url, options = {}) {
  const init = {
    credentials: 'same-origin',
    ...options,
    headers: {
      ...(options.body ? { 'Content-Type': 'application/json' } : {}),
      ...(options.headers || {})
    }
  };
  const res = await fetch(url, init);
  if (res.status === 401) {
    if (state.authenticated) {
      switchToAuthScreen('Sesja wygasła. Zaloguj się ponownie.');
    }
    throw new Error('Brak autoryzacji (401)');
  }
  const text = await res.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = { raw: text };
    }
  }
  if (!res.ok) {
    const errMsg = (data && (data.error || data.message)) || `Błąd serwera HTTP ${res.status}`;
    throw new Error(errMsg);
  }
  return data;
}

export function apiGet(url) {
  return apiFetch(url, { method: 'GET' });
}

export function apiPost(url, body = {}) {
  return apiFetch(url, {
    method: 'POST',
    body: JSON.stringify(body)
  });
}

export function apiDelete(url) {
  return apiFetch(url, { method: 'DELETE' });
}

