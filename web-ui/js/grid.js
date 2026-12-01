import { clearAllGridFrameVisuals, openFocusModal } from './focus.js';
import { updateTargetSummaries } from './modals.js';
import { setDemoMode, setExamMode, setHandRaised, updateAudioMuteUI, updateClassroomModeUI, updateContentBlockToggleUI, updateDemoToggleUI, updateExamModeToggleUI, updateFileLockToggleUI, updatePersonalizationToggleUI, updateScreenLockToggleUI } from './policies.js';
import { els, state } from './state.js';
import { apiPost, createSvgIcon, getScopeDescription, showToast } from './utils.js';
import { disableVoiceForStation, updateVoiceToggleUI } from './voice_steps.js';
import { sendWs } from './ws.js';

/* --- Renderowanie nagłówka i zakresów --- */

export function renderHeaderCountersOnly() {
  const stations = state.snapshot.stations || [];
  const onlineCount = stations.filter((s) => s.online).length;
  els.onlineCounter.textContent = `${onlineCount} / ${stations.length}`;

  const raisedStations = stations
    .filter((s) => s.online && s.hand_raised)
    .sort((a, b) => (a.hand_queue_pos || 9999) - (b.hand_queue_pos || 9999));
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
      els.btnRaisedHandsPill.title = `Podniesiona ręka (${raisedStations.length}): ${names} — kliknij, aby zaznaczyć (Shift+klik: opuść wszystkie)`;
    }
  }

  if (state.snapshot.server_version) {
    els.serverVersionBadge.textContent = `v${state.snapshot.server_version}`;
    if (els.wsStatusPill) {
      const wsLbl = els.wsStatusText.textContent || 'Połączono';
      els.wsStatusPill.title = `${wsLbl} · v${state.snapshot.server_version}`;
    }
  }
}

export function renderHeaderCounters() {
  renderHeaderCountersOnly();
  updateSelectionUI();
}

export function updateLivePreviewToggleUI() {
  const btn = els.btnToggleLivePreview;
  if (!btn) return;
  const active = Boolean(state.livePreviewEnabled);
  btn.setAttribute('aria-pressed', active ? 'true' : 'false');
  btn.classList.toggle('is-active', active);
  btn.classList.toggle('is-paused', !active);
  const eyeOpen = btn.querySelector('.icon-eye-open');
  const eyeClosed = btn.querySelector('.icon-eye-closed');
  if (eyeOpen) eyeOpen.hidden = !active;
  if (eyeClosed) eyeClosed.hidden = active;
  if (els.livePreviewLabel) {
    els.livePreviewLabel.textContent = active ? 'Podgląd: WŁ.' : 'Podgląd: WYŁ.';
  }
}

export function setLivePreviewEnabled(enabled) {
  state.livePreviewEnabled = Boolean(enabled);
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem('tablica_live_preview_enabled', state.livePreviewEnabled ? '1' : '0');
    }
  } catch {
    // ignoruj brak dostępu do localStorage
  }
  updateLivePreviewToggleUI();
  if (!state.livePreviewEnabled) {
    clearAllGridFrameVisuals();
  }
  syncVisibleStationsToServer(true);
}

export function updateSelectionUI() {
  const count = state.selectedIds.size;
  const scopeDesc = getScopeDescription();

  els.selectionScopeBadge.textContent = count > 0 ? `${count} zazn. ×` : 'Cała klasa';
  els.selectionScopeBadge.title = count > 0 ? 'Kliknij, aby wyczyścić zaznaczenie' : 'Akcje dotyczą całej klasy';
  els.selectionScopeBadge.classList.toggle('has-selection', count > 0);
  if (els.btnSelectNone) {
    els.btnSelectNone.hidden = count === 0;
  }
  els.dockScopeLabel.textContent = `Zakres: ${scopeDesc}`;
  if (els.itSidebarScopeLabel) {
    els.itSidebarScopeLabel.textContent = `Zakres: ${scopeDesc}`;
  }

  for (const tag of document.querySelectorAll('[data-scope-tag]')) {
    tag.textContent = count > 0 ? String(count) : '';
    tag.hidden = count === 0;
  }

  // Aktualizacja klas .is-selected oraz checkboxów na kafelkach
  for (const [id, refs] of state.cardRefs.entries()) {
    const selected = state.selectedIds.has(id);
    refs.card.classList.toggle('is-selected', selected);
    if (refs.cb.checked !== selected) {
      refs.cb.checked = selected;
    }
  }

  updateClassroomModeUI();
  updateAudioMuteUI();
  updateContentBlockToggleUI();
  updateExamModeToggleUI();
  updateDemoToggleUI();
  updateScreenLockToggleUI();
  updateVoiceToggleUI();
  updatePersonalizationToggleUI();
  updateFileLockToggleUI();
}

export function closeAllStationCardMenus(exceptStationId = null) {
  for (const [sid, refs] of state.cardRefs.entries()) {
    if (sid === exceptStationId) continue;
    if (refs.cardMenu && !refs.cardMenu.hidden) {
      refs.cardMenu.hidden = true;
    }
    if (refs.menuBtn) {
      refs.menuBtn.setAttribute('aria-expanded', 'false');
    }
    if (refs.card) {
      refs.card.classList.remove('is-menu-open');
    }
  }
}

/* --- Karty stanowisk i układ ławek --- */

export function telemetryLevelClass(pct) {
  if (pct >= 85) return 'is-crit';
  if (pct >= 65) return 'is-high';
  return '';
}

export function patchStationCard(refs, st) {
  const selected = state.selectedIds.has(st.id);
  refs.card.classList.toggle('is-selected', selected);
  refs.card.classList.toggle('is-locked', Boolean(st.locked));
  refs.card.classList.toggle('is-hand-raised', Boolean(st.online && st.hand_raised));
  refs.card.classList.toggle('is-moderator', Boolean(st.online && st.is_moderator));
  refs.card.classList.toggle('is-offline', !st.online);
  refs.cb.checked = selected;
  refs.nameEl.textContent = st.name || st.id;

  refs.statusPill.className = `mini-pill status-dot-pill ${st.online ? 'is-online' : 'is-offline'}`;
  refs.statusPill.title = st.online ? 'Online' : 'Offline';
  refs.statusText.textContent = st.online ? 'Online' : 'Offline';

  if (refs.modPill) {
    refs.modPill.hidden = !(st.online && st.is_moderator);
  }
  if (refs.chatPill) {
    const unread = Number(st.unread_chat_count || 0);
    refs.chatPill.hidden = unread <= 0;
    if (unread > 0) {
      refs.chatPill.textContent = `💬 ${unread}`;
    }
  }
  if (refs.menuModBtn) {
    refs.menuModBtn.textContent = st.is_moderator ? 'Odbierz moderatora' : 'Mianuj moderatorem';
  }
  if (refs.handPill) {
    const showHand = Boolean(st.online && st.hand_raised);
    refs.handPill.hidden = !showHand;
    if (showHand) {
      const pos = st.hand_queue_pos ? `#${st.hand_queue_pos}` : '';
      refs.handPill.textContent = pos ? `✋ ${pos}` : '✋';
      const notePart = st.hand_note ? ` — „${st.hand_note}”` : '';
      refs.handPill.title = `Kolejka ${pos || '#?'}${notePart} — kliknij, aby opuścić (Shift+klik: wiadomość)`;
    }
  }
  if (refs.handNoteEl) {
    const note = st.online && st.hand_raised && st.hand_note ? String(st.hand_note).trim() : '';
    refs.handNoteEl.hidden = !note;
    if (note) {
      const posPrefix = st.hand_queue_pos ? `#${st.hand_queue_pos} ` : '';
      refs.handNoteEl.textContent = `✋ ${posPrefix}${note}`;
      refs.handNoteEl.title = note;
    }
  }
  if (refs.demoPill) {
    refs.demoPill.hidden = !(st.online && st.demo_mode);
  }
  if (refs.voicePill) {
    refs.voicePill.hidden = !(st.online && st.voice_receiving);
  }
  refs.lockPill.hidden = !st.locked;
  if (refs.examPill) {
    refs.examPill.hidden = !(st.online && st.exam_mode);
  }
  if (refs.stepsPill) {
    const totalSteps = Number(st.steps_total || 0);
    const doneSteps = Number(st.steps_done || 0);
    const showSteps = Boolean(st.online && totalSteps > 0);
    refs.stepsPill.hidden = !showSteps;
    if (showSteps) {
      refs.stepsPill.textContent = `✓ ${doneSteps}/${totalSteps}`;
      refs.stepsPill.classList.toggle('is-complete', doneSteps >= totalSteps);
      refs.stepsPill.title = `Postęp kroków lekcji: ${doneSteps} z ${totalSteps} wykonanych`;
    }
  }

  const cpu = Math.max(0, Math.min(100, Math.round(Number(st.cpu_percent || 0))));
  const ram = Math.max(0, Math.min(100, Math.round(Number(st.ram_percent || 0))));
  const userName = st.os_user || 'brak sesji';
  const ipStr = st.ip || '—';
  const diagSummary = `Użytkownik: ${userName} · IP: ${ipStr} · CPU: ${cpu}% · RAM: ${ram}%`;

  const warnReasons = [];
  if (!st.online) {
    warnReasons.push('Stanowisko offline');
  } else {
    if (!st.helper_connected) warnReasons.push('Brak aktywnej sesji pulpitu');
    if (ram >= 90) warnReasons.push(`Wysokie użycie RAM (${ram}%)`);
  }
  if (refs.warnPill) {
    refs.warnPill.hidden = warnReasons.length === 0;
    const warnTitle = warnReasons.length > 0 ? `${warnReasons.join(' • ')} (${diagSummary})` : diagSummary;
    refs.warnPill.title = warnTitle;
    refs.warnPill.setAttribute('aria-label', warnTitle);
  }
  refs.nameEl.title = diagSummary;

  const frame = state.frames.get(st.id);
  if (frame && st.online && state.livePreviewEnabled && !state.bgStreamPaused) {
    if (!frame.url && frame.blob) {
      frame.url = URL.createObjectURL(frame.blob);
    }
    const frameUrl = frame.url || frame.src;
    if (frameUrl) {
      if (refs.img.dataset.frameUrl !== frameUrl) {
        refs.img.src = frameUrl;
        refs.img.dataset.frameUrl = frameUrl;
      }
      refs.img.hidden = false;
      refs.placeholder.hidden = true;
    } else {
      if (refs.img.dataset.frameUrl) {
        refs.img.removeAttribute('src');
        delete refs.img.dataset.frameUrl;
      }
      refs.img.hidden = true;
      refs.placeholder.hidden = false;
      refs.placeholderText.textContent = 'Oczekiwanie na podgląd ekranu...';
    }
  } else {
    if (refs.img.dataset.frameUrl) {
      refs.img.removeAttribute('src');
      delete refs.img.dataset.frameUrl;
    }
    refs.img.hidden = true;
    refs.placeholder.hidden = false;
    if (!st.online) {
      refs.placeholderText.textContent = 'Stanowisko offline';
    } else if (!state.livePreviewEnabled) {
      refs.placeholderText.textContent = 'Podgląd wyłączony (tryb oszczędny)';
    } else if (state.bgStreamPaused) {
      refs.placeholderText.textContent = 'Podgląd wstrzymany w tle';
    } else {
      refs.placeholderText.textContent = 'Oczekiwanie na podgląd ekranu...';
    }
  }

  refs.activeWin.textContent = st.online
    ? (st.active_window || 'Pulpit')
    : 'Rozłączono';

  refs.streamBadge.hidden = !(st.online && st.stream_mode === 'focus');
  refs.streamBadge.textContent = st.stream_mode === 'focus' ? 'FOCUS' : '';

  if (refs.hoverLockBtn) {
    const isLocked = Boolean(st.locked);
    refs.hoverLockBtn.classList.toggle('is-locked-active', isLocked);
    refs.hoverLockBtn.setAttribute('aria-pressed', isLocked ? 'true' : 'false');
    refs.hoverLockBtn.setAttribute('aria-label', `${isLocked ? 'Odblokuj' : 'Zablokuj'} ${st.name}`);
    refs.hoverLockBtn.title = isLocked ? 'Odblokuj ten ekran' : 'Zablokuj ten ekran';
    if (refs.hoverLockClosedIcon) refs.hoverLockClosedIcon.style.display = isLocked ? 'none' : '';
    if (refs.hoverLockOpenIcon) refs.hoverLockOpenIcon.style.display = isLocked ? '' : 'none';
    if (refs.hoverLockLabel) refs.hoverLockLabel.textContent = isLocked ? 'Odblokuj' : 'Zablokuj';
  }
}

export function createStationCard(st, draggableMode) {
  const card = document.createElement('article');
  card.className = 'station-card is-compact';
  card.dataset.stationId = st.id;
  if (draggableMode) {
    card.classList.add('is-draggable');
    card.draggable = true;
    card.addEventListener('dragstart', (e) => {
      state.isDraggingCard = true;
      e.dataTransfer.setData('text/plain', st.id);
      e.dataTransfer.effectAllowed = 'move';
    });
    card.addEventListener('dragend', () => {
      state.isDraggingCard = false;
    });
  }

  // Nagłówek z checkboxem wyboru
  const head = document.createElement('div');
  head.className = 'station-card-head';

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

  const nameEl = document.createElement('span');
  nameEl.className = 'station-name';
  selectLabel.append(cb, nameEl);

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
  modPill.addEventListener('click', async (e) => {
    e.stopPropagation();
    try {
      await apiPost('/api/moderator', { station_id: st.id, active: false });
      showToast(`Odebrano rolę Moderatora: ${st.name}`);
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  const chatPill = document.createElement('button');
  chatPill.type = 'button';
  chatPill.className = 'mini-pill is-chat-unread';
  chatPill.title = 'Nieprzeczytane wiadomości czatu — kliknij, aby odpowiedzieć';
  chatPill.setAttribute('aria-label', 'Otwórz czat pomocy z tym uczniem');
  chatPill.style.cursor = 'pointer';
  chatPill.hidden = true;
  chatPill.addEventListener('click', (e) => {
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
  handPill.textContent = '✋';
  handPill.addEventListener('click', (e) => {
    e.stopPropagation();
    if (e.shiftKey && els.dialogMessage) {
      state.selectedIds.clear();
      state.selectedIds.add(st.id);
      updateSelectionUI();
      updateTargetSummaries();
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
  demoPill.addEventListener('click', (e) => {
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
  voicePill.addEventListener('click', (e) => {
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
  lockPill.addEventListener('click', async (e) => {
    e.stopPropagation();
    try {
      await apiPost('/api/lock', {
        station_ids: [st.id],
        active: false,
        message: ''
      });
      showToast(`Odblokowano ${st.name}`);
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  const examPill = document.createElement('button');
  examPill.type = 'button';
  examPill.className = 'mini-pill icon-pill is-exam-mode';
  examPill.title = 'Tryb sprawdzianu aktywny — kliknij, aby wyłączyć';
  examPill.setAttribute('aria-label', 'Wyłącz tryb sprawdzianu na tym stanowisku');
  examPill.style.cursor = 'pointer';
  examPill.appendChild(createSvgIcon('shield', 12));
  examPill.addEventListener('click', (e) => {
    e.stopPropagation();
    void setExamMode(false, [st.id]);
  });

  const stepsPill = document.createElement('span');
  stepsPill.className = 'mini-pill is-steps-progress';
  stepsPill.hidden = true;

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
    demoPill,
    voicePill,
    lockPill,
    examPill,
    warnPill,
    statusPill
  );
  head.append(selectLabel, pills);

  // Przycisk podglądu ekranu w zaokrąglonej ramce + akcje hover
  const screenWrap = document.createElement('div');
  screenWrap.className = 'station-screen-wrap';

  const screenBtn = document.createElement('button');
  screenBtn.type = 'button';
  screenBtn.className = 'station-screen-btn';
  screenBtn.setAttribute('aria-label', `Otwórz podgląd i sterowanie: ${st.name}`);

  const img = document.createElement('img');
  img.className = 'station-screen-img';
  img.alt = `Ekran stanowiska ${st.name}`;
  img.decoding = 'async';
  img.draggable = false;
  img.hidden = true;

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

  screenBtn.append(img, placeholder, overlay);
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
  hoverLockLabel.textContent = 'Zablokuj';
  hoverLockBtn.append(hoverLockClosedIcon, hoverLockOpenIcon, hoverLockLabel);
  hoverLockBtn.addEventListener('click', async (e) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    const current = (state.snapshot.stations || []).find((x) => x.id === st.id);
    const nextLocked = !(current && current.locked);
    try {
      await apiPost('/api/lock', {
        station_ids: [st.id],
        active: nextLocked,
        message: nextLocked ? state.lastLockMessage : ''
      });
      showToast(`${nextLocked ? 'Zablokowano' : 'Odblokowano'} ${st.name}`);
    } catch (err) {
      showToast(err.message, 'error');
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
  hoverMsgBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    state.selectedIds.clear();
    state.selectedIds.add(st.id);
    updateSelectionUI();
    updateTargetSummaries();
    if (els.dialogMessage) {
      els.dialogMessage.showModal();
    }
  });

  const menuBtn = document.createElement('button');
  menuBtn.type = 'button';
  menuBtn.className = 'station-hover-btn';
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
  menuDiagBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    openFocusModal(st.id, true);
  });

  const menuPowerBtn = document.createElement('button');
  menuPowerBtn.type = 'button';
  menuPowerBtn.className = 'station-card-menu-item';
  menuPowerBtn.setAttribute('role', 'menuitem');
  menuPowerBtn.textContent = 'Zasilanie...';
  menuPowerBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    state.selectedIds.clear();
    state.selectedIds.add(st.id);
    updateSelectionUI();
    updateTargetSummaries();
    if (els.dialogPower) {
      els.dialogPower.showModal();
    }
  });

  const menuModBtn = document.createElement('button');
  menuModBtn.type = 'button';
  menuModBtn.className = 'station-card-menu-item';
  menuModBtn.setAttribute('role', 'menuitem');
  menuModBtn.textContent = st.is_moderator ? 'Odbierz moderatora' : 'Mianuj moderatorem';
  menuModBtn.addEventListener('click', async (e) => {
    e.stopPropagation();
    closeAllStationCardMenus();
    const current = (state.snapshot.stations || []).find((x) => x.id === st.id);
    const nextActive = !(current && current.is_moderator);
    try {
      await apiPost('/api/moderator', {
        station_id: st.id,
        active: nextActive,
        open_now: true
      });
      showToast(nextActive ? `Nadano rolę Moderatora: ${st.name}` : `Odebrano rolę Moderatora: ${st.name}`, 'success');
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  cardMenu.append(menuDiagBtn, menuModBtn, menuPowerBtn);

  menuBtn.addEventListener('click', (e) => {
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

  hoverActions.append(hoverLockBtn, hoverMsgBtn, menuBtn);
  screenWrap.append(screenBtn, hoverActions, cardMenu);
  card.append(head, screenWrap, handNoteEl);

  const refs = {
    card,
    cb,
    nameEl,
    statusPill,
    statusText,
    modPill,
    chatPill,
    menuModBtn,
    handPill,
    handNoteEl,
    demoPill,
    voicePill,
    lockPill,
    examPill,
    stepsPill,
    warnPill,
    img,
    placeholder,
    placeholderText,
    activeWin,
    streamBadge,
    hoverLockBtn,
    hoverLockClosedIcon,
    hoverLockOpenIcon,
    hoverLockLabel,
    hoverMsgBtn,
    menuBtn,
    cardMenu
  };
  state.cardRefs.set(st.id, refs);
  patchStationCard(refs, st);
  return card;
}

export function getFilteredStations() {
  const all = state.snapshot.stations || [];
  const q = state.filterQuery.trim().toLowerCase();
  if (!q) return all;
  return all.filter((st) => {
    return (
      (st.name || '').toLowerCase().includes(q) ||
      (st.hostname || '').toLowerCase().includes(q) ||
      (st.ip || '').toLowerCase().includes(q) ||
      (st.os_user || '').toLowerCase().includes(q) ||
      (st.active_window || '').toLowerCase().includes(q)
    );
  });
}

export function renderRowSelectButtons(rows, cols, slotAssignmentMap) {
  els.rowSelectBar.innerHTML = '';
  for (let r = 0; r < rows; r += 1) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'btn btn-xs btn-secondary';
    btn.textContent = `Rząd ${r + 1}`;
    btn.title = `Zaznacz wszystkie stanowiska w rzędzie ${r + 1} (przytrzymaj Shift, aby dodać)`;
    btn.addEventListener('click', (e) => {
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

export function ensureGridObserver() {
  if (state.gridObserver || typeof IntersectionObserver !== 'function') {
    return state.gridObserver;
  }
  state.gridObserver = new IntersectionObserver(
    (entries) => {
      let changed = false;
      for (const entry of entries) {
        const sid = entry.target?.dataset?.stationId;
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
    { rootMargin: '180px 0px', threshold: 0.01 }
  );
  return state.gridObserver;
}

export function scheduleVisibleStationsSync() {
  if (state.visibleSyncTimer) {
    clearTimeout(state.visibleSyncTimer);
  }
  state.visibleSyncTimer = setTimeout(() => {
    state.visibleSyncTimer = 0;
    syncVisibleStationsToServer(false);
  }, 150);
}

export function syncVisibleStationsToServer(force = false) {
  if (!state.ws || state.ws.readyState !== WebSocket.OPEN) return;
  if ((!state.livePreviewEnabled || (document.hidden && state.bgStreamPaused)) && !state.focusStationId) {
    const pausedKey = '__PAUSED__';
    if (force || state.lastSentVisibleKey !== pausedKey) {
      state.lastSentVisibleKey = pausedKey;
      sendWs({ type: 'set_visible_stations', station_ids: ['__paused__'] });
    }
    return;
  }
  const allStations = state.snapshot.stations || [];
  const onlineSet = new Set(allStations.filter((s) => s.online).map((s) => s.id));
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

  let payloadIds;
  let key;
  const hasFilter = Boolean((state.filterQuery || '').trim());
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

export function renderStationsGrid() {
  els.btnToggleLayoutMode.classList.toggle('is-active', state.deskMapMode);
  els.btnToggleLayoutMode.setAttribute('aria-pressed', state.deskMapMode ? 'true' : 'false');
  els.btnToggleLayoutMode.title = state.deskMapMode ? 'Widok siatki' : 'Układ ławek';
  els.layoutModeBtnText.textContent = state.deskMapMode ? 'Widok siatki' : 'Układ ławek';

  const allStations = state.snapshot.stations || [];
  const hasAnyStations = allStations.length > 0;
  els.emptyPairingCard.hidden = hasAnyStations;
  els.stationsStage.hidden = !hasAnyStations;

  if (state.gridObserver) {
    state.gridObserver.disconnect();
  }
  state.visibleStationIds.clear();
  state.cardRefs.clear();
  els.stationsContainer.innerHTML = '';

  if (!hasAnyStations) {
    els.layoutToolbar.hidden = true;
    els.teacherDeskBanner.hidden = true;
    return;
  }

  const filtered = getFilteredStations();
  const filteredIds = new Set(filtered.map((s) => s.id));
  const obs = ensureGridObserver();

  if (!state.deskMapMode) {
    els.stationsContainer.classList.remove('is-desk-map');
    els.layoutToolbar.hidden = true;
    els.teacherDeskBanner.hidden = true;

    for (const st of filtered) {
      const card = createStationCard(st, false);
      els.stationsContainer.appendChild(card);
      if (obs) obs.observe(card);
    }
    scheduleVisibleStationsSync();
    return;
  }

  // Tryb układu ławek (drag-and-drop)
  els.stationsContainer.classList.add('is-desk-map');
  els.layoutToolbar.hidden = false;
  els.teacherDeskBanner.hidden = false;

  const layout = state.snapshot.layout || { rows: 4, cols: 5, placements: {} };
  const rows = Math.max(1, Math.min(10, Number(els.layoutRows.value) || layout.rows || 4));
  const cols = Math.max(1, Math.min(10, Number(els.layoutCols.value) || layout.cols || 5));
  els.layoutRows.value = String(rows);
  els.layoutCols.value = String(cols);
  els.stationsContainer.style.setProperty('--desk-cols', String(cols));

  const mergedPlacements = { ...(layout.placements || {}), ...state.draftPlacements };
  const slotToStation = new Map();
  const unplaced = [];

  for (const st of allStations) {
    const slot = mergedPlacements[st.id] || st.desk_slot;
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

  const visibleSlotMap = new Map();

  for (let r = 0; r < rows; r += 1) {
    for (let c = 0; c < cols; c += 1) {
      const slotEl = document.createElement('div');
      slotEl.className = 'desk-slot';
      slotEl.dataset.row = String(r);
      slotEl.dataset.col = String(c);

      let occupant = slotToStation.get(`${r}:${c}`);
      if (!occupant && unplaced.length > 0) {
        occupant = unplaced.shift();
        slotToStation.set(`${r}:${c}`, occupant);
        state.draftPlacements[occupant.id] = { row: r, col: c };
      }

      if (occupant && filteredIds.has(occupant.id)) {
        visibleSlotMap.set(`${r}:${c}`, occupant);
        slotEl.classList.add('is-occupied');
        const card = createStationCard(occupant, true);
        slotEl.appendChild(card);
        if (obs) obs.observe(card);
      } else {
        const lbl = document.createElement('span');
        lbl.className = 'desk-empty-label';
        lbl.textContent = occupant
          ? `${occupant.name} (ukryte filtrem)`
          : `Ławka R${r + 1} • M${c + 1}`;
        slotEl.appendChild(lbl);
      }

      slotEl.addEventListener('dragover', (e) => {
        e.preventDefault();
        slotEl.classList.add('is-drag-over');
      });

      slotEl.addEventListener('dragleave', () => {
        slotEl.classList.remove('is-drag-over');
      });

      slotEl.addEventListener('drop', (e) => {
        e.preventDefault();
        slotEl.classList.remove('is-drag-over');
        state.isDraggingCard = false;
        const draggedId = e.dataTransfer.getData('text/plain');
        if (!draggedId) return;

        const targetRow = Number(slotEl.dataset.row);
        const targetCol = Number(slotEl.dataset.col);
        const currentPlacements = {
          ...(state.snapshot.layout.placements || {}),
          ...state.draftPlacements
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

      els.stationsContainer.appendChild(slotEl);
    }
  }

  renderRowSelectButtons(rows, cols, visibleSlotMap);
  scheduleVisibleStationsSync();
}

/* --- Zaznaczanie prostokątem myszy (Marquee Selection) --- */

export function setupMarqueeSelection() {
  let active = false;
  let movedBeyondThreshold = false;
  let startX = 0;
  let startY = 0;
  let baseSelection = new Set();

  const isInteractiveTarget = (target) => {
    if (!(target instanceof Element)) return false;
    return Boolean(target.closest('.station-card, button, input, select, textarea, a, label'));
  };

  els.stationsStage.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    if (state.isDraggingCard || isInteractiveTarget(e.target)) return;

    const stageRect = els.stationsStage.getBoundingClientRect();
    startX = e.clientX - stageRect.left;
    startY = e.clientY - stageRect.top;
    active = true;
    movedBeyondThreshold = false;
    baseSelection = e.shiftKey || e.ctrlKey || e.metaKey ? new Set(state.selectedIds) : new Set();

    els.stationsStage.setPointerCapture(e.pointerId);
  });

  els.stationsStage.addEventListener('pointermove', (e) => {
    if (!active) return;

    const stageRect = els.stationsStage.getBoundingClientRect();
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
    els.stationsStage.classList.add('is-marquee');
    els.marqueeBox.hidden = false;
    els.marqueeBox.style.left = `${left}px`;
    els.marqueeBox.style.top = `${top}px`;
    els.marqueeBox.style.width = `${width}px`;
    els.marqueeBox.style.height = `${height}px`;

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

  const finishMarquee = (e) => {
    if (!active) return;
    active = false;
    if (!movedBeyondThreshold && !(e.shiftKey || e.ctrlKey || e.metaKey) && state.selectedIds.size > 0) {
      state.selectedIds.clear();
      updateSelectionUI();
    }
    els.stationsStage.classList.remove('is-marquee');
    els.marqueeBox.hidden = true;
    if (els.stationsStage.hasPointerCapture(e.pointerId)) {
      els.stationsStage.releasePointerCapture(e.pointerId);
    }
  };

  els.stationsStage.addEventListener('pointerup', finishMarquee);
  els.stationsStage.addEventListener('pointercancel', finishMarquee);
}

