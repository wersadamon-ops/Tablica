import { createIcon } from './icons';

const STORAGE_KEY = 'tablica_theme';

export type ThemePreference = 'light' | 'dark' | 'system';

function getSystemPrefersDark(): boolean {
  try {
    return window.matchMedia?.('(prefers-color-scheme: dark)').matches ?? false;
  } catch {
    return false;
  }
}

function getStoredPreference(): ThemePreference {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw === 'dark' || raw === 'light') return raw;
  } catch {
    // ignore storage errors
  }
  return 'system';
}

function updateMetaColorScheme(pref: ThemePreference): void {
  let meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
  if (!meta) {
    meta = document.createElement('meta');
    meta.name = 'color-scheme';
    document.head.appendChild(meta);
  }
  meta.content = pref === 'system' ? 'light dark' : pref;
}

export function resolveIsDark(pref: ThemePreference = getStoredPreference()): boolean {
  if (pref === 'dark') return true;
  if (pref === 'light') return false;
  return getSystemPrefersDark();
}

export function applyThemePreference(pref: ThemePreference, iconSlotId?: string): void {
  const isDark = resolveIsDark(pref);
  updateMetaColorScheme(pref);

  if (pref === 'system') {
    document.documentElement.removeAttribute('data-theme');
  } else {
    document.documentElement.setAttribute('data-theme', pref);
  }
  document.documentElement.classList.toggle('dark', isDark);

  const themeMeta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (themeMeta) {
    themeMeta.content = isDark ? '#141923' : '#f4f6fa';
  }

  if (iconSlotId) {
    const slot = document.getElementById(iconSlotId);
    if (slot) {
      slot.replaceChildren(createIcon(isDark ? 'sun' : 'moon', 16));
    }
  }
}

export function initThemeToggle(buttonId: string, iconSlotId?: string): void {
  applyThemePreference(getStoredPreference(), iconSlotId);

  const btn = document.getElementById(buttonId);
  btn?.addEventListener('click', () => {
    const currentlyDark = resolveIsDark();
    const target: 'light' | 'dark' = currentlyDark ? 'light' : 'dark';
    const systemDark = getSystemPrefersDark();
    const nextPref: ThemePreference =
      target === (systemDark ? 'dark' : 'light') ? 'system' : target;

    const run = (): void => {
      try {
        if (nextPref === 'system') {
          localStorage.removeItem(STORAGE_KEY);
        } else {
          localStorage.setItem(STORAGE_KEY, nextPref);
        }
      } catch {
        // ignore storage errors
      }
      applyThemePreference(nextPref, iconSlotId);
    };

    const docWithVt = document as Document & {
      startViewTransition?: (cb: () => void) => unknown;
    };
    if (typeof docWithVt.startViewTransition === 'function') {
      docWithVt.startViewTransition(run);
    } else {
      run();
    }
  });

  try {
    const mq = window.matchMedia?.('(prefers-color-scheme: dark)');
    mq?.addEventListener?.('change', () => {
      if (getStoredPreference() === 'system') {
        applyThemePreference('system', iconSlotId);
      }
    });
  } catch {
    // ignore media query errors
  }

  window.addEventListener('storage', (ev: StorageEvent) => {
    if (ev.key === STORAGE_KEY) {
      applyThemePreference(getStoredPreference(), iconSlotId);
    }
  });
}
