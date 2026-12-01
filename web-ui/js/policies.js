import { appendConsoleLine } from './focus.js';
import { renderStationsGrid } from './grid.js';
import { els, state } from './state.js';
import { apiPost, getScopeDescription, getTargetOnlineStations, getTargetStationIds, pluralizeStations, showToast } from './utils.js';
import { stopVoiceBroadcast, updateStepsButtonUI, updateVoiceToggleUI } from './voice_steps.js';

export function updateClassroomModeUI() {
  const hasSelection = state.selectedIds.size > 0;
  const mode = state.snapshot.classroom_mode || 'work';
  const screenLockState = getScreenLockToggleState();
  const demoState = getDemoToggleState();
  const examState = getExamModeToggleState();

  const attentionActive = hasSelection
    ? screenLockState.locked
    : (mode === 'attention' || screenLockState.locked);
  const demoActive = hasSelection ? demoState.active : mode === 'demo';
  const examActive = hasSelection ? examState.active : mode === 'exam';

  if (els.btnModeAttention) {
    els.btnModeAttention.setAttribute('aria-pressed', attentionActive ? 'true' : 'false');
    els.btnModeAttention.classList.toggle('is-mode-active', attentionActive);
    els.btnModeAttention.title = attentionActive
      ? 'Ekrany zablokowane — kliknij ponownie, aby odblokować (Alt+1)'
      : 'Zablokuj ekrany i wycisz dźwięk — kliknij ponownie, aby odblokować (Alt+1)';
    els.btnModeAttention.setAttribute('aria-label', attentionActive ? 'Odblokuj ekrany' : 'Zablokuj ekrany');
  }
  if (els.modeAttentionLabel) {
    els.modeAttentionLabel.textContent = attentionActive ? 'Odblokuj' : 'Zablokuj';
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

  updateScreenLockToggleUI();
  updateExamModeToggleUI();
  updateDemoToggleUI();
}

export async function toggleClassroomMode(mode) {
  const hasSelection = state.selectedIds.size > 0;
  if (hasSelection) {
    if (mode === 'attention') {
      const nextLocked = !getScreenLockToggleState().locked;
      try {
        await apiPost('/api/lock', {
          station_ids: getTargetStationIds(),
          active: nextLocked,
          message: nextLocked ? state.lastLockMessage : ''
        });
        const stations = state.snapshot.stations || [];
        for (const st of stations) {
          if (st.online && state.selectedIds.has(st.id)) {
            st.locked = nextLocked;
          }
        }
        updateClassroomModeUI();
        renderStationsGrid();
        showToast(
          `${nextLocked ? 'Zablokowano' : 'Odblokowano'} ekrany (${getScopeDescription()}).`,
          'success'
        );
      } catch (err) {
        showToast(err.message, 'error');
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

export async function setClassroomMode(mode) {
  const validModes = ['work', 'attention', 'demo', 'exam'];
  const targetMode = validModes.includes(mode) ? mode : 'work';
  try {
    const payload = { mode: targetMode };
    if (targetMode === 'attention') {
      payload.message = state.lastLockMessage;
    }
    const res = await apiPost('/api/classroom-mode', payload);
    state.snapshot.classroom_mode = res.mode || targetMode;

    if (targetMode === 'attention' || targetMode === 'exam') {
      state.audioMuted = true;
    } else if (targetMode === 'work' || targetMode === 'demo') {
      state.audioMuted = false;
    }

    const stations = state.snapshot.stations || [];
    for (const st of stations) {
      if (!st.online) continue;
      if (targetMode === 'work') {
        st.locked = false;
        st.exam_mode = false;
        st.demo_mode = false;
      } else if (targetMode === 'attention') {
        st.locked = true;
        st.demo_mode = false;
      } else if (targetMode === 'demo') {
        st.locked = false;
        st.exam_mode = false;
        st.demo_mode = true;
      } else if (targetMode === 'exam') {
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
    updateVoiceToggleUI();
    renderStationsGrid();

    const labels = {
      work: 'Praca',
      attention: 'Uwaga (ekrany zablokowane i audio wyciszone)',
      demo: 'Pokaz ekranu nauczyciela',
      exam: 'Sprawdzian (AI, ściągi, gry i audio wyciszone)'
    };
    const count = Number(res.sent_count || res.count || 0);
    const outdated = Array.isArray(res.outdated_stations) ? res.outdated_stations : [];
    appendConsoleLine(
      els.dockConsoleLog,
      `> Przełączono tryb sali na "${labels[targetMode]}" (${pluralizeStations(count)})`,
      'is-ok'
    );
    showToast(`Tryb sali: ${labels[targetMode]} (${pluralizeStations(count)}).`, 'success');
    if (outdated.length > 0) {
      showToast(`Stanowiska wymagają aktualizacji OTA (v3.0.0): ${outdated.join(', ')}`, 'info');
    }
  } catch (err) {
    showToast(err.message, 'error');
  }
}

export function updateAudioMuteUI() {
  const btn = els.btnQuickMute;
  if (!btn) return;
  const muted = Boolean(state.audioMuted);
  btn.setAttribute('aria-pressed', muted ? 'true' : 'false');
  btn.title = muted
    ? 'Audio na stanowiskach WYCISZONE (Core Audio) — kliknij, aby włączyć dźwięk'
    : 'Wycisz / włącz dźwięk na stanowiskach (Core Audio)';
}

export async function setAudioMute(muted, explicitStationIds = null) {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  const nextMuted = Boolean(muted);
  try {
    const res = await apiPost('/api/audio-mute', {
      station_ids: stationIds,
      all: stationIds.includes('all'),
      muted: nextMuted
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
        nextMuted ? 'is-ok' : 'is-cmd'
      );
      showToast(
        nextMuted
          ? `Wyciszono dźwięk (${pluralizeStations(sentCount)}).`
          : `Włączono dźwięk (${pluralizeStations(sentCount)}).`,
        'success'
      );
    } else if (outdated.length > 0) {
      showToast(`Wyciszanie Core Audio wymaga agenta v3.0.0 OTA: ${outdated.join(', ')}`, 'error');
    } else {
      showToast('Brak wybranych stanowisk online do zmiany głośności.', 'error');
    }
  } catch (err) {
    showToast(err.message, 'error');
  }
}

export function getContentBlockToggleState() {
  const targets = getTargetOnlineStations();
  const blockedCount = targets.filter((s) => Boolean(s.content_blocked)).length;
  return {
    blocked: blockedCount > 0,
    blockedCount,
    totalCount: targets.length
  };
}

export function getScreenLockToggleState() {
  const targets = getTargetOnlineStations();
  const lockedCount = targets.filter((s) => Boolean(s.locked)).length;
  return {
    locked: lockedCount > 0,
    lockedCount,
    totalCount: targets.length
  };
}

export function updateScreenLockToggleUI() {
  const { locked, lockedCount, totalCount } = getScreenLockToggleState();
  const btn = els.btnToggleScreenLock;
  if (!btn) return;
  btn.setAttribute('aria-pressed', locked ? 'true' : 'false');
  btn.classList.toggle('is-locked', locked);
  let titleText;
  if (locked && totalCount > 0 && lockedCount < totalCount) {
    titleText = `Ekrany zablokowane (${lockedCount}/${totalCount}) — kliknij, aby odblokować`;
  } else if (locked) {
    titleText = 'Ekrany ZABLOKOWANE — kliknij, aby odblokować';
  } else {
    titleText = 'Zablokuj ekrany (Oczy na tablicę)';
  }
  btn.title = titleText;
  btn.setAttribute('aria-label', locked ? 'Odblokuj ekrany' : 'Zablokuj ekrany');
}

export function updateContentBlockToggleUI() {
  const { blocked, blockedCount, totalCount } = getContentBlockToggleState();
  const btn = els.btnToggleContentBlock;
  if (btn) {
    btn.setAttribute('aria-pressed', blocked ? 'true' : 'false');
    btn.classList.toggle('is-blocked', blocked);

    let titleText;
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

  const macroBtn = document.querySelector('[data-content-block-macro-btn]');
  if (macroBtn) {
    macroBtn.classList.toggle('is-active-danger', blocked);
    macroBtn.setAttribute('aria-pressed', blocked ? 'true' : 'false');
    macroBtn.title = blocked
      ? 'YouTube i gry ZABLOKOWANE — kliknij, aby odblokować'
      : 'Blokuje YouTube, gry przeglądarkowe i komunikatory na stanowiskach';
  }
}

export function getExamModeToggleState() {
  const targets = getTargetOnlineStations();
  const examCount = targets.filter((s) => Boolean(s.exam_mode)).length;
  return {
    active: examCount > 0,
    examCount,
    totalCount: targets.length
  };
}

export function updateExamModeToggleUI() {
  const { active, examCount, totalCount } = getExamModeToggleState();
  const btn = els.btnToggleExamMode;
  if (btn) {
    btn.setAttribute('aria-pressed', active ? 'true' : 'false');
    btn.classList.toggle('is-exam-active', active);

    let titleText;
    if (active && totalCount > 0 && examCount < totalCount) {
      titleText = `Tryb sprawdzianu aktywny (${examCount}/${totalCount}) — kliknij, aby wyłączyć`;
    } else if (active) {
      titleText = 'Tryb sprawdzianu AKTYWNY (AI, ściągi, gry zablokowane) — kliknij, aby wyłączyć';
    } else {
      titleText = 'Tryb sprawdzianu: wyłączony — kliknij, aby zablokować AI, ściągi, gry i wyczyścić schowek';
    }
    btn.title = titleText;
    btn.setAttribute('aria-label', active ? 'Wyłącz tryb sprawdzianu' : 'Włącz tryb sprawdzianu');
  }

  const macroBtn = document.querySelector('[data-exam-mode-macro-btn]');
  if (macroBtn) {
    macroBtn.classList.toggle('is-active-exam', active);
    macroBtn.setAttribute('aria-pressed', active ? 'true' : 'false');
    macroBtn.title = active
      ? 'Tryb sprawdzianu AKTYWNY — kliknij, aby wyłączyć'
      : 'Blokuje ChatGPT, Claude, Gemini, Copilot, Brainly, Odrabiamy, gry i czyści schowek';
  }
}

export function getDemoToggleState() {
  const targets = getTargetOnlineStations();
  const demoCount = targets.filter((s) => Boolean(s.demo_mode)).length;
  return {
    active: demoCount > 0,
    demoCount,
    totalCount: targets.length
  };
}

export function updateDemoToggleUI() {
  const { active, demoCount, totalCount } = getDemoToggleState();
  const btn = els.btnToggleDemo;
  if (!btn) return;
  btn.setAttribute('aria-pressed', active ? 'true' : 'false');
  let titleText;
  if (active && totalCount > 0 && demoCount < totalCount) {
    titleText = `Pokaz ekranu nauczyciela aktywny (${demoCount}/${totalCount}) — kliknij, aby zakończyć`;
  } else if (active) {
    titleText = 'Pokaz ekranu nauczyciela AKTYWNY — kliknij, aby zakończyć';
  } else {
    titleText = 'Pokaz ekranu nauczyciela (Demo) — przesyła Twój ekran na monitory uczniów';
  }
  btn.title = titleText;
  btn.setAttribute('aria-label', active ? 'Zakończ pokaz ekranu nauczyciela' : 'Pokaz ekranu nauczyciela (Demo)');
}

export async function setDemoMode(active, explicitStationIds = null) {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  const nextActive = Boolean(active);
  if (nextActive && !Array.isArray(explicitStationIds) && getDemoToggleState().totalCount === 0) {
    showToast('Brak wybranych stanowisk online do pokazu ekranu.', 'error');
    return;
  }

  try {
    const res = await apiPost('/api/demo', {
      station_ids: stationIds,
      active: nextActive
    });
    const sentCount = Number(res.sent_count || 0);
    const outdated = Array.isArray(res.outdated_stations) ? res.outdated_stations : [];
    if (sentCount > 0) {
      appendConsoleLine(
        els.dockConsoleLog,
        nextActive
          ? `> Rozpoczęto POKAZ EKRANU NAUCZYCIELA (Demo) na ${pluralizeStations(sentCount)}`
          : `> Zakończono pokaz ekranu nauczyciela na ${pluralizeStations(sentCount)}`,
        nextActive ? 'is-ok' : 'is-cmd'
      );
      showToast(
        nextActive
          ? `Pokaz ekranu WŁĄCZONY (${sentCount} stacji).`
          : `Pokaz ekranu ZAKOŃCZONY (${sentCount} stacji).`,
        'success'
      );
      if (nextActive && Number(res.relay_roots || 0) > 0) {
        appendConsoleLine(
          els.dockConsoleLog,
          `  ↳ LAN Relay Tree: ${res.relay_roots} węzłów głównych → ${res.relay_leaves || 0} liści LAN`,
          'is-ok'
        );
      }
      if (outdated.length > 0) {
        showToast(
          `Stanowiska wymagają aktualizacji OTA (kliknij 🔄): ${outdated.join(', ')}`,
          'info'
        );
      }
    } else if (outdated.length > 0) {
      showToast(`Stanowiska wymagają aktualizacji OTA (kliknij 🔄): ${outdated.join(', ')}`, 'error');
    } else if (nextActive) {
      showToast('Brak wybranych stanowisk online do pokazu ekranu.', 'error');
    }
  } catch (err) {
    showToast(err.message, 'error');
  }
}

/* --- Polityka wyglądu (tryb jasny, granatowa tapeta, czarny kursor — rozmiar 5) --- */

export function getPersonalizationToggleState() {
  const targets = getTargetOnlineStations();
  if (targets.length === 0) {
    return { locked: true, lockedCount: 0, totalCount: 0 };
  }
  const lockedCount = targets.filter((s) => s.personalization_locked !== false).length;
  return {
    locked: lockedCount > 0,
    lockedCount,
    totalCount: targets.length
  };
}

export function updatePersonalizationToggleUI() {
  const btn = els.btnQuickLightNavyTheme;
  if (!btn) return;
  const { locked, lockedCount, totalCount } = getPersonalizationToggleState();
  btn.setAttribute('aria-pressed', locked ? 'true' : 'false');
  if (totalCount === 0 || (locked && lockedCount === totalCount)) {
    btn.title = 'Wygląd uczniów WYMUSZONY (tryb jasny, granatowa tapeta, czarny kursor — rozmiar 5) — kliknij, aby odblokować';
    btn.setAttribute('aria-label', 'Odblokuj uczniom zmianę tapety, motywu i kursora');
  } else if (locked) {
    btn.title = `Wygląd uczniów wymuszony (${lockedCount}/${totalCount}) — kliknij, aby odblokować`;
    btn.setAttribute('aria-label', 'Odblokuj uczniom zmianę tapety, motywu i kursora');
  } else {
    btn.title = 'Personalizacja ODBLOKOWANA dla uczniów — kliknij, aby wymusić tryb jasny, granatową tapetę i czarny kursor (rozmiar 5)';
    btn.setAttribute('aria-label', 'Wymuś tryb jasny, granatową tapetę i czarny kursor (rozmiar 5)');
  }
}

export async function setPersonalizationPolicy(locked, explicitStationIds = null) {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  const nextLocked = Boolean(locked);
  try {
    const res = await apiPost('/api/personalization-policy', {
      station_ids: stationIds,
      locked: nextLocked
    });
    const count = Number(res.sent_count || res.count || 0);
    if (Array.isArray(state.snapshot.stations)) {
      const allFlag = stationIds.includes('all');
      const idSet = new Set(stationIds);
      for (const st of state.snapshot.stations) {
        if (st.online && (allFlag || idSet.has(st.id))) {
          st.personalization_locked = nextLocked;
        }
      }
    }
    updatePersonalizationToggleUI();
    showToast(
      nextLocked
        ? `Wymuszono na stałe: tryb jasny, granatowa tapeta i czarny kursor (rozmiar 5) (${pluralizeStations(count)}).`
        : `Odblokowano zmianę tapety, motywu i kursora (${pluralizeStations(count)}).`,
      'success'
    );
  } catch (err) {
    showToast(err.message, 'error');
  }
}

/* --- Systemowa blokada operacji na plikach uczniów (NTFS: modyfikacja, przenoszenie, zmiana nazw, usuwanie) --- */

export function getFileLockToggleState() {
  const targets = getTargetOnlineStations();
  if (targets.length === 0) {
    return { locked: true, lockedCount: 0, totalCount: 0 };
  }
  const lockedCount = targets.filter((s) => s.file_lock_active !== false).length;
  return {
    locked: lockedCount > 0,
    lockedCount,
    totalCount: targets.length
  };
}

export function updateFileLockToggleUI() {
  const btn = els.btnToggleFileLock;
  if (!btn) return;
  const { locked, lockedCount, totalCount } = getFileLockToggleState();
  btn.setAttribute('aria-pressed', locked ? 'true' : 'false');
  if (totalCount === 0 || (locked && lockedCount === totalCount)) {
    btn.title = 'Blokada plików AKTYWNA (tworzenie nowych i zmiana „Nowy folder” działają; zablokowane usuwanie, przenoszenie i zmiana nazw istniejących) — kliknij, aby odblokować';
    btn.setAttribute('aria-label', 'Odblokuj uczniom usuwanie, przenoszenie i zmianę nazw istniejących plików');
  } else if (locked) {
    btn.title = `Blokada plików aktywna (${lockedCount}/${totalCount}) — kliknij, aby odblokować`;
    btn.setAttribute('aria-label', 'Odblokuj uczniom usuwanie, przenoszenie i zmianę nazw istniejących plików');
  } else {
    btn.title = 'Pliki uczniów ODBLOKOWANE — kliknij, aby zablokować usuwanie, przenoszenie i zmianę nazw nazwanych plików/folderów';
    btn.setAttribute('aria-label', 'Zablokuj uczniom usuwanie, przenoszenie i zmianę nazw istniejących plików');
  }
}

export async function setFileLock(active, explicitStationIds = null) {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  const nextActive = Boolean(active);
  try {
    const res = await apiPost('/api/file-lock', {
      station_ids: stationIds,
      active: nextActive
    });
    const count = Number(res.sent_count || res.count || 0);
    if (Array.isArray(state.snapshot.stations)) {
      const allFlag = stationIds.includes('all');
      const idSet = new Set(stationIds);
      for (const st of state.snapshot.stations) {
        if (st.online && (allFlag || idSet.has(st.id))) {
          st.file_lock_active = nextActive;
        }
      }
    }
    updateFileLockToggleUI();
    appendConsoleLine(
      els.dockConsoleLog,
      nextActive
        ? `> Włączono ochronę nazwanych plików/folderów (nowe można tworzyć i nazywać) na ${pluralizeStations(count)}`
        : `> Odblokowano usuwanie, przenoszenie i zmianę nazw plików na ${pluralizeStations(count)}`,
      nextActive ? 'is-ok' : 'is-cmd'
    );
    showToast(
      nextActive
        ? `Blokada plików WŁĄCZONA (${pluralizeStations(count)}).`
        : `Odblokowano operacje na plikach uczniów (${pluralizeStations(count)}).`,
      'success'
    );
  } catch (err) {
    showToast(err.message, 'error');
  }
}


export async function setContentBlock(active, explicitStationIds = null) {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  try {
    const res = await apiPost('/api/content-block', {
      station_ids: stationIds,
      active: Boolean(active)
    });
    const sentCount = Number(res.sent_count || 0);
    const outdated = Array.isArray(res.outdated_stations) ? res.outdated_stations : [];
    if (sentCount > 0) {
      appendConsoleLine(
        els.dockConsoleLog,
        active
          ? `> Włączono natywną blokadę YouTube i gier (NRPT + NetworkService + strażnik kart/procesów) na ${pluralizeStations(sentCount)}`
          : `> Wyłączono blokadę YouTube i gier (odblokowano DNS + przeglądarki + strażnika) na ${pluralizeStations(sentCount)}`,
        active ? 'is-ok' : 'is-cmd'
      );
      showToast(
        active
          ? `Zablokowano YouTube i gry (${sentCount} stacji).`
          : `Odblokowano YouTube i gry (${sentCount} stacji).`,
        'success'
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
    showToast(err.message, 'error');
  }
}

export async function setExamMode(active, explicitStationIds = null) {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  if (!Array.isArray(explicitStationIds) && getExamModeToggleState().totalCount === 0) {
    showToast('Brak wybranych stanowisk online do trybu sprawdzianu.', 'error');
    return;
  }

  const nextActive = Boolean(active);
  const allTargets = stationIds.includes('all');
  const stations = state.snapshot.stations || [];
  const prevStates = [];
  for (const st of stations) {
    if (st.online && (allTargets || stationIds.includes(st.id))) {
      prevStates.push({
        st,
        exam_mode: Boolean(st.exam_mode),
        content_blocked: Boolean(st.content_blocked)
      });
      st.exam_mode = nextActive;
      st.content_blocked = nextActive;
    }
  }
  updateExamModeToggleUI();
  updateContentBlockToggleUI();
  renderStationsGrid();

  try {
    const res = await apiPost('/api/exam-mode', {
      station_ids: stationIds,
      active: nextActive
    });
    const sentCount = Number(res.sent_count || 0);
    if (sentCount > 0) {
      appendConsoleLine(
        els.dockConsoleLog,
        nextActive
          ? `> Włączono TRYB SPRAWDZIANU (AI, ściągi, gry, komunikatory, czyszczenie schowka, wyciszenie dźwięku) na ${pluralizeStations(sentCount)}`
          : `> Wyłączono TRYB SPRAWDZIANU (odblokowano AI, ściągi, gry, komunikatory i dźwięk) na ${pluralizeStations(sentCount)}`,
        nextActive ? 'is-ok' : 'is-cmd'
      );
      showToast(
        nextActive
          ? `Tryb sprawdzianu WŁĄCZONY (${sentCount} stacji).`
          : `Tryb sprawdzianu WYŁĄCZONY (${sentCount} stacji).`,
        'success'
      );
    } else {
      for (const prev of prevStates) {
        prev.st.exam_mode = prev.exam_mode;
        prev.st.content_blocked = prev.content_blocked;
      }
      updateExamModeToggleUI();
      updateContentBlockToggleUI();
      renderStationsGrid();
      showToast('Brak wybranych stanowisk online do trybu sprawdzianu.', 'error');
    }
  } catch (err) {
    for (const prev of prevStates) {
      prev.st.exam_mode = prev.exam_mode;
      prev.st.content_blocked = prev.content_blocked;
    }
    updateExamModeToggleUI();
    updateContentBlockToggleUI();
    renderStationsGrid();
    showToast(err.message, 'error');
  }
}

export async function triggerUserThemeAndWallpaperRefresh(stationIds) {
  const refreshScript = [
    "$sig = '[DllImport(\"user32.dll\", CharSet=CharSet.Unicode)] public static extern bool SystemParametersInfoW(uint uiAction, uint uiParam, string pvParam, uint fWinIni); [DllImport(\"user32.dll\", CharSet=CharSet.Unicode)] public static extern IntPtr SendMessageTimeoutW(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);';",
    'Add-Type -MemberDefinition $sig -Name Win32ThemeRefresh -Namespace TablicaUi -ErrorAction SilentlyContinue;',
    "$wp = 'C:\\ProgramData\\TablicaLabAgent\\wallpaper-navy.bmp';",
    'if (Test-Path $wp) { [void][TablicaUi.Win32ThemeRefresh]::SystemParametersInfoW(20, 0, $wp, 3) };',
    '$r = [UIntPtr]::Zero;',
    "[void][TablicaUi.Win32ThemeRefresh]::SendMessageTimeoutW([IntPtr]0xFFFF, 0x001A, [UIntPtr]::Zero, 'ImmersiveColorSet', 2, 500, [ref]$r);",
    "[void][TablicaUi.Win32ThemeRefresh]::SendMessageTimeoutW([IntPtr]0xFFFF, 0x001A, [UIntPtr]::Zero, 'Policy', 2, 500, [ref]$r);",
    "Write-Output 'Odswiezono motyw jasny i granatowa tapete w sesji ucznia.'"
  ].join(' ');

  try {
    await apiPost('/api/shell/run', {
      station_ids: stationIds,
      context: 'user',
      shell: 'power_shell',
      script: refreshScript,
      timeout_secs: 20
    });
  } catch {
    // Brak aktywnej sesji użytkownika lub stanowisko wyłączone — zmiany wejdą przy logowaniu
  }
}


export async function setHandRaised(raised, explicitStationIds = null) {
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  try {
    const res = await apiPost('/api/hand', {
      station_ids: stationIds,
      raised: Boolean(raised)
    });
    const sentCount = Number(res.sent_count || 0);
    if (sentCount > 0) {
      showToast(
        raised
          ? `Podniesiono rękę (${sentCount} stacji).`
          : `Opuszczono rękę (${sentCount} stacji).`,
        'success'
      );
    }
  } catch (err) {
    showToast(err.message, 'error');
  }
}

export async function sendStudentMessage(message, durationSecs = 12, clearHand = true, explicitStationIds = null) {
  const clean = String(message || '').trim();
  if (!clean) return;
  const stationIds = Array.isArray(explicitStationIds) ? explicitStationIds : getTargetStationIds();
  try {
    const res = await apiPost('/api/message', {
      station_ids: stationIds,
      message: clean,
      duration_secs: Number(durationSecs) || 12,
      clear_hand: Boolean(clearHand)
    });
    const sentCount = Number(res.sent_count || 0);
    if (sentCount > 0) {
      appendConsoleLine(
        els.dockConsoleLog,
        `> Wysłano dyskretną wiadomość "${clean}" na ${pluralizeStations(sentCount)}`,
        'is-ok'
      );
      showToast(`Wysłano wiadomość (${sentCount} stacji).`, 'success');
    } else {
      showToast('Brak wybranych stanowisk online do wysłania wiadomości.', 'error');
    }
  } catch (err) {
    showToast(err.message, 'error');
  }
}

export async function endLessonAndRestoreDefaults() {
  try {
    if (state.voiceStreaming || (state.snapshot && state.snapshot.voice_active)) {
      await stopVoiceBroadcast(true);
    }

    const res = await apiPost('/api/reset-room', { close_browsers: false });
    state.snapshot.classroom_mode = res.mode || 'work';
    state.audioMuted = false;

    if (res.lesson_steps) {
      state.snapshot.lesson_steps = res.lesson_steps;
    } else if (state.snapshot.lesson_steps) {
      state.snapshot.lesson_steps.active = false;
      state.snapshot.lesson_steps.current_step = null;
    }

    const stations = state.snapshot.stations || [];
    const onlineStations = stations.filter((s) => s.online);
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
    updateFileLockToggleUI();
    updatePersonalizationToggleUI();
    updateVoiceToggleUI();
    updateStepsButtonUI();
    renderStationsGrid();

    const count = Number(res.sent_count || res.count || onlineStations.length || 0);
    appendConsoleLine(
      els.dockConsoleLog,
      `> Reset sali: przywrócono tryb Praca i domyślne blokady (YT/gry, pliki ACL, wygląd) na ${pluralizeStations(count)}.`,
      'is-ok'
    );
    showToast(`Reset sali wykonany (${pluralizeStations(count)}).`, 'success');
  } catch (err) {
    showToast(err.message, 'error');
  }
}

