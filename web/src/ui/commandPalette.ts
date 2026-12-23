import type { IconNode } from 'lucide';
import {
  BarChart3,
  createElement,
  Download,
  Eye,
  FolderDown,
  LayoutGrid,
  ListChecks,
  Monitor,
  MonitorPlay,
  Moon,
  Pause,
  Power,
  RotateCcw,
  Search,
  Send,
  ShieldCheck,
  SlidersHorizontal,
  Terminal,
  Timer,
  UserCheck,
} from 'lucide';
import { apiPost, getErrorMessage, showToast } from '../net/http';
import { els, state } from '../state/store';
import type { TimerResponse } from '../types/protocol';
import { openFocusModal } from './focus';

interface PaletteAction {
  id: string;
  label: string;
  hint: string;
  keywords: string;
  icon: IconNode;
  run: () => void;
}

let activeIndex = 0;
let currentItems: PaletteAction[] = [];

function buildActions(): PaletteAction[] {
  const base: PaletteAction[] = [
    {
      id: 'pause',
      label: 'Pauza na chwilę („Oczy na tablicę”)',
      hint: 'Alt+1',
      keywords: 'pauza zablokuj uwaga oczy tablica',
      icon: Pause,
      run: () => els.btnModeAttention?.click(),
    },
    {
      id: 'demo',
      label: 'Pokaz ekranu nauczyciela',
      hint: 'Alt+2',
      keywords: 'pokaz demo ekran prezentacja',
      icon: MonitorPlay,
      run: () => els.btnModeDemo?.click(),
    },
    {
      id: 'exam',
      label: 'Tryb Sprawdzianu',
      hint: 'Alt+3',
      keywords: 'sprawdzian exam test blokada ai',
      icon: ShieldCheck,
      run: () => els.btnModeExam?.click(),
    },
    {
      id: 'timer-5',
      label: 'Minutnik: szybki start 5 minut',
      hint: '5 min',
      keywords: 'minutnik timer 5 min czas zegar',
      icon: Timer,
      run: () => {
        void startQuickTimer(5);
      },
    },
    {
      id: 'timer-10',
      label: 'Minutnik: szybki start 10 minut',
      hint: '10 min',
      keywords: 'minutnik timer 10 min czas zegar',
      icon: Timer,
      run: () => {
        void startQuickTimer(10);
      },
    },
    {
      id: 'poll',
      label: 'Szybka ankieta / Termometr zrozumienia',
      hint: 'Ankieta',
      keywords: 'ankieta poll termometr glosowanie',
      icon: BarChart3,
      run: () => els.btnOpenPoll?.click(),
    },
    {
      id: 'steps',
      label: 'Instrukcja krok po kroku',
      hint: 'Kroki',
      keywords: 'kroki instrukcja zadania szablon',
      icon: ListChecks,
      run: () => els.btnOpenSteps?.click(),
    },
    {
      id: 'send-file',
      label: 'Wyślij plik na pulpity uczniów',
      hint: 'Plik',
      keywords: 'wyslij plik materialy pulpit',
      icon: Send,
      run: () => els.btnOpenSendFile?.click(),
    },
    {
      id: 'collect',
      label: 'Zbierz prace uczniów',
      hint: 'Prace',
      keywords: 'zbierz prace oddane zip',
      icon: FolderDown,
      run: () => els.btnOpenCollect?.click(),
    },
    {
      id: 'preview-toggle',
      label: 'Przełącz widok: Spokojny ↔ Podgląd wideo',
      hint: 'Widok',
      keywords: 'podglad wideo spokojny status ekrany',
      icon: Eye,
      run: () => els.btnToggleLivePreview?.click(),
    },
    {
      id: 'theme-toggle',
      label: 'Przełącz motyw: Jasny ↔ Ciemny',
      hint: 'Motyw',
      keywords: 'motyw ciemny jasny dark light',
      icon: Moon,
      run: () => document.getElementById('btn-toggle-theme')?.click(),
    },
    {
      id: 'checkin',
      label: 'Poproś o podpis (meldunek uczniów)',
      hint: 'Meldunek',
      keywords: 'podpis meldunek imie nazwisko checkin',
      icon: UserCheck,
      run: () => els.btnOpenCheckin?.click(),
    },
    {
      id: 'layout',
      label: 'Przełącz układ ławek pracowni',
      hint: 'Ławki',
      keywords: 'uklad lawki mapa sali siatka',
      icon: LayoutGrid,
      run: () => els.btnToggleLayoutMode?.click(),
    },
    {
      id: 'pairing',
      label: 'Dodaj komputer ucznia (instalator)',
      hint: 'Instalator',
      keywords: 'dodaj komputer uczen parowanie instalator exe',
      icon: Download,
      run: () => els.btnOpenPairing?.click(),
    },
    {
      id: 'it-sidebar',
      label: 'Polityki sali i narzędzia IT',
      hint: 'IT',
      keywords: 'polityki youtube gry acl kursor audio ota it',
      icon: SlidersHorizontal,
      run: () => els.btnToggleItSidebar?.click(),
    },
    {
      id: 'scripts-dock',
      label: 'Skrypty PowerShell i logi',
      hint: 'Terminal',
      keywords: 'skrypty powershell makra logi konsola',
      icon: Terminal,
      run: () => els.btnToggleDock?.click(),
    },
    {
      id: 'power',
      label: 'Zasilanie: wyłącz, restart, WoL',
      hint: 'Zasilanie',
      keywords: 'wylacz restart wyloguj wol zasilanie',
      icon: Power,
      run: () => document.getElementById('btn-quick-power')?.click(),
    },
    {
      id: 'end-lesson',
      label: 'Zakończ lekcję (wyczyść sesję i czaty)',
      hint: 'Reset',
      keywords: 'zakoncz lekcje reset sali wyczysc',
      icon: RotateCcw,
      run: () => els.btnEndLesson?.click(),
    },
  ];

  const stationItems: PaletteAction[] = state.snapshot.stations.map((st) => {
    const displayName = st.student_name ? `${st.student_name} (${st.name})` : st.name;
    return {
      id: `st:${st.id}`,
      label: `Otwórz Focus: ${displayName}`,
      hint: st.online ? 'Online' : 'Offline',
      keywords:
        `${st.name} ${st.student_name ?? ''} ${st.id} ${st.hostname} focus podglad`.toLowerCase(),
      icon: Monitor,
      run: () => openFocusModal(st.id),
    };
  });

  return [...base, ...stationItems];
}

async function startQuickTimer(minutes: number): Promise<void> {
  try {
    await apiPost<TimerResponse>('/api/timer', {
      action: 'start',
      duration_secs: minutes * 60,
      label: `Zadanie (${minutes} min)`,
      on_finish: 'none',
    });
    showToast(`Uruchomiono minutnik: ${minutes} min`, 'success');
  } catch (err) {
    showToast(`Błąd minutnika: ${getErrorMessage(err)}`, 'error');
  }
}

function renderList(query: string): void {
  const listEl = document.getElementById('command-palette-list');
  if (!listEl) return;

  const q = query.trim().toLowerCase();
  const all = buildActions();
  currentItems = q
    ? all.filter(
        (item) => item.label.toLowerCase().includes(q) || item.keywords.toLowerCase().includes(q),
      )
    : all.slice(0, 12);

  if (activeIndex >= currentItems.length) {
    activeIndex = 0;
  }

  listEl.replaceChildren();
  if (currentItems.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'command-palette-empty';
    empty.textContent = 'Brak pasujących poleceń lub stanowisk.';
    listEl.appendChild(empty);
    return;
  }

  currentItems.forEach((item, idx) => {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = `command-palette-item${idx === activeIndex ? ' is-active' : ''}`;
    btn.setAttribute('role', 'option');
    btn.setAttribute('aria-selected', idx === activeIndex ? 'true' : 'false');

    const iconSvg = createElement(item.icon, { width: 16, height: 16, 'stroke-width': 1.8 });
    iconSvg.setAttribute('aria-hidden', 'true');

    const labelSpan = document.createElement('span');
    labelSpan.className = 'command-palette-label';
    labelSpan.textContent = item.label;

    const hintSpan = document.createElement('span');
    hintSpan.className = 'command-palette-hint';
    hintSpan.textContent = item.hint;

    btn.append(iconSvg, labelSpan, hintSpan);
    btn.addEventListener('mouseenter', () => {
      activeIndex = idx;
      syncActiveHighlight(listEl);
    });
    btn.addEventListener('click', () => {
      executeItem(idx);
    });
    listEl.appendChild(btn);
  });
}

function syncActiveHighlight(listEl: HTMLElement): void {
  const buttons = listEl.querySelectorAll<HTMLButtonElement>('.command-palette-item');
  buttons.forEach((btn, idx) => {
    const active = idx === activeIndex;
    btn.classList.toggle('is-active', active);
    btn.setAttribute('aria-selected', active ? 'true' : 'false');
    if (active) {
      btn.scrollIntoView({ block: 'nearest' });
    }
  });
}

function executeItem(idx: number): void {
  const item = currentItems[idx];
  const dlg = document.getElementById('dialog-command-palette') as HTMLDialogElement | null;
  dlg?.close();
  item?.run();
}

export function openCommandPalette(): void {
  const dlg = document.getElementById('dialog-command-palette') as HTMLDialogElement | null;
  const input = document.getElementById('command-palette-input') as HTMLInputElement | null;
  if (!dlg || !input) return;
  activeIndex = 0;
  input.value = '';
  renderList('');
  if (!dlg.open) {
    dlg.showModal();
  }
  input.focus();
}

export function initCommandPalette(): void {
  const dlg = document.getElementById('dialog-command-palette') as HTMLDialogElement | null;
  const input = document.getElementById('command-palette-input') as HTMLInputElement | null;
  const iconSlot = document.getElementById('command-palette-search-icon');
  if (iconSlot) {
    const svg = createElement(Search, { width: 16, height: 16, 'stroke-width': 1.9 });
    svg.setAttribute('aria-hidden', 'true');
    iconSlot.replaceChildren(svg);
  }

  document.getElementById('btn-open-command-palette')?.addEventListener('click', () => {
    openCommandPalette();
  });

  input?.addEventListener('input', () => {
    activeIndex = 0;
    renderList(input.value);
  });

  input?.addEventListener('keydown', (e: KeyboardEvent) => {
    const listEl = document.getElementById('command-palette-list');
    if (!listEl || currentItems.length === 0) return;
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      activeIndex = (activeIndex + 1) % currentItems.length;
      syncActiveHighlight(listEl);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      activeIndex = (activeIndex - 1 + currentItems.length) % currentItems.length;
      syncActiveHighlight(listEl);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      executeItem(activeIndex);
    }
  });

  document.addEventListener('keydown', (e: KeyboardEvent) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      if (dlg?.open) {
        dlg.close();
      } else {
        openCommandPalette();
      }
    }
  });
}
