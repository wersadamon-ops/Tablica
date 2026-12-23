import '@fontsource-variable/inter/wght.css';
import './styles/tokens.css';
import './styles/teacher.css';
import {
  apiPost,
  closeAllOpenDialogs,
  copyToClipboard,
  encodeUtf8Base64,
  getErrorMessage,
  getScopeDescription,
  getStationName,
  getTargetStationIds,
  readFileAsBase64,
  registerUnauthorizedHook,
  sanitizeMacroId,
  showToast,
} from './net/http';
import { applySnapshot, connectWebSockets, initWsDispatcher, refreshStateSilently } from './net/ws';
import { closeWebSocket, connectVideoWebSocket, sendWs } from './net/wsTransport';
import { els, type NormalizedPoint, state } from './state/store';
import type {
  ArrowResponse,
  AuthLoginResponse,
  AuthMeResponse,
  ChatSendResponse,
  ClassroomLayout,
  ClassroomMode,
  ClearArrowsResponse,
  CollectFilesResponse,
  DispatchCountResponse,
  ExecContext,
  FirstAidProgram,
  GetStateResponse,
  MouseBtn,
  OtaTriggerResponse,
  PollPresetKind,
  PowerKind,
  RunShellResponse,
  SendFileResponse,
  SetFirstAidProgramResponse,
  ShellKind,
  UpsertMacroResponse,
} from './types/protocol';
import {
  applyPollPreset,
  openCheckinDialog,
  openPollDialog,
  openTimerDialog,
  promptRenameStudent,
  requestCheckin,
  sendTimerAction,
  startPoll,
  stopPoll,
  syncTimerFinishSubpathVisibility,
  updateTimerUI,
} from './ui/classroomTools';
import { initCommandPalette } from './ui/commandPalette';
import {
  appendConsoleLine,
  cancelPendingMouseMove,
  clearFocusArrowOverlay,
  clearFocusCanvas,
  exitFocusFullscreen,
  flushPendingMouseMove,
  handleFocusNextRaisedHand,
  keyboardEventToVk,
  navigateFocusStation,
  pushStationTerminalLine,
  registerFocusHooks,
  releaseAllPressedKeys,
  sendRemoteInput,
  setArrowModeActive,
  setFocusChatOpen,
  setFocusZoom1x1,
  setRemoteControlActive,
  showFocusArrowPreview,
  toggleFocusFullscreen,
  toggleFocusInfoBar,
  toggleFocusTerminal,
  updateFocusFullscreenUi,
  updateTermPrompt,
} from './ui/focus';
import {
  applyOfftaskRadarUI,
  closeAllStationCardMenus,
  closeHandsQueuePopover,
  getFilteredStations,
  patchCardChatBadge,
  registerGridHooks,
  renderClassPulseBar,
  renderStationsGrid,
  setGridDensity,
  setGridSort,
  setLivePreviewEnabled,
  setupMarqueeSelection,
  syncVisibleStationsToServer,
  toggleHandsQueuePopover,
  updateLivePreviewToggleUI,
  updateSelectionUI,
} from './ui/grid';
import { redrawCachedGridCanvases, releaseAllGridCanvases } from './ui/gridCanvas';
import { hydrateIcons } from './ui/icons';
import {
  closeCollectedFilePreview,
  downloadStudentAgent,
  launchTargetOnStations,
  openPairingModal,
  registerModalHooks,
  renderCollectedBatches,
  renderOtaTable,
  renderQuickApps,
  runBuiltinMacroById,
  setupDialogStandards,
  stepCollectedFilePreview,
  toggleMobileDock,
  updateTargetSummaries,
} from './ui/modals';
import {
  endLessonAndRestoreDefaults,
  getContentBlockToggleState,
  getFileLockToggleState,
  getPersonalizationToggleState,
  registerPolicyHooks,
  sendStudentMessage,
  setAudioMute,
  setClassroomMode,
  setContentBlock,
  setFileLock,
  setHandRaised,
  setPersonalizationPolicy,
  toggleClassroomMode,
} from './ui/policies';
import { playUiSound, saveUiSoundsPreference } from './ui/soundFx';
import { initThemeToggle } from './ui/theme';
import {
  deleteSelectedTemplate,
  loadSelectedTemplate,
  openStepsDialog,
  publishLessonSteps,
  releaseLocalVoicePipeline,
  renderStepsEditor,
  saveCurrentAsTemplate,
  toggleVoiceBroadcast,
  triggerWakeOnLan,
} from './ui/voiceSteps';

function switchToAuthScreen(errorMessage = ''): void {
  state.authenticated = false;
  state.user = null;
  releaseLocalVoicePipeline();
  closeAllOpenDialogs();
  closeWebSocket();
  releaseAllGridCanvases(true);
  clearFocusCanvas();
  if (els.bootScreen) els.bootScreen.hidden = true;
  if (els.appShell) els.appShell.hidden = true;
  if (els.authView) els.authView.hidden = false;
  if (els.loginError && els.loginPassword) {
    if (errorMessage) {
      els.loginError.textContent = errorMessage;
      els.loginError.hidden = false;
      els.loginPassword.setAttribute('aria-invalid', 'true');
    } else {
      els.loginError.hidden = true;
      els.loginPassword.removeAttribute('aria-invalid');
    }
    requestAnimationFrame(() => {
      els.loginPassword?.focus();
    });
  }
}

function switchToAppShell(): void {
  state.authenticated = true;
  if (els.bootScreen) els.bootScreen.hidden = true;
  if (els.authView) els.authView.hidden = true;
  if (els.appShell) els.appShell.hidden = false;
}

function bindEvents(): void {
  // Logowanie i wylogowanie
  els.btnTogglePassword?.addEventListener('click', () => {
    if (!els.loginPassword || !els.btnTogglePassword) return;
    const isHidden = els.loginPassword.type === 'password';
    els.loginPassword.type = isHidden ? 'text' : 'password';
    els.btnTogglePassword.setAttribute('aria-pressed', isHidden ? 'true' : 'false');
    els.btnTogglePassword.setAttribute('aria-label', isHidden ? 'Ukryj hasło' : 'Pokaż hasło');
  });

  els.loginPassword?.addEventListener('input', () => {
    if (els.loginError) els.loginError.hidden = true;
    els.loginPassword?.removeAttribute('aria-invalid');
  });

  els.loginForm?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    if (!els.loginPassword || !els.btnLoginSubmit || !els.loginError) return;
    const password = els.loginPassword.value;
    if (!password) {
      els.loginError.textContent = 'Wpisz hasło dostępu.';
      els.loginError.hidden = false;
      els.loginPassword.setAttribute('aria-invalid', 'true');
      els.loginPassword.focus();
      return;
    }

    els.btnLoginSubmit.disabled = true;
    try {
      const res = await fetch('/api/auth/login', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ password }),
      });
      if (!res.ok) {
        let msg = 'Nieprawidłowe hasło dostępu.';
        try {
          const body = (await res.json()) as { error?: string; message?: string };
          if (body.error || body.message) msg = body.error ?? body.message ?? msg;
        } catch {
          // użyj domyślnego komunikatu
        }
        els.loginError.textContent = msg;
        els.loginError.hidden = false;
        els.loginPassword.setAttribute('aria-invalid', 'true');
        els.loginPassword.focus();
        return;
      }

      const data = (await res.json()) as AuthLoginResponse;
      state.user = data.user || 'nauczyciel';
      els.loginPassword.value = '';
      await bootstrapAuthenticatedSession();
    } catch {
      els.loginError.textContent = 'Brak połączenia z serwerem Tablica RMM.';
      els.loginError.hidden = false;
    } finally {
      els.btnLoginSubmit.disabled = false;
    }
  });

  els.btnLogout?.addEventListener('click', async () => {
    try {
      await fetch('/api/auth/logout', { method: 'POST', credentials: 'same-origin' });
    } catch {
      // wyloguj lokalnie nawet przy błędzie sieci
    }
    switchToAuthScreen();
  });

  // Selekcja i filtr
  els.stationFilter?.addEventListener('input', () => {
    state.filterQuery = els.stationFilter?.value ?? '';
    renderStationsGrid();
  });

  els.btnSelectAll?.addEventListener('click', () => {
    for (const st of getFilteredStations()) {
      state.selectedIds.add(st.id);
    }
    updateSelectionUI();
  });

  els.btnSelectOnline?.addEventListener('click', () => {
    state.selectedIds.clear();
    for (const st of getFilteredStations()) {
      if (st.online) state.selectedIds.add(st.id);
    }
    updateSelectionUI();
  });

  els.btnSelectNone?.addEventListener('click', () => {
    state.selectedIds.clear();
    updateSelectionUI();
  });

  els.selectionScopeBadge?.addEventListener('click', () => {
    if (state.selectedIds.size > 0) {
      state.selectedIds.clear();
      updateSelectionUI();
    }
  });

  // 3 przełączniki ON/OFF klasy
  const modeBindings: readonly [HTMLButtonElement | null, ClassroomMode][] = [
    [els.btnModeAttention, 'attention'],
    [els.btnModeDemo, 'demo'],
    [els.btnModeExam, 'exam'],
  ];
  for (const [btn, mode] of modeBindings) {
    btn?.addEventListener('click', () => {
      void toggleClassroomMode(mode);
    });
  }

  const setItSidebarTab = (tab: 'policies' | 'tools'): void => {
    state.itSidebarTab = tab;
    const isPolicies = tab === 'policies';
    if (els.tabItPolicies) {
      els.tabItPolicies.classList.toggle('is-active', isPolicies);
      els.tabItPolicies.setAttribute('aria-selected', isPolicies ? 'true' : 'false');
    }
    if (els.tabItTools) {
      els.tabItTools.classList.toggle('is-active', !isPolicies);
      els.tabItTools.setAttribute('aria-selected', !isPolicies ? 'true' : 'false');
    }
    if (els.panelItPolicies) els.panelItPolicies.hidden = !isPolicies;
    if (els.panelItTools) els.panelItTools.hidden = isPolicies;
    if (els.btnToggleItSidebar) {
      const open = Boolean(els.itSidebar?.classList.contains('is-open'));
      els.btnToggleItSidebar.setAttribute('aria-expanded', open ? 'true' : 'false');
    }
  };

  const closeItSidebar = (): void => {
    els.itSidebar?.classList.remove('is-open');
    if (els.itSidebarBackdrop) els.itSidebarBackdrop.hidden = true;
    els.btnToggleItSidebar?.setAttribute('aria-expanded', 'false');
  };

  const toggleItSidebar = (): void => {
    if (!els.itSidebar) return;
    if (els.itSidebar.classList.contains('is-open')) {
      closeItSidebar();
      return;
    }
    if (els.macrosDock?.classList.contains('is-open')) {
      toggleMobileDock(false);
    }
    els.itSidebar.classList.add('is-open');
    if (els.itSidebarBackdrop) els.itSidebarBackdrop.hidden = false;
    setItSidebarTab(state.itSidebarTab);
  };

  els.btnToggleItSidebar?.addEventListener('click', toggleItSidebar);
  els.btnCloseItSidebar?.addEventListener('click', closeItSidebar);
  els.itSidebarBackdrop?.addEventListener('click', closeItSidebar);
  els.tabItPolicies?.addEventListener('click', () => setItSidebarTab('policies'));
  els.tabItTools?.addEventListener('click', () => setItSidebarTab('tools'));

  document.addEventListener('click', (e: MouseEvent) => {
    const target = e.target;
    if (els.handsQueuePopover && !els.handsQueuePopover.hidden) {
      if (
        target instanceof Node &&
        !els.handsQueuePopover.contains(target) &&
        !els.btnRaisedHandsPill?.contains(target)
      ) {
        closeHandsQueuePopover();
      }
    }
    if (!(target instanceof Element) || !target.closest('.station-head-menu-wrap')) {
      closeAllStationCardMenus();
    }
  });

  els.btnQuickMute?.addEventListener('click', () => {
    void setAudioMute(!state.audioMuted);
  });

  els.btnQuickCloseBrowsers?.addEventListener('click', () => {
    void runBuiltinMacroById('kill_browsers', {
      id: 'kill_browsers',
      name: 'Zamknij przeglądarki',
      icon: 'globe',
      category: 'Przeglądarka',
      description: 'Zamyka otwarte przeglądarki uczniów',
      context: 'user',
      shell: 'power_shell',
      script:
        "Get-Process -Name msedge,chrome,firefox,opera,brave -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; Write-Output 'Przegladarki zostaly zamkniete.'",
      builtin: true,
    });
  });

  els.btnQuickLightNavyTheme?.addEventListener('click', () => {
    const { locked } = getPersonalizationToggleState();
    void setPersonalizationPolicy(!locked);
  });

  els.btnToggleFileLock?.addEventListener('click', () => {
    const { locked } = getFileLockToggleState();
    void setFileLock(!locked);
  });

  els.btnToggleVoice?.addEventListener('click', () => {
    void toggleVoiceBroadcast();
  });

  els.btnOpenSteps?.addEventListener('click', () => {
    openStepsDialog();
  });

  els.btnOpenTimer?.addEventListener('click', () => {
    openTimerDialog();
  });

  els.btnOpenPoll?.addEventListener('click', () => {
    openPollDialog();
  });

  els.btnOpenCheckin?.addEventListener('click', () => {
    openCheckinDialog();
  });

  if (els.dialogTimer) {
    for (const presetBtn of els.dialogTimer.querySelectorAll<HTMLButtonElement>(
      '[data-timer-preset]',
    )) {
      presetBtn.addEventListener('click', () => {
        const secs = Number.parseInt(presetBtn.dataset.timerPreset || '900', 10);
        if (els.timerMinutesInput && Number.isFinite(secs) && secs > 0) {
          els.timerMinutesInput.value = String(Math.max(1, Math.min(90, Math.round(secs / 60))));
        }
        updateTimerUI();
      });
    }
  }

  els.timerMinutesInput?.addEventListener('input', () => {
    updateTimerUI();
  });

  els.timerFinishAction?.addEventListener('change', () => {
    syncTimerFinishSubpathVisibility();
  });

  els.btnTimerStart?.addEventListener('click', () => {
    void sendTimerAction('start');
  });

  els.btnTimerPause?.addEventListener('click', () => {
    const isPaused = Boolean(state.snapshot.lesson_timer?.paused);
    void sendTimerAction(isPaused ? 'resume' : 'pause');
  });

  els.btnTimerPlusMin?.addEventListener('click', () => {
    void sendTimerAction('add_seconds', { delta_secs: 60 });
  });

  els.btnTimerStop?.addEventListener('click', () => {
    void sendTimerAction('stop');
  });

  if (els.dialogPoll) {
    for (const presetBtn of els.dialogPoll.querySelectorAll<HTMLButtonElement>(
      '[data-poll-preset]',
    )) {
      presetBtn.addEventListener('click', () => {
        const kind = (presetBtn.dataset.pollPreset || 'thermometer') as PollPresetKind;
        applyPollPreset(kind);
      });
    }
  }

  els.btnPollStart?.addEventListener('click', () => {
    void startPoll();
  });

  els.btnPollStop?.addEventListener('click', () => {
    void stopPoll(false);
  });

  els.btnPollClear?.addEventListener('click', () => {
    void stopPoll(true);
  });

  els.btnCheckinSend?.addEventListener('click', () => {
    void requestCheckin();
  });

  els.stepsTemplateSelect?.addEventListener('change', () => {
    const hasSel = Boolean(els.stepsTemplateSelect?.value);
    if (els.btnLoadTemplate) els.btnLoadTemplate.disabled = !hasSel;
    if (els.btnDeleteTemplate) els.btnDeleteTemplate.disabled = !hasSel;
  });

  els.btnLoadTemplate?.addEventListener('click', () => {
    loadSelectedTemplate();
  });

  els.btnSaveTemplate?.addEventListener('click', () => {
    void saveCurrentAsTemplate();
  });

  els.btnDeleteTemplate?.addEventListener('click', () => {
    void deleteSelectedTemplate();
  });

  els.btnEndLesson?.addEventListener('click', () => {
    void endLessonAndRestoreDefaults();
  });

  els.btnAddStep?.addEventListener('click', () => {
    state.lessonDraft.steps.push('');
    renderStepsEditor();
    if (els.stepsEditorList) {
      const inputs = els.stepsEditorList.querySelectorAll<HTMLInputElement>('.step-text-input');
      const last = inputs[inputs.length - 1];
      last?.focus();
    }
  });

  els.formSteps?.addEventListener('submit', (e: SubmitEvent) => {
    e.preventDefault();
    void publishLessonSteps(true, true);
  });

  els.btnHideSteps?.addEventListener('click', () => {
    void publishLessonSteps(false, true);
  });

  els.btnToggleLivePreview?.addEventListener('click', () => {
    setLivePreviewEnabled(!state.livePreviewEnabled);
  });

  els.btnDownloadAssistant?.addEventListener('click', () => {
    const link = document.createElement('a');
    link.href = '/api/first-aid/download-assistant';
    link.download = 'AsystentUcznia.exe';
    document.body.appendChild(link);
    link.click();
    link.remove();
  });

  els.firstAidProgramGroup?.addEventListener('click', (e: MouseEvent) => {
    const target =
      e.target instanceof Element
        ? e.target.closest<HTMLButtonElement>('[data-first-aid-program]')
        : null;
    if (!target) return;
    const prog = target.dataset.firstAidProgram as FirstAidProgram | undefined;
    if (!prog) return;
    void (async () => {
      try {
        const res = await apiPost<SetFirstAidProgramResponse>('/api/first-aid/program', {
          active_program: prog,
        });
        state.snapshot.first_aid_program = res.active_program;
        for (const btn of els.firstAidProgramGroup?.querySelectorAll<HTMLButtonElement>(
          '[data-first-aid-program]',
        ) ?? []) {
          const active = btn.dataset.firstAidProgram === res.active_program;
          btn.classList.toggle('is-active', active);
          btn.setAttribute('aria-pressed', active ? 'true' : 'false');
        }
        showToast(
          `Wizualne Pogotowie: filtr programu zmieniony na „${target.textContent ?? prog}”.`,
        );
      } catch (err) {
        showToast(getErrorMessage(err), 'error');
      }
    })();
  });

  document.addEventListener('visibilitychange', () => {
    if (state.bgPauseTimer) {
      window.clearTimeout(state.bgPauseTimer);
      state.bgPauseTimer = 0;
    }
    if (document.hidden) {
      state.bgPauseTimer = window.setTimeout(() => {
        state.bgPauseTimer = 0;
        if (document.hidden && state.authenticated) {
          state.bgStreamPaused = true;
          if (state.focusStationId && els.dialogFocus?.open) {
            state.focusPausedByBg = true;
            sendWs({ type: 'watch_station', station_id: null });
            clearFocusCanvas();
            sendWs({ type: 'set_visible_stations', station_ids: ['__paused__'] });
          } else {
            releaseAllGridCanvases(false);
            syncVisibleStationsToServer(true);
          }
        }
      }, 1500);
    } else {
      state.bgStreamPaused = false;
      if (state.authenticated) {
        if (state.focusPausedByBg && state.focusStationId && els.dialogFocus?.open) {
          state.focusPausedByBg = false;
          sendWs({ type: 'watch_station', station_id: state.focusStationId });
        } else {
          state.focusPausedByBg = false;
          redrawCachedGridCanvases();
          syncVisibleStationsToServer(true);
        }
      }
    }
  });

  els.btnToggleContentBlock?.addEventListener('click', () => {
    const { blocked } = getContentBlockToggleState();
    void setContentBlock(!blocked);
  });

  // Kolejka podniesionych rąk
  els.btnRaisedHandsPill?.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    const raisedIds = state.snapshot.stations
      .filter((s) => s.online && s.hand_raised)
      .map((s) => s.id);
    if (raisedIds.length === 0) return;
    if (e.shiftKey) {
      closeHandsQueuePopover();
      void setHandRaised(false, raisedIds);
      return;
    }
    toggleHandsQueuePopover();
  });

  els.btnHandsSelectAll?.addEventListener('click', () => {
    const raisedIds = state.snapshot.stations
      .filter((s) => s.online && s.hand_raised)
      .map((s) => s.id);
    if (raisedIds.length === 0) return;
    state.selectedIds.clear();
    for (const id of raisedIds) {
      state.selectedIds.add(id);
    }
    updateSelectionUI();
    closeHandsQueuePopover();
    if (els.dialogMessage) {
      updateTargetSummaries();
      els.dialogMessage.showModal();
    }
  });

  els.btnHandsLowerAll?.addEventListener('click', () => {
    const raisedIds = state.snapshot.stations
      .filter((s) => s.online && s.hand_raised)
      .map((s) => s.id);
    closeHandsQueuePopover();
    if (raisedIds.length > 0) {
      void setHandRaised(false, raisedIds);
    }
  });

  if (els.btnOpenMessage && els.dialogMessage) {
    els.btnOpenMessage.addEventListener('click', () => {
      updateTargetSummaries();
      els.dialogMessage?.showModal();
    });

    for (const chip of els.dialogMessage.querySelectorAll<HTMLElement>('[data-message-preset]')) {
      chip.addEventListener('click', () => {
        if (!els.studentMessageInput) return;
        els.studentMessageInput.value = chip.getAttribute('data-message-preset') ?? '';
        els.studentMessageInput.focus();
      });
    }

    els.formMessage?.addEventListener('submit', async (e: SubmitEvent) => {
      e.preventDefault();
      const msg = els.studentMessageInput?.value.trim() ?? '';
      if (!msg) return;
      const dur = Number(els.studentMessageDuration?.value ?? 12) || 12;
      const clearHand = els.studentMessageClearHand ? els.studentMessageClearHand.checked : true;
      await sendStudentMessage(msg, dur, clearHand);
      els.dialogMessage?.close();
    });

    els.btnLowerHands?.addEventListener('click', async () => {
      await setHandRaised(false);
      els.dialogMessage?.close();
    });
  }

  els.btnOpenLockDialog?.addEventListener('click', () => {
    updateTargetSummaries();
    if (els.lockMessageInput) {
      els.lockMessageInput.value = state.lastLockMessage;
    }
    els.dialogLock?.showModal();
  });

  if (els.dialogLock) {
    for (const chip of els.dialogLock.querySelectorAll<HTMLElement>('[data-lock-preset]')) {
      chip.addEventListener('click', () => {
        if (!els.lockMessageInput) return;
        els.lockMessageInput.value = chip.getAttribute('data-lock-preset') ?? '';
        els.lockMessageInput.focus();
      });
    }
  }

  initThemeToggle('btn-toggle-theme', 'theme-toggle-icon');
  initCommandPalette();

  // Popovery belki górnej v7 (Lekcja oraz Ustawienia)
  const setupPopoverMenu = (btnId: string, menuId: string): void => {
    const btn = document.getElementById(btnId);
    const menu = document.getElementById(menuId);
    if (!btn || !menu) return;
    const close = (): void => {
      menu.hidden = true;
      btn.setAttribute('aria-expanded', 'false');
    };
    btn.addEventListener('click', (ev: MouseEvent) => {
      ev.stopPropagation();
      const willOpen = menu.hidden;
      document.querySelectorAll<HTMLElement>('.v7-popover').forEach((p) => {
        p.hidden = true;
      });
      menu.hidden = !willOpen;
      btn.setAttribute('aria-expanded', willOpen ? 'true' : 'false');
    });
    menu.addEventListener('click', () => close());
    document.addEventListener('click', (ev: MouseEvent) => {
      if (!menu.hidden && !menu.contains(ev.target as Node) && !btn.contains(ev.target as Node)) {
        close();
      }
    });
  };
  setupPopoverMenu('btn-open-lesson-menu', 'lesson-action-menu');
  setupPopoverMenu('btn-open-more-menu', 'more-action-menu');

  document.getElementById('btn-sel-power')?.addEventListener('click', () => {
    if (els.powerTargetSummary) {
      els.powerTargetSummary.textContent = `Cel: ${getScopeDescription()}`;
    }
    els.dialogPower?.showModal();
  });

  document.getElementById('btn-quick-power')?.addEventListener('click', () => {
    if (els.powerTargetSummary) {
      els.powerTargetSummary.textContent = `Cel: ${getScopeDescription()}`;
    }
    els.dialogPower?.showModal();
  });

  // Kontekstowy pasek zaznaczenia (#selection-action-bar)
  document.getElementById('btn-sel-pause')?.addEventListener('click', () => {
    els.dialogLock?.showModal();
  });
  document.getElementById('btn-sel-message')?.addEventListener('click', () => {
    els.dialogMessage?.showModal();
  });
  document.getElementById('btn-sel-send-file')?.addEventListener('click', () => {
    els.dialogSendFile?.showModal();
  });
  document.getElementById('btn-sel-clear')?.addEventListener('click', () => {
    state.selectedIds.clear();
    updateSelectionUI();
  });

  els.formLock?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    const msg = els.lockMessageInput?.value.trim() || 'Pauza na chwilę — spójrz na tablicę';
    const hardRadio = document.getElementById('lock-pause-hard') as HTMLInputElement | null;
    const graceCheck = document.getElementById('lock-grace-5s') as HTMLInputElement | null;
    const softPause = !(hardRadio?.checked ?? false);
    const graceSecs = graceCheck?.checked ? 5 : 0;
    state.lastLockMessage = msg;
    try {
      await apiPost<DispatchCountResponse>('/api/lock', {
        station_ids: getTargetStationIds(),
        active: true,
        message: msg,
        soft_pause: softPause,
        grace_secs: graceSecs,
      });
      els.dialogLock?.close();
      showToast(`Pauza (${getScopeDescription()}): "${msg}"`, 'success');
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  els.btnDialogUnlock?.addEventListener('click', async () => {
    try {
      await apiPost<DispatchCountResponse>('/api/lock', {
        station_ids: getTargetStationIds(),
        active: false,
        message: '',
      });
      els.dialogLock?.close();
      showToast(`Odblokowano (${getScopeDescription()}).`, 'success');
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  // Wysyłanie pliku
  els.btnOpenSendFile?.addEventListener('click', () => {
    updateTargetSummaries();
    els.dialogSendFile?.showModal();
  });

  if (els.formSendFile) {
    for (const radio of els.formSendFile.querySelectorAll<HTMLInputElement>(
      'input[name="dest_kind"]',
    )) {
      radio.addEventListener('change', () => {
        const isCustom = radio.value === 'custom' && radio.checked;
        if (els.sendCustomPathWrap) els.sendCustomPathWrap.hidden = !isCustom;
        if (els.sendCustomPath) els.sendCustomPath.required = isCustom;
      });
    }

    els.formSendFile.addEventListener('submit', async (e: SubmitEvent) => {
      e.preventDefault();
      const destRadio = els.formSendFile?.querySelector<HTMLInputElement>(
        'input[name="dest_kind"]:checked',
      );
      const destKind = destRadio?.value ?? 'desktop';
      const customPath = els.sendCustomPath?.value.trim() ?? '';
      if (destKind === 'custom' && !customPath) {
        els.sendCustomPath?.focus();
        showToast('Podaj docelową ścieżkę na komputerze ucznia.', 'error');
        return;
      }

      const destination = destKind === 'custom' ? { custom: customPath } : 'desktop';
      const file = els.sendFileInput?.files?.[0] ?? null;

      if (els.btnSubmitSendFile) els.btnSubmitSendFile.disabled = true;
      try {
        let fileName = els.sendQuickName?.value.trim() || 'instrukcja.txt';
        let bytesBase64: string;

        if (file) {
          fileName = file.name;
          bytesBase64 = await readFileAsBase64(file);
        } else {
          const text = els.sendQuickContent?.value ?? '';
          if (!text.trim()) {
            showToast('Wybierz plik z dysku albo wpisz treść szybkiego pliku tekstowego.', 'error');
            return;
          }
          bytesBase64 = encodeUtf8Base64(text);
        }

        await apiPost<SendFileResponse>('/api/files/send', {
          station_ids: getTargetStationIds(),
          file_name: fileName,
          destination,
          bytes_base64: bytesBase64,
          open_after: Boolean(els.sendOpenAfter?.checked),
        });
        els.dialogSendFile?.close();
        if (els.sendFileInput) els.sendFileInput.value = '';
        showToast(`Wysłano plik "${fileName}" (${getScopeDescription()}).`, 'success');
      } catch (err) {
        showToast(getErrorMessage(err), 'error');
      } finally {
        if (els.btnSubmitSendFile) els.btnSubmitSendFile.disabled = false;
      }
    });
  }

  // Zbieranie prac i podgląd
  els.btnOpenCollect?.addEventListener('click', () => {
    updateTargetSummaries();
    renderCollectedBatches();
    els.dialogCollect?.showModal();
  });

  els.dialogCollect?.addEventListener('close', () => {
    closeCollectedFilePreview();
  });

  els.btnCollectPreviewPrev?.addEventListener('click', () => {
    stepCollectedFilePreview(-1);
  });

  els.btnCollectPreviewNext?.addEventListener('click', () => {
    stepCollectedFilePreview(1);
  });

  els.btnCollectPreviewClose?.addEventListener('click', () => {
    closeCollectedFilePreview();
  });

  els.formCollect?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    if (els.btnSubmitCollect) els.btnSubmitCollect.disabled = true;
    try {
      const res = await apiPost<CollectFilesResponse>('/api/files/collect', {
        station_ids: getTargetStationIds(),
        source_subpath: els.collectSubpath?.value.trim() ?? '',
      });
      showToast(
        `Wysłano żądanie zebrania prac (${res.sent_count || 0} stacji, paczka: ${res.batch_folder || 'nowa'}).`,
        'success',
      );
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    } finally {
      if (els.btnSubmitCollect) els.btnSubmitCollect.disabled = false;
    }
  });

  // Uruchamianie aplikacji / URL
  els.btnOpenLaunch?.addEventListener('click', () => {
    updateTargetSummaries();
    renderQuickApps();
    els.dialogLaunch?.showModal();
  });

  els.formCustomLaunch?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    const val = els.launchCustomValue?.value.trim() ?? '';
    if (!val) return;
    await launchTargetOnStations(els.launchCustomKind?.value ?? 'url', val, val);
  });

  // Zasilanie + Wake-on-LAN
  els.btnOpenPower?.addEventListener('click', () => {
    updateTargetSummaries();
    els.dialogPower?.showModal();
  });

  els.btnWolWake?.addEventListener('click', () => {
    void triggerWakeOnLan();
  });

  els.formPower?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    const checked = els.formPower?.querySelector<HTMLInputElement>(
      'input[name="power_action"]:checked',
    );
    const actionVal = checked?.value ?? 'shutdown';
    const action: PowerKind =
      actionVal === 'logoff' || actionVal === 'restart' ? actionVal : 'shutdown';
    const delaySecs = Math.max(0, Math.min(300, Number(els.powerDelaySecs?.value) || 5));

    if (els.btnSubmitPower) els.btnSubmitPower.disabled = true;
    try {
      await apiPost<DispatchCountResponse>('/api/power', {
        station_ids: getTargetStationIds(),
        action,
        delay_secs: delaySecs,
      });
      els.dialogPower?.close();
      const actionLabels: Record<PowerKind, string> = {
        shutdown: 'wyłączenia',
        restart: 'restartu',
        logoff: 'wylogowania',
      };
      showToast(`Wysłano polecenie ${actionLabels[action]} (${getScopeDescription()}).`, 'success');
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    } finally {
      if (els.btnSubmitPower) els.btnSubmitPower.disabled = false;
    }
  });

  // OTA
  els.btnOpenOta?.addEventListener('click', () => {
    updateTargetSummaries();
    renderOtaTable();
    els.dialogOta?.showModal();
  });

  els.btnTriggerOta?.addEventListener('click', async () => {
    if (els.btnTriggerOta) els.btnTriggerOta.disabled = true;
    try {
      const res = await apiPost<OtaTriggerResponse>('/api/ota/trigger', {
        station_ids: getTargetStationIds(),
      });
      if (els.otaMetaInfo) {
        els.otaMetaInfo.textContent = `Wersja v${res.version || '?'} • wysłano do ${res.sent_count || 0} stacji • svc=${(res.service_sha256 || '').slice(0, 12)}…`;
      }
      showToast(
        `Wyzwolono aktualizację OTA v${res.version || '?'} (${res.sent_count || 0} stacji).`,
        'success',
      );
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    } finally {
      if (els.btnTriggerOta) els.btnTriggerOta.disabled = false;
    }
  });

  // Parowanie i pobieranie TablicaUczen.exe
  els.btnOpenPairing?.addEventListener('click', () => {
    void openPairingModal();
  });
  els.btnEmptyOpenPairing?.addEventListener('click', () => {
    void openPairingModal();
  });
  els.btnEmptyDownloadAgent?.addEventListener('click', () => {
    void downloadStudentAgent('both', els.btnEmptyDownloadAgent);
  });
  els.btnDownloadAgent?.addEventListener('click', () => {
    const modeRadio = els.dialogPairing?.querySelector<HTMLInputElement>(
      'input[name="pairing_download_mode"]:checked',
    );
    void downloadStudentAgent(modeRadio?.value ?? 'both', els.btnDownloadAgent);
  });

  els.btnTogglePsk?.addEventListener('click', () => {
    if (!state.pairingData || !els.pairPsk || !els.btnTogglePsk) return;
    state.pskRevealed = !state.pskRevealed;
    els.pairPsk.textContent = state.pskRevealed
      ? state.pairingData.psk || '—'
      : '••••••••••••••••••••••••';
    els.btnTogglePsk.setAttribute('aria-pressed', state.pskRevealed ? 'true' : 'false');
    const pskLbl = els.btnTogglePsk.querySelector('[data-btn-label]');
    if (pskLbl) pskLbl.textContent = state.pskRevealed ? 'Ukryj' : 'Pokaż';
  });

  els.btnCopyPsk?.addEventListener('click', () => {
    if (state.pairingData?.psk) {
      void copyToClipboard(state.pairingData.psk, 'Skopiowano klucz PSK.');
    }
  });

  els.btnCopyCert?.addEventListener('click', () => {
    if (state.pairingData?.cert_sha256) {
      void copyToClipboard(state.pairingData.cert_sha256, 'Skopiowano odcisk certyfikatu SHA-256.');
    }
  });

  els.btnCopyCmdLan?.addEventListener('click', () => {
    if (state.pairingData?.install_command_lan) {
      void copyToClipboard(
        state.pairingData.install_command_lan,
        'Skopiowano komendę instalacji LAN.',
      );
    }
  });

  els.btnCopyCmdTailscale?.addEventListener('click', () => {
    if (state.pairingData?.install_command_tailscale) {
      void copyToClipboard(
        state.pairingData.install_command_tailscale,
        'Skopiowano komendę instalacji Tailscale.',
      );
    }
  });

  // Układ ławek
  els.btnToggleLayoutMode?.addEventListener('click', () => {
    state.deskMapMode = !state.deskMapMode;
    if (state.deskMapMode) {
      if (els.layoutRows) els.layoutRows.value = String(state.snapshot.layout.rows || 4);
      if (els.layoutCols) els.layoutCols.value = String(state.snapshot.layout.cols || 5);
    }
    renderStationsGrid();
  });

  els.layoutRows?.addEventListener('change', renderStationsGrid);
  els.layoutCols?.addEventListener('change', renderStationsGrid);

  els.btnResetLayout?.addEventListener('click', () => {
    state.draftPlacements = {};
    if (els.layoutRows) els.layoutRows.value = String(state.snapshot.layout.rows || 4);
    if (els.layoutCols) els.layoutCols.value = String(state.snapshot.layout.cols || 5);
    renderStationsGrid();
    showToast('Przywrócono zapisany układ ławek.');
  });

  els.btnSaveLayout?.addEventListener('click', async () => {
    const rows = Math.max(1, Math.min(10, Number(els.layoutRows?.value) || 4));
    const cols = Math.max(1, Math.min(10, Number(els.layoutCols?.value) || 5));
    const placements = {
      ...state.snapshot.layout.placements,
      ...state.draftPlacements,
    };
    try {
      await apiPost<ClassroomLayout, ClassroomLayout>('/api/layout', { rows, cols, placements });
      state.snapshot.layout = { rows, cols, placements };
      state.draftPlacements = {};
      showToast('Zapisano układ ławek w pracowni.', 'success');
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  // Dock Makr
  els.btnToggleDock?.addEventListener('click', () => {
    closeItSidebar();
    toggleMobileDock();
  });
  els.btnCloseDock?.addEventListener('click', () => toggleMobileDock(false));
  els.dockBackdrop?.addEventListener('click', () => toggleMobileDock(false));

  els.btnClearDockConsole?.addEventListener('click', (e: MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    if (els.dockConsoleLog) els.dockConsoleLog.replaceChildren();
    state.dockLogCount = 0;
    if (els.dockLogCount) {
      els.dockLogCount.textContent = '0';
      els.dockLogCount.hidden = true;
    }
    appendConsoleLine(els.dockConsoleLog, 'Konsola wyczyszczona.', 'is-meta');
  });

  document.addEventListener('keydown', (e: KeyboardEvent) => {
    if (!state.authenticated) return;
    if (document.querySelector('dialog[open]')) return;

    const target = e.target;
    const tag = target instanceof Element ? target.tagName.toUpperCase() : '';
    const inEditable = tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT';

    if (e.key === 'Escape') {
      closeAllStationCardMenus();
      if (els.handsQueuePopover && !els.handsQueuePopover.hidden) {
        closeHandsQueuePopover();
        return;
      }
      if (els.itSidebar?.classList.contains('is-open')) {
        closeItSidebar();
        return;
      }
      if (els.macrosDock?.classList.contains('is-open')) {
        toggleMobileDock(false);
        return;
      }
      if (!inEditable && state.selectedIds.size > 0) {
        state.selectedIds.clear();
        updateSelectionUI();
      }
      return;
    }

    const isAltGr = typeof e.getModifierState === 'function' && e.getModifierState('AltGraph');
    if (e.altKey && !e.ctrlKey && !e.metaKey && !isAltGr && !inEditable) {
      if (e.key === '0') {
        e.preventDefault();
        void setClassroomMode('work');
        return;
      }
      const modeMap: Record<string, ClassroomMode> = {
        '1': 'attention',
        '2': 'demo',
        '3': 'exam',
      };
      const targetMode = modeMap[e.key];
      if (targetMode) {
        e.preventDefault();
        void toggleClassroomMode(targetMode);
        return;
      }
    }

    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a' && !inEditable) {
      const filtered = getFilteredStations();
      if (filtered.length > 0) {
        e.preventDefault();
        for (const st of filtered) {
          state.selectedIds.add(st.id);
        }
        updateSelectionUI();
      }
    }
  });

  els.btnOpenNewMacro?.addEventListener('click', () => {
    els.dialogNewMacro?.showModal();
  });

  els.formNewMacro?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    const name = els.macroName?.value.trim() ?? '';
    const script = els.macroScript?.value.trim() ?? '';
    if (!name || !script) return;

    const ctxVal = els.macroContext?.value === 'user' ? 'user' : 'system';
    const shVal = els.macroShell?.value === 'cmd' ? 'cmd' : 'power_shell';

    try {
      await apiPost<UpsertMacroResponse>('/api/macros', {
        id: sanitizeMacroId(name),
        name,
        icon: els.macroIcon?.value.trim() || 'PS',
        category: els.macroCategory?.value.trim() || 'Własne',
        description: els.macroDescription?.value.trim() || name,
        context: ctxVal,
        shell: shVal,
        script,
      });
      els.formNewMacro?.reset();
      if (els.macroIcon) els.macroIcon.value = 'PS';
      if (els.macroCategory) els.macroCategory.value = 'Własne';
      els.dialogNewMacro?.close();
      showToast(`Dodano makro "${name}".`, 'success');
      await refreshStateSilently();
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  // Focus Modal: zdalne sterowanie + strzałka + czat + mini-terminal
  els.focusCloseBtn?.addEventListener('click', () => {
    els.dialogFocus?.close();
  });

  els.focusControlToggle?.addEventListener('change', () => {
    setRemoteControlActive(Boolean(els.focusControlToggle?.checked));
  });

  els.btnFocusArrowMode?.addEventListener('click', () => {
    setArrowModeActive(!state.arrowModeEnabled);
  });

  els.btnFocusArrowClear?.addEventListener('click', async () => {
    if (!state.focusStationId) return;
    clearFocusArrowOverlay();
    try {
      await apiPost<ClearArrowsResponse>('/api/pointer/clear', {
        station_id: state.focusStationId,
      });
      showToast('Wyczyszczono strzałki na ekranie ucznia.');
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  els.btnFocusChatToggle?.addEventListener('click', () => {
    setFocusChatOpen(!state.focusChatOpen);
  });

  els.formFocusChat?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    if (!state.focusStationId || !els.inputFocusChat) return;
    const text = els.inputFocusChat.value.trim();
    if (!text) return;
    try {
      await apiPost<ChatSendResponse>('/api/chat/send', {
        station_ids: [state.focusStationId],
        text,
      });
      els.inputFocusChat.value = '';
      els.inputFocusChat.focus();
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  els.focusBtnLock?.addEventListener('click', async () => {
    if (!state.focusStationId) return;
    const st = state.snapshot.stations.find((s) => s.id === state.focusStationId);
    const nextLocked = !(st && st.locked);
    try {
      await apiPost<DispatchCountResponse>('/api/lock', {
        station_ids: [state.focusStationId],
        active: nextLocked,
        message: state.lastLockMessage,
      });
      showToast(
        `${nextLocked ? 'Zablokowano' : 'Odblokowano'} ${getStationName(state.focusStationId)}`,
      );
    } catch (err) {
      showToast(getErrorMessage(err), 'error');
    }
  });

  els.focusBtnSendEsc?.addEventListener('click', () => {
    sendRemoteInput({ kind: 'key_event', vk: 27, down: true });
    sendRemoteInput({ kind: 'key_event', vk: 27, down: false });
  });

  els.focusBtnSendWin?.addEventListener('click', () => {
    sendRemoteInput({ kind: 'key_event', vk: 91, down: true });
    sendRemoteInput({ kind: 'key_event', vk: 91, down: false });
  });

  els.btnFocusPrev?.addEventListener('click', () => {
    navigateFocusStation(-1);
  });

  els.btnFocusNext?.addEventListener('click', () => {
    navigateFocusStation(1);
  });

  els.btnFocusNextHand?.addEventListener('click', () => {
    void handleFocusNextRaisedHand(async (stationId) => {
      await setHandRaised(false, [stationId]);
    });
  });

  els.btnFocusZoom?.addEventListener('click', () => {
    setFocusZoom1x1(!state.focusZoom1x1);
  });

  els.btnFocusInfoToggle?.addEventListener('click', () => {
    toggleFocusInfoBar();
  });

  els.btnFocusTerminalToggle?.addEventListener('click', () => {
    toggleFocusTerminal();
  });

  els.focusBtnFullscreen?.addEventListener('click', () => {
    void toggleFocusFullscreen();
  });

  els.focusScreenCanvas?.addEventListener('dblclick', (e: MouseEvent) => {
    if (state.remoteControlEnabled) return;
    e.preventDefault();
    void toggleFocusFullscreen();
  });

  els.focusFsExitBtn?.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    void exitFocusFullscreen();
  });

  els.focusFsControlBtn?.addEventListener('click', (e: MouseEvent) => {
    e.stopPropagation();
    setRemoteControlActive(!state.remoteControlEnabled);
  });

  if (els.focusFullscreenHud) {
    for (const evtName of ['mousedown', 'mouseup', 'mousemove', 'dblclick', 'wheel']) {
      els.focusFullscreenHud.addEventListener(evtName, (e: Event) => {
        e.stopPropagation();
      });
    }
  }

  document.addEventListener('fullscreenchange', updateFocusFullscreenUi);
  document.addEventListener('webkitfullscreenchange', updateFocusFullscreenUi);

  const getNormalizedCoords = (e: MouseEvent): NormalizedPoint | null => {
    const canvas = els.focusScreenCanvas;
    if (!canvas) return null;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return null;

    let offsetX = rect.left;
    let offsetY = rect.top;
    let drawWidth = rect.width;
    let drawHeight = rect.height;

    if (canvas.width > 0 && canvas.height > 0) {
      const canvasRatio = canvas.width / canvas.height;
      const rectRatio = rect.width / rect.height;
      if (rectRatio > canvasRatio) {
        drawHeight = rect.height;
        drawWidth = rect.height * canvasRatio;
        offsetX = rect.left + (rect.width - drawWidth) / 2;
      } else {
        drawWidth = rect.width;
        drawHeight = rect.width / canvasRatio;
        offsetY = rect.top + (rect.height - drawHeight) / 2;
      }
    }

    if (drawWidth <= 0 || drawHeight <= 0) return null;
    const x_norm = Math.max(0, Math.min(1, (e.clientX - offsetX) / drawWidth));
    const y_norm = Math.max(0, Math.min(1, (e.clientY - offsetY) / drawHeight));
    return { x_norm, y_norm };
  };

  const mapMouseBtn = (btn: number): MouseBtn | null => {
    if (btn === 0) return 'left';
    if (btn === 1) return 'middle';
    if (btn === 2) return 'right';
    return null;
  };

  const stage = els.focusScreenStage;
  if (stage) {
    stage.addEventListener('pointerdown', (e: PointerEvent) => {
      if (!state.arrowModeEnabled || !state.focusStationId || e.button !== 0) return;
      if (els.focusScreenCanvas?.hidden) return;
      const coords = getNormalizedCoords(e);
      if (!coords) return;
      e.preventDefault();
      state.arrowDragStart = coords;
    });

    stage.addEventListener('pointerup', async (e: PointerEvent) => {
      if (!state.arrowModeEnabled || !state.focusStationId || !state.arrowDragStart) return;
      const endCoords = getNormalizedCoords(e);
      const startCoords = state.arrowDragStart;
      state.arrowDragStart = null;
      if (!endCoords) return;
      e.preventDefault();
      try {
        const res = await apiPost<ArrowResponse>('/api/pointer/arrow', {
          station_id: state.focusStationId,
          from_x: startCoords.x_norm,
          from_y: startCoords.y_norm,
          to_x: endCoords.x_norm,
          to_y: endCoords.y_norm,
          label: els.focusArrowLabel?.value.trim() ?? '',
          color: els.focusArrowColor?.value ?? '#f97316',
          duration_secs: 10,
        });
        if (res.arrow) {
          showFocusArrowPreview(res.arrow);
        }
      } catch (err) {
        showToast(getErrorMessage(err), 'error');
      }
    });

    stage.addEventListener('mousemove', (e: MouseEvent) => {
      if (!state.remoteControlEnabled || !state.focusStationId) return;
      const coords = getNormalizedCoords(e);
      if (!coords) return;
      state.pendingMouseMove = coords;
      if (!state.mouseMoveRafId) {
        state.mouseMoveRafId = requestAnimationFrame(flushPendingMouseMove);
      }
    });

    stage.addEventListener('mousedown', (e: MouseEvent) => {
      if (!state.remoteControlEnabled || !state.focusStationId) return;
      e.preventDefault();
      cancelPendingMouseMove();
      stage.focus();
      const button = mapMouseBtn(e.button);
      const coords = getNormalizedCoords(e);
      if (!button || !coords) return;
      state.lastSentMouseMove = coords;
      sendRemoteInput({ kind: 'mouse_button', button, down: true, ...coords });
    });

    stage.addEventListener('mouseup', (e: MouseEvent) => {
      if (!state.remoteControlEnabled || !state.focusStationId) return;
      e.preventDefault();
      cancelPendingMouseMove();
      const button = mapMouseBtn(e.button);
      const coords = getNormalizedCoords(e);
      if (!button || !coords) return;
      state.lastSentMouseMove = coords;
      sendRemoteInput({ kind: 'mouse_button', button, down: false, ...coords });
    });

    stage.addEventListener('contextmenu', (e: MouseEvent) => {
      if (state.remoteControlEnabled) {
        e.preventDefault();
      }
    });

    stage.addEventListener(
      'wheel',
      (e: WheelEvent) => {
        if (!state.remoteControlEnabled || !state.focusStationId) return;
        e.preventDefault();
        cancelPendingMouseMove();
        const raw = e.deltaMode === 1 ? e.deltaY * 40 : e.deltaY;
        const delta_y = Math.round(-raw);
        if (delta_y !== 0) {
          sendRemoteInput({ kind: 'mouse_wheel', delta_y });
        }
      },
      { passive: false },
    );

    stage.addEventListener('keydown', (e: KeyboardEvent) => {
      if (!state.remoteControlEnabled || !state.focusStationId) return;
      if (e.isComposing) return;

      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        setRemoteControlActive(false);
        showToast('Zwolniono przejęcie sterowania (Esc).');
        return;
      }

      e.preventDefault();
      e.stopPropagation();

      const isAltGr = typeof e.getModifierState === 'function' && e.getModifierState('AltGraph');
      const hasCommandMod = (e.ctrlKey || e.altKey || e.metaKey) && !isAltGr;
      const isPrintableText = e.key.length === 1 && e.code !== 'Space' && !hasCommandMod;

      if (isPrintableText) {
        if (isAltGr) {
          for (const modVk of [17, 18]) {
            if (state.pressedVks.has(modVk)) {
              state.pressedVks.delete(modVk);
              sendRemoteInput({ kind: 'key_event', vk: modVk, down: false });
            }
          }
        }
        state.activeTextKeys.add(e.code);
        sendRemoteInput({ kind: 'text_input', ch: e.key });
        return;
      }

      if (e.key === 'AltGraph' || e.code === 'AltRight') {
        return;
      }

      const vk = keyboardEventToVk(e);
      if (vk > 0) {
        state.pressedVks.add(vk);
        sendRemoteInput({ kind: 'key_event', vk, down: true });
      }
    });

    stage.addEventListener('keyup', (e: KeyboardEvent) => {
      if (!state.remoteControlEnabled || !state.focusStationId) return;
      e.preventDefault();
      e.stopPropagation();

      if (state.activeTextKeys.has(e.code)) {
        state.activeTextKeys.delete(e.code);
        return;
      }

      const vk = keyboardEventToVk(e);
      if (vk > 0) {
        state.pressedVks.delete(vk);
        sendRemoteInput({ kind: 'key_event', vk, down: false });
      }
    });

    stage.addEventListener('blur', () => {
      if (state.remoteControlEnabled) {
        releaseAllPressedKeys();
      }
    });
  }

  window.addEventListener('beforeunload', () => {
    releaseAllGridCanvases(true);
    clearFocusCanvas();
  });

  // Mini-terminal i szybkie wiadomości w Focus
  if (els.focusQuickReactions) {
    for (const btn of els.focusQuickReactions.querySelectorAll<HTMLElement>(
      '[data-focus-reaction]',
    )) {
      btn.addEventListener('click', () => {
        if (!state.focusStationId) return;
        const msg = btn.getAttribute('data-focus-reaction') ?? '';
        if (msg) {
          void sendStudentMessage(msg, 10, true, [state.focusStationId]);
        }
      });
    }
  }

  els.focusMsgForm?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    if (!state.focusStationId || !els.focusMsgInput) return;
    const msg = els.focusMsgInput.value.trim();
    if (!msg) return;
    await sendStudentMessage(msg, 12, true, [state.focusStationId]);
    els.focusMsgInput.value = '';
    els.focusMsgInput.focus();
  });

  els.focusTermContext?.addEventListener('change', updateTermPrompt);
  els.focusTermShell?.addEventListener('change', updateTermPrompt);

  els.focusBtnDiag?.addEventListener('click', async () => {
    if (!state.focusStationId) return;
    const diagScript = [
      "$svc = Get-Service -Name 'TablicaLabAgent' -ErrorAction SilentlyContinue;",
      "Write-Output ('Usluga: ' + $(if ($svc) { $svc.Status } else { 'brak' }));",
      "Get-Process -Name 'TablicaUczen*','tablica-agent*' -ErrorAction SilentlyContinue | ForEach-Object { Write-Output ('Proces: ' + $_.ProcessName + ' PID=' + $_.Id + ' RAM=' + [math]::Round($_.WorkingSet64/1MB,1) + 'MB Handles=' + $_.HandleCount) };",
      "$log = Get-ChildItem 'C:\\ProgramData\\TablicaLabAgent\\logs' -Filter '*.log' -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1;",
      "if ($log) { Write-Output ('--- Ostatnie logi: ' + $log.Name + ' ---'); Get-Content -LiteralPath $log.FullName -Tail 15 -Encoding UTF8 }",
    ].join(' ');
    pushStationTerminalLine(
      state.focusStationId,
      'DIAG> Pobieranie raportu diagnostycznego stacji...',
      'is-cmd',
    );
    try {
      await apiPost<RunShellResponse>('/api/shell/run', {
        station_ids: [state.focusStationId],
        context: 'system',
        shell: 'power_shell',
        script: diagScript,
        timeout_secs: 15,
      });
    } catch (err) {
      pushStationTerminalLine(state.focusStationId, getErrorMessage(err), 'is-stderr');
    }
  });

  els.focusTermClear?.addEventListener('click', () => {
    if (state.focusStationId) {
      state.terminalLogs.set(state.focusStationId, []);
    }
    if (els.focusTermOutput) els.focusTermOutput.replaceChildren();
    appendConsoleLine(els.focusTermOutput, 'Terminal wyczyszczony.', 'is-meta');
  });

  els.focusTermInput?.addEventListener('keydown', (e: KeyboardEvent) => {
    if (e.isComposing || !els.focusTermInput) return;
    if (e.key === 'ArrowUp') {
      if (state.termHistory.length === 0) return;
      e.preventDefault();
      if (state.termHistoryIdx === -1) {
        state.termDraftInput = els.focusTermInput.value;
        state.termHistoryIdx = state.termHistory.length - 1;
      } else if (state.termHistoryIdx > 0) {
        state.termHistoryIdx -= 1;
      }
      els.focusTermInput.value = state.termHistory[state.termHistoryIdx] ?? '';
    } else if (e.key === 'ArrowDown') {
      if (state.termHistoryIdx === -1) return;
      e.preventDefault();
      if (state.termHistoryIdx < state.termHistory.length - 1) {
        state.termHistoryIdx += 1;
        els.focusTermInput.value = state.termHistory[state.termHistoryIdx] ?? '';
      } else {
        state.termHistoryIdx = -1;
        els.focusTermInput.value = state.termDraftInput;
      }
    }
  });

  els.focusTermForm?.addEventListener('submit', async (e: SubmitEvent) => {
    e.preventDefault();
    if (!state.focusStationId || !els.focusTermInput) return;
    const script = els.focusTermInput.value.trim();
    if (!script) return;

    const context: ExecContext = els.focusTermContext?.value === 'system' ? 'system' : 'user';
    const shell: ShellKind = els.focusTermShell?.value === 'cmd' ? 'cmd' : 'power_shell';
    const promptTxt = els.focusTermPrompt?.textContent ?? 'PS USER>';

    state.termHistory.push(script);
    if (state.termHistory.length > 80) state.termHistory.shift();
    state.termHistoryIdx = -1;
    state.termDraftInput = '';
    els.focusTermInput.value = '';

    pushStationTerminalLine(state.focusStationId, `${promptTxt} ${script}`, 'is-cmd');

    try {
      await apiPost<RunShellResponse>('/api/shell/run', {
        station_ids: [state.focusStationId],
        context,
        shell,
        script,
        timeout_secs: 60,
      });
    } catch (err) {
      pushStationTerminalLine(
        state.focusStationId,
        `Błąd wysłania: ${getErrorMessage(err)}`,
        'is-stderr',
      );
      showToast(getErrorMessage(err), 'error');
    }
  });
}

async function bootstrapAuthenticatedSession(): Promise<void> {
  switchToAppShell();
  try {
    const res = await fetch('/api/state', { credentials: 'same-origin' });
    if (res.status === 401) {
      switchToAuthScreen('Sesja wygasła. Zaloguj się ponownie.');
      return;
    }
    if (!res.ok) {
      throw new Error(`HTTP ${res.status}`);
    }
    const data = (await res.json()) as GetStateResponse;
    applySnapshot(data);
  } catch (err) {
    if (state.authenticated) {
      showToast(`Błąd ładowania stanu pracowni: ${getErrorMessage(err)}`, 'error');
    }
  }
  connectWebSockets();
}

async function init(): Promise<void> {
  registerUnauthorizedHook(switchToAuthScreen);
  registerFocusHooks({
    onOtaTableRefresh: renderOtaTable,
    onCollectedRefresh: () => {
      void refreshStateSilently();
    },
    onCardChatBadgeRefresh: patchCardChatBadge,
  });
  registerGridHooks({
    onUpdateTargetSummaries: updateTargetSummaries,
    onPreviewModeChanged: () => {
      if (state.authenticated) {
        connectVideoWebSocket();
      }
    },
    onRenameStudent: (sid: string) => {
      void promptRenameStudent(sid);
    },
    onOpenCollectDialog: () => {
      updateTargetSummaries();
      renderCollectedBatches();
      els.dialogCollect?.showModal();
    },
  });
  registerPolicyHooks({
    onRenderGrid: renderStationsGrid,
  });
  registerModalHooks({
    onRefreshState: refreshStateSilently,
  });
  initWsDispatcher();

  hydrateIcons();
  setupDialogStandards();
  setupMarqueeSelection();
  bindEvents();
  updateLivePreviewToggleUI();
  updateTermPrompt();

  els.pulseTimerBtn?.addEventListener('click', () => openTimerDialog());
  els.pulseStepsBtn?.addEventListener('click', () => els.dialogSteps?.showModal());
  els.pulsePollBtn?.addEventListener('click', () => openPollDialog());
  els.pulseHandsBtn?.addEventListener('click', () => {
    const firstRaised = state.snapshot.stations
      .filter((s) => s.online && s.hand_raised)
      .sort((a, b) => (a.hand_queue_pos ?? 9999) - (b.hand_queue_pos ?? 9999))[0];
    if (firstRaised) {
      els.btnRaisedHandsPill?.click();
    }
  });
  els.pulseOfftaskBtn?.addEventListener('click', () => {
    if (!state.offtaskRadarEnabled) return;
    state.offtaskFilterOnly = !state.offtaskFilterOnly;
    renderStationsGrid();
    renderClassPulseBar();
  });
  applyOfftaskRadarUI();
  els.btnOfftaskRadar?.addEventListener('click', () => {
    state.offtaskRadarEnabled = !state.offtaskRadarEnabled;
    if (!state.offtaskRadarEnabled) {
      state.offtaskFilterOnly = false;
    }
    try {
      localStorage.setItem('tablica_v8_offtask_enabled', state.offtaskRadarEnabled ? '1' : '0');
    } catch {
      // brak dostępu do localStorage
    }
    applyOfftaskRadarUI();
    renderStationsGrid();
    renderClassPulseBar();
  });
  els.btnOfftaskConfig?.addEventListener('click', () => {
    if (els.offtaskKeywordsInput) {
      els.offtaskKeywordsInput.value = state.offtaskKeywords.join(', ');
    }
    els.dialogOfftaskConfig?.showModal();
  });
  els.btnCloseOfftaskConfig?.addEventListener('click', () => els.dialogOfftaskConfig?.close());
  els.btnCancelOfftaskConfig?.addEventListener('click', () => els.dialogOfftaskConfig?.close());
  els.formOfftaskConfig?.addEventListener('submit', (e) => {
    e.preventDefault();
    const raw = els.offtaskKeywordsInput?.value ?? '';
    const parsed = raw
      .split(',')
      .map((s) => s.trim().toLowerCase())
      .filter(Boolean);
    if (parsed.length === 0) {
      showToast('Lista słów kluczowych nie może być pusta.', 'error');
      return;
    }
    state.offtaskKeywords = parsed;
    try {
      localStorage.setItem('tablica_v8_offtask_keywords', parsed.join(', '));
    } catch {
      // brak dostępu do localStorage
    }
    els.dialogOfftaskConfig?.close();
    renderStationsGrid();
    renderClassPulseBar();
    showToast(`Zaktualizowano radar (${parsed.length} słów)`, 'success');
  });
  els.gridSortSelect?.addEventListener('change', () => {
    const val = els.gridSortSelect?.value;
    if (val === 'priority' || val === 'name' || val === 'steps' || val === 'offtask') {
      setGridSort(val);
    }
  });
  els.btnDensityS?.addEventListener('click', () => setGridDensity('s'));
  els.btnDensityM?.addEventListener('click', () => setGridDensity('m'));
  els.btnDensityL?.addEventListener('click', () => setGridDensity('l'));

  const syncUiSoundsButton = (): void => {
    const btn = els.btnUiSounds;
    if (!btn) return;
    btn.classList.toggle('is-active', state.uiSoundsEnabled);
    btn.setAttribute('aria-pressed', state.uiSoundsEnabled ? 'true' : 'false');
  };
  syncUiSoundsButton();
  els.btnUiSounds?.addEventListener('click', () => {
    state.uiSoundsEnabled = !state.uiSoundsEnabled;
    saveUiSoundsPreference(state.uiSoundsEnabled);
    syncUiSoundsButton();
    if (state.uiSoundsEnabled) {
      playUiSound('submit', true);
    }
  });

  const syncCalmModeUI = (): void => {
    const btn = els.btnCalmMode;
    if (btn) {
      btn.classList.toggle('is-active', state.calmMode);
      btn.setAttribute('aria-pressed', state.calmMode ? 'true' : 'false');
    }
    const container = els.stationsContainer ?? document.getElementById('stations-container');
    container?.classList.toggle('is-calm-mode', state.calmMode);
  };
  syncCalmModeUI();
  els.btnCalmMode?.addEventListener('click', () => {
    state.calmMode = !state.calmMode;
    try {
      localStorage.setItem('tablica_v8_calm_mode', state.calmMode ? '1' : '0');
    } catch {
      // brak dostępu do localStorage
    }
    syncCalmModeUI();
  });

  let selfUpdateInFlight = false;
  const applySelfUpdate = async (payload: {
    tag?: string;
    use_backup?: boolean;
  }): Promise<void> => {
    if (selfUpdateInFlight) return;
    selfUpdateInFlight = true;
    const origNowText = els.btnSelfUpdateNow?.textContent ?? 'Aktualizuj teraz';
    if (els.btnSelfUpdateNow) {
      els.btnSelfUpdateNow.disabled = true;
      els.btnSelfUpdateNow.textContent = 'Pobieranie...';
    }
    if (els.btnSelfUpdateInstallVersion) els.btnSelfUpdateInstallVersion.disabled = true;
    if (els.btnSelfUpdateRollbackBak) els.btnSelfUpdateRollbackBak.disabled = true;
    showToast(
      payload.use_backup
        ? 'Przywracanie kopii zapasowej...'
        : 'Pobieranie aktualizacji z GitHub...',
      'info',
    );
    try {
      const resp = await apiPost<{ ok: boolean; message?: string }>(
        '/api/self-update/apply',
        payload,
      );
      showToast(resp.message || 'Trwa aktualizacja i restart aplikacji...', 'info');
      if (els.selfUpdateBanner) els.selfUpdateBanner.hidden = true;
    } catch (err) {
      selfUpdateInFlight = false;
      if (els.btnSelfUpdateNow) {
        els.btnSelfUpdateNow.disabled = false;
        els.btnSelfUpdateNow.textContent = origNowText;
      }
      if (els.btnSelfUpdateInstallVersion) els.btnSelfUpdateInstallVersion.disabled = false;
      if (els.btnSelfUpdateRollbackBak) els.btnSelfUpdateRollbackBak.disabled = false;
      showToast(`Nie udało się zaktualizować: ${getErrorMessage(err)}`, 'error');
    }
  };

  let latestUpdateTag = '';
  const refreshSelfUpdateBanner = async (): Promise<void> => {
    try {
      const res = await fetch('/api/self-update/status', { credentials: 'same-origin' });
      if (!res.ok) return;
      const data = (await res.json()) as {
        current_version: string;
        latest_version: string | null;
        update_available: boolean;
        has_local_backup: boolean;
        available_releases: Array<{ tag: string; title: string }>;
      };

      if (els.selfUpdateVersionSelect) {
        els.selfUpdateVersionSelect.replaceChildren();
        for (const rel of data.available_releases || []) {
          const opt = document.createElement('option');
          opt.value = rel.tag;
          opt.textContent =
            rel.tag === `v${data.current_version}` ? `${rel.tag} (aktualna)` : rel.tag;
          els.selfUpdateVersionSelect.appendChild(opt);
        }
      }
      if (els.btnSelfUpdateRollbackBak) {
        els.btnSelfUpdateRollbackBak.hidden = !data.has_local_backup;
      }

      latestUpdateTag = data.latest_version ?? '';
      let skipped = '';
      try {
        skipped = sessionStorage.getItem('tablica_skip_update_tag') ?? '';
      } catch {
        // brak dostępu do sessionStorage
      }
      if (els.selfUpdateBanner && els.selfUpdateBannerText) {
        if (data.update_available && latestUpdateTag && skipped !== latestUpdateTag) {
          els.selfUpdateBannerText.textContent = `Dostępna jest nowa wersja ${latestUpdateTag} (masz v${data.current_version}).`;
          els.selfUpdateBanner.hidden = false;
        } else {
          els.selfUpdateBanner.hidden = true;
        }
      }
    } catch {
      // tryb offline — ignoruj cicho
    }
  };

  els.btnSelfUpdateLater?.addEventListener('click', () => {
    if (latestUpdateTag) {
      try {
        sessionStorage.setItem('tablica_skip_update_tag', latestUpdateTag);
      } catch {
        // brak dostępu do sessionStorage
      }
    }
    if (els.selfUpdateBanner) els.selfUpdateBanner.hidden = true;
  });
  els.btnSelfUpdateNow?.addEventListener('click', () => {
    void applySelfUpdate({});
  });
  els.btnSelfUpdateInstallVersion?.addEventListener('click', () => {
    const tag = els.selfUpdateVersionSelect?.value?.trim();
    void applySelfUpdate(tag ? { tag } : {});
  });
  els.btnSelfUpdateRollbackBak?.addEventListener('click', () => {
    void applySelfUpdate({ use_backup: true });
  });

  try {
    const res = await fetch('/api/auth/me', { credentials: 'same-origin' });
    if (res.ok) {
      const me = (await res.json()) as AuthMeResponse;
      if (me && me.authenticated) {
        state.user = me.user ?? 'nauczyciel';
        await bootstrapAuthenticatedSession();
        void refreshSelfUpdateBanner();
        return;
      }
    }
    switchToAuthScreen();
  } catch {
    switchToAuthScreen(
      'Nie udało się zweryfikować sesji. Zaloguj się lub sprawdź połączenie z serwerem.',
    );
  }
}

void init();
