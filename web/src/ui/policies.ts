import {
  apiPost,
  getErrorMessage,
  getScopeDescription,
  getTargetOnlineStations,
  getTargetStationIds,
  pluralizeStations,
  showToast,
} from '../net/http';
import { els, state } from '../state/store';
import type {
  AudioMuteResponse,
  ClassroomMode,
  ClassroomModeResponse,
  ContentBlockResponse,
  DemoResponse,
  DispatchCountResponse,
  ExamModeResponse,
  FileLockResponse,
  HandResponse,
  MessageResponse,
  PersonalizationPolicyResponse,
  ResetRoomResponse,
  RunShellResponse,
  StationSummary,
} from '../types/protocol';
import { appendConsoleLine } from './focus';
import { stopVoiceBroadcast, updateStepsButtonUI, updateVoiceToggleUI } from './voiceSteps';

let renderGridHook: (() => void) | null = null;

export function registerPolicyHooks(hooks: { onRenderGrid: () => void }): void {
  renderGridHook = hooks.onRenderGrid;
}

export function getScreenLockToggleState(): {
  locked: boolean;
  lockedCount: number;
  totalCount: number;
} {
  const targets = getTargetOnlineStations();
  const lockedCount = targets.filter((s) => Boolean(s.locked)).length;
  return {
    locked: lockedCount > 0,
    lockedCount,
    totalCount: targets.length,
  };
}

export function getContentBlockToggleState(): {
  blocked: boolean;
  blockedCount: number;
  totalCount: number;
} {
  const targets = getTargetOnlineStations();
  const blockedCount = targets.filter((s) => Boolean(s.content_blocked)).length;
  return {
    blocked: blockedCount > 0,
    blockedCount,
    totalCount: targets.length,
  };
}

export function getExamModeToggleState(): {
  active: boolean;
  examCount: number;
  totalCount: number;
} {
  const targets = getTargetOnlineStations();
  const examCount = targets.filter((s) => Boolean(s.exam_mode)).length;
  return {
    active: examCount > 0,
    examCount,
    totalCount: targets.length,
  };
}

export function getDemoToggleState(): {
  active: boolean;
  demoCount: number;
  totalCount: number;
} {
  const targets = getTargetOnlineStations();
  const demoCount = targets.filter((s) => Boolean(s.demo_mode)).length;
  return {
    active: demoCount > 0,
    demoCount,
    totalCount: targets.length,
  };
}

export function getPersonalizationToggleState(): {
  locked: boolean;
  lockedCount: number;
  totalCount: number;
} {
  const targets = getTargetOnlineStations();
  if (targets.length === 0) {
    return { locked: true, lockedCount: 0, totalCount: 0 };
  }
  const lockedCount = targets.filter((s) => s.personalization_locked !== false).length;
  return {
    locked: lockedCount > 0,
    lockedCount,
    totalCount: targets.length,
  };
}

export function getFileLockToggleState(): {
  locked: boolean;
  lockedCount: number;
  totalCount: number;
} {
  const targets = getTargetOnlineStations();
  if (targets.length === 0) {
    return { locked: true, lockedCount: 0, totalCount: 0 };
  }
  const lockedCount = targets.filter((s) => s.file_lock_active !== false).length;
  return {
    locked: lockedCount > 0,
    lockedCount,
    totalCount: targets.length,
  };
}

export function updateClassroomModeUI(): void {
  const hasSelection = state.selectedIds.size > 0;
  const mode = state.snapshot.classroom_mode || 'work';
  const screenLockState = getScreenLockToggleState();
  const demoState = getDemoToggleState();
  const examState = getExamModeToggleState();

  const attentionActive = hasSelection
    ? screenLockState.locked
    : mode === 'attention' || screenLockState.locked;
  const demoActive = hasSelection ? demoState.active : mode === 'demo';
  const examActive = hasSelection ? examState.active : mode === 'exam';

  if (els.btnModeAttention) {
    els.btnModeAttention.setAttribute('aria-pressed', attentionActive ? 'true' : 'false');
    els.btnModeAttention.classList.toggle('is-mode-active', attentionActive);
    els.btnModeAttention.title = attentionActive
      ? 'Ekrany zablokowane — kliknij ponownie, aby odblokować (Alt+1)'
      : 'Zablokuj ekrany i wycisz dźwięk — kliknij ponownie, aby odblokować (Alt+1)';
    els.btnModeAttention.setAttribute(
      'aria-label',
      attentionActive ? 'Odblokuj ekrany' : 'Zablokuj ekrany',
    );
  }
  if (els.modeAttentionLabel) {
    els.modeAttentionLabel.textContent = attentionActive ? 'Wznów' : 'Pauza';
  }

  if (els.btnModeDemo) {
    els.btnModeDemo.setAttribute('aria-pressed', demoActive ? 'true' : 'false');
    els.btnModeDemo.classList.toggle('is-mode-active', demoActive);
    els.btnModeDemo.title = demoActive
      ? 'Pokaz ekranu AKTYWNY — kliknij ponownie, aby zakończyć (Alt+2)'
      : 'Pokaz ekranu nauczyciela na monitorach uczniów — kliknij ponownie, aby zakończyć (Alt+2)';
  }

  if (els.btnModeExam) {
    els.btnModeExam.setAttribute('aria-pressed', examActive ? 'true' : 'false');
    els.btnModeExam.classList.toggle('is-mode-active', examActive);
    els.btnModeExam.title = examActive
      ? 'Tryb Sprawdzianu AKTYWNY — kliknij ponownie, aby wyłączyć (Alt+3)'
      : 'Tryb Sprawdzianu (blokuje AI, ściągi, gry i audio) — kliknij ponownie, aby wyłączyć (Alt+3)';
  }
}

export function updateAudioMuteUI(): void {
  const btn = els.btnQuickMute;
  if (!btn) return;
  const muted = Boolean(state.audioMuted);
  btn.setAttribute('aria-pressed', muted ? 'true' : 'false');
  btn.title = muted
    ? 'Audio na stanowiskach WYCISZONE (Core Audio) — kliknij, aby włączyć dźwięk'
    : 'Wycisz / włącz dźwięk na stanowiskach (Core Audio)';
}

export function updateContentBlockToggleUI(): void {
  const { blocked, blockedCount, totalCount } = getContentBlockToggleState();
  const btn = els.btnToggleContentBlock;
  if (btn) {
    btn.setAttribute('aria-pressed', blocked ? 'true' : 'false');
    btn.classList.toggle('is-blocked', blocked);

    let titleText: string;
    if (blocked && totalCount > 0 && blockedCount < totalCount) {
      titleText = `YouTube i gry: zablokowane (${blockedCount}/${totalCount}) — kliknij, aby odblokować`;
    } else if (blocked) {
      titleText = 'YouTube i gry: ZABLOKOWANE — kliknij, aby odblokować';
    } else {
      titleText = 'YouTube i gry: odblokowane — kliknij, aby zablokować';
    }
    btn.title = titleText;
    btn.setAttribute('aria-label', blocked ? 'Odblokuj YouTube i gry' : 'Zablokuj YouTube i gry');
  }

  const macroBtn = document.querySelector<HTMLElement>('[data-content-block-macro-btn]');
  if (macroBtn) {
    macroBtn.classList.toggle('is-active-danger', blocked);
    macroBtn.setAttribute('aria-pressed', blocked ? 'true' : 'false');
    macroBtn.title = blocked
      ? 'YouTube i gry ZABLOKOWANE — kliknij, aby odblokować'
      : 'Blokuje YouTube, gry przeglądarkowe i komunikatory na stanowiskach';
  }
}

export function updateExamModeToggleUI(): void {
  const { active } = getExamModeToggleState();
  const macroBtn = document.querySelector<HTMLElement>('[data-exam-mode-macro-btn]');
  if (macroBtn) {
    macroBtn.classList.toggle('is-active-exam', active);
    macroBtn.setAttribute('aria-pressed', active ? 'true' : 'false');
    macroBtn.title = active
      ? 'Tryb sprawdzianu AKTYWNY — kliknij, aby wyłączyć'
      : 'Blokuje ChatGPT, Claude, Gemini, Copilot, Brainly, Odrabiamy, gry i czyści schowek';
  }
}

export function updatePersonalizationToggleUI(): void {
  const btn = els.btnQuickLightNavyTheme;
  if (!btn) return;
  const { locked, lockedCount, totalCount } = getPersonalizationToggleState();
  btn.setAttribute('aria-pressed', locked ? 'true' : 'false');
  if (totalCount === 0 || (locked && lockedCount === totalCount)) {
    btn.title =
      'Wygląd uczniów WYMUSZONY (tryb jasny, granatowa tapeta, czarny kursor — rozmiar 5) — kliknij, aby odblokować';
    btn.setAttribute('aria-label', 'Odblokuj uczniom zmianę tapety, motywu i kursora');
  } else if (locked) {
    btn.title = `Wygląd uczniów wymuszony (${lockedCount}/${totalCount}) — kliknij, aby odblokować`;
    btn.setAttribute('aria-label', 'Odblokuj uczniom zmianę tapety, motywu i kursora');
  } else {
    btn.title =
      'Personalizacja ODBLOKOWANA dla uczniów — kliknij, aby wymusić tryb jasny, granatową tapetę i czarny kursor (rozmiar 5)';
    btn.setAttribute(
      'aria-label',
      'Wymuś tryb jasny, granatową tapetę i czarny kursor (rozmiar 5)',
    );
  }
}

export function updateFileLockToggleUI(): void {
  const btn = els.btnToggleFileLock;
  if (!btn) return;
  const { locked, lockedCount, totalCount } = getFileLockToggleState();
  btn.setAttribute('aria-pressed', locked ? 'true' : 'false');
  if (totalCount === 0 || (locked && lockedCount === totalCount)) {
    btn.title =
      'Blokada plików AKTYWNA (tworzenie nowych i zmiana „Nowy folder” działają; zablokowane usuwanie, przenoszenie i zmiana nazw istniejących) — kliknij, aby odblokować';
    btn.setAttribute(
      'aria-label',
      'Odblokuj uczniom usuwanie, przenoszenie i zmianę nazw istniejących plików',
    );
  } else if (locked) {
    btn.title = `Blokada plików aktywna (${lockedCount}/${totalCount}) — kliknij, aby odblokować`;
    btn.setAttribute(
      'aria-label',
      'Odblokuj uczniom usuwanie, przenoszenie i zmianę nazw istniejących plików',
    );
  } else {
    btn.title =
      'Pliki uczniów ODBLOKOWANE — kliknij, aby zablokować usuwanie, przenoszenie i zmianę nazw nazwanych plików/folderów';
    btn.setAttribute(
      'aria-label',
      'Zablokuj uczniom usuwanie, przenoszenie i zmianę nazw istniejących plików',
    );
  }
}

export async function toggleClassroomMode(mode: ClassroomMode): Promise<void> {
  const hasSelection = state.selectedIds.size > 0;
  if (hasSelection) {
    if (mode === 'attention') {
      const nextLocked = !getScreenLockToggleState().locked;
      try {
        await apiPost<DispatchCountResponse>('/api/lock', {
          station_ids: getTargetStationIds(),
          active: nextLocked,
          message: nextLocked ? state.lastLockMessage : '',
        });
        for (const st of state.snapshot.stations) {
          if (st.online && state.selectedIds.has(st.id)) {
            st.locked = nextLocked;
          }
        }
        updateClassroomModeUI();
        renderGridHook?.();
        showToast(
          `${nextLocked ? 'Zablokowano' : 'Odblokowano'} ekrany (${getScopeDescription()}).`,
          'success',
        );
      } catch (err) {
        showToast(getErrorMessage(err), 'error');
      }
      return;
    }
    if (mode === 'demo') {
      await setDemoMode(!getDemoToggleState().active);
      return;
    }
    if (mode === 'exam') {
      await setExamMode(!getExamModeToggleState().active);
      return;
    }
    return;
  }

  const currentMode = state.snapshot.classroom_mode || 'work';
  const attentionActive = currentMode === 'attention' || getScreenLockToggleState().locked;
  if (mode === 'attention' && attentionActive) {
    await setClassroomMode('work');
    return;
  }
  if (currentMode === mode) {
    await setClassroomMode('work');
    return;
  }
  await setClassroomMode(mode);
}

export async function setClassroomMode(mode: ClassroomMode): Promise<void> {
  try {
    const payload: { mode: ClassroomMode; message?: string } = { mode };
    if (mode === 'attention') {
      payload.message = state.lastLockMessage;
    }
    const res = await apiPost<ClassroomModeResponse>('/api/classroom-mode', payload);
    state.snapshot.classroom_mode = res.mode || mode;

    if (mode === 'attention' || mode === 'exam') {
      state.audioMuted = true;
    } else {
      state.audioMuted = false;
    }

    for (const st of state.snapshot.stations) {
      if (!st.online) continue;
      if (mode === 'work') {
        st.locked = false;
        st.exam_mode = false;
        st.demo_mode = false;
      } else if (mode === 'attention') {
        st.locked = true;
        st.demo_mode = false;
      } else if (mode === 'demo') {
        st.locked = false;
        st.exam_mode = false;
        st.demo_mode = true;
      } else if (mode === 'exam') {
        st.locked = false;
        st.demo_mode = false;
        st.exam_mode = true;
        st.content_blocked = true;
        st.hand_raised = false;
        st.voice_receiving = false;
      }
    }

    updateClassroomModeUI();
    updateAudioMuteUI();
    updateContentBlockToggleUI();
    updateExamModeToggleUI();
    updateVoiceToggleUI();
    renderGridHook?.();

    const labels: Record<ClassroomMode, string> = {
      work: 'Praca',
      attention: 'Uwaga (ekrany zablokowane i audio wyciszone)',
      demo: 'Pokaz ekranu nauczyciela',
      exam: 'Sprawdzian (AI, ściągi, gry i audio wyciszone)',
    };
    const count = Number(res.sent_count || res.count || 0);
    const outdated = Array.isArray(res.outdated_stations) ? res.outdated_stations : [];
    appendConsoleLine(
      els.dockConsoleLog,
      `> Przełączono tryb sali na "${labels[mode]}" (${pluralizeStations(count)})`,
      'is-ok',
    );
    showToast(`Tryb sali: ${labels[mode]} (${pluralizeStations(count)}).`, 'success');
    if (outdated.length > 0) {
      showToast(`Stanowiska wymagają aktualizacji OTA: ${outdated.join(', ')}`, 'info');
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

export async function setAudioMute(
  muted: boolean,
  explicitStationIds: string[] | null = null,
): Promise<void> {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  const nextMuted = Boolean(muted);
  try {
    const res = await apiPost<AudioMuteResponse>('/api/audio-mute', {
      station_ids: stationIds,
      all: stationIds.includes('all'),
      muted: nextMuted,
    });
    const sentCount = Number(res.sent_count || 0);
    const outdated = Array.isArray(res.outdated_stations) ? res.outdated_stations : [];
    if (sentCount > 0) {
      state.audioMuted = nextMuted;
      updateAudioMuteUI();
      appendConsoleLine(
        els.dockConsoleLog,
        nextMuted
          ? `> Wyciszono audio (Core Audio) na ${pluralizeStations(sentCount)}`
          : `> Odciszono audio (Core Audio) na ${pluralizeStations(sentCount)}`,
        nextMuted ? 'is-ok' : 'is-cmd',
      );
      showToast(
        nextMuted
          ? `Wyciszono dźwięk (${pluralizeStations(sentCount)}).`
          : `Włączono dźwięk (${pluralizeStations(sentCount)}).`,
        'success',
      );
    } else if (outdated.length > 0) {
      showToast(`Wyciszanie Core Audio wymaga aktualizacji OTA: ${outdated.join(', ')}`, 'error');
    } else {
      showToast('Brak wybranych stanowisk online do zmiany głośności.', 'error');
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

export async function setDemoMode(
  active: boolean,
  explicitStationIds: string[] | null = null,
): Promise<void> {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  const nextActive = Boolean(active);
  if (nextActive && !Array.isArray(explicitStationIds) && getDemoToggleState().totalCount === 0) {
    showToast('Brak wybranych stanowisk online do pokazu ekranu.', 'error');
    return;
  }

  try {
    const res = await apiPost<DemoResponse>('/api/demo', {
      station_ids: stationIds,
      active: nextActive,
    });
    const sentCount = Number(res.sent_count || 0);
    const outdated = Array.isArray(res.outdated_stations) ? res.outdated_stations : [];
    if (sentCount > 0) {
      appendConsoleLine(
        els.dockConsoleLog,
        nextActive
          ? `> Rozpoczęto POKAZ EKRANU NAUCZYCIELA (Demo) na ${pluralizeStations(sentCount)}`
          : `> Zakończono pokaz ekranu nauczyciela na ${pluralizeStations(sentCount)}`,
        nextActive ? 'is-ok' : 'is-cmd',
      );
      showToast(
        nextActive
          ? `Pokaz ekranu WŁĄCZONY (${sentCount} stacji).`
          : `Pokaz ekranu ZAKOŃCZONY (${sentCount} stacji).`,
        'success',
      );
      if (nextActive && Number(res.relay_roots || 0) > 0) {
        appendConsoleLine(
          els.dockConsoleLog,
          `  ↳ LAN Relay Tree: ${res.relay_roots} węzłów głównych → ${res.relay_leaves || 0} liści LAN`,
          'is-ok',
        );
      }
      if (outdated.length > 0) {
        showToast(`Stanowiska wymagają aktualizacji OTA: ${outdated.join(', ')}`, 'info');
      }
    } else if (outdated.length > 0) {
      showToast(`Stanowiska wymagają aktualizacji OTA: ${outdated.join(', ')}`, 'error');
    } else if (nextActive) {
      showToast('Brak wybranych stanowisk online do pokazu ekranu.', 'error');
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

export async function setPersonalizationPolicy(
  locked: boolean,
  explicitStationIds: string[] | null = null,
): Promise<void> {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  const nextLocked = Boolean(locked);
  try {
    const res = await apiPost<PersonalizationPolicyResponse>('/api/personalization-policy', {
      station_ids: stationIds,
      locked: nextLocked,
    });
    const count = Number(res.sent_count || res.count || 0);
    const allFlag = stationIds.includes('all');
    const idSet = new Set(stationIds);
    for (const st of state.snapshot.stations) {
      if (st.online && (allFlag || idSet.has(st.id))) {
        st.personalization_locked = nextLocked;
      }
    }
    updatePersonalizationToggleUI();
    showToast(
      nextLocked
        ? `Wymuszono na stałe: tryb jasny, granatowa tapeta i czarny kursor (rozmiar 5) (${pluralizeStations(count)}).`
        : `Odblokowano zmianę tapety, motywu i kursora (${pluralizeStations(count)}).`,
      'success',
    );
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

export async function setFileLock(
  active: boolean,
  explicitStationIds: string[] | null = null,
): Promise<void> {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  const nextActive = Boolean(active);
  try {
    const res = await apiPost<FileLockResponse>('/api/file-lock', {
      station_ids: stationIds,
      active: nextActive,
    });
    const count = Number(res.sent_count || res.count || 0);
    const allFlag = stationIds.includes('all');
    const idSet = new Set(stationIds);
    for (const st of state.snapshot.stations) {
      if (st.online && (allFlag || idSet.has(st.id))) {
        st.file_lock_active = nextActive;
      }
    }
    updateFileLockToggleUI();
    appendConsoleLine(
      els.dockConsoleLog,
      nextActive
        ? `> Włączono ochronę nazwanych plików/folderów na ${pluralizeStations(count)}`
        : `> Odblokowano usuwanie, przenoszenie i zmianę nazw plików na ${pluralizeStations(count)}`,
      nextActive ? 'is-ok' : 'is-cmd',
    );
    showToast(
      nextActive
        ? `Blokada plików WŁĄCZONA (${pluralizeStations(count)}).`
        : `Odblokowano operacje na plikach uczniów (${pluralizeStations(count)}).`,
      'success',
    );
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

export async function setContentBlock(
  active: boolean,
  explicitStationIds: string[] | null = null,
): Promise<void> {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  try {
    const res = await apiPost<ContentBlockResponse>('/api/content-block', {
      station_ids: stationIds,
      active: Boolean(active),
    });
    const sentCount = Number(res.sent_count || 0);
    const outdated = Array.isArray(res.outdated_stations) ? res.outdated_stations : [];
    if (sentCount > 0) {
      appendConsoleLine(
        els.dockConsoleLog,
        active
          ? `> Włączono natywną blokadę YouTube i gier na ${pluralizeStations(sentCount)}`
          : `> Wyłączono blokadę YouTube i gier na ${pluralizeStations(sentCount)}`,
        active ? 'is-ok' : 'is-cmd',
      );
      showToast(
        active
          ? `Zablokowano YouTube i gry (${sentCount} stacji).`
          : `Odblokowano YouTube i gry (${sentCount} stacji).`,
        'success',
      );
    }
    if (outdated.length > 0) {
      const msg = `Stanowiska ze starszym agentem wymagają 1 kliknięcia OTA: ${outdated.join(', ')}`;
      appendConsoleLine(els.dockConsoleLog, `! ${msg}`, 'is-stderr');
      showToast(msg, 'error');
    } else if (sentCount === 0) {
      showToast('Brak wybranych stanowisk online do zmiany blokady.', 'error');
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

interface PrevExamState {
  st: StationSummary;
  exam_mode: boolean;
  content_blocked: boolean;
}

export async function setExamMode(
  active: boolean,
  explicitStationIds: string[] | null = null,
): Promise<void> {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  if (!Array.isArray(explicitStationIds) && getExamModeToggleState().totalCount === 0) {
    showToast('Brak wybranych stanowisk online do trybu sprawdzianu.', 'error');
    return;
  }

  const nextActive = Boolean(active);
  const allTargets = stationIds.includes('all');
  const prevStates: PrevExamState[] = [];
  for (const st of state.snapshot.stations) {
    if (st.online && (allTargets || stationIds.includes(st.id))) {
      prevStates.push({
        st,
        exam_mode: Boolean(st.exam_mode),
        content_blocked: Boolean(st.content_blocked),
      });
      st.exam_mode = nextActive;
      st.content_blocked = nextActive;
    }
  }
  updateClassroomModeUI();
  updateExamModeToggleUI();
  updateContentBlockToggleUI();
  renderGridHook?.();

  try {
    const res = await apiPost<ExamModeResponse>('/api/exam-mode', {
      station_ids: stationIds,
      active: nextActive,
    });
    const sentCount = Number(res.sent_count || 0);
    if (sentCount > 0) {
      appendConsoleLine(
        els.dockConsoleLog,
        nextActive
          ? `> Włączono TRYB SPRAWDZIANU na ${pluralizeStations(sentCount)}`
          : `> Wyłączono TRYB SPRAWDZIANU na ${pluralizeStations(sentCount)}`,
        nextActive ? 'is-ok' : 'is-cmd',
      );
      showToast(
        nextActive
          ? `Tryb sprawdzianu WŁĄCZONY (${sentCount} stacji).`
          : `Tryb sprawdzianu WYŁĄCZONY (${sentCount} stacji).`,
        'success',
      );
    } else {
      for (const prev of prevStates) {
        prev.st.exam_mode = prev.exam_mode;
        prev.st.content_blocked = prev.content_blocked;
      }
      updateClassroomModeUI();
      updateExamModeToggleUI();
      updateContentBlockToggleUI();
      renderGridHook?.();
      showToast('Brak wybranych stanowisk online do trybu sprawdzianu.', 'error');
    }
  } catch (err) {
    for (const prev of prevStates) {
      prev.st.exam_mode = prev.exam_mode;
      prev.st.content_blocked = prev.content_blocked;
    }
    updateClassroomModeUI();
    updateExamModeToggleUI();
    updateContentBlockToggleUI();
    renderGridHook?.();
    showToast(getErrorMessage(err), 'error');
  }
}

export async function triggerUserThemeAndWallpaperRefresh(stationIds: string[]): Promise<void> {
  const refreshScript = [
    '$sig = \'[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern bool SystemParametersInfoW(uint uiAction, uint uiParam, string pvParam, uint fWinIni); [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr SendMessageTimeoutW(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);\';',
    'Add-Type -MemberDefinition $sig -Name Win32ThemeRefresh -Namespace TablicaUi -ErrorAction SilentlyContinue;',
    "$wp = 'C:\\ProgramData\\TablicaLabAgent\\wallpaper-navy.bmp';",
    'if (Test-Path $wp) { [void][TablicaUi.Win32ThemeRefresh]::SystemParametersInfoW(20, 0, $wp, 3) };',
    '$r = [UIntPtr]::Zero;',
    "[void][TablicaUi.Win32ThemeRefresh]::SendMessageTimeoutW([IntPtr]0xFFFF, 0x001A, [UIntPtr]::Zero, 'ImmersiveColorSet', 2, 500, [ref]$r);",
    "[void][TablicaUi.Win32ThemeRefresh]::SendMessageTimeoutW([IntPtr]0xFFFF, 0x001A, [UIntPtr]::Zero, 'Policy', 2, 500, [ref]$r);",
    "Write-Output 'Odswiezono motyw jasny i granatowa tapete w sesji ucznia.'",
  ].join(' ');

  try {
    await apiPost<RunShellResponse>('/api/shell/run', {
      station_ids: stationIds,
      context: 'user',
      shell: 'power_shell',
      script: refreshScript,
      timeout_secs: 20,
    });
  } catch {
    // Brak aktywnej sesji użytkownika lub stanowisko wyłączone
  }
}

export async function setHandRaised(
  raised: boolean,
  explicitStationIds: string[] | null = null,
): Promise<void> {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  try {
    const res = await apiPost<HandResponse>('/api/hand', {
      station_ids: stationIds,
      raised: Boolean(raised),
    });
    const sentCount = Number(res.sent_count || 0);
    if (sentCount > 0) {
      showToast(
        raised
          ? `Podniesiono rękę (${sentCount} stacji).`
          : `Opuszczono rękę (${sentCount} stacji).`,
        'success',
      );
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

export async function sendStudentMessage(
  message: string,
  durationSecs = 12,
  clearHand = true,
  explicitStationIds: string[] | null = null,
): Promise<void> {
  const clean = message.trim();
  if (!clean) return;
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  try {
    const res = await apiPost<MessageResponse>('/api/message', {
      station_ids: stationIds,
      message: clean,
      duration_secs: Number(durationSecs) || 12,
      clear_hand: Boolean(clearHand),
    });
    const sentCount = Number(res.sent_count || 0);
    if (sentCount > 0) {
      appendConsoleLine(
        els.dockConsoleLog,
        `> Wysłano dyskretną wiadomość "${clean}" na ${pluralizeStations(sentCount)}`,
        'is-ok',
      );
      showToast(`Wysłano wiadomość (${sentCount} stacji).`, 'success');
    } else {
      showToast('Brak wybranych stanowisk online do wysłania wiadomości.', 'error');
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

export async function endLessonAndRestoreDefaults(): Promise<void> {
  try {
    if (state.voiceStreaming || state.snapshot.voice_active) {
      await stopVoiceBroadcast(true);
    }

    const res = await apiPost<ResetRoomResponse>('/api/reset-room', { close_browsers: false });
    state.snapshot.classroom_mode = res.mode || 'work';
    state.audioMuted = false;

    if (res.lesson_steps) {
      state.snapshot.lesson_steps = res.lesson_steps;
    } else {
      state.snapshot.lesson_steps.active = false;
      state.snapshot.lesson_steps.current_step = null;
    }

    const onlineStations = state.snapshot.stations.filter((s) => s.online);
    for (const st of onlineStations) {
      st.content_blocked = true;
      st.file_lock_active = true;
      st.personalization_locked = true;
      st.locked = false;
      st.exam_mode = false;
      st.demo_mode = false;
      st.hand_raised = false;
      st.voice_receiving = false;
      st.steps_done = 0;
      st.steps_total = 0;
    }

    updateClassroomModeUI();
    updateAudioMuteUI();
    updateContentBlockToggleUI();
    updateExamModeToggleUI();
    updateFileLockToggleUI();
    updatePersonalizationToggleUI();
    updateVoiceToggleUI();
    updateStepsButtonUI();
    renderGridHook?.();

    const count = Number(res.sent_count || res.count || onlineStations.length || 0);
    appendConsoleLine(
      els.dockConsoleLog,
      `> Reset sali: przywrócono tryb Praca i domyślne blokady na ${pluralizeStations(count)}.`,
      'is-ok',
    );
    showToast(`Reset sali wykonany (${pluralizeStations(count)}).`, 'success');
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}
