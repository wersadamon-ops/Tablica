export type UiSoundKind = 'hand' | 'submit' | 'timer_done';

export const UI_SOUNDS_STORAGE_KEY = 'tablica_v8_ui_sounds';

const COOLDOWN_MS = 250;
const lastPlayedByKind = new Map<UiSoundKind, number>();
let sharedAudioCtx: AudioContext | null = null;

interface AudioWindow extends Window {
  webkitAudioContext?: typeof AudioContext;
}

export function loadUiSoundsPreference(): boolean {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem(UI_SOUNDS_STORAGE_KEY);
      if (raw === '0' || raw === 'false') return false;
      if (raw === '1' || raw === 'true') return true;
    }
  } catch {
    // brak dostępu do localStorage
  }
  return true;
}

export function saveUiSoundsPreference(enabled: boolean): void {
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(UI_SOUNDS_STORAGE_KEY, enabled ? '1' : '0');
    }
  } catch {
    // brak dostępu do localStorage
  }
}

function getAudioContext(): AudioContext | null {
  if (typeof window === 'undefined') return null;
  const win = window as AudioWindow;
  const AudioCtx = window.AudioContext ?? win.webkitAudioContext;
  if (!AudioCtx) return null;
  if (!sharedAudioCtx) {
    try {
      sharedAudioCtx = new AudioCtx();
    } catch {
      return null;
    }
  }
  if (sharedAudioCtx.state === 'suspended') {
    void sharedAudioCtx.resume().catch(() => {});
  }
  return sharedAudioCtx;
}

function scheduleTone(
  ctx: AudioContext,
  type: OscillatorType,
  freq: number,
  startOffsetSec: number,
  durationSec: number,
  peakGain: number,
): void {
  const osc = ctx.createOscillator();
  const gain = ctx.createGain();
  const t0 = ctx.currentTime + startOffsetSec;
  const t1 = t0 + durationSec;

  osc.type = type;
  osc.frequency.setValueAtTime(freq, t0);

  gain.gain.setValueAtTime(0.0001, t0);
  gain.gain.exponentialRampToValueAtTime(peakGain, t0 + 0.015);
  gain.gain.exponentialRampToValueAtTime(0.0001, t1);

  osc.connect(gain);
  gain.connect(ctx.destination);
  osc.start(t0);
  osc.stop(t1 + 0.01);
}

export function playUiSound(kind: UiSoundKind, enabled: boolean): boolean {
  if (!enabled) return false;

  const now = Date.now();
  const prev = lastPlayedByKind.get(kind) ?? 0;
  if (now - prev < COOLDOWN_MS) return false;

  const ctx = getAudioContext();
  if (!ctx) return false;

  lastPlayedByKind.set(kind, now);

  try {
    if (kind === 'hand') {
      scheduleTone(ctx, 'sine', 523.25, 0.0, 0.09, 0.05);
      scheduleTone(ctx, 'sine', 659.25, 0.08, 0.11, 0.055);
    } else if (kind === 'submit') {
      scheduleTone(ctx, 'triangle', 783.99, 0.0, 0.08, 0.045);
      scheduleTone(ctx, 'triangle', 1046.5, 0.07, 0.11, 0.05);
    } else {
      scheduleTone(ctx, 'sine', 659.25, 0.0, 0.14, 0.05);
      scheduleTone(ctx, 'sine', 783.99, 0.12, 0.14, 0.05);
      scheduleTone(ctx, 'sine', 1046.5, 0.24, 0.24, 0.06);
    }
    return true;
  } catch {
    return false;
  }
}
