import { apiPost, getErrorMessage, getTargetStationIds, showToast } from '../net/http';
import { els, state } from '../state/store';
import type {
  CheckinResponse,
  ClassroomPoll,
  LessonTimerState,
  PollOption,
  PollPresetKind,
  PollResponse,
  StationSummary,
  TimerActionKind,
  TimerActionRequest,
  TimerFinishAction,
  TimerResponse,
} from '../types/protocol';
import { openFocusModal } from './focus';
import { renderClassPulseBar, renderStationsGrid, updateSelectionUI } from './grid';

const POLL_PRESETS: Record<
  Exclude<PollPresetKind, 'custom'>,
  { question: string; options: string[] }
> = {
  thermometer: {
    question: 'Czy rozumiesz bieżące zadanie?',
    options: ['Rozumiem', 'Trochę się gubię', 'Potrzebuję pomocy'],
  },
  yes_no: {
    question: 'Czy udało się ukończyć zadanie?',
    options: ['Tak', 'Nie'],
  },
  abcd: {
    question: 'Wybierz poprawną odpowiedź:',
    options: ['A', 'B', 'C', 'D'],
  },
};

export function formatTimerMmSs(totalSecs: number): string {
  const clamped = Math.max(0, Math.floor(totalSecs));
  const mins = Math.floor(clamped / 60);
  const secs = clamped % 60;
  return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
}

export function computeTimerRemainingSecs(timer: LessonTimerState | null | undefined): number {
  if (!timer || !timer.active) return 0;
  if (timer.paused) {
    return Math.max(0, Math.floor(timer.remaining_secs));
  }
  if (timer.ends_at_ms > 0) {
    return Math.max(0, Math.ceil((timer.ends_at_ms - Date.now()) / 1000));
  }
  return Math.max(0, Math.floor(timer.remaining_secs));
}

export function syncTimerFinishSubpathVisibility(): void {
  if (!els.timerFinishAction || !els.timerCollectSubpathWrap) return;
  const action = els.timerFinishAction.value as TimerFinishAction;
  els.timerCollectSubpathWrap.hidden = action !== 'collect_files';
}

export function updateTimerUI(): void {
  const timer = state.snapshot.lesson_timer ?? null;
  const active = Boolean(timer && timer.active);
  const paused = Boolean(timer && timer.paused);
  const remaining = computeTimerRemainingSecs(timer);

  if (els.btnOpenTimer) {
    els.btnOpenTimer.classList.toggle('is-active', active);
    els.btnOpenTimer.classList.toggle('is-warning', active && !paused && remaining <= 60);
    els.btnOpenTimer.setAttribute('aria-pressed', active ? 'true' : 'false');
  }
  if (els.timerBtnLabel) {
    if (active) {
      const pauseSuffix = paused ? ' (pauza)' : '';
      els.timerBtnLabel.textContent = `${formatTimerMmSs(remaining)}${pauseSuffix}`;
    } else {
      els.timerBtnLabel.textContent = 'Minutnik';
    }
  }

  if (els.timerDisplay) {
    if (active) {
      els.timerDisplay.textContent = formatTimerMmSs(remaining);
      els.timerDisplay.classList.toggle('is-warning', !paused && remaining <= 60);
      els.timerDisplay.classList.toggle('is-paused', paused);
    } else {
      const minsVal = Number.parseInt(els.timerMinutesInput?.value || '15', 10);
      const safeMins = Number.isFinite(minsVal) && minsVal >= 1 ? Math.min(90, minsVal) : 15;
      els.timerDisplay.textContent = formatTimerMmSs(safeMins * 60);
      els.timerDisplay.classList.remove('is-warning', 'is-paused');
    }
  }

  if (els.btnTimerPause) {
    els.btnTimerPause.disabled = !active;
    els.btnTimerPause.textContent = paused ? 'Wznów' : 'Pauza';
  }
  if (els.btnTimerPlusMin) {
    els.btnTimerPlusMin.disabled = !active;
  }
  if (els.btnTimerStop) {
    els.btnTimerStop.disabled = !active;
  }
  if (els.btnTimerStart) {
    els.btnTimerStart.textContent = active ? 'Restartuj' : 'Start';
  }
  renderClassPulseBar();
}

export function ensureTimerTickRunning(): void {
  const timer = state.snapshot.lesson_timer ?? null;
  const shouldTick = Boolean(timer && timer.active && !timer.paused);

  if (shouldTick && !state.timerTickInterval) {
    state.timerTickInterval = window.setInterval(() => {
      updateTimerUI();
      const cur = state.snapshot.lesson_timer;
      if (!cur || !cur.active || cur.paused) {
        if (state.timerTickInterval) {
          window.clearInterval(state.timerTickInterval);
          state.timerTickInterval = 0;
        }
      }
    }, 1000);
  } else if (!shouldTick && state.timerTickInterval) {
    window.clearInterval(state.timerTickInterval);
    state.timerTickInterval = 0;
  }
}

export function openTimerDialog(): void {
  const timer = state.snapshot.lesson_timer ?? null;
  if (timer && timer.active) {
    if (els.timerMinutesInput) {
      const mins = Math.max(1, Math.round((timer.duration_secs || 900) / 60));
      els.timerMinutesInput.value = String(mins);
    }
    if (els.timerLabelInput && timer.label) {
      els.timerLabelInput.value = timer.label;
    }
    if (els.timerFinishAction) {
      els.timerFinishAction.value = timer.on_finish || 'none';
    }
    if (els.timerCollectSubpathInput) {
      els.timerCollectSubpathInput.value = timer.collect_subpath || '';
    }
  }
  syncTimerFinishSubpathVisibility();
  updateTimerUI();
  els.dialogTimer?.showModal();
}

export async function sendTimerAction(
  action: TimerActionKind,
  overrides: Partial<TimerActionRequest> = {},
): Promise<void> {
  const minsRaw = Number.parseInt(els.timerMinutesInput?.value || '15', 10);
  const mins = Number.isFinite(minsRaw) ? Math.max(1, Math.min(90, minsRaw)) : 15;
  const finishAction = (els.timerFinishAction?.value || 'none') as TimerFinishAction;

  try {
    const res = await apiPost<TimerResponse>('/api/timer', {
      action,
      ...(action === 'start'
        ? {
            duration_secs: overrides.duration_secs ?? mins * 60,
            label: overrides.label ?? (els.timerLabelInput?.value.trim() || 'Czas pracy'),
            on_finish: overrides.on_finish ?? finishAction,
            collect_subpath:
              overrides.collect_subpath ?? (els.timerCollectSubpathInput?.value.trim() || ''),
          }
        : {}),
      ...(action === 'add_seconds' ? { delta_secs: overrides.delta_secs ?? 60 } : {}),
    });
    state.snapshot.lesson_timer = res.timer;
    updateTimerUI();
    ensureTimerTickRunning();

    if (action === 'start' && (res.outdated_stations?.length ?? 0) > 0) {
      showToast(
        `Minutnik uruchomiony. Starsze agenty (${res.outdated_stations?.length ?? 0}) bez HUD minutnika.`,
        'info',
      );
    } else if (action === 'start') {
      showToast('Minutnik lekcyjny uruchomiony', 'success');
    } else if (action === 'stop') {
      showToast('Minutnik zatrzymany', 'info');
    }
  } catch (err) {
    showToast(`Błąd minutnika: ${getErrorMessage(err)}`, 'error');
  }
}

/* --- Ankieta / Termometr zrozumienia --- */

function stationDisplayLabel(stationId: string): string {
  const st = state.snapshot.stations.find((item) => item.id === stationId);
  if (!st) return stationId;
  const student = st.student_name?.trim();
  const name = st.name || st.id;
  return student ? `${student} (${name})` : name;
}

export function renderPollResults(): void {
  const poll: ClassroomPoll | null = state.snapshot.active_poll ?? null;
  if (!poll || !els.pollResultsBars) return;

  if (els.pollResultsQuestion) {
    els.pollResultsQuestion.textContent = poll.question;
  }

  const onlineCount = state.snapshot.stations.filter((st) => st.online).length;
  const totalVotes = Object.keys(poll.responses || {}).length;
  if (els.pollResultsMeta) {
    const stateLabel = poll.active ? 'Trwa zbieranie odpowiedzi' : 'Ankieta zakończona';
    els.pollResultsMeta.textContent = `${stateLabel} • ${totalVotes}/${Math.max(onlineCount, totalVotes)} głosów`;
  }
  if (els.btnPollStop) {
    els.btnPollStop.disabled = !poll.active;
  }

  const votersByOption = new Map<string, string[]>();
  for (const opt of poll.options) {
    votersByOption.set(opt.id, []);
  }
  for (const [stationId, optionId] of Object.entries(poll.responses || {})) {
    const list = votersByOption.get(optionId);
    if (list) list.push(stationId);
  }

  els.pollResultsBars.replaceChildren();
  for (let idx = 0; idx < poll.options.length; idx++) {
    const opt = poll.options[idx];
    if (!opt) continue;
    const voters = votersByOption.get(opt.id) ?? [];
    const pct = totalVotes > 0 ? Math.round((voters.length / totalVotes) * 100) : 0;

    const row = document.createElement('div');
    row.className = `poll-result-row poll-tone-${idx % 4}`;

    const head = document.createElement('div');
    head.className = 'poll-result-head';

    const labelEl = document.createElement('strong');
    labelEl.textContent = opt.label;

    const headRight = document.createElement('div');
    headRight.className = 'poll-result-head-right';

    const countEl = document.createElement('span');
    countEl.className = 'poll-result-count';
    countEl.textContent = `${voters.length} (${pct}%)`;
    headRight.appendChild(countEl);

    if (voters.length > 0) {
      const btnSelectGroup = document.createElement('button');
      btnSelectGroup.type = 'button';
      btnSelectGroup.className = 'btn btn-xs btn-secondary btn-pill';
      btnSelectGroup.textContent = 'Zaznacz tę grupę';
      btnSelectGroup.addEventListener('click', () => {
        state.selectedIds.clear();
        for (const sid of voters) {
          state.selectedIds.add(sid);
        }
        renderStationsGrid();
        updateSelectionUI();
        els.dialogPoll?.close();
        showToast(`Zaznaczono ${voters.length} stanowisk dla odpowiedzi „${opt.label}”`, 'info');
      });
      headRight.appendChild(btnSelectGroup);
    }

    head.append(labelEl, headRight);

    const track = document.createElement('div');
    track.className = 'poll-bar-track';
    const fill = document.createElement('div');
    fill.className = 'poll-bar-fill';
    fill.style.width = `${pct}%`;
    if (/^#[0-9a-fA-F]{6}$/.test(opt.color)) {
      fill.style.backgroundColor = opt.color;
    }
    track.appendChild(fill);

    const votersWrap = document.createElement('div');
    votersWrap.className = 'poll-voters-wrap';
    for (const sid of voters) {
      const chip = document.createElement('button');
      chip.type = 'button';
      chip.className = 'poll-voter-chip';
      chip.textContent = stationDisplayLabel(sid);
      chip.title = 'Kliknij, aby otworzyć podgląd tego stanowiska';
      chip.addEventListener('click', () => {
        els.dialogPoll?.close();
        openFocusModal(sid);
      });
      votersWrap.appendChild(chip);
    }

    row.append(head, track, votersWrap);
    els.pollResultsBars.appendChild(row);
  }
}

export function updatePollUI(): void {
  const poll = state.snapshot.active_poll ?? null;
  const hasPoll = Boolean(poll);
  const active = Boolean(poll && poll.active);
  const voteCount = poll ? Object.keys(poll.responses || {}).length : 0;

  if (els.btnOpenPoll) {
    els.btnOpenPoll.classList.toggle('is-active', active);
    els.btnOpenPoll.setAttribute('aria-pressed', active ? 'true' : 'false');
  }
  if (els.pollBtnLabel) {
    els.pollBtnLabel.textContent = hasPoll ? `Ankieta (${voteCount})` : 'Ankieta';
  }

  if (els.pollCreateSection && els.pollResultsSection) {
    els.pollCreateSection.hidden = hasPoll;
    els.pollResultsSection.hidden = !hasPoll;
  }
  if (hasPoll) {
    renderPollResults();
  }
}

export function openPollDialog(): void {
  updatePollUI();
  els.dialogPoll?.showModal();
}

export function applyPollPreset(preset: PollPresetKind): void {
  if (preset === 'custom') return;
  const cfg = POLL_PRESETS[preset];
  if (els.pollQuestionInput) {
    els.pollQuestionInput.value = cfg.question;
  }
  if (els.pollOptionsInput) {
    els.pollOptionsInput.value = cfg.options.join('\n');
  }
}

export async function startPoll(): Promise<void> {
  const question = els.pollQuestionInput?.value.trim() || '';
  if (!question) {
    showToast('Wpisz treść pytania do ankiety', 'error');
    els.pollQuestionInput?.focus();
    return;
  }
  const lines = (els.pollOptionsInput?.value || '')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .slice(0, 4);

  if (lines.length < 2) {
    showToast('Podaj co najmniej 2 opcje odpowiedzi (po jednej w linii)', 'error');
    els.pollOptionsInput?.focus();
    return;
  }

  const palette =
    lines.length === 2
      ? ['#16a34a', '#dc2626']
      : lines.length === 3
        ? ['#16a34a', '#d97706', '#dc2626']
        : ['#2563eb', '#16a34a', '#d97706', '#9333ea'];

  const options: PollOption[] = lines.map((label, idx) => ({
    id: `opt_${idx + 1}`,
    label,
    color: palette[idx] ?? '#2563eb',
  }));

  try {
    const res = await apiPost<PollResponse>('/api/poll/start', {
      preset: 'custom',
      question,
      options,
    });
    state.snapshot.active_poll = res.poll;
    updatePollUI();
    if ((res.outdated_stations?.length ?? 0) > 0) {
      showToast(
        `Ankieta wysłana (${res.sent_count}). Starsze agenty (${res.outdated_stations?.length ?? 0}) nie obsługują ankiet.`,
        'info',
      );
    } else {
      showToast(`Ankieta wysłana do ${res.sent_count} stanowisk`, 'success');
    }
  } catch (err) {
    showToast(`Błąd uruchomienia ankiety: ${getErrorMessage(err)}`, 'error');
  }
}

export async function stopPoll(clear: boolean): Promise<void> {
  try {
    const res = await apiPost<PollResponse>('/api/poll/stop', { clear });
    state.snapshot.active_poll = res.poll;
    updatePollUI();
    if (clear) {
      showToast('Przygotowano nową ankietę', 'info');
    } else {
      showToast('Zbieranie głosów zakończone', 'info');
    }
  } catch (err) {
    showToast(`Błąd zatrzymania ankiety: ${getErrorMessage(err)}`, 'error');
  }
}

/* --- Meldunek uczniów (Imię i nazwisko) --- */

export function renderCheckinStatusList(): void {
  const list = els.checkinStatusList;
  if (!list) return;

  const stations = [...state.snapshot.stations].sort((a, b) =>
    (a.name || a.id).localeCompare(b.name || b.id, 'pl'),
  );
  list.replaceChildren();

  if (stations.length === 0) {
    const empty = document.createElement('p');
    empty.className = 'muted-text';
    empty.textContent = 'Brak zarejestrowanych stanowisk.';
    list.appendChild(empty);
    return;
  }

  for (const st of stations) {
    const row = document.createElement('div');
    row.className = 'checkin-row';

    const info = document.createElement('div');
    info.className = 'checkin-row-info';

    const pcName = document.createElement('strong');
    pcName.textContent = st.name || st.id;

    const studentBadge = document.createElement('span');
    const signed = st.student_name?.trim() || '';
    studentBadge.className = signed ? 'checkin-badge is-signed' : 'checkin-badge is-empty';
    studentBadge.textContent = signed || (st.online ? 'Brak podpisu' : 'Offline');

    info.append(pcName, studentBadge);

    const btnRename = document.createElement('button');
    btnRename.type = 'button';
    btnRename.className = 'btn btn-xs btn-secondary btn-pill';
    btnRename.textContent = 'Ustaw imię';
    btnRename.addEventListener('click', () => {
      void promptRenameStudent(st.id);
    });

    row.append(info, btnRename);
    list.appendChild(row);
  }
}

export function openCheckinDialog(): void {
  renderCheckinStatusList();
  els.dialogCheckin?.showModal();
}

export async function requestCheckin(): Promise<void> {
  const targets = getTargetStationIds();
  const promptText =
    els.checkinPromptInput?.value.trim() || 'Wpisz swoje imię i nazwisko (np. Jan Kowalski)';

  try {
    const res = await apiPost<CheckinResponse>(
      '/api/checkin/request',
      state.selectedIds.size > 0
        ? { station_ids: targets, all: false, prompt: promptText }
        : { all: true, prompt: promptText },
    );
    const outdated = res.outdated_stations?.length ?? 0;
    if (outdated > 0) {
      showToast(
        `Wysłano prośbę o podpis do ${res.sent_count ?? 0} stanowisk (starsze agenty: ${outdated}).`,
        'info',
      );
    } else {
      showToast(`Wysłano prośbę o podpis do ${res.sent_count ?? 0} stanowisk`, 'success');
    }
  } catch (err) {
    showToast(`Błąd wysyłania prośby o podpis: ${getErrorMessage(err)}`, 'error');
  }
}

export async function promptRenameStudent(stationId: string): Promise<void> {
  const st = state.snapshot.stations.find((item: StationSummary) => item.id === stationId);
  if (!st) return;
  const dlg = document.getElementById('dialog-rename-student') as HTMLDialogElement | null;
  const titleEl = document.getElementById('rename-student-station-label');
  const inputEl = document.getElementById('rename-student-input') as HTMLInputElement | null;
  const formEl = document.getElementById('form-rename-student') as HTMLFormElement | null;
  if (!dlg || !inputEl || !formEl) return;

  if (titleEl) {
    titleEl.textContent = st.name || st.id;
  }
  inputEl.value = st.student_name || '';

  const result = await new Promise<string | null>((resolve) => {
    const onSubmit = (ev: Event): void => {
      ev.preventDefault();
      cleanup();
      dlg.close();
      resolve(inputEl.value);
    };
    const onCancel = (): void => {
      cleanup();
      resolve(null);
    };
    const cleanup = (): void => {
      formEl.removeEventListener('submit', onSubmit);
      dlg.removeEventListener('close', onCancel);
    };
    formEl.addEventListener('submit', onSubmit);
    dlg.addEventListener('close', onCancel);
    dlg.showModal();
    inputEl.focus();
    inputEl.select();
  });

  if (result === null) return;

  try {
    const res = await apiPost<CheckinResponse>('/api/checkin/set', {
      station_id: stationId,
      student_name: result.trim(),
    });
    if (res.station) {
      const idx = state.snapshot.stations.findIndex((item) => item.id === stationId);
      if (idx >= 0) {
        state.snapshot.stations[idx] = res.station;
      }
    } else {
      st.student_name = result.trim();
    }
    renderStationsGrid();
    renderCheckinStatusList();
    updateSelectionUI();
    showToast('Zapisano podpis ucznia', 'success');
  } catch (err) {
    showToast(`Nie udało się zapisać podpisu: ${getErrorMessage(err)}`, 'error');
  }
}
