import '@fontsource-variable/inter/wght.css';
import '../styles/tokens.css';
import '../styles/uczen.css';
import type {
  FirstAidHelpRequest,
  FirstAidHelpResponse,
  FirstAidProgram,
  FirstAidStateResponse,
} from '../types/protocol';
import { type AppIconName, createIcon, hydrateIcons } from '../ui/icons';
import { initThemeToggle } from '../ui/theme';

interface SymptomDef {
  id: string;
  cel: string;
  title: string;
  icon: AppIconName;
  tone: 'blue' | 'emerald' | 'purple' | 'amber' | 'rose';
  shortDesc: string;
  shortcutLabel: string;
  instruction: string;
  highlightedKeys: string[];
  programs: readonly FirstAidProgram[];
}

const SYMPTOMS: readonly SymptomDef[] = [
  {
    id: 'zapisz_plik',
    cel: 'plik',
    title: 'Zapisz plik',
    icon: 'save',
    tone: 'blue',
    shortDesc: 'Nie wiesz, jak zapisać swoją pracę na dysku?',
    shortcutLabel: 'Ctrl + S',
    instruction:
      'Przytrzymaj klawisz Ctrl i naciśnij literę S, albo kliknij menu „Plik” w lewym górnym rogu okna.',
    highlightedKeys: ['LCTRL', 'S'],
    programs: ['paint', 'word'],
  },
  {
    id: 'cofnij_blad',
    cel: 'cofnij',
    title: 'Cofnij błąd',
    icon: 'undo2',
    tone: 'emerald',
    shortDesc: 'Coś zniknęło lub zostało narysowane przez przypadek?',
    shortcutLabel: 'Ctrl + Z',
    instruction:
      'Przytrzymaj klawisz Ctrl i naciśnij literę Z, albo kliknij strzałkę „Cofnij” na górnym pasku.',
    highlightedKeys: ['LCTRL', 'Z'],
    programs: ['paint', 'word', 'browser'],
  },
  {
    id: 'polskie_znaki',
    cel: 'polskie_znaki',
    title: 'Polskie znaki (ą, ę)',
    icon: 'type',
    tone: 'purple',
    shortDesc: 'Zamiast ą, ę, ć, ł, ó, ś, ż pojawiają się dziwne znaki?',
    shortcutLabel: 'Prawy Alt + litera',
    instruction:
      'Przytrzymaj prawy klawisz Alt (tuż obok spacji) i naciśnij literę (np. Prawy Alt + A = ą). Jeśli nadal nie działa, sprawdź czy na pasku zadań jest wybrany język POL.',
    highlightedKeys: ['RALT', 'A', 'E'],
    programs: ['word', 'browser'],
  },
  {
    id: 'caps_lock',
    cel: 'caps_lock',
    title: 'Wielkie litery (Caps Lock)',
    icon: 'keyboard',
    tone: 'amber',
    shortDesc: 'Wszystkie litery piszą się wielkie lub hasło nie wchodzi?',
    shortcutLabel: 'Caps Lock',
    instruction:
      'Naciśnij jeden raz klawisz Caps Lock po lewej stronie klawiatury, aby wyłączyć tryb wielkich liter.',
    highlightedKeys: ['CAPS'],
    programs: ['word', 'browser'],
  },
  {
    id: 'zniknelo_okno',
    cel: 'pasek_zadan',
    title: 'Zniknęło okno',
    icon: 'appWindow',
    tone: 'rose',
    shortDesc: 'Program zniknął z ekranu albo został zminimalizowany?',
    shortcutLabel: 'Alt + Tab',
    instruction:
      'Przytrzymaj klawisz Alt i naciśnij Tab, aby przełączyć okno, albo kliknij ikonę programu na dolnym pasku zadań.',
    highlightedKeys: ['LALT', 'TAB'],
    programs: ['paint', 'word', 'browser'],
  },
];

interface KeySpec {
  id: string;
  label: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

const KEYBOARD_KEYS: readonly KeySpec[] = [
  { id: 'ESC', label: 'Esc', x: 10, y: 10, w: 40, h: 32 },
  { id: '1', label: '1', x: 56, y: 10, w: 36, h: 32 },
  { id: '2', label: '2', x: 96, y: 10, w: 36, h: 32 },
  { id: '3', label: '3', x: 136, y: 10, w: 36, h: 32 },
  { id: '4', label: '4', x: 176, y: 10, w: 36, h: 32 },
  { id: '5', label: '5', x: 216, y: 10, w: 36, h: 32 },
  { id: '6', label: '6', x: 256, y: 10, w: 36, h: 32 },
  { id: '7', label: '7', x: 296, y: 10, w: 36, h: 32 },
  { id: '8', label: '8', x: 336, y: 10, w: 36, h: 32 },
  { id: '9', label: '9', x: 376, y: 10, w: 36, h: 32 },
  { id: '0', label: '0', x: 416, y: 10, w: 36, h: 32 },
  { id: 'BACK', label: '⌫', x: 456, y: 10, w: 74, h: 32 },
  { id: 'TAB', label: 'Tab', x: 10, y: 48, w: 58, h: 32 },
  { id: 'Q', label: 'Q', x: 72, y: 48, w: 36, h: 32 },
  { id: 'W', label: 'W', x: 112, y: 48, w: 36, h: 32 },
  { id: 'E', label: 'E', x: 152, y: 48, w: 36, h: 32 },
  { id: 'R', label: 'R', x: 192, y: 48, w: 36, h: 32 },
  { id: 'T', label: 'T', x: 232, y: 48, w: 36, h: 32 },
  { id: 'Y', label: 'Y', x: 272, y: 48, w: 36, h: 32 },
  { id: 'U', label: 'U', x: 312, y: 48, w: 36, h: 32 },
  { id: 'I', label: 'I', x: 352, y: 48, w: 36, h: 32 },
  { id: 'O', label: 'O', x: 392, y: 48, w: 36, h: 32 },
  { id: 'P', label: 'P', x: 432, y: 48, w: 36, h: 32 },
  { id: 'ENTER', label: 'Enter', x: 472, y: 48, w: 58, h: 32 },
  { id: 'CAPS', label: 'Caps Lock', x: 10, y: 86, w: 70, h: 32 },
  { id: 'A', label: 'A', x: 84, y: 86, w: 36, h: 32 },
  { id: 'S', label: 'S', x: 124, y: 86, w: 36, h: 32 },
  { id: 'D', label: 'D', x: 164, y: 86, w: 36, h: 32 },
  { id: 'F', label: 'F', x: 204, y: 86, w: 36, h: 32 },
  { id: 'G', label: 'G', x: 244, y: 86, w: 36, h: 32 },
  { id: 'H', label: 'H', x: 284, y: 86, w: 36, h: 32 },
  { id: 'J', label: 'J', x: 324, y: 86, w: 36, h: 32 },
  { id: 'K', label: 'K', x: 364, y: 86, w: 36, h: 32 },
  { id: 'L', label: 'L', x: 404, y: 86, w: 36, h: 32 },
  { id: 'SEMI', label: ';', x: 444, y: 86, w: 36, h: 32 },
  { id: 'QUOTE', label: "'", x: 484, y: 86, w: 46, h: 32 },
  { id: 'LSHIFT', label: 'Shift', x: 10, y: 124, w: 86, h: 32 },
  { id: 'Z', label: 'Z', x: 100, y: 124, w: 36, h: 32 },
  { id: 'X', label: 'X', x: 140, y: 124, w: 36, h: 32 },
  { id: 'C', label: 'C', x: 180, y: 124, w: 36, h: 32 },
  { id: 'V', label: 'V', x: 220, y: 124, w: 36, h: 32 },
  { id: 'B', label: 'B', x: 260, y: 124, w: 36, h: 32 },
  { id: 'N', label: 'N', x: 300, y: 124, w: 36, h: 32 },
  { id: 'M', label: 'M', x: 340, y: 124, w: 36, h: 32 },
  { id: 'COMMA', label: ',', x: 380, y: 124, w: 36, h: 32 },
  { id: 'DOT', label: '.', x: 420, y: 124, w: 36, h: 32 },
  { id: 'RSHIFT', label: 'Shift', x: 460, y: 124, w: 70, h: 32 },
  { id: 'LCTRL', label: 'Ctrl', x: 10, y: 162, w: 58, h: 32 },
  { id: 'WIN', label: 'Win', x: 72, y: 162, w: 46, h: 32 },
  { id: 'LALT', label: 'Alt', x: 122, y: 162, w: 50, h: 32 },
  { id: 'SPACE', label: 'Spacja', x: 176, y: 162, w: 180, h: 32 },
  { id: 'RALT', label: 'Prawy Alt', x: 360, y: 162, w: 68, h: 32 },
  { id: 'RCTRL', label: 'Ctrl', x: 432, y: 162, w: 98, h: 32 },
];

const ASSISTANT_BASE_URL = 'http://127.0.0.1:48123';
const STATION_NAME_STORAGE_KEY = 'tablica_first_aid_station_name';
const EXPERT_UNLOCK_SECS = 6;

const PROGRAM_LABELS: Record<FirstAidProgram, string> = {
  all: 'Wszystkie programy',
  paint: 'Paint',
  word: 'Word',
  browser: 'Przeglądarka',
};

let activeProgram: FirstAidProgram = 'all';
let currentSymptom: SymptomDef | null = null;
let expertTimerId = 0;

function byId<T extends HTMLElement>(id: string): T {
  const el = document.getElementById(id);
  if (!el) {
    throw new Error(`Brak wymaganego elementu DOM: #${id}`);
  }
  return el as T;
}

const programBadge = byId<HTMLSpanElement>('aid-program-badge');
const btnCheckAssistant = byId<HTMLButtonElement>('btn-check-assistant');
const assistantStatusEl = byId<HTMLSpanElement>('aid-assistant-status');
const stationInput = byId<HTMLInputElement>('aid-station-name');
const tilesGrid = byId<HTMLDivElement>('aid-tiles-grid');
const aidDialog = byId<HTMLDialogElement>('aid-dialog');
const aidDialogBadge = byId<HTMLSpanElement>('aid-dialog-badge');
const aidDialogTitle = byId<HTMLHeadingElement>('aid-dialog-title');
const aidDialogInstruction = byId<HTMLParagraphElement>('aid-dialog-instruction');
const aidKeyboardWrap = byId<HTMLDivElement>('aid-keyboard-wrap');
const aidAssistantHint = byId<HTMLParagraphElement>('aid-assistant-hint');
const btnAidClose = byId<HTMLButtonElement>('btn-aid-close');
const btnAidSolved = byId<HTMLButtonElement>('btn-aid-solved');
const btnAidExpert = byId<HTMLButtonElement>('btn-aid-expert');
const toastRegion = byId<HTMLDivElement>('aid-toast-region');

function showToast(text: string, variant: 'info' | 'success' | 'error' = 'info'): void {
  const el = document.createElement('div');
  el.className = `aid-toast is-${variant}`;
  el.textContent = text;
  toastRegion.appendChild(el);
  window.setTimeout(() => {
    el.remove();
  }, 4000);
}

function renderKeyboardSvg(highlightedIds: readonly string[]): SVGSVGElement {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 540 204');
  svg.setAttribute('class', 'aid-keyboard-svg');
  svg.setAttribute('role', 'img');
  svg.setAttribute(
    'aria-label',
    `Klawiatura z podświetlonymi klawiszami: ${highlightedIds.join(', ')}`,
  );

  const highlightSet = new Set(highlightedIds);
  for (const key of KEYBOARD_KEYS) {
    const g = document.createElementNS(ns, 'g');
    const isHit = highlightSet.has(key.id);
    g.setAttribute('class', isHit ? 'kbd-key is-highlighted' : 'kbd-key');

    const rect = document.createElementNS(ns, 'rect');
    rect.setAttribute('x', String(key.x));
    rect.setAttribute('y', String(key.y));
    rect.setAttribute('width', String(key.w));
    rect.setAttribute('height', String(key.h));
    rect.setAttribute('rx', '6');
    rect.setAttribute('class', 'kbd-key-rect');

    const label = document.createElementNS(ns, 'text');
    label.setAttribute('x', String(key.x + key.w / 2));
    label.setAttribute('y', String(key.y + key.h / 2));
    label.setAttribute('class', 'kbd-key-label');
    label.textContent = key.label;

    g.append(rect, label);
    svg.appendChild(g);
  }
  return svg;
}

function renderTiles(): void {
  const visible = SYMPTOMS.filter(
    (s) => activeProgram === 'all' || s.programs.includes(activeProgram),
  );
  tilesGrid.replaceChildren();
  for (const symptom of visible) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = `aid-tile is-tone-${symptom.tone}`;
    btn.setAttribute('role', 'listitem');
    btn.dataset.symptomId = symptom.id;

    const iconEl = document.createElement('span');
    iconEl.className = 'aid-tile-icon';
    iconEl.setAttribute('aria-hidden', 'true');
    iconEl.appendChild(createIcon(symptom.icon, 22));

    const titleEl = document.createElement('h2');
    titleEl.className = 'aid-tile-title';
    titleEl.textContent = symptom.title;

    const descEl = document.createElement('p');
    descEl.className = 'aid-tile-desc';
    descEl.textContent = symptom.shortDesc;

    const shortcutEl = document.createElement('span');
    shortcutEl.className = 'aid-tile-shortcut';
    shortcutEl.textContent = symptom.shortcutLabel;

    btn.append(iconEl, titleEl, descEl, shortcutEl);
    btn.addEventListener('click', () => {
      void openSymptomGuide(symptom);
    });
    tilesGrid.appendChild(btn);
  }
}

function clearExpertTimer(): void {
  if (expertTimerId) {
    window.clearInterval(expertTimerId);
    expertTimerId = 0;
  }
}

function startExpertCountdown(): void {
  clearExpertTimer();
  let remaining = EXPERT_UNLOCK_SECS;
  btnAidExpert.disabled = true;
  btnAidExpert.textContent = `Dalej nie działa — wołam Eksperta (${remaining} s)`;

  expertTimerId = window.setInterval(() => {
    remaining -= 1;
    if (remaining <= 0) {
      clearExpertTimer();
      btnAidExpert.disabled = false;
      btnAidExpert.textContent = 'Dalej nie działa — wołam Eksperta';
    } else {
      btnAidExpert.textContent = `Dalej nie działa — wołam Eksperta (${remaining} s)`;
    }
  }, 1000);
}

async function triggerLocalAssistant(cel: string): Promise<void> {
  aidAssistantHint.hidden = true;
  try {
    const resp = await fetch(`${ASSISTANT_BASE_URL}/wskaz?cel=${encodeURIComponent(cel)}`, {
      method: 'GET',
      mode: 'cors',
    });
    if (!resp.ok) {
      throw new Error(`HTTP ${resp.status}`);
    }
    btnCheckAssistant.classList.remove('is-offline', 'is-checking');
    btnCheckAssistant.classList.add('is-online');
    assistantStatusEl.textContent = 'Asystent aktywny (:48123)';
  } catch {
    aidAssistantHint.hidden = false;
    aidAssistantHint.textContent =
      'Lokalny program AsystentUcznia.exe nie odpowiada na porcie 48123 — skorzystaj z podświetlonej klawiatury powyżej lub poproś nauczyciela o pomoc.';
  }
}

async function openSymptomGuide(symptom: SymptomDef): Promise<void> {
  currentSymptom = symptom;
  aidDialogBadge.textContent = symptom.shortcutLabel;
  aidDialogTitle.replaceChildren(
    createIcon(symptom.icon, 20),
    document.createTextNode(` ${symptom.title}`),
  );
  aidDialogInstruction.textContent = symptom.instruction;
  aidKeyboardWrap.replaceChildren(renderKeyboardSvg(symptom.highlightedKeys));
  startExpertCountdown();

  if (!aidDialog.open) {
    aidDialog.showModal();
  }

  void triggerLocalAssistant(symptom.cel);
}

async function checkAssistantHealth(): Promise<void> {
  btnCheckAssistant.classList.remove('is-online', 'is-offline');
  btnCheckAssistant.classList.add('is-checking');
  assistantStatusEl.textContent = 'Sprawdzanie Asystenta...';
  try {
    const resp = await fetch(`${ASSISTANT_BASE_URL}/health`, {
      method: 'GET',
      mode: 'cors',
    });
    if (!resp.ok) {
      throw new Error(`HTTP ${resp.status}`);
    }
    btnCheckAssistant.classList.remove('is-checking', 'is-offline');
    btnCheckAssistant.classList.add('is-online');
    assistantStatusEl.textContent = 'Asystent aktywny (:48123)';
  } catch {
    btnCheckAssistant.classList.remove('is-checking', 'is-online');
    btnCheckAssistant.classList.add('is-offline');
    assistantStatusEl.textContent = 'Asystent nieuruchomiony';
  }
}

async function syncFirstAidState(): Promise<void> {
  try {
    const resp = await fetch('/api/first-aid/state', { cache: 'no-store' });
    if (!resp.ok) return;
    const data = (await resp.json()) as FirstAidStateResponse;
    if (data && data.active_program && data.active_program !== activeProgram) {
      activeProgram = data.active_program;
      programBadge.textContent = `Program: ${PROGRAM_LABELS[activeProgram]}`;
      renderTiles();
    }
  } catch {
    // Ignoruj chwilowy brak połączenia z serwerem nauczyciela
  }
}

async function callExpert(): Promise<void> {
  if (!currentSymptom) return;
  btnAidExpert.disabled = true;
  btnAidExpert.textContent = 'Wysyłanie zgłoszenia...';
  const payload: FirstAidHelpRequest = {
    station_name: stationInput.value.trim(),
    symptom_id: currentSymptom.id,
    symptom_label: currentSymptom.title,
    program: activeProgram,
  };
  try {
    const resp = await fetch('/api/first-aid/help', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    if (!resp.ok) {
      throw new Error(`HTTP ${resp.status}`);
    }
    const res = (await resp.json()) as FirstAidHelpResponse;
    clearExpertTimer();
    aidDialog.close();
    const posText = res.queue_pos ? ` (pozycja w kolejce: #${res.queue_pos})` : '';
    showToast(`Zgłoszono do Eksperta: „${currentSymptom.title}”${posText}`, 'success');
  } catch {
    btnAidExpert.disabled = false;
    btnAidExpert.textContent = 'Dalej nie działa — wołam Eksperta';
    showToast('Nie udało się wysłać zgłoszenia do nauczyciela.', 'error');
  }
}

function init(): void {
  hydrateIcons();
  initThemeToggle('btn-aid-theme', 'aid-theme-icon');

  try {
    const savedName = localStorage.getItem(STATION_NAME_STORAGE_KEY);
    if (savedName) {
      stationInput.value = savedName;
    }
  } catch {
    // brak localStorage
  }

  stationInput.addEventListener('input', () => {
    try {
      localStorage.setItem(STATION_NAME_STORAGE_KEY, stationInput.value.trim());
    } catch {
      // ignoruj
    }
  });

  btnCheckAssistant.addEventListener('click', () => {
    void checkAssistantHealth();
  });

  btnAidClose.addEventListener('click', () => {
    clearExpertTimer();
    aidDialog.close();
  });

  aidDialog.addEventListener('close', () => {
    clearExpertTimer();
  });

  btnAidSolved.addEventListener('click', () => {
    clearExpertTimer();
    aidDialog.close();
    showToast('Super! Problem rozwiązany.', 'success');
  });

  btnAidExpert.addEventListener('click', () => {
    void callExpert();
  });

  programBadge.textContent = `Program: ${PROGRAM_LABELS[activeProgram]}`;
  renderTiles();
  void checkAssistantHealth();
  void syncFirstAidState();
  window.setInterval(() => {
    void syncFirstAidState();
  }, 4000);
}

init();
