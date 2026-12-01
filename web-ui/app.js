import { appendConsoleLine, cancelPendingMouseMove, clearAllGridFrameVisuals, clearFocusArrowOverlay, clearFocusCanvas, exitFocusFullscreen, flushPendingMouseMove, keyboardEventToVk, pushStationTerminalLine, releaseAllPressedKeys, revokeAllFrames, sendRemoteInput, setArrowModeActive, setFocusChatOpen, setRemoteControlActive, showFocusArrowPreview, toggleFocusFullscreen, updateFocusFullscreenUi, updateTermPrompt } from './js/focus.js';
import { closeAllStationCardMenus, getFilteredStations, renderStationsGrid, setLivePreviewEnabled, setupMarqueeSelection, syncVisibleStationsToServer, updateLivePreviewToggleUI, updateSelectionUI } from './js/grid.js';
import { downloadStudentAgent, launchTargetOnStations, openPairingModal, renderCollectedBatches, renderOtaTable, renderQuickApps, runBuiltinMacroById, setupDialogStandards, toggleMobileDock, updateTargetSummaries } from './js/modals.js';
import { endLessonAndRestoreDefaults, getContentBlockToggleState, getFileLockToggleState, getPersonalizationToggleState, sendStudentMessage, setAudioMute, setClassroomMode, setContentBlock, setFileLock, setHandRaised, setPersonalizationPolicy, toggleClassroomMode } from './js/policies.js';
import { els, state } from './js/state.js';
import { apiGet, apiPost, copyToClipboard, encodeUtf8Base64, getScopeDescription, getStationName, getTargetStationIds, readFileAsBase64, sanitizeMacroId, showToast, switchToAppShell, switchToAuthScreen } from './js/utils.js';
import { openStepsDialog, publishLessonSteps, renderStepsEditor, toggleVoiceBroadcast, triggerWakeOnLan } from './js/voice_steps.js';
import { applySnapshot, connectWebSocket, refreshStateSilently, sendWs } from './js/ws.js';

/* --- Rejestracja zdarzeń --- */

export function bindEvents() {
  // Logowanie i wylogowanie
  els.btnTogglePassword.addEventListener('click', () => {
    const isHidden = els.loginPassword.type === 'password';
    els.loginPassword.type = isHidden ? 'text' : 'password';
    els.btnTogglePassword.setAttribute('aria-pressed', isHidden ? 'true' : 'false');
    els.btnTogglePassword.setAttribute('aria-label', isHidden ? 'Ukryj hasło' : 'Pokaż hasło');
  });

  els.loginPassword.addEventListener('input', () => {
    els.loginError.hidden = true;
    els.loginPassword.removeAttribute('aria-invalid');
  });

  els.loginForm.addEventListener('submit', async (e) => {
    e.preventDefault();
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
        body: JSON.stringify({ password })
      });
      if (!res.ok) {
        let msg = 'Nieprawidłowe hasło dostępu.';
        try {
          const body = await res.json();
          if (body && (body.error || body.message)) msg = body.error || body.message;
        } catch {
          // użyj domyślnego komunikatu
        }
        els.loginError.textContent = msg;
        els.loginError.hidden = false;
        els.loginPassword.setAttribute('aria-invalid', 'true');
        els.loginPassword.focus();
        return;
      }

      const data = await res.json();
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

  els.btnLogout.addEventListener('click', async () => {
    try {
      await fetch('/api/auth/logout', { method: 'POST', credentials: 'same-origin' });
    } catch {
      // wyloguj lokalnie nawet przy błędzie sieci
    }
    switchToAuthScreen();
  });

  // Selekcja i filtr
  els.stationFilter.addEventListener('input', () => {
    state.filterQuery = els.stationFilter.value;
    renderStationsGrid();
  });

  els.btnSelectAll.addEventListener('click', () => {
    for (const st of getFilteredStations()) {
      state.selectedIds.add(st.id);
    }
    updateSelectionUI();
  });

  els.btnSelectOnline.addEventListener('click', () => {
    state.selectedIds.clear();
    for (const st of getFilteredStations()) {
      if (st.online) state.selectedIds.add(st.id);
    }
    updateSelectionUI();
  });

  els.btnSelectNone.addEventListener('click', () => {
    state.selectedIds.clear();
    updateSelectionUI();
  });

  els.selectionScopeBadge.addEventListener('click', () => {
    if (state.selectedIds.size > 0) {
      state.selectedIds.clear();
      updateSelectionUI();
    }
  });

  // 3 przełączniki ON/OFF klasy + Menu Wyślij + Lewy panel IT
  const modeBindings = [
    [els.btnModeAttention, 'attention'],
    [els.btnModeDemo, 'demo'],
    [els.btnModeExam, 'exam']
  ];
  for (const [btn, mode] of modeBindings) {
    if (btn) {
      btn.addEventListener('click', () => {
        void toggleClassroomMode(mode);
      });
    }
  }

  function closeSendActionMenu() {
    if (els.sendActionMenu) {
      els.sendActionMenu.hidden = true;
    }
    if (els.btnOpenSendMenu) {
      els.btnOpenSendMenu.setAttribute('aria-expanded', 'false');
    }
  }

  if (els.btnOpenSendMenu && els.sendActionMenu) {
    els.btnOpenSendMenu.addEventListener('click', (e) => {
      e.stopPropagation();
      const willOpen = els.sendActionMenu.hidden;
      els.sendActionMenu.hidden = !willOpen;
      els.btnOpenSendMenu.setAttribute('aria-expanded', willOpen ? 'true' : 'false');
    });
    for (const item of els.sendActionMenu.querySelectorAll('.send-menu-item')) {
      item.addEventListener('click', () => {
        closeSendActionMenu();
      });
    }
  }

  function setItSidebarTab(tab) {
    state.itSidebarTab = tab === 'tools' ? 'tools' : 'policies';
    const isPolicies = state.itSidebarTab === 'policies';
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
      const open = Boolean(els.itSidebar && els.itSidebar.classList.contains('is-open'));
      els.btnToggleItSidebar.setAttribute('aria-expanded', open ? 'true' : 'false');
    }
  }

  function closeItSidebar() {
    if (els.itSidebar) els.itSidebar.classList.remove('is-open');
    if (els.itSidebarBackdrop) els.itSidebarBackdrop.hidden = true;
    if (els.btnToggleItSidebar) els.btnToggleItSidebar.setAttribute('aria-expanded', 'false');
  }

  function toggleItSidebar() {
    if (!els.itSidebar) return;
    if (els.itSidebar.classList.contains('is-open')) {
      closeItSidebar();
      return;
    }
    if (els.macrosDock && els.macrosDock.classList.contains('is-open')) {
      toggleMobileDock(false);
    }
    els.itSidebar.classList.add('is-open');
    if (els.itSidebarBackdrop) els.itSidebarBackdrop.hidden = false;
    setItSidebarTab(state.itSidebarTab || 'policies');
  }

  if (els.btnToggleItSidebar) {
    els.btnToggleItSidebar.addEventListener('click', toggleItSidebar);
  }
  if (els.btnCloseItSidebar) {
    els.btnCloseItSidebar.addEventListener('click', closeItSidebar);
  }
  if (els.itSidebarBackdrop) {
    els.itSidebarBackdrop.addEventListener('click', closeItSidebar);
  }
  if (els.tabItPolicies) {
    els.tabItPolicies.addEventListener('click', () => setItSidebarTab('policies'));
  }
  if (els.tabItTools) {
    els.tabItTools.addEventListener('click', () => setItSidebarTab('tools'));
  }

  document.addEventListener('click', (e) => {
    if (els.sendActionMenu && !els.sendActionMenu.hidden) {
      if (!els.sendActionMenu.contains(e.target) && e.target !== els.btnOpenSendMenu) {
        closeSendActionMenu();
      }
    }
    if (!e.target.closest || !e.target.closest('.station-screen-wrap')) {
      closeAllStationCardMenus();
    }
  });

  if (els.btnQuickMute) {
    els.btnQuickMute.addEventListener('click', () => {
      void setAudioMute(!state.audioMuted);
    });
  }

  els.btnQuickCloseBrowsers.addEventListener('click', () => {
    void runBuiltinMacroById('kill_browsers', {
      id: 'kill_browsers',
      name: 'Zamknij przeglądarki',
      context: 'user',
      shell: 'power_shell',
      script: "Get-Process -Name msedge,chrome,firefox,opera,brave -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; Write-Output 'Przegladarki zostaly zamkniete.'"
    });
  });

  if (els.btnQuickLightNavyTheme) {
    els.btnQuickLightNavyTheme.addEventListener('click', () => {
      const { locked } = getPersonalizationToggleState();
      void setPersonalizationPolicy(!locked);
    });
  }

  if (els.btnToggleFileLock) {
    els.btnToggleFileLock.addEventListener('click', () => {
      const { locked } = getFileLockToggleState();
      void setFileLock(!locked);
    });
  }

  if (els.btnToggleVoice) {
    els.btnToggleVoice.addEventListener('click', () => {
      void toggleVoiceBroadcast();
    });
  }

  if (els.btnOpenSteps) {
    els.btnOpenSteps.addEventListener('click', () => {
      openStepsDialog();
    });
  }

  if (els.btnEndLesson) {
    els.btnEndLesson.addEventListener('click', () => {
      void endLessonAndRestoreDefaults();
    });
  }

  if (els.btnAddStep) {
    els.btnAddStep.addEventListener('click', () => {
      state.lessonDraft.steps.push('');
      renderStepsEditor();
      if (els.stepsEditorList) {
        const inputs = els.stepsEditorList.querySelectorAll('.step-text-input');
        const last = inputs[inputs.length - 1];
        if (last) last.focus();
      }
    });
  }

  if (els.formSteps) {
    els.formSteps.addEventListener('submit', (e) => {
      e.preventDefault();
      void publishLessonSteps(true, true);
    });
  }

  if (els.btnHideSteps) {
    els.btnHideSteps.addEventListener('click', () => {
      void publishLessonSteps(false, true);
    });
  }

  if (els.btnToggleLivePreview) {
    els.btnToggleLivePreview.addEventListener('click', () => {
      setLivePreviewEnabled(!state.livePreviewEnabled);
    });
  }

  document.addEventListener('visibilitychange', () => {
    if (state.bgPauseTimer) {
      clearTimeout(state.bgPauseTimer);
      state.bgPauseTimer = 0;
    }
    if (document.hidden) {
      state.bgPauseTimer = setTimeout(() => {
        state.bgPauseTimer = 0;
        if (document.hidden && state.authenticated) {
          state.bgStreamPaused = true;
          if (state.focusStationId && els.dialogFocus && els.dialogFocus.open) {
            state.focusPausedByBg = true;
            sendWs({ type: 'watch_station', station_id: '' });
            clearFocusCanvas();
            sendWs({ type: 'set_visible_stations', station_ids: ['__paused__'] });
          } else {
            clearAllGridFrameVisuals();
            syncVisibleStationsToServer(true);
          }
        }
      }, 1500);
    } else {
      state.bgStreamPaused = false;
      if (state.authenticated) {
        if (state.focusPausedByBg && state.focusStationId && els.dialogFocus && els.dialogFocus.open) {
          state.focusPausedByBg = false;
          sendWs({ type: 'watch_station', station_id: state.focusStationId });
        } else {
          state.focusPausedByBg = false;
          syncVisibleStationsToServer(true);
        }
      }
    }
  });

  if (els.btnToggleContentBlock) {
    els.btnToggleContentBlock.addEventListener('click', () => {
      const { blocked } = getContentBlockToggleState();
      void setContentBlock(!blocked);
    });
  }

  if (els.btnRaisedHandsPill) {
    els.btnRaisedHandsPill.addEventListener('click', (e) => {
      const raisedIds = (state.snapshot.stations || [])
        .filter((s) => s.online && s.hand_raised)
        .map((s) => s.id);
      if (raisedIds.length === 0) return;
      if (e.shiftKey) {
        void setHandRaised(false, raisedIds);
        return;
      }
      state.selectedIds.clear();
      for (const id of raisedIds) {
        state.selectedIds.add(id);
      }
      updateSelectionUI();
      if (els.dialogMessage) {
        updateTargetSummaries();
        els.dialogMessage.showModal();
      }
    });
  }

  if (els.btnOpenMessage && els.dialogMessage) {
    els.btnOpenMessage.addEventListener('click', () => {
      updateTargetSummaries();
      els.dialogMessage.showModal();
    });

    for (const chip of els.dialogMessage.querySelectorAll('[data-message-preset]')) {
      chip.addEventListener('click', () => {
        els.studentMessageInput.value = chip.getAttribute('data-message-preset') || '';
        els.studentMessageInput.focus();
      });
    }

    if (els.formMessage) {
      els.formMessage.addEventListener('submit', async (e) => {
        e.preventDefault();
        const msg = els.studentMessageInput.value.trim();
        if (!msg) return;
        const dur = Number(els.studentMessageDuration ? els.studentMessageDuration.value : 12) || 12;
        const clearHand = els.studentMessageClearHand ? els.studentMessageClearHand.checked : true;
        await sendStudentMessage(msg, dur, clearHand);
        els.dialogMessage.close();
      });
    }

    if (els.btnLowerHands) {
      els.btnLowerHands.addEventListener('click', async () => {
        await setHandRaised(false);
        els.dialogMessage.close();
      });
    }
  }

  els.btnOpenLockDialog.addEventListener('click', () => {
    updateTargetSummaries();
    els.lockMessageInput.value = state.lastLockMessage;
    els.dialogLock.showModal();
  });

  for (const chip of els.dialogLock.querySelectorAll('[data-lock-preset]')) {
    chip.addEventListener('click', () => {
      els.lockMessageInput.value = chip.getAttribute('data-lock-preset') || '';
      els.lockMessageInput.focus();
    });
  }

  els.formLock.addEventListener('submit', async (e) => {
    e.preventDefault();
    const msg = els.lockMessageInput.value.trim() || 'ODŁÓŻ MYSZKĘ • PODNIEŚ WZROK • POSŁUCHAJ NAUCZYCIELA';
    state.lastLockMessage = msg;
    try {
      await apiPost('/api/lock', {
        station_ids: getTargetStationIds(),
        active: true,
        message: msg
      });
      els.dialogLock.close();
      showToast(`Zablokowano (${getScopeDescription()}): "${msg}"`, 'success');
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  els.btnDialogUnlock.addEventListener('click', async () => {
    try {
      await apiPost('/api/lock', {
        station_ids: getTargetStationIds(),
        active: false,
        message: ''
      });
      els.dialogLock.close();
      showToast(`Odblokowano (${getScopeDescription()}).`, 'success');
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  // Wysyłanie pliku
  els.btnOpenSendFile.addEventListener('click', () => {
    updateTargetSummaries();
    els.dialogSendFile.showModal();
  });

  for (const radio of els.formSendFile.querySelectorAll('input[name="dest_kind"]')) {
    radio.addEventListener('change', () => {
      const isCustom = radio.value === 'custom' && radio.checked;
      els.sendCustomPathWrap.hidden = !isCustom;
      els.sendCustomPath.required = isCustom;
    });
  }

  els.formSendFile.addEventListener('submit', async (e) => {
    e.preventDefault();
    const destKind = els.formSendFile.querySelector('input[name="dest_kind"]:checked')?.value || 'desktop';
    const customPath = els.sendCustomPath.value.trim();
    if (destKind === 'custom' && !customPath) {
      els.sendCustomPath.focus();
      showToast('Podaj docelową ścieżkę na komputerze ucznia.', 'error');
      return;
    }

    const destination = destKind === 'custom' ? { custom: customPath } : 'desktop';
    const file = els.sendFileInput.files && els.sendFileInput.files[0];

    els.btnSubmitSendFile.disabled = true;
    try {
      let fileName = els.sendQuickName.value.trim() || 'instrukcja.txt';
      let dataBase64 = '';

      if (file) {
        fileName = file.name;
        dataBase64 = await readFileAsBase64(file);
      } else {
        const text = els.sendQuickContent.value;
        if (!text.trim()) {
          showToast('Wybierz plik z dysku albo wpisz treść szybkiego pliku tekstowego.', 'error');
          return;
        }
        dataBase64 = encodeUtf8Base64(text);
      }

      await apiPost('/api/files/send', {
        station_ids: getTargetStationIds(),
        file_name: fileName,
        destination,
        data_base64: dataBase64,
        open_after: els.sendOpenAfter.checked
      });
      els.dialogSendFile.close();
      els.sendFileInput.value = '';
      showToast(`Wysłano plik "${fileName}" (${getScopeDescription()}).`, 'success');
    } catch (err) {
      showToast(err.message, 'error');
    } finally {
      els.btnSubmitSendFile.disabled = false;
    }
  });

  // Zbieranie prac
  els.btnOpenCollect.addEventListener('click', () => {
    updateTargetSummaries();
    renderCollectedBatches();
    els.dialogCollect.showModal();
  });

  els.formCollect.addEventListener('submit', async (e) => {
    e.preventDefault();
    els.btnSubmitCollect.disabled = true;
    try {
      const res = await apiPost('/api/files/collect', {
        station_ids: getTargetStationIds(),
        source_subpath: els.collectSubpath.value.trim()
      });
      showToast(`Wysłano żądanie zebrania prac (${res.sent_count || 0} stacji, paczka: ${res.batch_folder || 'nowa'}).`, 'success');
    } catch (err) {
      showToast(err.message, 'error');
    } finally {
      els.btnSubmitCollect.disabled = false;
    }
  });

  // Uruchamianie aplikacji / URL
  els.btnOpenLaunch.addEventListener('click', () => {
    updateTargetSummaries();
    renderQuickApps();
    els.dialogLaunch.showModal();
  });

  els.formCustomLaunch.addEventListener('submit', async (e) => {
    e.preventDefault();
    const val = els.launchCustomValue.value.trim();
    if (!val) return;
    await launchTargetOnStations(els.launchCustomKind.value, val, val);
  });

  // Zasilanie + Wake-on-LAN
  els.btnOpenPower.addEventListener('click', () => {
    updateTargetSummaries();
    els.dialogPower.showModal();
  });

  if (els.btnWolWake) {
    els.btnWolWake.addEventListener('click', () => {
      void triggerWakeOnLan();
    });
  }

  els.formPower.addEventListener('submit', async (e) => {
    e.preventDefault();
    const action = els.formPower.querySelector('input[name="power_action"]:checked')?.value || 'shutdown';
    const delaySecs = Math.max(0, Math.min(300, Number(els.powerDelaySecs.value) || 5));

    els.btnSubmitPower.disabled = true;
    try {
      await apiPost('/api/power', {
        station_ids: getTargetStationIds(),
        action,
        delay_secs: delaySecs
      });
      els.dialogPower.close();
      const actionLabels = {
        shutdown: 'wyłączenia',
        restart: 'restartu',
        logoff: 'wylogowania'
      };
      showToast(`Wysłano polecenie ${actionLabels[action] || action} (${getScopeDescription()}).`, 'success');
    } catch (err) {
      showToast(err.message, 'error');
    } finally {
      els.btnSubmitPower.disabled = false;
    }
  });

  // OTA
  els.btnOpenOta.addEventListener('click', () => {
    updateTargetSummaries();
    renderOtaTable();
    els.dialogOta.showModal();
  });

  els.btnTriggerOta.addEventListener('click', async () => {
    els.btnTriggerOta.disabled = true;
    try {
      const res = await apiPost('/api/ota/trigger', {
        station_ids: getTargetStationIds()
      });
      els.otaMetaInfo.textContent = `Wersja v${res.version || '?'} • wysłano do ${res.sent_count || 0} stacji • svc=${(res.service_sha256 || '').slice(0, 12)}…`;
      showToast(`Wyzwolono aktualizację OTA v${res.version || '?'} (${res.sent_count || 0} stacji).`, 'success');
    } catch (err) {
      showToast(err.message, 'error');
    } finally {
      els.btnTriggerOta.disabled = false;
    }
  });

  // Parowanie i pobieranie TablicaUczen.exe
  els.btnOpenPairing.addEventListener('click', openPairingModal);
  els.btnEmptyOpenPairing.addEventListener('click', openPairingModal);
  els.btnEmptyDownloadAgent.addEventListener('click', () => {
    downloadStudentAgent('both', els.btnEmptyDownloadAgent);
  });
  els.btnDownloadAgent.addEventListener('click', () => {
    const mode = els.dialogPairing.querySelector('input[name="pairing_download_mode"]:checked')?.value || 'both';
    downloadStudentAgent(mode, els.btnDownloadAgent);
  });

  els.btnTogglePsk.addEventListener('click', () => {
    if (!state.pairingData) return;
    state.pskRevealed = !state.pskRevealed;
    els.pairPsk.textContent = state.pskRevealed
      ? (state.pairingData.psk || '—')
      : '••••••••••••••••••••••••';
    els.btnTogglePsk.setAttribute('aria-pressed', state.pskRevealed ? 'true' : 'false');
    const pskLbl = els.btnTogglePsk.querySelector('[data-btn-label]');
    if (pskLbl) pskLbl.textContent = state.pskRevealed ? 'Ukryj' : 'Pokaż';
  });

  els.btnCopyPsk.addEventListener('click', () => {
    if (state.pairingData && state.pairingData.psk) {
      copyToClipboard(state.pairingData.psk, 'Skopiowano klucz PSK.');
    }
  });

  els.btnCopyCert.addEventListener('click', () => {
    if (state.pairingData && state.pairingData.cert_sha256) {
      copyToClipboard(state.pairingData.cert_sha256, 'Skopiowano odcisk certyfikatu SHA-256.');
    }
  });

  els.btnCopyCmdLan.addEventListener('click', () => {
    if (state.pairingData && state.pairingData.install_command_lan) {
      copyToClipboard(state.pairingData.install_command_lan, 'Skopiowano komendę instalacji LAN.');
    }
  });

  els.btnCopyCmdTailscale.addEventListener('click', () => {
    if (state.pairingData && state.pairingData.install_command_tailscale) {
      copyToClipboard(state.pairingData.install_command_tailscale, 'Skopiowano komendę instalacji Tailscale.');
    }
  });

  // Układ ławek
  els.btnToggleLayoutMode.addEventListener('click', () => {
    state.deskMapMode = !state.deskMapMode;
    if (state.deskMapMode && state.snapshot.layout) {
      els.layoutRows.value = String(state.snapshot.layout.rows || 4);
      els.layoutCols.value = String(state.snapshot.layout.cols || 5);
    }
    renderStationsGrid();
  });

  els.layoutRows.addEventListener('change', renderStationsGrid);
  els.layoutCols.addEventListener('change', renderStationsGrid);

  els.btnResetLayout.addEventListener('click', () => {
    state.draftPlacements = {};
    if (state.snapshot.layout) {
      els.layoutRows.value = String(state.snapshot.layout.rows || 4);
      els.layoutCols.value = String(state.snapshot.layout.cols || 5);
    }
    renderStationsGrid();
    showToast('Przywrócono zapisany układ ławek.');
  });

  els.btnSaveLayout.addEventListener('click', async () => {
    const rows = Math.max(1, Math.min(10, Number(els.layoutRows.value) || 4));
    const cols = Math.max(1, Math.min(10, Number(els.layoutCols.value) || 5));
    const placements = {
      ...(state.snapshot.layout.placements || {}),
      ...state.draftPlacements
    };
    try {
      await apiPost('/api/layout', { rows, cols, placements });
      state.snapshot.layout = { rows, cols, placements };
      state.draftPlacements = {};
      showToast('Zapisano układ ławek w pracowni.', 'success');
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  // Dock Makr
  els.btnToggleDock.addEventListener('click', () => {
    closeItSidebar();
    toggleMobileDock();
  });
  els.btnCloseDock.addEventListener('click', () => toggleMobileDock(false));
  els.dockBackdrop.addEventListener('click', () => toggleMobileDock(false));

  els.btnClearDockConsole.addEventListener('click', (e) => {
    e.preventDefault();
    e.stopPropagation();
    els.dockConsoleLog.innerHTML = '';
    state.dockLogCount = 0;
    if (els.dockLogCount) {
      els.dockLogCount.textContent = '0';
      els.dockLogCount.hidden = true;
    }
    appendConsoleLine(els.dockConsoleLog, 'Konsola wyczyszczona.', 'is-meta');
  });

  document.addEventListener('keydown', (e) => {
    if (!state.authenticated) return;
    const hasOpenDialog = Boolean(document.querySelector('dialog[open]'));
    if (hasOpenDialog) return;

    const tag = e.target && e.target.tagName ? e.target.tagName.toUpperCase() : '';
    const inEditable = tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT';

    if (e.key === 'Escape') {
      closeAllStationCardMenus();
      if (els.sendActionMenu && !els.sendActionMenu.hidden) {
        closeSendActionMenu();
        return;
      }
      if (els.itSidebar && els.itSidebar.classList.contains('is-open')) {
        closeItSidebar();
        return;
      }
      if (els.macrosDock.classList.contains('is-open')) {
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
      const modeKeys = { '1': 'attention', '2': 'demo', '3': 'exam' };
      if (modeKeys[e.key]) {
        e.preventDefault();
        void toggleClassroomMode(modeKeys[e.key]);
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

  els.btnOpenNewMacro.addEventListener('click', () => {
    els.dialogNewMacro.showModal();
  });

  els.formNewMacro.addEventListener('submit', async (e) => {
    e.preventDefault();
    const name = els.macroName.value.trim();
    const script = els.macroScript.value.trim();
    if (!name || !script) return;

    const payload = {
      id: sanitizeMacroId(name),
      name,
      icon: els.macroIcon.value.trim() || 'PS',
      category: els.macroCategory.value.trim() || 'Własne',
      description: els.macroDescription.value.trim() || name,
      context: els.macroContext.value,
      shell: els.macroShell.value,
      script,
      builtin: false
    };

    try {
      await apiPost('/api/macros', payload);
      els.formNewMacro.reset();
      els.macroIcon.value = 'PS';
      els.macroCategory.value = 'Własne';
      els.dialogNewMacro.close();
      showToast(`Dodano makro "${name}".`, 'success');
      await refreshStateSilently();
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  // Focus Modal: zdalne sterowanie + mini-terminal
  els.focusCloseBtn.addEventListener('click', () => {
    els.dialogFocus.close();
  });

  els.focusControlToggle.addEventListener('change', () => {
    setRemoteControlActive(els.focusControlToggle.checked);
  });

  if (els.btnFocusArrowMode) {
    els.btnFocusArrowMode.addEventListener('click', () => {
      setArrowModeActive(!state.arrowModeEnabled);
    });
  }

  if (els.btnFocusArrowClear) {
    els.btnFocusArrowClear.addEventListener('click', async () => {
      if (!state.focusStationId) return;
      clearFocusArrowOverlay();
      try {
        await apiPost('/api/pointer/clear', { station_id: state.focusStationId });
        showToast('Wyczyszczono strzałki na ekranie ucznia.');
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  }

  if (els.btnFocusChatToggle) {
    els.btnFocusChatToggle.addEventListener('click', () => {
      setFocusChatOpen(!state.focusChatOpen);
    });
  }

  if (els.formFocusChat && els.inputFocusChat) {
    els.formFocusChat.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (!state.focusStationId) return;
      const text = els.inputFocusChat.value.trim();
      if (!text) return;
      try {
        await apiPost('/api/chat/send', {
          station_ids: [state.focusStationId],
          text
        });
        els.inputFocusChat.value = '';
        els.inputFocusChat.focus();
      } catch (err) {
        showToast(err.message, 'error');
      }
    });
  }

  els.focusBtnLock.addEventListener('click', async () => {
    if (!state.focusStationId) return;
    const st = (state.snapshot.stations || []).find((s) => s.id === state.focusStationId);
    const nextLocked = !(st && st.locked);
    try {
      await apiPost('/api/lock', {
        station_ids: [state.focusStationId],
        active: nextLocked,
        message: state.lastLockMessage
      });
      showToast(`${nextLocked ? 'Zablokowano' : 'Odblokowano'} ${getStationName(state.focusStationId)}`);
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  els.focusBtnSendEsc.addEventListener('click', () => {
    sendRemoteInput({ kind: 'key_event', vk: 27, down: true });
    sendRemoteInput({ kind: 'key_event', vk: 27, down: false });
  });

  els.focusBtnSendWin.addEventListener('click', () => {
    sendRemoteInput({ kind: 'key_event', vk: 91, down: true });
    sendRemoteInput({ kind: 'key_event', vk: 91, down: false });
  });

  if (els.focusBtnFullscreen) {
    els.focusBtnFullscreen.addEventListener('click', () => {
      void toggleFocusFullscreen();
    });
  }

  if (els.focusScreenCanvas) {
    els.focusScreenCanvas.addEventListener('dblclick', (e) => {
      if (state.remoteControlEnabled) return;
      e.preventDefault();
      void toggleFocusFullscreen();
    });
  }

  if (els.focusFsExitBtn) {
    els.focusFsExitBtn.addEventListener('click', (e) => {
      e.stopPropagation();
      void exitFocusFullscreen();
    });
  }

  if (els.focusFsControlBtn) {
    els.focusFsControlBtn.addEventListener('click', (e) => {
      e.stopPropagation();
      setRemoteControlActive(!state.remoteControlEnabled);
    });
  }

  if (els.focusFullscreenHud) {
    for (const evtName of ['mousedown', 'mouseup', 'mousemove', 'dblclick', 'wheel']) {
      els.focusFullscreenHud.addEventListener(evtName, (e) => {
        e.stopPropagation();
      });
    }
  }

  document.addEventListener('fullscreenchange', updateFocusFullscreenUi);
  document.addEventListener('webkitfullscreenchange', updateFocusFullscreenUi);

  const getNormalizedCoords = (e) => {
    const canvas = els.focusScreenCanvas;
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

  const mapMouseBtn = (btn) => {
    if (btn === 0) return 'left';
    if (btn === 1) return 'middle';
    if (btn === 2) return 'right';
    return null;
  };

  els.focusScreenStage.addEventListener('pointerdown', (e) => {
    if (!state.arrowModeEnabled || !state.focusStationId || e.button !== 0) return;
    if (els.focusScreenCanvas && els.focusScreenCanvas.hidden) return;
    const coords = getNormalizedCoords(e);
    if (!coords) return;
    e.preventDefault();
    state.arrowDragStart = coords;
  });

  els.focusScreenStage.addEventListener('pointerup', async (e) => {
    if (!state.arrowModeEnabled || !state.focusStationId || !state.arrowDragStart) return;
    const endCoords = getNormalizedCoords(e);
    const startCoords = state.arrowDragStart;
    state.arrowDragStart = null;
    if (!endCoords) return;
    e.preventDefault();
    try {
      const res = await apiPost('/api/pointer/arrow', {
        station_id: state.focusStationId,
        from_x: startCoords.x_norm,
        from_y: startCoords.y_norm,
        to_x: endCoords.x_norm,
        to_y: endCoords.y_norm,
        label: els.focusArrowLabel ? els.focusArrowLabel.value.trim() : '',
        color: els.focusArrowColor ? els.focusArrowColor.value : '#f97316',
        duration_secs: 10
      });
      if (res && res.arrow) {
        showFocusArrowPreview(res.arrow);
      }
    } catch (err) {
      showToast(err.message, 'error');
    }
  });

  els.focusScreenStage.addEventListener('mousemove', (e) => {
    if (!state.remoteControlEnabled || !state.focusStationId) return;
    const coords = getNormalizedCoords(e);
    if (!coords) return;
    state.pendingMouseMove = coords;
    if (!state.mouseMoveRafId) {
      state.mouseMoveRafId = requestAnimationFrame(flushPendingMouseMove);
    }
  });

  els.focusScreenStage.addEventListener('mousedown', (e) => {
    if (!state.remoteControlEnabled || !state.focusStationId) return;
    e.preventDefault();
    cancelPendingMouseMove();
    els.focusScreenStage.focus();
    const button = mapMouseBtn(e.button);
    const coords = getNormalizedCoords(e);
    if (!button || !coords) return;
    state.lastSentMouseMove = coords;
    sendRemoteInput({ kind: 'mouse_button', button, down: true, ...coords });
  });

  els.focusScreenStage.addEventListener('mouseup', (e) => {
    if (!state.remoteControlEnabled || !state.focusStationId) return;
    e.preventDefault();
    cancelPendingMouseMove();
    const button = mapMouseBtn(e.button);
    const coords = getNormalizedCoords(e);
    if (!button || !coords) return;
    state.lastSentMouseMove = coords;
    sendRemoteInput({ kind: 'mouse_button', button, down: false, ...coords });
  });

  els.focusScreenStage.addEventListener('contextmenu', (e) => {
    if (state.remoteControlEnabled) {
      e.preventDefault();
    }
  });

  els.focusScreenStage.addEventListener('wheel', (e) => {
    if (!state.remoteControlEnabled || !state.focusStationId) return;
    e.preventDefault();
    cancelPendingMouseMove();
    const raw = e.deltaMode === 1 ? e.deltaY * 40 : e.deltaY;
    const delta_y = Math.round(-raw);
    if (delta_y !== 0) {
      sendRemoteInput({ kind: 'mouse_wheel', delta_y });
    }
  }, { passive: false });

  window.addEventListener('beforeunload', revokeAllFrames);

  els.focusScreenStage.addEventListener('keydown', (e) => {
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
    const isPrintableText =
      e.key.length === 1 &&
      e.code !== 'Space' &&
      !hasCommandMod;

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

  els.focusScreenStage.addEventListener('keyup', (e) => {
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

  els.focusScreenStage.addEventListener('blur', () => {
    if (state.remoteControlEnabled) {
      releaseAllPressedKeys();
    }
  });

  // Mini-terminal i szybkie wiadomości w Focus
  if (els.focusQuickReactions) {
    for (const btn of els.focusQuickReactions.querySelectorAll('[data-focus-reaction]')) {
      btn.addEventListener('click', () => {
        if (!state.focusStationId) return;
        const msg = btn.getAttribute('data-focus-reaction') || '';
        if (msg) {
          void sendStudentMessage(msg, 10, true, [state.focusStationId]);
        }
      });
    }
  }

  if (els.focusMsgForm && els.focusMsgInput) {
    els.focusMsgForm.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (!state.focusStationId) return;
      const msg = els.focusMsgInput.value.trim();
      if (!msg) return;
      await sendStudentMessage(msg, 12, true, [state.focusStationId]);
      els.focusMsgInput.value = '';
      els.focusMsgInput.focus();
    });
  }

  els.focusTermContext.addEventListener('change', updateTermPrompt);
  els.focusTermShell.addEventListener('change', updateTermPrompt);

  if (els.focusBtnDiag) {
    els.focusBtnDiag.addEventListener('click', async () => {
      if (!state.focusStationId) return;
      const diagScript = [
        "$svc = Get-Service -Name 'TablicaLabAgent' -ErrorAction SilentlyContinue;",
        "Write-Output ('Usluga: ' + $(if ($svc) { $svc.Status } else { 'brak' }));",
        "Get-Process -Name 'tablica-agent*' -ErrorAction SilentlyContinue | ForEach-Object { Write-Output ('Proces: ' + $_.ProcessName + ' PID=' + $_.Id + ' RAM=' + [math]::Round($_.WorkingSet64/1MB,1) + 'MB Handles=' + $_.HandleCount) };",
        "$log = Get-ChildItem 'C:\\ProgramData\\TablicaLabAgent\\logs' -Filter '*.log' -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1;",
        "if ($log) { Write-Output ('--- Ostatnie logi: ' + $log.Name + ' ---'); Get-Content -LiteralPath $log.FullName -Tail 15 -Encoding UTF8 }"
      ].join(' ');
      pushStationTerminalLine(state.focusStationId, 'DIAG> Pobieranie raportu diagnostycznego stacji...', 'is-cmd');
      try {
        await apiPost('/api/shell/run', {
          station_ids: [state.focusStationId],
          context: 'system',
          shell: 'power_shell',
          script: diagScript,
          timeout_secs: 15
        });
      } catch (err) {
        pushStationTerminalLine(state.focusStationId, err.message, 'is-stderr');
      }
    });
  }

  els.focusTermClear.addEventListener('click', () => {
    if (state.focusStationId) {
      state.terminalLogs.set(state.focusStationId, []);
    }
    els.focusTermOutput.innerHTML = '';
    appendConsoleLine(els.focusTermOutput, 'Terminal wyczyszczony.', 'is-meta');
  });

  els.focusTermInput.addEventListener('keydown', (e) => {
    if (e.isComposing) return;
    if (e.key === 'ArrowUp') {
      if (state.termHistory.length === 0) return;
      e.preventDefault();
      if (state.termHistoryIdx === -1) {
        state.termDraftInput = els.focusTermInput.value;
        state.termHistoryIdx = state.termHistory.length - 1;
      } else if (state.termHistoryIdx > 0) {
        state.termHistoryIdx -= 1;
      }
      els.focusTermInput.value = state.termHistory[state.termHistoryIdx];
    } else if (e.key === 'ArrowDown') {
      if (state.termHistoryIdx === -1) return;
      e.preventDefault();
      if (state.termHistoryIdx < state.termHistory.length - 1) {
        state.termHistoryIdx += 1;
        els.focusTermInput.value = state.termHistory[state.termHistoryIdx];
      } else {
        state.termHistoryIdx = -1;
        els.focusTermInput.value = state.termDraftInput;
      }
    }
  });

  els.focusTermForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (!state.focusStationId) return;
    const script = els.focusTermInput.value.trim();
    if (!script) return;

    const context = els.focusTermContext.value;
    const shell = els.focusTermShell.value;
    const promptTxt = els.focusTermPrompt.textContent;

    state.termHistory.push(script);
    if (state.termHistory.length > 80) state.termHistory.shift();
    state.termHistoryIdx = -1;
    state.termDraftInput = '';
    els.focusTermInput.value = '';

    pushStationTerminalLine(state.focusStationId, `${promptTxt} ${script}`, 'is-cmd');

    try {
      await apiPost('/api/shell/run', {
        station_ids: [state.focusStationId],
        context,
        shell,
        script,
        timeout_secs: 60
      });
    } catch (err) {
      pushStationTerminalLine(state.focusStationId, `Błąd wysłania: ${err.message}`, 'is-stderr');
      showToast(err.message, 'error');
    }
  });
}

/* --- Start aplikacji --- */

export async function bootstrapAuthenticatedSession() {
  switchToAppShell();
  try {
    const data = await apiGet('/api/state');
    applySnapshot(data);
  } catch (err) {
    if (state.authenticated) {
      showToast(`Błąd ładowania stanu pracowni: ${err.message}`, 'error');
    }
  }
  connectWebSocket();
}

async function init() {
  setupDialogStandards();
  setupMarqueeSelection();
  bindEvents();
  updateLivePreviewToggleUI();
  updateTermPrompt();

  try {
    const res = await fetch('/api/auth/me', { credentials: 'same-origin' });
    if (res.ok) {
      const me = await res.json();
      if (me && me.authenticated) {
        state.user = me.user || 'nauczyciel';
        await bootstrapAuthenticatedSession();
        return;
      }
    }
    switchToAuthScreen();
  } catch {
    switchToAuthScreen('Nie udało się zweryfikować sesji. Zaloguj się lub sprawdź połączenie z serwerem.');
  }
}

init();
