import { appendConsoleLine, clearFocusArrowOverlay, clearFocusCanvas, exitFocusFullscreen, refreshVisibleGridFrames, setArrowModeActive, setFocusChatOpen, setRemoteControlActive, translateOtaStage } from './focus.js';
import { syncVisibleStationsToServer } from './grid.js';
import { getContentBlockToggleState, getExamModeToggleState, setContentBlock, setExamMode, setPersonalizationPolicy, triggerUserThemeAndWallpaperRefresh } from './policies.js';
import { els, state } from './state.js';
import { apiDelete, apiGet, apiPost, createSvgIcon, getScopeDescription, getTargetStationIds, pluralizeStations, resolveMacroIconName, resolveQuickAppIconName, showToast, switchToAuthScreen } from './utils.js';
import { refreshStateSilently, sendWs } from './ws.js';

/* --- Dock Makr PowerShell --- */

export function formatCompactMacroLabel(macro) {
  const id = String(macro?.id || '');
  switch (id) {
    case 'exam_mode_toggle':
      return 'Tryb sprawdzianu';
    case 'block_distracting_hosts':
      return 'YouTube i gry';
    case 'kill_games':
      return 'Zamknij gry';
    case 'kill_browsers':
      return 'Zamknij przeglądarki';
    case 'clean_desktop':
      return 'Wyczyść pulpit';
    case 'enforce_light_navy_theme':
      return 'Tryb jasny + tapeta';
    case 'unlock_personalization':
      return 'Odblokuj motyw';
    case 'mute_audio':
      return 'Wycisz dźwięk';
    case 'winget_install_python':
      return 'Python 3';
    case 'top_ram_processes':
      return 'Zużycie RAM';
    default:
      return macro?.name || 'Narzędzie';
  }
}

export async function runBuiltinMacroById(macroId, fallbackMacro) {
  const existing = (state.snapshot.macros || []).find((m) => m.id === macroId);
  await executeMacro(existing || fallbackMacro);
}

const DUPLICATE_MACRO_IDS = new Set([
  'unblock_hosts',
  'block_distracting_hosts',
  'exam_mode_toggle',
  'kill_browsers',
  'enforce_light_navy_theme',
  'unlock_personalization',
  'mute_audio'
]);

export function renderMacrosDock() {
  const macros = (state.snapshot.macros || []).filter((m) => !DUPLICATE_MACRO_IDS.has(m.id));
  const categories = ['Wszystkie'];
  for (const m of macros) {
    if (m.category && !categories.includes(m.category)) {
      categories.push(m.category);
    }
  }
  if (!categories.includes(state.macroCategory)) {
    state.macroCategory = 'Wszystkie';
  }

  els.macroCategoryTabs.innerHTML = '';
  for (const cat of categories) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'cat-tab';
    btn.setAttribute('role', 'tab');
    btn.setAttribute('aria-selected', state.macroCategory === cat ? 'true' : 'false');
    btn.textContent = cat;
    btn.addEventListener('click', () => {
      state.macroCategory = cat;
      renderMacrosDock();
    });
    els.macroCategoryTabs.appendChild(btn);
  }

  els.macrosList.innerHTML = '';
  const visible = state.macroCategory === 'Wszystkie'
    ? macros
    : macros.filter((m) => m.category === state.macroCategory);

  if (visible.length === 0) {
    const p = document.createElement('p');
    p.className = 'muted-text macros-empty-msg';
    p.textContent = 'Brak narzędzi w tej kategorii.';
    els.macrosList.appendChild(p);
    return;
  }

  for (const m of visible) {
    const isContentToggle = m.id === 'block_distracting_hosts';
    const isExamToggle = m.id === 'exam_mode_toggle';
    const contentToggleState = isContentToggle ? getContentBlockToggleState() : null;
    const examToggleState = isExamToggle ? getExamModeToggleState() : null;
    const isBlocked = Boolean(contentToggleState && contentToggleState.blocked);
    const isExamActive = Boolean(examToggleState && examToggleState.active);

    const tile = document.createElement('button');
    tile.type = 'button';
    tile.className = 'macro-tile';
    tile.style.inlineSize = '100%';

    const iconSpan = document.createElement('span');
    iconSpan.className = 'macro-tile-icon';
    iconSpan.setAttribute('aria-hidden', 'true');
    const iconName = isExamToggle
      ? 'shield'
      : isContentToggle
        ? 'youtube'
        : resolveMacroIconName(m);
    iconSpan.appendChild(createSvgIcon(iconName, 18));

    const labelSpan = document.createElement('span');
    labelSpan.className = 'macro-tile-label';
    labelSpan.textContent = formatCompactMacroLabel(m);

    tile.append(iconSpan, labelSpan);

    if (isExamToggle) {
      tile.dataset.examModeMacroBtn = '1';
      tile.setAttribute('aria-pressed', isExamActive ? 'true' : 'false');
      tile.classList.toggle('is-active-exam', isExamActive);
      tile.title = isExamActive
        ? 'Tryb sprawdzianu AKTYWNY — kliknij, aby wyłączyć'
        : 'Blokuje ChatGPT, Claude, Gemini, Copilot, Brainly, Odrabiamy, gry i czyści schowek';
      tile.addEventListener('click', () => {
        const { active } = getExamModeToggleState();
        void setExamMode(!active);
      });
    } else if (isContentToggle) {
      tile.dataset.contentBlockMacroBtn = '1';
      tile.setAttribute('aria-pressed', isBlocked ? 'true' : 'false');
      tile.classList.toggle('is-active-danger', isBlocked);
      tile.title = isBlocked
        ? 'YouTube i gry ZABLOKOWANE — kliknij, aby odblokować'
        : 'Blokuje YouTube, gry przeglądarkowe i komunikatory na stanowiskach';
      tile.addEventListener('click', () => {
        const { blocked } = getContentBlockToggleState();
        void setContentBlock(!blocked);
      });
    } else {
      const ctxTag = m.context === 'system' ? 'SYSTEM' : 'USER';
      tile.title = `${m.name}: ${m.description || m.script} [${ctxTag}]`;
      tile.addEventListener('click', () => executeMacro(m));
    }

    if (!m.builtin) {
      const wrap = document.createElement('div');
      wrap.style.position = 'relative';
      wrap.style.display = 'flex';

      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.className = 'macro-tile-del';
      delBtn.setAttribute('aria-label', `Usuń makro ${m.name}`);
      delBtn.title = `Usuń ${m.name}`;
      delBtn.appendChild(createSvgIcon('trash', 13));
      delBtn.addEventListener('click', (e) => {
        e.stopPropagation();
        void deleteMacro(m);
      });

      wrap.append(tile, delBtn);
      els.macrosList.appendChild(wrap);
    } else {
      els.macrosList.appendChild(tile);
    }
  }
}


export async function executeMacro(macro) {
  if (macro && macro.id === 'exam_mode_toggle') {
    const { active } = getExamModeToggleState();
    await setExamMode(!active);
    return;
  }
  if (macro && macro.id === 'block_distracting_hosts') {
    await setContentBlock(true);
    return;
  }
  if (macro && macro.id === 'unblock_hosts') {
    await setContentBlock(false);
    return;
  }
  if (macro && macro.id === 'enforce_light_navy_theme') {
    await setPersonalizationPolicy(true);
    return;
  }
  if (macro && macro.id === 'unlock_personalization') {
    await setPersonalizationPolicy(false);
    return;
  }
  if (!macro || !String(macro.script || '').trim()) {
    showToast('Brak definicji makra dla tej akcji — odśwież połączenie z serwerem.', 'error');
    return;
  }
  const stationIds = getTargetStationIds();
  try {
    const res = await apiPost('/api/shell/run', {
      station_ids: stationIds,
      context: macro.context,
      shell: macro.shell,
      script: macro.script,
      timeout_secs: 60
    });
    const sentCount = Number(res.sent_count || 0);
    appendConsoleLine(
      els.dockConsoleLog,
      `> Uruchomiono makro "${macro.name}" [${macro.context.toUpperCase()}] na ${pluralizeStations(sentCount)}`,
      'is-cmd'
    );
    showToast(`Wysłano makro "${macro.name}" (${sentCount} stacji).`);

    if (macro && macro.id === 'enforce_light_navy_theme' && sentCount > 0) {
      setTimeout(() => {
        void triggerUserThemeAndWallpaperRefresh(stationIds);
      }, 900);
    }
  } catch (err) {
    showToast(err.message, 'error');
  }
}

export async function deleteMacro(macro) {
  try {
    await apiDelete(`/api/macros/${encodeURIComponent(macro.id)}`);
    showToast(`Usunięto makro "${macro.name}".`);
    await refreshStateSilently();
  } catch (err) {
    showToast(err.message, 'error');
  }
}

export function toggleMobileDock(forceOpen) {
  const next = forceOpen !== undefined ? forceOpen : !els.macrosDock.classList.contains('is-open');
  els.macrosDock.classList.toggle('is-open', next);
  els.dockBackdrop.hidden = !next;
  els.btnToggleDock.setAttribute('aria-expanded', next ? 'true' : 'false');
}


/* --- Renderowanie pozostałych modali --- */

export function updateTargetSummaries() {
  const scope = getScopeDescription();
  const txt = `Cel: ${scope}`;
  els.lockTargetSummary.textContent = txt;
  if (els.messageTargetSummary) {
    els.messageTargetSummary.textContent = txt;
  }
  els.sendFileTargetSummary.textContent = txt;
  els.collectTargetSummary.textContent = txt;
  els.launchTargetSummary.textContent = `${txt} (tryb USER)`;
  els.powerTargetSummary.textContent = txt;
  if (els.wolStatusText) {
    const stations = state.snapshot.stations || [];
    const wolTargets = state.selectedIds.size > 0
      ? stations.filter((s) => state.selectedIds.has(s.id))
      : stations;
    const macCount = wolTargets.filter((s) => Boolean(s.mac_addr && s.mac_addr.trim())).length;
    els.wolStatusText.textContent = macCount > 0
      ? `Zapisane adresy MAC: ${macCount}/${wolTargets.length} (wymaga WoL w BIOS w LAN).`
      : 'Brak zapisanych adresów MAC (połącz komputer z serwerem choć raz).';
  }
  els.otaTargetSummary.textContent = txt;
}


export function renderQuickApps() {
  const apps = state.snapshot.quick_apps || [];
  els.quickAppsGrid.innerHTML = '';
  for (const app of apps) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'quick-app-btn';

    const iconEl = document.createElement('span');
    iconEl.className = 'quick-app-icon';
    iconEl.setAttribute('aria-hidden', 'true');
    iconEl.appendChild(createSvgIcon(resolveQuickAppIconName(app), 20));

    const labelEl = document.createElement('span');
    labelEl.textContent = app.label || app.command_or_url;

    btn.append(iconEl, labelEl);
    btn.addEventListener('click', () => {
      launchTargetOnStations(app.kind, app.command_or_url, app.label);
    });
    els.quickAppsGrid.appendChild(btn);
  }
}

export async function launchTargetOnStations(kind, value, label) {
  const trimmed = String(value || '').trim();
  if (!trimmed) return;
  try {
    const res = await apiPost('/api/launch', {
      station_ids: getTargetStationIds(),
      kind: kind === 'url' ? 'url' : 'app',
      target: trimmed
    });
    const sentCount = Number(res.sent_count || 0);
    appendConsoleLine(
      els.dockConsoleLog,
      `> Otwarto ${kind === 'url' ? 'link' : 'aplikację'} "${label || trimmed}" na ${pluralizeStations(sentCount)}`,
      'is-ok'
    );
    showToast(`Otwarto "${label || trimmed}" (${sentCount} stacji).`, 'success');
    els.dialogLaunch.close();
  } catch (err) {
    showToast(err.message, 'error');
  }
}

export function renderCollectedBatches() {
  const batches = state.snapshot.collected_batches || [];
  els.collectedBatchesList.innerHTML = '';

  if (batches.length === 0) {
    const p = document.createElement('p');
    p.className = 'muted-text';
    p.textContent = 'Brak zebranych paczek prac. Kliknij „Zbierz teraz”, aby pobrać pliki z Pulpitu uczniów.';
    els.collectedBatchesList.appendChild(p);
    return;
  }

  for (const rawBatch of batches) {
    const batchName = typeof rawBatch === 'string'
      ? rawBatch
      : (rawBatch.batch_folder || rawBatch.batch || rawBatch.session_folder || rawBatch.folder || rawBatch.name || 'Paczka');
    const files = Array.isArray(rawBatch.files) ? rawBatch.files : [];

    const card = document.createElement('div');
    card.className = 'batch-card';

    const title = document.createElement('h4');
    title.append(createSvgIcon('folder', 16), document.createTextNode(`${batchName} (${files.length} plików)`));
    card.appendChild(title);

    if (files.length === 0) {
      const empty = document.createElement('p');
      empty.className = 'muted-text';
      empty.textContent = 'Oczekiwanie na przesłanie plików ze stanowisk...';
      card.appendChild(empty);
    } else {
      const filesGrid = document.createElement('div');
      filesGrid.className = 'batch-files';

      for (const f of files) {
        const fileName = typeof f === 'string' ? f : (f.file_name || f.name || 'plik.bin');
        const url = (typeof f === 'object' && (f.download_url || f.relative_url || f.url))
          || `/api/collected/${encodeURIComponent(batchName)}/${encodeURIComponent(fileName)}`;
        const sizeBytes = typeof f === 'object' ? Number(f.size_bytes ?? f.size ?? 0) : 0;

        const a = document.createElement('a');
        a.className = 'batch-file-link';
        a.href = url;
        a.download = fileName;

        const nameSpan = document.createElement('span');
        nameSpan.textContent = fileName;

        const sizeSpan = document.createElement('span');
        sizeSpan.className = 'muted-text';
        sizeSpan.textContent = sizeBytes > 0 ? `${Math.max(1, Math.round(sizeBytes / 1024))} KB` : 'Pobierz';

        a.append(nameSpan, sizeSpan);
        filesGrid.appendChild(a);
      }

      card.appendChild(filesGrid);
    }

    els.collectedBatchesList.appendChild(card);
  }
}

export function parseSemverParts(version) {
  const clean = String(version || '').trim().replace(/^v/i, '');
  if (!clean) return [0, 0, 0];
  return clean.split('.').slice(0, 3).map((part) => parseInt(part, 10) || 0);
}

export function isAgentVersionOutdated(agentVer, serverVer) {
  if (!agentVer) return true;
  const a = parseSemverParts(agentVer);
  const s = parseSemverParts(serverVer);
  for (let i = 0; i < 3; i += 1) {
    if ((a[i] || 0) < (s[i] || 0)) return true;
    if ((a[i] || 0) > (s[i] || 0)) return false;
  }
  return false;
}

export function renderOtaTable() {
  els.otaStatusTbody.innerHTML = '';
  const stations = state.snapshot.stations || [];
  if (stations.length === 0) {
    const tr = document.createElement('tr');
    const td = document.createElement('td');
    td.colSpan = 5;
    td.textContent = 'Brak stanowisk w bazie serwera.';
    tr.appendChild(td);
    els.otaStatusTbody.appendChild(tr);
    return;
  }

  const serverVer = state.snapshot.server_version || '3.1.0';
  for (const st of stations) {
    const tr = document.createElement('tr');
    const ota = state.otaStatuses.get(st.id);
    const needsUpgrade = Boolean(st.online && isAgentVersionOutdated(st.agent_version, serverVer));

    const cells = [
      `${st.name}${st.online ? '' : ' (offline)'}`,
      st.agent_version ? `v${st.agent_version}` : '—',
      ota ? `v${ota.version}` : (needsUpgrade ? `v${serverVer}` : '—'),
      ota ? translateOtaStage(ota.stage) : (needsUpgrade ? 'Wymaga aktualizacji' : 'Gotowy'),
      ota ? ota.message : (needsUpgrade ? `Zaktualizuj do v${serverVer}` : 'Oczekuje na wyzwalacz')
    ];

    for (const val of cells) {
      const td = document.createElement('td');
      td.textContent = val;
      tr.appendChild(td);
    }
    els.otaStatusTbody.appendChild(tr);
  }
}

export async function downloadStudentAgent(mode = 'both', triggerBtn = null) {
  const safeMode = ['both', 'lan', 'tailscale'].includes(mode) ? mode : 'both';
  const baseUrl = (state.pairingData && state.pairingData.download_agent_url)
    ? state.pairingData.download_agent_url
    : '/api/pairing/download-agent';
  const url = `${baseUrl}?mode=${encodeURIComponent(safeMode)}`;

  if (triggerBtn) {
    triggerBtn.disabled = true;
  }
  try {
    const res = await fetch(url, {
      method: 'GET',
      credentials: 'same-origin'
    });
    if (res.status === 401) {
      if (state.authenticated) {
        switchToAuthScreen('Sesja wygasła. Zaloguj się ponownie.');
      }
      return;
    }
    if (!res.ok) {
      let msg = `Błąd pobierania TablicaUczen.exe (HTTP ${res.status})`;
      const text = await res.text();
      if (text) {
        try {
          const body = JSON.parse(text);
          if (body && (body.error || body.message)) {
            msg = body.error || body.message;
          }
        } catch {
          msg = text;
        }
      }
      showToast(msg, 'error');
      return;
    }

    const blob = await res.blob();
    const objUrl = URL.createObjectURL(blob);
    const link = document.createElement('a');
    link.href = objUrl;
    link.download = 'TablicaUczen.exe';
    document.body.appendChild(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(objUrl), 5000);
    showToast('Pobrano TablicaUczen.exe — uruchom plik na komputerze ucznia.', 'success');
  } catch (err) {
    showToast(err?.message || 'Nie udało się pobrać pliku TablicaUczen.exe.', 'error');
  } finally {
    if (triggerBtn) {
      triggerBtn.disabled = false;
    }
  }
}

export async function openPairingModal() {
  els.dialogPairing.showModal();
  try {
    const data = await apiGet('/api/pairing');
    state.pairingData = data;
    state.pskRevealed = false;

    if (els.pairDownloadNote) {
      if (data.agent_download_available === false) {
        els.pairDownloadNote.textContent = 'Brak pliku bazowego TablicaUczen.exe w dist/ lub zasobach serwera. Użyj opcji zaawansowanych poniżej.';
        els.pairDownloadNote.classList.add('is-warning');
      } else {
        els.pairDownloadNote.textContent = 'Plik zawiera zaszyty klucz PSK oraz odcisk certyfikatu SHA-256 tej pracowni.';
        els.pairDownloadNote.classList.remove('is-warning');
      }
    }

    els.pairHost.textContent = data.teacher_host || '—';
    els.pairPorts.textContent = `TLS ${data.tls_port || '—'} / UI ${data.local_ui_port || '—'} / UDP ${data.udp_port || '—'}`;

    const renderIps = (container, ips) => {
      container.innerHTML = '';
      if (!Array.isArray(ips) || ips.length === 0) {
        const span = document.createElement('span');
        span.className = 'muted-text';
        span.textContent = 'Brak wykrytych adresów';
        container.appendChild(span);
        return;
      }
      for (const ip of ips) {
        const chip = document.createElement('span');
        chip.className = 'ip-chip';
        chip.textContent = ip;
        container.appendChild(chip);
      }
    };

    renderIps(els.pairLanIps, data.lan_ips);
    renderIps(els.pairTailscaleIps, data.tailscale_ips);

    els.pairPsk.textContent = data.psk ? '••••••••••••••••••••••••' : '—';
    els.btnTogglePsk.setAttribute('aria-pressed', 'false');
    const pskLbl = els.btnTogglePsk.querySelector('[data-btn-label]');
    if (pskLbl) pskLbl.textContent = 'Pokaż';
    els.pairCert.textContent = data.cert_sha256 || '—';
    els.pairCmdLan.textContent = data.install_command_lan || '—';
    els.pairCmdTailscale.textContent = data.install_command_tailscale || '—';
  } catch (err) {
    showToast(err.message, 'error');
  }
}

/* --- Dialog standards (light-dismiss fallback & cleanup) --- */

export function setupDialogStandards() {
  const supportsClosedBy = 'closedBy' in HTMLDialogElement.prototype;
  const isOutside = (e, dialog) => {
    const r = dialog.getBoundingClientRect();
    return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
  };

  for (const dialog of document.querySelectorAll('dialog')) {
    dialog.addEventListener('close', () => {
      if (dialog === els.dialogFocus) {
        void exitFocusFullscreen();
        setRemoteControlActive(false);
        setArrowModeActive(false);
        setFocusChatOpen(false);
        clearFocusArrowOverlay();
        state.focusPausedByBg = false;
        state.focusRenderQueue = [];
        state.focusHasFullFrame = false;
        state.focusStationId = null;
        clearFocusCanvas();
        sendWs({ type: 'watch_station', station_id: '' });
        syncVisibleStationsToServer(true);
        if (state.livePreviewEnabled && !state.bgStreamPaused) {
          refreshVisibleGridFrames();
        }
      }
      dialog.returnValue = '';
    });

    if (!supportsClosedBy && dialog.getAttribute('closedby') === 'any') {
      let pressedOutside = false;
      dialog.addEventListener('pointerdown', (e) => {
        pressedOutside = isOutside(e, dialog);
      });
      dialog.addEventListener('pointerup', (e) => {
        if (pressedOutside && isOutside(e, dialog)) {
          dialog.close();
        }
      });
    }
  }

  for (const btn of document.querySelectorAll('[data-close-dialog]')) {
    btn.addEventListener('click', () => {
      const targetId = btn.getAttribute('data-close-dialog');
      const dlg = targetId ? document.getElementById(targetId) : null;
      if (dlg) dlg.close();
    });
  }
}

