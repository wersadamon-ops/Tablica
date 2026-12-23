import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  loadUiSoundsPreference,
  playUiSound,
  saveUiSoundsPreference,
  UI_SOUNDS_STORAGE_KEY,
} from './soundFx';

describe('soundFx', () => {
  const storage = new Map<string, string>();

  beforeEach(() => {
    storage.clear();
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => {
        storage.set(key, value);
      },
      removeItem: (key: string) => {
        storage.delete(key);
      },
    });
  });

  it('defaults to enabled and persists toggled preference', () => {
    expect(loadUiSoundsPreference()).toBe(true);
    saveUiSoundsPreference(false);
    expect(storage.get(UI_SOUNDS_STORAGE_KEY)).toBe('0');
    expect(loadUiSoundsPreference()).toBe(false);
    saveUiSoundsPreference(true);
    expect(loadUiSoundsPreference()).toBe(true);
  });

  it('returns false when disabled', () => {
    expect(playUiSound('hand', false)).toBe(false);
  });

  it('returns false safely when AudioContext is unavailable', () => {
    expect(() => playUiSound('submit', true)).not.toThrow();
    expect(playUiSound('submit', true)).toBe(false);
  });
});
