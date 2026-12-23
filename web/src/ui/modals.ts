import {
  apiDelete,
  apiGet,
  apiPost,
  createSvgIcon,
  getErrorMessage,
  getScopeDescription,
  getTargetStationIds,
  pluralizeStations,
  resolveMacroIconName,
  resolveQuickAppIconName,
  showToast,
  triggerUnauthorized,
} from '../net/http';
import { sendWs } from '../net/wsTransport';
import { els, state } from '../state/store';
import type {
  DeleteMacroResponse,
  LaunchResponse,
  MacroPreset,
  PairingDownloadMode,
  PairingResponse,
  RunShellResponse,
} from '../types/protocol';
import {
  appendConsoleLine,
  clearFocusArrowOverlay,
  clearFocusCanvas,
  exitFocusFullscreen,
  setArrowModeActive,
  setFocusChatOpen,
  setRemoteControlActive,
  translateOtaStage,
} from './focus';
import { syncVisibleStationsToServer } from './grid';
import { redrawCachedGridCanvases } from './gridCanvas';
import {
  getContentBlockToggleState,
  getExamModeToggleState,
  setContentBlock,
  setExamMode,
  setPersonalizationPolicy,
  triggerUserThemeAndWallpaperRefresh,
} from './policies';

let refreshStateHook: (() => Promise<void>) | null = null;

export function registerModalHooks(hooks: { onRefreshState: () => Promise<void> }): void {
  refreshStateHook = hooks.onRefreshState;
}

/* --- Dock Makr PowerShell --- */

export function formatCompactMacroLabel(macro: MacroPreset): string {
  switch (macro.id) {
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
      return macro.name || 'Narzędzie';
  }
}

export async function runBuiltinMacroById(
  macroId: string,
  fallbackMacro: MacroPreset,
): Promise<void> {
  const existing = state.snapshot.macros.find((m) => m.id === macroId);
  await executeMacro(existing ?? fallbackMacro);
}

const DUPLICATE_MACRO_IDS = new Set([
  'unblock_hosts',
  'block_distracting_hosts',
  'exam_mode_toggle',
  'kill_browsers',
  'enforce_light_navy_theme',
  'unlock_personalization',
  'mute_audio',
]);

export function renderMacrosDock(): void {
  const macros = state.snapshot.macros.filter((m) => !DUPLICATE_MACRO_IDS.has(m.id));
  const categories = ['Wszystkie'];
  for (const m of macros) {
    if (m.category && !categories.includes(m.category)) {
      categories.push(m.category);
    }
  }
  if (!categories.includes(state.macroCategory)) {
    state.macroCategory = 'Wszystkie';
  }

  if (els.macroCategoryTabs) {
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
  }

  if (!els.macrosList) return;
  els.macrosList.innerHTML = '';
  const visible =
    state.macroCategory === 'Wszystkie'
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
    const isBlocked = Boolean(contentToggleState?.blocked);
    const isExamActive = Boolean(examToggleState?.active);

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
      tile.addEventListener('click', () => {
        void executeMacro(m);
      });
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
      delBtn.addEventListener('click', (e: MouseEvent) => {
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

export async function executeMacro(macro: MacroPreset): Promise<void> {
  if (macro.id === 'exam_mode_toggle') {
    const { active } = getExamModeToggleState();
    await setExamMode(!active);
    return;
  }
  if (macro.id === 'block_distracting_hosts') {
    await setContentBlock(true);
    return;
  }
  if (macro.id === 'unblock_hosts') {
    await setContentBlock(false);
    return;
  }
  if (macro.id === 'enforce_light_navy_theme') {
    await setPersonalizationPolicy(true);
    return;
  }
  if (macro.id === 'unlock_personalization') {
    await setPersonalizationPolicy(false);
    return;
  }
  if (!macro.script.trim()) {
    showToast('Brak definicji makra dla tej akcji — odśwież połączenie z serwerem.', 'error');
    return;
  }
  const stationIds = getTargetStationIds();
  try {
    const res = await apiPost<RunShellResponse>('/api/shell/run', {
      station_ids: stationIds,
      context: macro.context,
      shell: macro.shell,
      script: macro.script,
      timeout_secs: 60,
    });
    const sentCount = Number(res.sent_count || 0);
    appendConsoleLine(
      els.dockConsoleLog,
      `> Uruchomiono makro "${macro.name}" [${macro.context.toUpperCase()}] na ${pluralizeStations(sentCount)}`,
      'is-cmd',
    );
    showToast(`Wysłano makro "${macro.name}" (${sentCount} stacji).`);

    if (macro.id === 'enforce_light_navy_theme' && sentCount > 0) {
      window.setTimeout(() => {
        void triggerUserThemeAndWallpaperRefresh(stationIds);
      }, 900);
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

export async function deleteMacro(macro: MacroPreset): Promise<void> {
  try {
    await apiDelete<DeleteMacroResponse>(`/api/macros/${encodeURIComponent(macro.id)}`);
    showToast(`Usunięto makro "${macro.name}".`);
    if (refreshStateHook) {
      await refreshStateHook();
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

export function toggleMobileDock(forceOpen?: boolean): void {
  if (!els.macrosDock) return;
  const next =
    forceOpen !== undefined ? forceOpen : !els.macrosDock.classList.contains('is-open');
  els.macrosDock.classList.toggle('is-open', next);
  if (els.dockBackdrop) els.dockBackdrop.hidden = !next;
  els.btnToggleDock?.setAttribute('aria-expanded', next ? 'true' : 'false');
}

/* --- Renderowanie pozostałych modali --- */

export function updateTargetSummaries(): void {
  const scope = getScopeDescription();
  const txt = `Cel: ${scope}`;
  if (els.lockTargetSummary) els.lockTargetSummary.textContent = txt;
  if (els.messageTargetSummary) els.messageTargetSummary.textContent = txt;
  if (els.sendFileTargetSummary) els.sendFileTargetSummary.textContent = txt;
  if (els.collectTargetSummary) els.collectTargetSummary.textContent = txt;
  if (els.launchTargetSummary) els.launchTargetSummary.textContent = `${txt} (tryb USER)`;
  if (els.powerTargetSummary) els.powerTargetSummary.textContent = txt;
  if (els.wolStatusText) {
    const stations = state.snapshot.stations;
    const wolTargets =
      state.selectedIds.size > 0
        ? stations.filter((s) => state.selectedIds.has(s.id))
        : stations;
    const macCount = wolTargets.filter((s) => Boolean(s.mac_addr && s.mac_addr.trim())).length;
    els.wolStatusText.textContent =
      macCount > 0
        ? `Zapisane adresy MAC: ${macCount}/${wolTargets.length} (wymaga WoL w BIOS w LAN).`
        : 'Brak zapisanych adresów MAC (połącz komputer z serwerem choć raz).';
  }
  if (els.otaTargetSummary) els.otaTargetSummary.textContent = txt;
}

export function renderQuickApps(): void {
  const apps = state.snapshot.quick_apps;
  if (!els.quickAppsGrid) return;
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
      void launchTargetOnStations(app.kind, app.command_or_url, app.label);
    });
    els.quickAppsGrid.appendChild(btn);
  }
}

export async function launchTargetOnStations(
  kind: string,
  value: string,
  label: string,
): Promise<void> {
  const trimmed = value.trim();
  if (!trimmed) return;
  try {
    const res = await apiPost<LaunchResponse>('/api/launch', {
      station_ids: getTargetStationIds(),
      kind: kind === 'url' ? 'url' : 'app',
      target: trimmed,
    });
    const sentCount = Number(res.sent_count || 0);
    appendConsoleLine(
      els.dockConsoleLog,
      `> Otwarto ${kind === 'url' ? 'link' : 'aplikację'} "${label || trimmed}" na ${pluralizeStations(sentCount)}`,
      'is-ok',
    );
    showToast(`Otwarto "${label || trimmed}" (${sentCount} stacji).`, 'success');
    els.dialogLaunch?.close();
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

const PREVIEW_IMAGE_EXTS = new Set(['.png', '.jpg', '.jpeg', '.gif', '.webp', '.bmp']);
const PREVIEW_TEXT_EXTS = new Set([
  '.txt',
  '.py',
  '.js',
  '.ts',
  '.css',
  '.json',
  '.md',
  '.csv',
  '.xml',
  '.html',
  '.htm',
  '.svg',
  '.c',
  '.cpp',
  '.java',
  '.rs',
  '.sql',
  '.ps1',
  '.bat',
  '.sh',
  '.log',
  '.ini',
  '.toml',
  '.yaml',
  '.yml',
]);

function getFileExtension(name: string): string {
  const dot = name.lastIndexOf('.');
  return dot >= 0 ? name.slice(dot).toLowerCase() : '';
}

export function closeCollectedFilePreview(): void {
  state.collectPreviewState = null;
  if (els.collectPreviewPane) els.collectPreviewPane.hidden = true;
  if (els.collectPreviewBody) els.collectPreviewBody.innerHTML = '';
}

function renderCollectedPreviewCurrent(): void {
  const preview = state.collectPreviewState;
  const pane = els.collectPreviewPane;
  const body = els.collectPreviewBody;
  if (!preview || !pane || !body) return;

  const fileName = preview.files[preview.index];
  if (!fileName) {
    closeCollectedFilePreview();
    return;
  }

  pane.hidden = false;
  if (els.collectPreviewTitle) {
    els.collectPreviewTitle.textContent = `${fileName} (${preview.index + 1}/${preview.files.length})`;
  }
  if (els.btnCollectPreviewPrev) {
    els.btnCollectPreviewPrev.disabled = preview.index <= 0;
  }
  if (els.btnCollectPreviewNext) {
    els.btnCollectPreviewNext.disabled = preview.index >= preview.files.length - 1;
  }

  const downloadUrl = `/api/collected/${encodeURIComponent(preview.batch)}/${encodeURIComponent(fileName)}`;
  const inlineUrl = `${downloadUrl}?inline=1`;
  if (els.btnCollectPreviewDownload) {
    els.btnCollectPreviewDownload.href = downloadUrl;
    els.btnCollectPreviewDownload.download = fileName;
  }

  const ext = getFileExtension(fileName);
  body.innerHTML = '';

  if (PREVIEW_IMAGE_EXTS.has(ext)) {
    const img = document.createElement('img');
    img.className = 'collect-preview-img';
    img.src = inlineUrl;
    img.alt = fileName;
    body.appendChild(img);
    return;
  }

  if (ext === '.pdf') {
    const frame = document.createElement('iframe');
    frame.className = 'collect-preview-pdf';
    frame.src = inlineUrl;
    frame.title = `Podgląd PDF: ${fileName}`;
    body.appendChild(frame);
    return;
  }

  if (PREVIEW_TEXT_EXTS.has(ext)) {
    const pre = document.createElement('pre');
    pre.className = 'collect-preview-code';
    pre.textContent = 'Ładowanie podglądu...';
    body.appendChild(pre);

    const targetBatch = preview.batch;
    const targetIdx = preview.index;
    void fetch(inlineUrl, { credentials: 'same-origin' })
      .then(async (resp) => {
        if (!resp.ok) {
          throw new Error(`HTTP ${resp.status}`);
        }
        return resp.text();
      })
      .then((text) => {
        const cur = state.collectPreviewState;
        if (!cur || cur.batch !== targetBatch || cur.index !== targetIdx) return;
        const maxChars = 256 * 1024;
        pre.textContent =
          text.length > maxChars
            ? `${text.slice(0, maxChars)}\n\n... [Podgląd skrócony powyżej 256 KB — użyj przycisku Pobierz]`
            : text;
      })
      .catch((err) => {
        const cur = state.collectPreviewState;
        if (!cur || cur.batch !== targetBatch || cur.index !== targetIdx) return;
        pre.textContent = `Nie udało się wczytać podglądu: ${getErrorMessage(err)}`;
      });
    return;
  }

  const info = document.createElement('p');
  info.className = 'muted-text';
  info.textContent =
    'Ten format pliku nie obsługuje podglądu w przeglądarce — użyj przycisku Pobierz.';
  body.appendChild(info);
}

export function openCollectedFilePreview(batch: string, files: string[], index: number): void {
  if (files.length === 0) return;
  const clamped = Math.max(0, Math.min(index, files.length - 1));
  state.collectPreviewState = {
    batch,
    files: files.slice(),
    index: clamped,
  };
  renderCollectedPreviewCurrent();
}

export function stepCollectedFilePreview(delta: number): void {
  const cur = state.collectPreviewState;
  if (!cur) return;
  const next = cur.index + delta;
  if (next < 0 || next >= cur.files.length) return;
  cur.index = next;
  renderCollectedPreviewCurrent();
}

export function renderCollectedBatches(): void {
  const container = els.collectedBatchesList;
  if (!container) return;
  const batches = state.snapshot.collected_batches;
  container.innerHTML = '';

  if (batches.length === 0) {
    closeCollectedFilePreview();
    const p = document.createElement('p');
    p.className = 'muted-text';
    p.textContent =
      'Brak zebranych paczek prac. Kliknij „Zbierz teraz”, aby pobrać pliki z Pulpitu uczniów.';
    container.appendChild(p);
    return;
  }

  for (const batch of batches) {
    const batchName = batch.batch || 'Paczka';
    const files = Array.isArray(batch.files) ? batch.files : [];
    const fileNames = files.map((item) => item.file_name || 'plik.bin');

    const card = document.createElement('div');
    card.className = 'batch-card';

    const cardHead = document.createElement('div');
    cardHead.className = 'batch-card-head';

    const title = document.createElement('h4');
    title.append(
      createSvgIcon('folder', 16),
      document.createTextNode(`${batchName} (${files.length} plików)`),
    );
    cardHead.appendChild(title);

    if (files.length > 0) {
      const zipLink = document.createElement('a');
      zipLink.className = 'btn btn-xs btn-secondary btn-pill batch-zip-link';
      zipLink.href = `/api/collected/${encodeURIComponent(batchName)}/zip`;
      zipLink.setAttribute('download', `${batchName}.zip`);
      zipLink.textContent = 'Pobierz paczkę (.zip)';
      cardHead.appendChild(zipLink);
    }

    card.appendChild(cardHead);

    if (files.length === 0) {
      const empty = document.createElement('p');
      empty.className = 'muted-text';
      empty.textContent = 'Oczekiwanie na przesłanie plików ze stanowisk...';
      card.appendChild(empty);
    } else {
      const filesGrid = document.createElement('div');
      filesGrid.className = 'batch-files';

      files.forEach((f, idx) => {
        const fileName = f.file_name || 'plik.bin';
        const url =
          f.download_url ||
          `/api/collected/${encodeURIComponent(batchName)}/${encodeURIComponent(fileName)}`;
        const sizeBytes = Number(f.size_bytes ?? 0);

        const row = document.createElement('div');
        row.className = 'batch-file-row';

        const a = document.createElement('a');
        a.className = 'batch-file-link';
        a.href = url;
        a.download = fileName;

        const nameSpan = document.createElement('span');
        nameSpan.textContent = fileName;

        const sizeSpan = document.createElement('span');
        sizeSpan.className = 'muted-text';
        sizeSpan.textContent =
          sizeBytes > 0 ? `${Math.max(1, Math.round(sizeBytes / 1024))} KB` : 'Pobierz';

        a.append(nameSpan, sizeSpan);

        const previewBtn = document.createElement('button');
        previewBtn.type = 'button';
        previewBtn.className = 'btn btn-xs btn-ghost batch-preview-btn';
        previewBtn.textContent = 'Podgląd';
        previewBtn.addEventListener('click', () => {
          openCollectedFilePreview(batchName, fileNames, idx);
        });

        row.append(a, previewBtn);
        filesGrid.appendChild(row);
      });

      card.appendChild(filesGrid);
    }

    container.appendChild(card);
  }
}

export function parseSemverParts(version: string): number[] {
  const clean = version.trim().replace(/^v/i, '');
  if (!clean) return [0, 0, 0];
  return clean
    .split('.')
    .slice(0, 3)
    .map((part) => parseInt(part, 10) || 0);
}

export function isAgentVersionOutdated(agentVer: string, serverVer: string): boolean {
  if (!agentVer) return true;
  const a = parseSemverParts(agentVer);
  const s = parseSemverParts(serverVer);
  for (let i = 0; i < 3; i += 1) {
    const av = a[i] ?? 0;
    const sv = s[i] ?? 0;
    if (av < sv) return true;
    if (av > sv) return false;
  }
  return false;
}

export function renderOtaTable(): void {
  const tbody = els.otaStatusTbody;
  if (!tbody) return;
  tbody.innerHTML = '';
  const stations = state.snapshot.stations;
  if (stations.length === 0) {
    const tr = document.createElement('tr');
    const td = document.createElement('td');
    td.colSpan = 5;
    td.textContent = 'Brak stanowisk w bazie serwera.';
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }

  const serverVer = state.snapshot.server_version || '4.0.0';
  for (const st of stations) {
    const tr = document.createElement('tr');
    const ota = state.otaStatuses.get(st.id);
    const needsUpgrade = Boolean(st.online && isAgentVersionOutdated(st.agent_version, serverVer));

    const cells: string[] = [
      `${st.name}${st.online ? '' : ' (offline)'}`,
      st.agent_version ? `v${st.agent_version}` : '—',
      ota ? `v${ota.version}` : needsUpgrade ? `v${serverVer}` : '—',
      ota ? translateOtaStage(ota.stage) : needsUpgrade ? 'Wymaga aktualizacji' : 'Gotowy',
      ota ? ota.message : needsUpgrade ? `Zaktualizuj do v${serverVer}` : 'Oczekuje na wyzwalacz',
    ];

    for (const val of cells) {
      const td = document.createElement('td');
      td.textContent = val;
      tr.appendChild(td);
    }
    tbody.appendChild(tr);
  }
}

export async function downloadStudentAgent(
  mode: PairingDownloadMode | string = 'both',
  triggerBtn: HTMLButtonElement | null = null,
): Promise<void> {
  const safeMode: PairingDownloadMode =
    mode === 'lan' || mode === 'tailscale' ? mode : 'both';
  const baseUrl = state.pairingData?.download_agent_url || '/api/pairing/download-agent';
  const url = `${baseUrl}?mode=${encodeURIComponent(safeMode)}`;

  if (triggerBtn) {
    triggerBtn.disabled = true;
  }
  try {
    const res = await fetch(url, {
      method: 'GET',
      credentials: 'same-origin',
    });
    if (res.status === 401) {
      if (state.authenticated) {
        triggerUnauthorized('Sesja wygasła. Zaloguj się ponownie.');
      }
      return;
    }
    if (!res.ok) {
      let msg = `Błąd pobierania TablicaUczen.exe (HTTP ${res.status})`;
      const text = await res.text();
      if (text) {
        try {
          const body = JSON.parse(text) as { error?: string; message?: string };
          if (body.error || body.message) {
            msg = body.error ?? body.message ?? msg;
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
    window.setTimeout(() => URL.revokeObjectURL(objUrl), 5000);
    showToast('Pobrano TablicaUczen.exe — uruchom plik na komputerze ucznia.', 'success');
  } catch (err) {
    showToast(getErrorMessage(err, 'Nie udało się pobrać pliku TablicaUczen.exe.'), 'error');
  } finally {
    if (triggerBtn) {
      triggerBtn.disabled = false;
    }
  }
}

export async function openPairingModal(): Promise<void> {
  els.dialogPairing?.showModal();
  try {
    const data = await apiGet<PairingResponse>('/api/pairing');
    state.pairingData = data;
    state.pskRevealed = false;

    if (els.pairDownloadNote) {
      if (data.agent_download_available === false) {
        els.pairDownloadNote.textContent =
          'Brak pliku bazowego TablicaUczen.exe w dist/ lub zasobach serwera. Użyj opcji zaawansowanych poniżej.';
        els.pairDownloadNote.classList.add('is-warning');
      } else {
        els.pairDownloadNote.textContent =
          'Plik zawiera zaszyty klucz PSK oraz odcisk certyfikatu SHA-256 tej pracowni.';
        els.pairDownloadNote.classList.remove('is-warning');
      }
    }

    if (els.pairHost) els.pairHost.textContent = data.teacher_host || '—';
    if (els.pairPorts) {
      els.pairPorts.textContent = `TLS ${data.tls_port || '—'} / UI ${data.local_ui_port || '—'} / UDP ${data.udp_port || '—'}`;
    }

    const renderIps = (container: HTMLElement | null, ips: string[]): void => {
      if (!container) return;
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

    if (els.pairPsk) {
      els.pairPsk.textContent = data.psk ? '••••••••••••••••••••••••' : '—';
    }
    if (els.btnTogglePsk) {
      els.btnTogglePsk.setAttribute('aria-pressed', 'false');
      const pskLbl = els.btnTogglePsk.querySelector('[data-btn-label]');
      if (pskLbl) pskLbl.textContent = 'Pokaż';
    }
    if (els.pairCert) els.pairCert.textContent = data.cert_sha256 || '—';
    if (els.pairCmdLan) els.pairCmdLan.textContent = data.install_command_lan || '—';
    if (els.pairCmdTailscale) {
      els.pairCmdTailscale.textContent = data.install_command_tailscale || '—';
    }
  } catch (err) {
    showToast(getErrorMessage(err), 'error');
  }
}

/* --- Dialog standards (light-dismiss fallback & cleanup) --- */

export function setupDialogStandards(): void {
  const supportsClosedBy = 'closedBy' in HTMLDialogElement.prototype;
  const isOutside = (e: PointerEvent, dialog: HTMLDialogElement): boolean => {
    const r = dialog.getBoundingClientRect();
    return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
  };

  for (const dialog of document.querySelectorAll<HTMLDialogElement>('dialog')) {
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
        sendWs({ type: 'watch_station', station_id: null });
        syncVisibleStationsToServer(true);
        if (state.livePreviewEnabled && !state.bgStreamPaused) {
          redrawCachedGridCanvases();
        }
      }
      dialog.returnValue = '';
    });

    if (!supportsClosedBy && dialog.getAttribute('closedby') === 'any') {
      let pressedOutside = false;
      dialog.addEventListener('pointerdown', (e: PointerEvent) => {
        pressedOutside = isOutside(e, dialog);
      });
      dialog.addEventListener('pointerup', (e: PointerEvent) => {
        if (pressedOutside && isOutside(e, dialog)) {
          dialog.close();
        }
      });
    }
  }

  for (const btn of document.querySelectorAll<HTMLElement>('[data-close-dialog]')) {
    btn.addEventListener('click', () => {
      const targetId = btn.getAttribute('data-close-dialog');
      const dlg = targetId ? document.getElementById(targetId) : null;
      if (dlg instanceof HTMLDialogElement) {
        dlg.close();
      }
    });
  }
}
