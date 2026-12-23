import {
  apiPost,
  createSvgIcon,
  getErrorMessage,
  getScopeDescription,
  showToast,
} from '../net/http';
import { sendWs } from '../net/wsTransport';
import {
  els,
  type GridDensity,
  type GridSortMode,
  type StationCardRefs,
  state,
} from '../state/store';
import type {
  DispatchCountResponse,
  SetModeratorResponse,
  StationSummary,
} from '../types/protocol';
import { openFocusModal } from './focus';
import {
  getGridPlaceholderMessage,
  redrawCachedGridCanvases,
  releaseAllGridCanvases,
  releaseGridCanvas,
} from './gridCanvas';
import {
  setDemoMode,
  setExamMode,
  setHandRaised,
  updateAudioMuteUI,
  updateClassroomModeUI,
  updateContentBlockToggleUI,
  updateExamModeToggleUI,
  updateFileLockToggleUI,
  updatePersonalizationToggleUI,
} from './policies';
import { playUiSound } from './soundFx';
import { disableVoiceForStation, updateVoiceToggleUI } from './voiceSteps';

let lastTimerDoneEndsAtMs = 0;

interface GridHooks {
  onUpdateTargetSummaries?: () => void;
  onPreviewModeChanged?: () => void;
  onRenameStudent?: (stationId: string) => void;
  onOpenCollectDialog?: () => void;
}

const gridHooks: GridHooks = {};

export function registerGridHooks(hooks: GridHooks): void {
  Object.assign(gridHooks, hooks);
}

/* --- Kolejka zgłoszeń (podniesione ręce) i nagłówek --- */

export function closeHandsQueuePopover(): void {
  if (els.handsQueuePopover) {
    els.handsQueuePopover.hidden = true;
  }
  if (els.btnRaisedHandsPill) {
    els.btnRaisedHandsPill.setAttribute('aria-expanded', 'false');
  }
}

export function toggleHandsQueuePopover(forceOpen?: boolean): void {
  const pop = els.handsQueuePopover;
  const pill = els.btnRaisedHandsPill;
  if (!pop || !pill || pill.hidden) return;
  const nextOpen = forceOpen !== undefined ? forceOpen : pop.hidden;
  pop.hidden = !nextOpen;
  pill.setAttribute('aria-expanded', nextOpen ? 'true' : 'false');
}

function renderHandsQueuePopover(raisedStations: StationSummary[]): void {
  const list = els.handsQueueList;
  if (!list) return;
  list.replaceChildren();

  if (raisedStations.length === 0) {
    closeHandsQueuePopover();
    return;
  }

  for (const st of raisedStations) {
    const item = document.createElement('div');
    item.className = 'hands-queue-item';

    const info = document.createElement('div');
    info.className = 'hands-queue-item-info';

    const title = document.createElement('span');
    title.className = 'hands-queue-item-title';
    const pos = st.hand_queue_pos ? `#${st.hand_queue_pos} ` : '';
    const studentSuffix = st.student_name?.trim() ? ` — ${st.student_name.trim()}` : '';
    title.textContent = `${pos}${st.name || st.id}${studentSuffix}`;
    info.appendChild(title);

    if (st.hand_note && st.hand_note.trim()) {
      const note = document.createElement('span');
      note.className = 'hands-queue-item-note';
      note.textContent = st.hand_note.trim();
      note.title = st.hand_note.trim();
      info.appendChild(note);
    }

    const actions = document.createElement('div');
    actions.className = 'hands-queue-item-actions';

    const helpBtn = document.createElement('button');
    helpBtn.type = 'button';
    helpBtn.className = 'btn btn-xs btn-primary btn-pill';
    helpBtn.textContent = 'Pomóż';
    helpBtn.title = `Otwórz Focus i czat dla ${st.name || st.id}`;
    helpBtn.addEventListener('click', () => {
      closeHandsQueuePopover();
      openFocusModal(st.id, false, true);
    });

    const msgBtn = document.createElement('button');
    msgBtn.type = 'button';
    msgBtn.className = 'btn btn-xs btn-secondary btn-pill';
    msgBtn.textContent = 'Info';
    msgBtn.title = `Wyślij dyskretną wiadomość do ${st.name || st.id}`;
    msgBtn.addEventListener('click', () => {
      closeHandsQueuePopover();
      state.selectedIds.clear();
      state.selectedIds.add(st.id);
      updateSelectionUI();
      gridHooks.onUpdateTargetSummaries?.();
      els.dialogMessage?.showModal();
    });

    const lowerBtn = document.createElement('button');
    lowerBtn.type = 'button';
    lowerBtn.className = 'btn btn-xs btn-ghost btn-pill';
    lowerBtn.textContent = '×';
    lowerBtn.title = 'Opuść rękę tego ucznia';
    lowerBtn.setAttribute('aria-label', `Opuść rękę: ${st.name || st.id}`);
    lowerBtn.addEventListener('click', () => {
      void setHandRaised(false, [st.id]);
    });

    actions.append(helpBtn, msgBtn, lowerBtn);
    item.append(info, actions);
    list.appendChild(item);
  }
}

function formatPulseHandsLabel(count: number): string {
  if (count === 1) return '1 prośba o pomoc';
  if (count >= 2 && count <= 4) return `${count} prośby o pomoc`;
  return `${count} próśb o pomoc`;
}

function formatPulseOfftaskLabel(count: number): string {
  if (count === 1) return '1 rozproszone';
  if (count >= 2 && count <= 4) return `${count} rozproszone`;
  return `${count} rozproszonych`;
}

export function matchOfftaskKeyword(
  activeWindow: string | null | undefined,
  keywords: string[] = state.offtaskKeywords,
): string | null {
  if (!activeWindow || keywords.length === 0) return null;
  const hay = activeWindow.trim().toLowerCase();
  if (!hay || hay === 'program manager' || hay === 'pulpit') return null;
  for (const raw of keywords) {
    const kw = raw.trim().toLowerCase();
    if (kw && hay.includes(kw)) {
      return raw.trim();
    }
  }
  return null;
}

export function applyOfftaskRadarUI(): void {
  const btn = els.btnOfftaskRadar;
  if (!btn) return;
  const on = state.offtaskRadarEnabled;
  btn.classList.toggle('is-active', on);
  btn.setAttribute('aria-pressed', on ? 'true' : 'false');
}

function formatPulseTimerMmSs(totalSecs: number): string {
  const clamped = Math.max(0, Math.floor(totalSecs));
  const mins = Math.floor(clamped / 60);
  const secs = clamped % 60;
  return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
}

export function renderClassPulseBar(): void {
  const bar = els.classPulseBar;
  if (!bar) return;

  const stations = state.snapshot.stations;
  const onlineStations = stations.filter((s) => s.online);
  const onlineCount = onlineStations.length;

  // Timer chip
  const timer = state.snapshot.lesson_timer ?? null;
  const hasTimer = Boolean(timer && timer.active);
  if (els.pulseTimerBtn && els.pulseTimerText) {
    els.pulseTimerBtn.hidden = !hasTimer;
    if (hasTimer && timer) {
      const rem = timer.paused
        ? Math.max(0, Math.floor(timer.remaining_secs))
        : timer.ends_at_ms > 0
          ? Math.max(0, Math.ceil((timer.ends_at_ms - Date.now()) / 1000))
          : Math.max(0, Math.floor(timer.remaining_secs));
      const suffix = timer.paused ? ' (pauza)' : timer.label ? ` · ${timer.label}` : '';
      els.pulseTimerText.textContent = `${formatPulseTimerMmSs(rem)}${suffix}`;
      els.pulseTimerBtn.classList.toggle('is-warning', !timer.paused && rem <= 60 && rem > 10);
      els.pulseTimerBtn.classList.toggle('is-urgent', !timer.paused && rem <= 10);
      if (
        !timer.paused &&
        rem === 0 &&
        timer.ends_at_ms > 0 &&
        lastTimerDoneEndsAtMs !== timer.ends_at_ms
      ) {
        lastTimerDoneEndsAtMs = timer.ends_at_ms;
        playUiSound('timer_done', state.uiSoundsEnabled);
      }
    }
  }

  // Steps chip
  const stepsCfg = state.snapshot.lesson_steps;
  const hasSteps = Boolean(stepsCfg && stepsCfg.active && stepsCfg.steps.length > 0);
  if (els.pulseStepsBtn && els.pulseStepsText) {
    els.pulseStepsBtn.hidden = !hasSteps;
    if (hasSteps) {
      const total = stepsCfg.steps.length;
      const completedCount = onlineStations.filter(
        (s) => Number(s.steps_total || 0) > 0 && Number(s.steps_done || 0) >= total,
      ).length;
      els.pulseStepsText.textContent = `Kroki: ${completedCount}/${onlineCount} gotowych`;
    }
  }

  // Poll chip
  const poll = state.snapshot.active_poll ?? null;
  const hasPoll = Boolean(poll && poll.active);
  if (els.pulsePollBtn && els.pulsePollText) {
    els.pulsePollBtn.hidden = !hasPoll;
    if (hasPoll && poll) {
      const votes = Object.keys(poll.responses || {}).length;
      els.pulsePollText.textContent = `Ankieta: ${votes}/${Math.max(onlineCount, votes)}`;
    }
  }

  // Raised hands chip
  const raisedCount = onlineStations.filter((s) => s.hand_raised).length;
  const hasHands = raisedCount > 0;
  if (els.pulseHandsBtn && els.pulseHandsText) {
    els.pulseHandsBtn.hidden = !hasHands;
    if (hasHands) {
      els.pulseHandsText.textContent = formatPulseHandsLabel(raisedCount);
    }
  }

  // Off-task radar chip
  const offtaskCount = state.offtaskRadarEnabled
    ? onlineStations.filter((s) => Boolean(matchOfftaskKeyword(s.active_window))).length
    : 0;
  const hasOfftask = offtaskCount > 0;
  if (!hasOfftask && state.offtaskFilterOnly) {
    state.offtaskFilterOnly = false;
  }
  if (els.pulseOfftaskBtn && els.pulseOfftaskText) {
    els.pulseOfftaskBtn.hidden = !hasOfftask;
    els.pulseOfftaskBtn.classList.toggle('is-active', state.offtaskFilterOnly && hasOfftask);
    if (hasOfftask) {
      els.pulseOfftaskText.textContent = formatPulseOfftaskLabel(offtaskCount);
    }
  }

  bar.hidden = !(hasTimer || hasSteps || hasPoll || hasHands || hasOfftask);
}

export function applyGridDensityUI(): void {
  const density = state.gridDensity;
  if (els.stationsContainer) {
    els.stationsContainer.classList.remove('is-density-s', 'is-density-m', 'is-density-l');
    els.stationsContainer.classList.add(`is-density-${density}`);
  }
  const map: Array<[HTMLButtonElement | null, GridDensity]> = [
    [els.btnDensityS, 's'],
    [els.btnDensityM, 'm'],
    [els.btnDensityL, 'l'],
  ];
  for (const [btn, key] of map) {
    if (!btn) continue;
    const active = key === density;
    btn.classList.toggle('is-active', active);
    btn.setAttribute('aria-pressed', active ? 'true' : 'false');
  }
}

function runWithViewTransition(fn: () => void): void {
  const doc = document as Document & {
    startViewTransition?: (cb: () => void) => unknown;
  };
  const reduceMotion =
    typeof window !== 'undefined' &&
    window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
  if (!reduceMotion && typeof doc.startViewTransition === 'function') {
    doc.startViewTransition(fn);
  } else {
    fn();
  }
}

export function setGridDensity(density: GridDensity): void {
  state.gridDensity = density;
  try {
    localStorage.setItem('tablica_v8_grid_density', density);
  } catch {
    // brak dostępu do localStorage
  }
  runWithViewTransition(() => {
    applyGridDensityUI();
  });
}

export function setGridSort(sort: GridSortMode): void {
  state.gridSort = sort;
  try {
    localStorage.setItem('tablica_v8_grid_sort', sort);
  } catch {
    // brak dostępu do localStorage
  }
  runWithViewTransition(() => {
    renderStationsGrid();
  });
}

export function renderHeaderCountersOnly(): void {
  const stations = state.snapshot.stations;
  const onlineCount = stations.filter((s) => s.online).length;
  if (els.onlineCounter) {
    els.onlineCounter.textContent = `${onlineCount} / ${stations.length}`;
  }

  const raisedStations = stations
    .filter((s) => s.online && s.hand_raised)
    .sort((a, b) => (a.hand_queue_pos ?? 9999) - (b.hand_queue_pos ?? 9999));

  if (els.btnRaisedHandsPill && els.raisedHandsCount) {
    els.raisedHandsCount.textContent = String(raisedStations.length);
    els.btnRaisedHandsPill.hidden = raisedStations.length === 0;
    if (raisedStations.length > 0) {
      const names = raisedStations
        .map((s) => {
          const pos = s.hand_queue_pos ? `#${s.hand_queue_pos} ` : '';
          const note = s.hand_note ? ` (${s.hand_note})` : '';
          return `${pos}${s.name || s.id}${note}`;
        })
        .join(', ');
      els.btnRaisedHandsPill.title = `Podniesiona ręka (${raisedStations.length}): ${names} — kliknij, aby otworzyć kolejkę (Shift+klik: opuść wszystkie)`;
    }
  }
  renderHandsQueuePopover(raisedStations);

  if (state.snapshot.server_version) {
    if (els.serverVersionBadge) {
      els.serverVersionBadge.textContent = `v${state.snapshot.server_version}`;
    }
    if (els.wsStatusPill) {
      const wsLbl = els.wsStatusText?.textContent || 'Połączono';
      els.wsStatusPill.title = `${wsLbl} · v${state.snapshot.server_version}`;
    }
  }

  renderClassPulseBar();
}

export function renderHeaderCounters(): void {
  renderHeaderCountersOnly();
  updateSelectionUI();
}

export function updateLivePreviewToggleUI(): void {
  const btn = els.btnToggleLivePreview;
  if (!btn) return;
  const active = Boolean(state.livePreviewEnabled);
  btn.setAttribute('aria-pressed', active ? 'true' : 'false');
  btn.classList.toggle('is-active', active);
  btn.classList.toggle('is-paused', !active);
  const eyeOpen = btn.querySelector<SVGElement>('.icon-eye-open');
  const eyeClosed = btn.querySelector<SVGElement>('.icon-eye-closed');
  if (eyeOpen) eyeOpen.setAttribute('hidden', '');
  if (eyeOpen && active) eyeOpen.removeAttribute('hidden');
  if (eyeClosed) {
    if (active) eyeClosed.setAttribute('hidden', '');
    else eyeClosed.removeAttribute('hidden');
  }
  if (els.livePreviewLabel) {
    els.livePreviewLabel.textContent = active ? 'Ekrany' : 'Karty';
  }
  btn.title = active
    ? 'Widok: Duże ekrany 16:10 — kliknij, aby przełączyć na Widok Spokojny (wizytówki)'
    : 'Widok Spokojny (wizytówki) — kliknij, aby włączyć podgląd ekranów na żywo';
}

export function setLivePreviewEnabled(enabled: boolean): void {
  state.livePreviewEnabled = Boolean(enabled);
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem('tablica_v7_live_preview_enabled', state.livePreviewEnabled ? '1' : '0');
    }
  } catch {
    // ignoruj brak dostępu do localStorage
  }
  updateLivePreviewToggleUI();
  if (!state.livePreviewEnabled) {
    releaseAllGridCanvases(true);
  }
  gridHooks.onPreviewModeChanged?.();
  syncVisibleStationsToServer(true);
}

export function updateSelectionUI(): void {
  const count = state.selectedIds.size;
  const scopeDesc = getScopeDescription();

  if (els.selectionScopeBadge) {
    els.selectionScopeBadge.textContent = count > 0 ? `${count} zazn. ×` : 'Cała klasa';
    els.selectionScopeBadge.title =
      count > 0 ? 'Kliknij, aby wyczyścić zaznaczenie' : 'Akcje dotyczą całej klasy';
    els.selectionScopeBadge.classList.toggle('has-selection', count > 0);
  }
  if (els.btnSelectNone) {
    els.btnSelectNone.hidden = count === 0;
  }
  const selBar = document.getElementById('selection-action-bar');
  const selCount = document.getElementById('selection-action-count');
  if (selBar) {
    selBar.hidden = count === 0;
  }
  if (selCount) {
    selCount.textContent = `Zaznaczono: ${count}`;
  }
  if (els.dockScopeLabel) {
    els.dockScopeLabel.textContent = `Zakres: ${scopeDesc}`;
  }
  if (els.itSidebarScopeLabel) {
    els.itSidebarScopeLabel.textContent = `Zakres: ${scopeDesc}`;
  }

  for (const tag of document.querySelectorAll<HTMLElement>('[data-scope-tag]')) {
    tag.textContent = count > 0 ? String(count) : '';
    tag.hidden = count === 0;
  }

  for (const [id, refs] of state.cardRefs.entries()) {
    const selected = state.selectedIds.has(id);
    refs.card.classList.toggle('is-selected', selected);
    if (refs.cb.checked !== selected) {
      refs.cb.checked = selected;
    }
  }

  document
    .querySelector('.stations-grid')
    ?.classList.toggle('is-calm-grid', !state.livePreviewEnabled);
  updateClassroomModeUI();
  updateAudioMuteUI();
  updateContentBlockToggleUI();
  updateExamModeToggleUI();
  updateVoiceToggleUI();
  updatePersonalizationToggleUI();
  updateFileLockToggleUI();
}

export function closeAllStationCardMenus(exceptStationId: string | null = null): void {
  for (const [sid, refs] of state.cardRefs.entries()) {
    if (sid === exceptStationId) continue;
    if (!refs.cardMenu.hidden) {
      refs.cardMenu.hidden = true;
    }
    refs.menuBtn.setAttribute('aria-expanded', 'false');
    refs.card.classList.remove('is-menu-open');
  }
}

/* --- Karty stanowisk i układ ławek --- */

export function patchCardChatBadge(stationId: string): void {
  const refs = state.cardRefs.get(stationId);
  const st = state.snapshot.stations.find((s) => s.id === stationId);
  if (!refs || !st) return;
  const unread = Number(st.unread_chat_count || 0);
  refs.chatPill.hidden = unread <= 0;
  if (unread > 0) {
    refs.chatPill.replaceChildren(
      createSvgIcon('messageSquare', 11),
      document.createTextNode(` ${unread}`),
    );
  }
}

export function patchStationCard(refs: StationCardRefs, st: StationSummary): void {
  const selected = state.selectedIds.has(st.id);
  refs.card.classList.toggle('is-selected', selected);
  refs.card.classList.toggle('is-locked', Boolean(st.locked));
  refs.card.classList.toggle('is-hand-raised', Boolean(st.online && st.hand_raised));
  refs.card.classList.toggle('is-moderator', Boolean(st.online && st.is_moderator));
  refs.card.classList.toggle('is-offline', !st.online);
  const isBlanked = Boolean(st.online && st.screen_blanked);
  refs.card.classList.toggle('is-screen-blanked', isBlanked);
  refs.screenBlankedOverlay.hidden = !(isBlanked && !refs.canvas.hidden);
  refs.cb.checked = selected;
  const studentName = st.student_name?.trim() || '';
  const stationLabel = st.name || st.id;
  if (studentName) {
    refs.nameEl.textContent = studentName;
    refs.studentNameEl.textContent = stationLabel;
    refs.studentNameEl.hidden = false;
  } else {
    refs.nameEl.textContent = stationLabel;
    refs.studentNameEl.textContent = '';
    refs.studentNameEl.hidden = true;
  }

  refs.statusPill.className = `mini-pill status-dot-pill ${st.online ? 'is-online' : 'is-offline'}`;
  refs.statusPill.title = st.online ? 'Online' : 'Offline';
  refs.statusText.textContent = st.online ? 'Online' : 'Offline';

  refs.modPill.hidden = !(st.online && st.is_moderator);

  const unread = Number(st.unread_chat_count || 0);
  refs.chatPill.hidden = unread <= 0;
  if (unread > 0) {
    refs.chatPill.replaceChildren(
      createSvgIcon('messageSquare', 11),
      document.createTextNode(` ${unread}`),
    );
  }
  refs.menuModBtn.textContent = st.is_moderator ? 'Odbierz moderatora' : 'Mianuj moderatorem';

  const showHand = Boolean(st.online && st.hand_raised);
  refs.handPill.hidden = !showHand;
  refs.handCornerBadge.hidden = !showHand;
  if (showHand) {
    const pos = st.hand_queue_pos ? `#${st.hand_queue_pos}` : '';
    refs.handPill.replaceChildren(createSvgIcon('hand', 12));
    if (pos) refs.handPill.appendChild(document.createTextNode(` ${pos}`));
    const notePart = st.hand_note ? ` — „${st.hand_note}”` : '';
    refs.handPill.title = `Kolejka ${pos || '#?'}${notePart} — kliknij, aby opuścić (Shift+klik: wiadomość)`;
    refs.handCornerBadge.replaceChildren(
      createSvgIcon('hand', 11),
      document.createTextNode(pos ? ` ${pos}` : ''),
    );
  }

  const note = st.online && st.hand_raised && st.hand_note ? st.hand_note.trim() : '';
  refs.handNoteEl.hidden = !note;
  if (note) {
    const posPrefix = st.hand_queue_pos ? `#${st.hand_queue_pos} ` : '';
    refs.handNoteEl.replaceChildren(
      createSvgIcon('hand', 12),
      document.createTextNode(` ${posPrefix}${note}`),
    );
    refs.handNoteEl.title = note;
  }

  refs.demoPill.hidden = !(st.online && st.demo_mode);
  refs.voicePill.hidden = !(st.online && st.voice_receiving);
  refs.lockPill.hidden = !st.locked;
  refs.examPill.hidden = !(st.online && st.exam_mode);

  const totalSteps = Number(st.steps_total || 0);
  const doneSteps = Number(st.steps_done || 0);
  const showSteps = Boolean(st.online && totalSteps > 0);
  refs.stepsPill.hidden = !showSteps;
  refs.stepsProgressBar.hidden = !showSteps;
  if (showSteps) {
    refs.stepsPill.replaceChildren(
      createSvgIcon('check', 11),
      document.createTextNode(` ${doneSteps}/${totalSteps}`),
    );
    refs.stepsPill.classList.toggle('is-complete', doneSteps >= totalSteps);
    const mask = Number(st.steps_mask ?? 0);
    const segLimit = Math.min(totalSteps, 12);
    if (refs.stepsProgressBar.childElementCount !== segLimit) {
      refs.stepsProgressBar.replaceChildren();
      for (let i = 0; i < segLimit; i += 1) {
        const seg = document.createElement('span');
        seg.className = 'station-step-seg';
        refs.stepsProgressBar.appendChild(seg);
      }
    }
    const segEls = refs.stepsProgressBar.children;
    for (let i = 0; i < segLimit; i += 1) {
      const done = mask > 0 ? ((mask >>> i) & 1) === 1 : i < doneSteps;
      segEls[i]?.classList.toggle('is-done', done);
    }
    const doneNums: number[] = [];
    const pendingNums: number[] = [];
    const limit = Math.min(totalSteps, 32);
    for (let i = 0; i < limit; i += 1) {
      if (((mask >>> i) & 1) === 1) {
        doneNums.push(i + 1);
      } else {
        pendingNums.push(i + 1);
      }
    }
    const maskDetail =
      mask > 0 || pendingNums.length > 0
        ? ` (ukończono: ${doneNums.length > 0 ? doneNums.join(', ') : 'brak'}; pozostało: ${pendingNums.length > 0 ? pendingNums.join(', ') : 'brak'})`
        : '';
    refs.stepsPill.title = `Postęp kroków lekcji: ${doneSteps} z ${totalSteps} wykonanych${maskDetail}`;
  }

  const submittedCount = Number(st.work_submitted_count || 0);
  const showSubmitted = Boolean(st.online && submittedCount > 0);
  refs.submittedPill.hidden = !showSubmitted;
  refs.submittedCornerBadge.hidden = !showSubmitted;
  if (showSubmitted) {
    refs.submittedPill.textContent =
      submittedCount > 1 ? `✓ Oddane (${submittedCount})` : '✓ Oddane';
    refs.submittedPill.title = `Uczeń oddał pracę (${submittedCount}) — kliknij, aby otworzyć zebrane pliki`;
    refs.submittedCornerBadge.textContent = submittedCount > 1 ? `✓ ${submittedCount}` : '✓ Oddane';
  }

  const cpu = Math.max(0, Math.min(100, Math.round(Number(st.cpu_percent || 0))));
  const ram = Math.max(0, Math.min(100, Math.round(Number(st.ram_percent || 0))));
  const userName = st.os_user || 'brak sesji';
  const ipStr = st.ip || '—';
  const diagSummary = `Użytkownik: ${userName} · IP: ${ipStr} · CPU: ${cpu}% · RAM: ${ram}%`;

  const warnReasons: string[] = [];
  if (!st.online) {
    warnReasons.push('Stanowisko offline');
  } else {
    if (!st.helper_connected) warnReasons.push('Brak aktywnej sesji pulpitu');
    if (ram >= 90) warnReasons.push(`Wysokie użycie RAM (${ram}%)`);
  }
  refs.warnPill.hidden = warnReasons.length === 0;
  const warnTitle =
    warnReasons.length > 0 ? `${warnReasons.join(' • ')} (${diagSummary})` : diagSummary;
  refs.warnPill.title = warnTitle;
  refs.warnPill.setAttribute('aria-label', warnTitle);
  refs.nameEl.title = diagSummary;

  if (!st.online || !state.livePreviewEnabled || state.bgStreamPaused) {
    releaseGridCanvas(st.id, !st.online);
  } else if (refs.canvas.hidden) {
    refs.placeholderText.textContent = getGridPlaceholderMessage(st);
  }

  const rawWin = (st.active_window || '').trim();
  const niceWin = rawWin === 'Program Manager' ? 'Pulpit' : rawWin;
  refs.activeWin.textContent = st.online ? niceWin || 'Pulpit' : 'Rozłączono';

  const offtaskMatch =
    st.online && state.offtaskRadarEnabled ? matchOfftaskKeyword(st.active_window) : null;
  refs.card.classList.toggle('is-offtask', Boolean(offtaskMatch));
  refs.offtaskCornerBadge.hidden = !offtaskMatch;
  if (offtaskMatch) {
    refs.offtaskCornerBadge.textContent = `Uwaga: ${offtaskMatch}`;
    refs.offtaskCornerBadge.title = `Radar rozproszenia — okno: ${niceWin || rawWin}`;
  }

  refs.streamBadge.hidden = !(st.online && st.stream_mode === 'focus');
  refs.streamBadge.textContent = st.stream_mode === 'focus' ? 'FOCUS' : '';

  const isLocked = Boolean(st.locked);
  refs.hoverLockBtn.classList.toggle('is-locked-active', isLocked);
  refs.hoverLockBtn.setAttribute('aria-pressed', isLocked ? 'true' : 'false');
  refs.hoverLockBtn.setAttribute('aria-label', `${isLocked ? 'Odblokuj' : 'Zablokuj'} ${st.name}`);
  refs.hoverLockBtn.title = isLocked ? 'Odblokuj ten ekran' : 'Zablokuj ten ekran';
  refs.hoverLockClosedIcon.style.display = isLocked ? 'none' : '';
  refs.hoverLockOpenIcon.style.display = isLocked ? '' : 'none';
  refs.hoverLockLabel.textContent = isLocked ? 'Wznów' : 'Pauza';
}

export function createStationCard(st: StationSummary, draggableMode: boolean): HTMLElement {
  const card = document.createElement('article');
  card.className = 'station-card is-compact';
  card.dataset.stationId = st.id;
  if (draggableMode) {
    card.classList.add('is-draggable');
    card.draggable = true;
    card.addEventListener('dragstart', (e: DragEvent) => {
      state.isDraggingCard = true;
      if (e.dataTransfer) {
        e.dataTransfer.setData('text/plain', st.id);
        e.dataTransfer.effectAllowed = 'move';
      }
    });
    card.addEventListener('dragend', () => {
      state.isDraggingCard = false;
    });
  }

  const head = document.createElement('div');
  head.className = 'station-card-head';

  const titleRow = document.createElement('div');
  titleRow.className = 'station-card-title-row';

  const selectLabel = document.createElement('label');
  selectLabel.className = 'station-select-label';

  const cb = document.createElement('input');
  cb.type = 'checkbox';
  cb.className = 'station-select-cb';
  cb.setAttribute('aria-label', `Zaznacz ${st.name}`);
  cb.addEventListener('change', () => {
    if (cb.checked) {
      state.selectedIds.add(st.id);
    } else {
      state.selectedIds.delete(st.id);
    }
    updateSelectionUI();
  });

  const identity = document.createElement('div');
  identity.className = 'station-identity';
  const nameEl = document.createElement('span');
  nameEl.className = 'station-name';
  const studentNameEl = document.createElement('span');
  studentNameEl.className = 'station-student-name';
  studentNameEl.hidden = true;
  identity.append(nameEl, studentNameEl);
  selectLabel.append(cb, identity);

  const pills = document.createElement('div');
  pills.className = 'station-state-pills';

  const modPill = document.createElement('button');
  modPill.type = 'button';
  modPill.className = 'mini-pill is-moderator';
  modPill.title = 'Uczeń pełni rolę Moderatora — kliknij, aby odebrać rolę';
  modPill.setAttribute('aria-label', 'Odbierz rolę Moderatora temu stanowisku');
  modPill.style.cursor = 'pointer';
  modPill.textContent = 'MOD';
  modPill.hidden = true;
  modPill.addEventListener('click', async (e: MouseEvent) => {
    e.stopPropagation();
    try {
      await apiPost<SetModeratorResponse>('/api/moderator', { station_id: st.id, active: false });
      showToast(`Odebrano rolę Moderatora: ${st.name}`);
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  const chatPill = document.createElement('button');
  chatPill.type = 'button';
  chatPill.className = 'mini-pill is-chat-unread';
  chatPill.title = 'Nieprzeczytane wiadomości czatu — kliknij, aby odpowiedzieć';
  chatPill.setAttribute('aria-label', 'Otwórz czat pomocy z tym uczniem');
  chatPill.style.cursor = 'pointer';
  chatPill.hidden = true;
  chatPill.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    openFocusModal(st.id, false, true);
  });

  const handPill = document.createElement('button');
  handPill.type = 'button';
  handPill.className = 'mini-pill icon-pill is-hand-raised';
  handPill.title = 'Uczeń podniósł rękę — kliknij, aby opuścić (Shift+klik: wyślij wiadomość)';
  handPill.setAttribute('aria-label', 'Opuść podniesioną rękę na tym stanowisku');
  handPill.style.cursor = 'pointer';
  handPill.appendChild(createSvgIcon('hand', 12));
  handPill.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    if (e.shiftKey && els.dialogMessage) {
      state.selectedIds.clear();
      state.selectedIds.add(st.id);
      updateSelectionUI();
      gridHooks.onUpdateTargetSummaries?.();
      els.dialogMessage.showModal();
      return;
    }
    void setHandRaised(false, [st.id]);
  });

  const demoPill = document.createElement('button');
  demoPill.type = 'button';
  demoPill.className = 'mini-pill icon-pill is-demo-mode';
  demoPill.title = 'Pokaz ekranu nauczyciela aktywny — kliknij, aby wyłączyć na tym stanowisku';
  demoPill.setAttribute('aria-label', 'Wyłącz pokaz ekranu nauczyciela na tym stanowisku');
  demoPill.style.cursor = 'pointer';
  demoPill.appendChild(createSvgIcon('monitor', 12));
  demoPill.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    void setDemoMode(false, [st.id]);
  });

  const voicePill = document.createElement('button');
  voicePill.type = 'button';
  voicePill.className = 'mini-pill icon-pill is-voice-live';
  voicePill.title = 'Uczeń słucha mikrofonu nauczyciela — kliknij, aby wyciszyć to stanowisko';
  voicePill.setAttribute('aria-label', 'Wyłącz odbiór głosu na tym stanowisku');
  voicePill.style.cursor = 'pointer';
  voicePill.appendChild(createSvgIcon('headphones', 12));
  voicePill.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    void disableVoiceForStation(st.id);
  });

  const lockPill = document.createElement('button');
  lockPill.type = 'button';
  lockPill.className = 'mini-pill icon-pill is-locked';
  lockPill.title = 'Ekran zablokowany — kliknij, aby odblokować';
  lockPill.setAttribute('aria-label', 'Odblokuj ekran na tym stanowisku');
  lockPill.style.cursor = 'pointer';
  lockPill.appendChild(createSvgIcon('lock', 12));
  lockPill.addEventListener('click', async (e: MouseEvent) => {
    e.stopPropagation();
    try {
      await apiPost<DispatchCountResponse>('/api/lock', {
        station_ids: [st.id],
        active: false,
        message: '',
      });
      showToast(`Odblokowano ${st.name}`);
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  const examPill = document.createElement('button');
  examPill.type = 'button';
  examPill.className = 'mini-pill icon-pill is-exam-mode';
  examPill.title = 'Tryb sprawdzianu aktywny — kliknij, aby wyłączyć';
  examPill.setAttribute('aria-label', 'Wyłącz tryb sprawdzianu na tym stanowisku');
  examPill.style.cursor = 'pointer';
  examPill.appendChild(createSvgIcon('shield', 12));
  examPill.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    void setExamMode(false, [st.id]);
  });

  const stepsPill = document.createElement('span');
  stepsPill.className = 'mini-pill is-steps-progress';
  stepsPill.hidden = true;

  const submittedPill = document.createElement('button');
  submittedPill.type = 'button';
  submittedPill.className = 'mini-pill is-submitted';
  submittedPill.textContent = '✓ Oddane';
  submittedPill.hidden = true;
  submittedPill.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    gridHooks.onOpenCollectDialog?.();
  });

  const warnPill = document.createElement('span');
  warnPill.className = 'mini-pill icon-pill is-warn';
  warnPill.title = 'Problem ze stanowiskiem';
  warnPill.setAttribute('aria-label', 'Problem ze stanowiskiem');
  warnPill.hidden = true;
  warnPill.appendChild(createSvgIcon('alertTriangle', 12));

  const statusPill = document.createElement('span');
  statusPill.className = 'mini-pill status-dot-pill';
  const statusDot = document.createElement('span');
  statusDot.className = 'mini-pill-dot';
  statusDot.setAttribute('aria-hidden', 'true');
  const statusText = document.createElement('span');
  statusText.className = 'visually-hidden';
  statusPill.append(statusDot, statusText);

  pills.append(
    modPill,
    chatPill,
    handPill,
    stepsPill,
    submittedPill,
    demoPill,
    voicePill,
    lockPill,
    examPill,
    warnPill,
  );
  titleRow.append(selectLabel, statusPill);
  head.append(titleRow, pills);

  const screenWrap = document.createElement('div');
  screenWrap.className = 'station-screen-wrap';

  const screenBtn = document.createElement('button');
  screenBtn.type = 'button';
  screenBtn.className = 'station-screen-btn';
  screenBtn.setAttribute('aria-label', `Otwórz podgląd i sterowanie: ${st.name}`);

  const canvas = document.createElement('canvas');
  canvas.className = 'station-screen-canvas';
  canvas.setAttribute('aria-label', `Ekran stanowiska ${st.name}`);
  canvas.hidden = true;

  const placeholder = document.createElement('div');
  placeholder.className = 'station-screen-placeholder';
  const phIcon = createSvgIcon('monitor', 26);
  const placeholderText = document.createElement('span');
  placeholder.append(phIcon, placeholderText);

  const overlay = document.createElement('div');
  overlay.className = 'station-screen-overlay';
  const activeWin = document.createElement('span');
  activeWin.className = 'station-active-win';
  const streamBadge = document.createElement('span');
  streamBadge.className = 'tag-badge';
  overlay.append(activeWin, streamBadge);

  const screenBlankedOverlay = document.createElement('div');
  screenBlankedOverlay.className = 'station-screen-blanked-overlay';
  screenBlankedOverlay.hidden = true;
  const blankedPill = document.createElement('span');
  blankedPill.className = 'station-screen-blanked-pill';
  blankedPill.append(createSvgIcon('moon', 13), document.createTextNode(' Ekran wygaszony'));
  screenBlankedOverlay.appendChild(blankedPill);

  screenBtn.append(canvas, placeholder, screenBlankedOverlay, overlay);
  screenBtn.addEventListener('click', () => {
    closeAllStationCardMenus();
    openFocusModal(st.id, false);
  });

  const hoverActions = document.createElement('div');
  hoverActions.className = 'station-hover-actions';

  const hoverLockBtn = document.createElement('button');
  hoverLockBtn.type = 'button';
  hoverLockBtn.className = 'station-hover-btn';
  hoverLockBtn.setAttribute('aria-pressed', 'false');
  hoverLockBtn.setAttribute('aria-label', `Zablokuj ${st.name}`);
  hoverLockBtn.title = 'Zablokuj ten ekran';
  const hoverLockClosedIcon = createSvgIcon('lock', 12);
  const hoverLockOpenIcon = createSvgIcon('unlock', 12);
  hoverLockOpenIcon.style.display = 'none';
  const hoverLockLabel = document.createElement('span');
  hoverLockLabel.textContent = 'Pauza';
  hoverLockBtn.append(hoverLockClosedIcon, hoverLockOpenIcon, hoverLockLabel);
  hoverLockBtn.addEventListener('click', async (e: MouseEvent) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    const current = state.snapshot.stations.find((x) => x.id === st.id);
    const nextLocked = !(current && current.locked);
    try {
      await apiPost<DispatchCountResponse>('/api/lock', {
        station_ids: [st.id],
        active: nextLocked,
        message: nextLocked ? state.lastLockMessage : '',
      });
      showToast(`${nextLocked ? 'Zablokowano' : 'Odblokowano'} ${st.name}`);
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  const hoverMsgBtn = document.createElement('button');
  hoverMsgBtn.type = 'button';
  hoverMsgBtn.className = 'station-hover-btn';
  hoverMsgBtn.setAttribute('aria-label', `Wiadomość do ${st.name}`);
  hoverMsgBtn.title = 'Wyślij dyskretną wiadomość lub pochwałę';
  hoverMsgBtn.append(createSvgIcon('send', 12));
  const hoverMsgLbl = document.createElement('span');
  hoverMsgLbl.textContent = 'Info';
  hoverMsgBtn.appendChild(hoverMsgLbl);
  hoverMsgBtn.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    state.selectedIds.clear();
    state.selectedIds.add(st.id);
    updateSelectionUI();
    gridHooks.onUpdateTargetSummaries?.();
    els.dialogMessage?.showModal();
  });

  const menuBtn = document.createElement('button');
  menuBtn.type = 'button';
  menuBtn.className = 'station-head-menu-btn';
  menuBtn.setAttribute('aria-label', `Więcej akcji: ${st.name}`);
  menuBtn.setAttribute('aria-expanded', 'false');
  menuBtn.title = 'Menu stanowiska (Diagnostyka, Zasilanie)';
  menuBtn.appendChild(createSvgIcon('moreHorizontal', 14));

  const cardMenu = document.createElement('div');
  cardMenu.className = 'station-card-menu';
  cardMenu.setAttribute('role', 'menu');
  cardMenu.hidden = true;

  const menuDiagBtn = document.createElement('button');
  menuDiagBtn.type = 'button';
  menuDiagBtn.className = 'station-card-menu-item';
  menuDiagBtn.setAttribute('role', 'menuitem');
  menuDiagBtn.textContent = 'Diagnostyka i terminal >_';
  menuDiagBtn.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    openFocusModal(st.id, true);
  });

  const menuPowerBtn = document.createElement('button');
  menuPowerBtn.type = 'button';
  menuPowerBtn.className = 'station-card-menu-item';
  menuPowerBtn.setAttribute('role', 'menuitem');
  menuPowerBtn.textContent = 'Zasilanie...';
  menuPowerBtn.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    state.selectedIds.clear();
    state.selectedIds.add(st.id);
    updateSelectionUI();
    gridHooks.onUpdateTargetSummaries?.();
    els.dialogPower?.showModal();
  });

  const menuModBtn = document.createElement('button');
  menuModBtn.type = 'button';
  menuModBtn.className = 'station-card-menu-item';
  menuModBtn.setAttribute('role', 'menuitem');
  menuModBtn.textContent = st.is_moderator ? 'Odbierz moderatora' : 'Mianuj moderatorem';
  menuModBtn.addEventListener('click', async (e: MouseEvent) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    const current = state.snapshot.stations.find((x) => x.id === st.id);
    const nextActive = !(current && current.is_moderator);
    try {
      await apiPost<SetModeratorResponse>('/api/moderator', {
        station_id: st.id,
        active: nextActive,
        open_now: true,
      });
      showToast(
        nextActive ? `Nadano rolę Moderatora: ${st.name}` : `Odebrano rolę Moderatora: ${st.name}`,
        'success',
      );
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  const menuRenameStudentBtn = document.createElement('button');
  menuRenameStudentBtn.type = 'button';
  menuRenameStudentBtn.className = 'station-card-menu-item';
  menuRenameStudentBtn.textContent = 'Ustaw imię ucznia';
  menuRenameStudentBtn.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    gridHooks.onRenameStudent?.(st.id);
  });

  cardMenu.append(menuDiagBtn, menuRenameStudentBtn, menuModBtn, menuPowerBtn);

  menuBtn.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    const willOpen = cardMenu.hidden;
    closeAllStationCardMenus(willOpen ? st.id : null);
    cardMenu.hidden = !willOpen;
    menuBtn.setAttribute('aria-expanded', willOpen ? 'true' : 'false');
    card.classList.toggle('is-menu-open', willOpen);
  });

  const handNoteEl = document.createElement('div');
  handNoteEl.className = 'station-hand-note';
  handNoteEl.hidden = true;

  const hoverPraiseBtn = document.createElement('button');
  hoverPraiseBtn.type = 'button';
  hoverPraiseBtn.className = 'station-hover-btn is-praise-btn';
  hoverPraiseBtn.setAttribute('aria-label', `Wyślij pochwałę do ${st.name}`);
  hoverPraiseBtn.title = 'Wyślij szybką pochwałę (1 kliknięcie)';
  hoverPraiseBtn.appendChild(createSvgIcon('sparkles', 12));
  const hoverPraiseLbl = document.createElement('span');
  hoverPraiseLbl.textContent = 'Brawo';
  hoverPraiseBtn.appendChild(hoverPraiseLbl);
  hoverPraiseBtn.addEventListener('click', async (e: MouseEvent) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    try {
      await apiPost<DispatchCountResponse>('/api/message', {
        station_ids: [st.id],
        message: 'Świetna robota! Tak trzymaj.',
        duration_secs: 6,
      });
      showToast(`Wysłano pochwałę do ${st.name}`, 'success');
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  const cornerBadges = document.createElement('div');
  cornerBadges.className = 'station-corner-badges';
  const handCornerBadge = document.createElement('span');
  handCornerBadge.className = 'station-hand-corner';
  handCornerBadge.hidden = true;
  const submittedCornerBadge = document.createElement('span');
  submittedCornerBadge.className = 'station-submitted-corner';
  submittedCornerBadge.hidden = true;
  const offtaskCornerBadge = document.createElement('span');
  offtaskCornerBadge.className = 'station-corner-badge is-offtask';
  offtaskCornerBadge.hidden = true;
  cornerBadges.append(handCornerBadge, submittedCornerBadge, offtaskCornerBadge);

  const stepsProgressBar = document.createElement('div');
  stepsProgressBar.className = 'station-steps-bar';
  stepsProgressBar.hidden = true;

  hoverActions.append(hoverPraiseBtn, hoverLockBtn, hoverMsgBtn);
  screenWrap.append(screenBtn, cornerBadges, hoverActions, stepsProgressBar);

  const compactFocusBtn = document.createElement('button');
  compactFocusBtn.type = 'button';
  compactFocusBtn.className = 'station-compact-focus-btn';
  compactFocusBtn.setAttribute('aria-label', `Podgląd ekranu: ${st.name}`);
  compactFocusBtn.title = 'Otwórz podgląd na żywo (Focus)';
  compactFocusBtn.appendChild(createSvgIcon('eye', 13));
  compactFocusBtn.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    openFocusModal(st.id, false);
  });

  const headMenuWrap = document.createElement('div');
  headMenuWrap.className = 'station-head-menu-wrap';
  headMenuWrap.append(menuBtn, cardMenu);
  titleRow.append(compactFocusBtn, headMenuWrap);

  card.append(screenWrap, head, handNoteEl);

  const refs: StationCardRefs = {
    card,
    cb,
    nameEl,
    studentNameEl,
    statusPill,
    statusText,
    modPill,
    chatPill,
    menuModBtn,
    menuRenameStudentBtn,
    handPill,
    handNoteEl,
    demoPill,
    voicePill,
    lockPill,
    examPill,
    stepsPill,
    submittedPill,
    warnPill,
    canvas,
    placeholder,
    placeholderText,
    activeWin,
    streamBadge,
    screenBlankedOverlay,
    hoverLockBtn,
    hoverLockClosedIcon,
    hoverLockOpenIcon,
    hoverLockLabel,
    hoverMsgBtn,
    hoverPraiseBtn,
    stepsProgressBar,
    handCornerBadge,
    submittedCornerBadge,
    offtaskCornerBadge,
    compactFocusBtn,
    menuBtn,
    cardMenu,
  };
  state.cardRefs.set(st.id, refs);
  patchStationCard(refs, st);
  return card;
}

export function getFilteredStations(): StationSummary[] {
  const all = state.snapshot.stations;
  const q = state.filterQuery.trim().toLowerCase();
  let filtered = q
    ? all.filter((st) => {
        return (
          st.name.toLowerCase().includes(q) ||
          (st.student_name || '').toLowerCase().includes(q) ||
          st.hostname.toLowerCase().includes(q) ||
          st.ip.toLowerCase().includes(q) ||
          st.os_user.toLowerCase().includes(q) ||
          st.active_window.toLowerCase().includes(q)
        );
      })
    : all.slice();

  if (state.offtaskFilterOnly && state.offtaskRadarEnabled) {
    const onlyOfftask = filtered.filter(
      (st) => st.online && Boolean(matchOfftaskKeyword(st.active_window)),
    );
    if (onlyOfftask.length > 0) {
      filtered = onlyOfftask;
    } else {
      state.offtaskFilterOnly = false;
    }
  }

  const labelOf = (s: StationSummary): string =>
    (s.student_name?.trim() || s.name || s.id).toLowerCase();
  filtered.sort((a, b) => {
    if (a.online !== b.online) return a.online ? -1 : 1;
    if (state.gridSort === 'offtask' && a.online) {
      const aOff = Boolean(matchOfftaskKeyword(a.active_window));
      const bOff = Boolean(matchOfftaskKeyword(b.active_window));
      if (aOff !== bOff) return aOff ? -1 : 1;
      if (a.hand_raised !== b.hand_raised) return a.hand_raised ? -1 : 1;
    } else if (state.gridSort === 'priority' && a.online) {
      if (a.hand_raised !== b.hand_raised) return a.hand_raised ? -1 : 1;
      if (a.hand_raised && b.hand_raised) {
        const diff = (a.hand_queue_pos ?? 9999) - (b.hand_queue_pos ?? 9999);
        if (diff !== 0) return diff;
      }
      const aUnread = Number(a.unread_chat_count || 0) > 0;
      const bUnread = Number(b.unread_chat_count || 0) > 0;
      if (aUnread !== bUnread) return aUnread ? -1 : 1;
    } else if (state.gridSort === 'steps' && a.online) {
      const aHas = Number(a.steps_total || 0) > 0;
      const bHas = Number(b.steps_total || 0) > 0;
      if (aHas !== bHas) return aHas ? -1 : 1;
      if (aHas && bHas) {
        const diff = Number(a.steps_done || 0) - Number(b.steps_done || 0);
        if (diff !== 0) return diff;
      }
    }
    return labelOf(a).localeCompare(labelOf(b), 'pl');
  });
  return filtered;
}

function renderRowSelectButtons(
  rows: number,
  cols: number,
  slotAssignmentMap: Map<string, StationSummary>,
): void {
  if (!els.rowSelectBar) return;
  els.rowSelectBar.replaceChildren();
  for (let r = 0; r < rows; r += 1) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'btn btn-xs btn-secondary';
    btn.textContent = `Rząd ${r + 1}`;
    btn.title = `Zaznacz wszystkie stanowiska w rzędzie ${r + 1} (przytrzymaj Shift, aby dodać)`;
    btn.addEventListener('click', (e: MouseEvent) => {
      if (!e.shiftKey) {
        state.selectedIds.clear();
      }
      let added = 0;
      for (let c = 0; c < cols; c += 1) {
        const st = slotAssignmentMap.get(`${r}:${c}`);
        if (st) {
          state.selectedIds.add(st.id);
          added += 1;
        }
      }
      updateSelectionUI();
      if (added === 0) {
        showToast(`Rząd ${r + 1} jest pusty.`);
      }
    });
    els.rowSelectBar.appendChild(btn);
  }
}

export function ensureGridObserver(): IntersectionObserver | null {
  if (state.gridObserver || typeof IntersectionObserver !== 'function') {
    return state.gridObserver;
  }
  state.gridObserver = new IntersectionObserver(
    (entries) => {
      let changed = false;
      for (const entry of entries) {
        const target = entry.target as HTMLElement;
        const sid = target.dataset.stationId;
        if (!sid) continue;
        if (entry.isIntersecting) {
          if (!state.visibleStationIds.has(sid)) {
            state.visibleStationIds.add(sid);
            changed = true;
          }
        } else if (state.visibleStationIds.delete(sid)) {
          changed = true;
        }
      }
      if (changed) {
        scheduleVisibleStationsSync();
      }
    },
    { rootMargin: '180px 0px', threshold: 0.01 },
  );
  return state.gridObserver;
}

export function scheduleVisibleStationsSync(): void {
  if (state.visibleSyncTimer) {
    window.clearTimeout(state.visibleSyncTimer);
  }
  state.visibleSyncTimer = window.setTimeout(() => {
    state.visibleSyncTimer = 0;
    syncVisibleStationsToServer(false);
  }, 150);
}

export function syncVisibleStationsToServer(force = false): void {
  if (!state.ws || state.ws.readyState !== WebSocket.OPEN) return;
  if (
    (!state.livePreviewEnabled || (document.hidden && state.bgStreamPaused)) &&
    !state.focusStationId
  ) {
    const pausedKey = '__PAUSED__';
    if (force || state.lastSentVisibleKey !== pausedKey) {
      state.lastSentVisibleKey = pausedKey;
      sendWs({ type: 'set_visible_stations', station_ids: ['__paused__'] });
    }
    return;
  }

  const onlineSet = new Set(state.snapshot.stations.filter((s) => s.online).map((s) => s.id));
  if (onlineSet.size === 0) return;

  const renderedOnline = Array.from(state.cardRefs.keys())
    .filter((id) => onlineSet.has(id))
    .sort();
  if (renderedOnline.length === 0) {
    const pausedKey = '__PAUSED__';
    if (force || state.lastSentVisibleKey !== pausedKey) {
      state.lastSentVisibleKey = pausedKey;
      sendWs({ type: 'set_visible_stations', station_ids: ['__paused__'] });
    }
    return;
  }

  let payloadIds: string[];
  let key: string;
  const hasFilter = Boolean(state.filterQuery.trim());
  if (onlineSet.size <= 12 && !hasFilter) {
    payloadIds = renderedOnline;
    key = renderedOnline.join(',');
  } else {
    const visibleOnline = Array.from(state.visibleStationIds)
      .filter((id) => onlineSet.has(id) && state.cardRefs.has(id))
      .sort();
    if (visibleOnline.length === 0) {
      payloadIds = hasFilter ? renderedOnline : ['__paused__'];
      key = hasFilter ? renderedOnline.join(',') : '__PAUSED__';
    } else {
      payloadIds = visibleOnline;
      key = visibleOnline.join(',');
    }
  }

  if (!force && key === state.lastSentVisibleKey) {
    return;
  }
  state.lastSentVisibleKey = key;
  sendWs({ type: 'set_visible_stations', station_ids: payloadIds });
}

export function renderStationsGrid(): void {
  if (els.btnToggleLayoutMode) {
    els.btnToggleLayoutMode.classList.toggle('is-active', state.deskMapMode);
    els.btnToggleLayoutMode.setAttribute('aria-pressed', state.deskMapMode ? 'true' : 'false');
    els.btnToggleLayoutMode.title = state.deskMapMode ? 'Widok siatki' : 'Układ ławek';
  }
  if (els.layoutModeBtnText) {
    els.layoutModeBtnText.textContent = state.deskMapMode ? 'Widok siatki' : 'Układ ławek';
  }

  const allStations = state.snapshot.stations;
  const hasAllStations = allStations.length > 0;
  if (els.emptyPairingCard) els.emptyPairingCard.hidden = hasAllStations;
  if (els.stationsStage) els.stationsStage.hidden = !hasAllStations;

  if (state.gridObserver) {
    state.gridObserver.disconnect();
  }
  state.visibleStationIds.clear();
  state.cardRefs.clear();
  if (els.stationsContainer) {
    els.stationsContainer.replaceChildren();
  }

  if (!hasAllStations) {
    if (els.layoutToolbar) els.layoutToolbar.hidden = true;
    if (els.teacherDeskBanner) els.teacherDeskBanner.hidden = true;
    return;
  }

  const filtered = getFilteredStations();
  const filteredIds = new Set(filtered.map((s) => s.id));
  const obs = ensureGridObserver();

  if (!state.deskMapMode) {
    els.stationsContainer?.classList.remove('is-desk-map');
    if (els.layoutToolbar) els.layoutToolbar.hidden = true;
    if (els.teacherDeskBanner) els.teacherDeskBanner.hidden = true;
    if (els.workspaceToolbar) els.workspaceToolbar.hidden = false;
    if (els.gridSortSelect) els.gridSortSelect.value = state.gridSort;
    applyGridDensityUI();

    for (const st of filtered) {
      const card = createStationCard(st, false);
      els.stationsContainer?.appendChild(card);
      obs?.observe(card);
    }
    redrawCachedGridCanvases();
    scheduleVisibleStationsSync();
    return;
  }

  els.stationsContainer?.classList.add('is-desk-map');
  if (els.layoutToolbar) els.layoutToolbar.hidden = false;
  if (els.teacherDeskBanner) els.teacherDeskBanner.hidden = false;

  const layout = state.snapshot.layout;
  const rows = Math.max(1, Math.min(10, Number(els.layoutRows?.value) || layout.rows || 4));
  const cols = Math.max(1, Math.min(10, Number(els.layoutCols?.value) || layout.cols || 5));
  if (els.layoutRows) els.layoutRows.value = String(rows);
  if (els.layoutCols) els.layoutCols.value = String(cols);
  els.stationsContainer?.style.setProperty('--desk-cols', String(cols));

  const mergedPlacements = { ...layout.placements, ...state.draftPlacements };
  const slotToStation = new Map<string, StationSummary>();
  const unplaced: StationSummary[] = [];

  for (const st of allStations) {
    const slot = mergedPlacements[st.id] ?? st.desk_slot;
    if (
      slot &&
      slot.row >= 0 &&
      slot.row < rows &&
      slot.col >= 0 &&
      slot.col < cols &&
      !slotToStation.has(`${slot.row}:${slot.col}`)
    ) {
      slotToStation.set(`${slot.row}:${slot.col}`, st);
    } else {
      unplaced.push(st);
    }
  }

  const visibleSlotMap = new Map<string, StationSummary>();

  for (let r = 0; r < rows; r += 1) {
    for (let c = 0; c < cols; c += 1) {
      const slotEl = document.createElement('div');
      slotEl.className = 'desk-slot';
      slotEl.dataset.row = String(r);
      slotEl.dataset.col = String(c);

      let occupant = slotToStation.get(`${r}:${c}`);
      if (!occupant && unplaced.length > 0) {
        occupant = unplaced.shift();
        if (occupant) {
          slotToStation.set(`${r}:${c}`, occupant);
          state.draftPlacements[occupant.id] = { row: r, col: c };
        }
      }

      if (occupant && filteredIds.has(occupant.id)) {
        visibleSlotMap.set(`${r}:${c}`, occupant);
        slotEl.classList.add('is-occupied');
        const card = createStationCard(occupant, true);
        slotEl.appendChild(card);
        obs?.observe(card);
      } else {
        const lbl = document.createElement('span');
        lbl.className = 'desk-empty-label';
        lbl.textContent = occupant
          ? `${occupant.name} (ukryte filtrem)`
          : `Ławka R${r + 1} • M${c + 1}`;
        slotEl.appendChild(lbl);
      }

      slotEl.addEventListener('dragover', (e: DragEvent) => {
        e.preventDefault();
        slotEl.classList.add('is-drag-over');
      });

      slotEl.addEventListener('dragleave', () => {
        slotEl.classList.remove('is-drag-over');
      });

      slotEl.addEventListener('drop', (e: DragEvent) => {
        e.preventDefault();
        slotEl.classList.remove('is-drag-over');
        state.isDraggingCard = false;
        const draggedId = e.dataTransfer?.getData('text/plain') ?? '';
        if (!draggedId) return;

        const targetRow = Number(slotEl.dataset.row);
        const targetCol = Number(slotEl.dataset.col);
        const currentPlacements = {
          ...state.snapshot.layout.placements,
          ...state.draftPlacements,
        };

        const prevSlot = currentPlacements[draggedId];
        for (const [otherId, s] of Object.entries(currentPlacements)) {
          if (otherId !== draggedId && s.row === targetRow && s.col === targetCol) {
            if (prevSlot) {
              currentPlacements[otherId] = { ...prevSlot };
            } else {
              delete currentPlacements[otherId];
            }
          }
        }
        currentPlacements[draggedId] = { row: targetRow, col: targetCol };
        state.draftPlacements = currentPlacements;
        renderStationsGrid();
      });

      els.stationsContainer?.appendChild(slotEl);
    }
  }

  renderRowSelectButtons(rows, cols, visibleSlotMap);
  redrawCachedGridCanvases();
  scheduleVisibleStationsSync();
}

/* --- Zaznaczanie prostokątem myszy (Marquee Selection) --- */

export function setupMarqueeSelection(): void {
  const stage = els.stationsStage;
  const marqueeBox = els.marqueeBox;
  if (!stage || !marqueeBox) return;

  let active = false;
  let movedBeyondThreshold = false;
  let startX = 0;
  let startY = 0;
  let baseSelection = new Set<string>();

  const isInteractiveTarget = (target: EventTarget | null): boolean => {
    if (!(target instanceof Element)) return false;
    return Boolean(target.closest('.station-card, button, input, select, textarea, a, label'));
  };

  stage.addEventListener('pointerdown', (e: PointerEvent) => {
    if (e.button !== 0) return;
    if (state.isDraggingCard || isInteractiveTarget(e.target)) return;

    const stageRect = stage.getBoundingClientRect();
    startX = e.clientX - stageRect.left;
    startY = e.clientY - stageRect.top;
    active = true;
    movedBeyondThreshold = false;
    baseSelection = e.shiftKey || e.ctrlKey || e.metaKey ? new Set(state.selectedIds) : new Set();

    stage.setPointerCapture(e.pointerId);
  });

  stage.addEventListener('pointermove', (e: PointerEvent) => {
    if (!active) return;

    const stageRect = stage.getBoundingClientRect();
    const curX = Math.max(0, Math.min(stageRect.width, e.clientX - stageRect.left));
    const curY = Math.max(0, Math.min(stageRect.height, e.clientY - stageRect.top));

    const left = Math.min(startX, curX);
    const top = Math.min(startY, curY);
    const width = Math.abs(curX - startX);
    const height = Math.abs(curY - startY);

    if (width < 6 && height < 6) {
      return;
    }

    movedBeyondThreshold = true;
    stage.classList.add('is-marquee');
    marqueeBox.hidden = false;
    marqueeBox.style.left = `${left}px`;
    marqueeBox.style.top = `${top}px`;
    marqueeBox.style.width = `${width}px`;
    marqueeBox.style.height = `${height}px`;

    const selClientLeft = stageRect.left + left;
    const selClientTop = stageRect.top + top;
    const selClientRight = selClientLeft + width;
    const selClientBottom = selClientTop + height;

    const next = new Set(baseSelection);
    for (const [id, refs] of state.cardRefs.entries()) {
      const r = refs.card.getBoundingClientRect();
      const intersects = !(
        r.right < selClientLeft ||
        r.left > selClientRight ||
        r.bottom < selClientTop ||
        r.top > selClientBottom
      );
      if (intersects) {
        next.add(id);
      }
    }

    state.selectedIds = next;
    updateSelectionUI();
  });

  const finishMarquee = (e: PointerEvent): void => {
    if (!active) return;
    active = false;
    if (
      !movedBeyondThreshold &&
      !(e.shiftKey || e.ctrlKey || e.metaKey) &&
      state.selectedIds.size > 0
    ) {
      state.selectedIds.clear();
      updateSelectionUI();
    }
    stage.classList.remove('is-marquee');
    marqueeBox.hidden = true;
    if (stage.hasPointerCapture(e.pointerId)) {
      stage.releasePointerCapture(e.pointerId);
    }
  };

  stage.addEventListener('pointerup', finishMarquee);
  stage.addEventListener('pointercancel', finishMarquee);
}
