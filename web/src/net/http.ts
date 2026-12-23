import { els, state } from '../state/store';
import type { MacroPreset, QuickApp, StationSummary } from '../types/protocol';
import { type AppIconName, createIcon } from '../ui/icons';

export type ToastVariant = 'info' | 'success' | 'error';

type AuthCleanupHook = (errorMessage: string) => void;
let unauthorizedHook: AuthCleanupHook | null = null;

/**
 * Rejestruje callback wywoływany przy odpowiedzi HTTP 401 lub wygaśnięciu sesji.
 */
export function registerUnauthorizedHook(hook: AuthCleanupHook): void {
  unauthorizedHook = hook;
}

export function triggerUnauthorized(errorMessage = 'Sesja wygasła. Zaloguj się ponownie.'): void {
  if (unauthorizedHook) {
    unauthorizedHook(errorMessage);
  }
}

export function showToast(message: string, variant: ToastVariant = 'info'): void {
  const region = els.toastRegion;
  if (!region) return;
  const el = document.createElement('div');
  el.className = 'toast';
  if (variant === 'error') el.classList.add('is-error');
  if (variant === 'success') el.classList.add('is-success');
  el.textContent = message;
  region.appendChild(el);
  window.setTimeout(() => {
    el.remove();
  }, 4500);
}

export function pluralizeStations(n: number): string {
  if (n === 1) return '1 stanowisko';
  const mod10 = n % 10;
  const mod100 = n % 100;
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) {
    return `${n} stanowiska`;
  }
  return `${n} stanowisk`;
}

export function getTargetStationIds(): string[] {
  if (state.selectedIds.size > 0) {
    return Array.from(state.selectedIds);
  }
  return ['all'];
}

export function getTargetOnlineStations(): StationSummary[] {
  const stations = state.snapshot.stations;
  if (state.selectedIds.size > 0) {
    return stations.filter((s) => s.online && state.selectedIds.has(s.id));
  }
  return stations.filter((s) => s.online);
}

export function getScopeDescription(): string {
  if (state.selectedIds.size > 0) {
    return `Zaznaczone (${state.selectedIds.size})`;
  }
  const stations = state.snapshot.stations;
  const onlineCount = stations.filter((s) => s.online).length;
  const totalCount = stations.length;
  return totalCount > 0 ? `Cała klasa (${onlineCount}/${totalCount} online)` : 'Cała klasa';
}

export function getStationName(stationId: string): string {
  const st = state.snapshot.stations.find((s) => s.id === stationId);
  return st ? st.name : stationId;
}

export function escapePsSingle(str: string): string {
  return str.replace(/'/g, "''");
}

export type SvgIconName = AppIconName;

export function createSvgIcon(name: SvgIconName, size = 16, className = ''): SVGSVGElement {
  return createIcon(name, size, className);
}

export function resolveMacroIconName(macro: MacroPreset): SvgIconName {
  const id = macro.id.toLowerCase();
  const cat = macro.category.toLowerCase();
  if (id.includes('ram') || cat.includes('diagnostyka')) return 'monitor';
  if (
    id.includes('browser') ||
    id.includes('host') ||
    cat.includes('sieć') ||
    cat.includes('siec')
  ) {
    return 'globe';
  }
  if (id.includes('block') || id.includes('game')) return 'shield';
  if (id.includes('mute')) return 'volumeX';
  if (id.includes('clean')) return 'trash';
  if (id.includes('python') || id.includes('winget') || cat.includes('oprogramowanie')) {
    return 'package';
  }
  return 'zap';
}

export function resolveQuickAppIconName(app: QuickApp): SvgIconName {
  const id = app.id.toLowerCase();
  if (app.kind === 'url') {
    if (id.includes('code') || id.includes('pixblocks') || id.includes('scratch')) return 'code';
    return 'globe';
  }
  if (id.includes('notepad') || id.includes('word')) return 'fileText';
  if (id.includes('calc') || id.includes('excel')) return 'grid';
  return 'monitor';
}

export function sanitizeMacroId(name: string): string {
  const base = name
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

export function encodeUtf8Base64(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let binary = '';
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(binary);
}

export function decodeBase64ToBytes(b64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(b64);
  const buf = new ArrayBuffer(binary.length);
  const out = new Uint8Array(buf);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

export function readFileAsBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const res = typeof reader.result === 'string' ? reader.result : '';
      const idx = res.indexOf(',');
      resolve(idx >= 0 ? res.slice(idx + 1) : '');
    };
    reader.onerror = () => reject(reader.error ?? new Error('Błąd odczytu pliku'));
    reader.readAsDataURL(file);
  });
}

export async function copyToClipboard(text: string, successMsg: string): Promise<void> {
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

export function closeAllOpenDialogs(): void {
  for (const dlg of document.querySelectorAll<HTMLDialogElement>('dialog[open]')) {
    dlg.close();
  }
}

export function getErrorMessage(err: unknown, fallback = 'Wystąpił nieznany błąd'): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === 'string' && err) return err;
  return fallback;
}

function isRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === 'object' && val !== null;
}

export async function apiFetch<TResponse>(
  url: string,
  options: RequestInit = {},
): Promise<TResponse> {
  const baseHeaders: Record<string, string> = {};
  if (options.body) {
    baseHeaders['Content-Type'] = 'application/json';
  }
  if (options.headers && !(options.headers instanceof Headers) && !Array.isArray(options.headers)) {
    Object.assign(baseHeaders, options.headers);
  }
  const init: RequestInit = {
    credentials: 'same-origin',
    ...options,
    headers: baseHeaders,
  };
  const res = await fetch(url, init);
  if (res.status === 401) {
    if (state.authenticated) {
      triggerUnauthorized('Sesja wygasła. Zaloguj się ponownie.');
    }
    throw new Error('Brak autoryzacji (401)');
  }
  const text = await res.text();
  let parsed: unknown = null;
  if (text) {
    try {
      parsed = JSON.parse(text) as unknown;
    } catch {
      parsed = { raw: text };
    }
  }
  if (!res.ok) {
    let errMsg = `Błąd serwera HTTP ${res.status}`;
    if (isRecord(parsed)) {
      if (typeof parsed.error === 'string' && parsed.error) {
        errMsg = parsed.error;
      } else if (typeof parsed.message === 'string' && parsed.message) {
        errMsg = parsed.message;
      }
    }
    throw new Error(errMsg);
  }
  return parsed as TResponse;
}

export function apiGet<TResponse>(url: string): Promise<TResponse> {
  return apiFetch<TResponse>(url, { method: 'GET' });
}

export function apiPost<TResponse, TBody = Record<string, unknown>>(
  url: string,
  body?: TBody,
): Promise<TResponse> {
  return apiFetch<TResponse>(url, {
    method: 'POST',
    body: JSON.stringify(body ?? {}),
  });
}

export function apiDelete<TResponse>(url: string): Promise<TResponse> {
  return apiFetch<TResponse>(url, { method: 'DELETE' });
}
