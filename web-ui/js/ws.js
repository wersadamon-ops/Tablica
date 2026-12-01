import { handleBinaryScreenFrame, handleCollectedReady, handleFileStatus, handleIncomingChatMessage, handleScreenFrame, handleShellOutput, handleUpdateStatus, resolveImageMime, revokeStationFrame, setStationFrameEntry, updateFocusModalHeaderAndMetrics } from './focus.js';
import { patchStationCard, renderHeaderCounters, renderHeaderCountersOnly, renderStationsGrid, scheduleVisibleStationsSync, syncVisibleStationsToServer } from './grid.js';
import { renderCollectedBatches, renderMacrosDock, renderOtaTable, renderQuickApps } from './modals.js';
import { updateAudioMuteUI, updateClassroomModeUI, updateContentBlockToggleUI, updateDemoToggleUI, updateExamModeToggleUI, updateFileLockToggleUI, updatePersonalizationToggleUI, updateScreenLockToggleUI } from './policies.js';
import { els, state } from './state.js';
import { apiGet, showToast } from './utils.js';
import { releaseLocalVoicePipeline, renderStepsEditor, syncDraftFromSnapshotSteps, updateStepsButtonUI, updateVoiceToggleUI } from './voice_steps.js';

/* --- WebSocket /ws/teacher --- */

export function setWsStatus(status, label) {
  state.wsStatus = status;
  els.wsStatusPill.classList.remove('is-online', 'is-offline', 'is-connecting');
  if (status === 'online') {
    els.wsStatusPill.classList.add('is-online');
  } else if (status === 'offline') {
    els.wsStatusPill.classList.add('is-offline');
  } else {
    els.wsStatusPill.classList.add('is-connecting');
  }
  els.wsStatusText.textContent = label;
  const ver = state.snapshot.server_version;
  els.wsStatusPill.title = ver ? `${label} · v${ver}` : label;
}

export function closeWebSocket() {
  if (state.bgPauseTimer) {
    clearTimeout(state.bgPauseTimer);
    state.bgPauseTimer = 0;
  }
  releaseLocalVoicePipeline();
  if (state.wsReconnectTimer) {
    clearTimeout(state.wsReconnectTimer);
    state.wsReconnectTimer = null;
  }
  if (state.ws) {
    const ws = state.ws;
    state.ws = null;
    ws.onopen = null;
    ws.onmessage = null;
    ws.onclose = null;
    ws.onerror = null;
    try {
      ws.close();
    } catch {
      // ignoruj
    }
  }
}

export function sendWs(payload) {
  if (state.ws && state.ws.readyState === WebSocket.OPEN) {
    state.ws.send(JSON.stringify(payload));
    return true;
  }
  return false;
}

export function connectWebSocket() {
  if (!state.authenticated) return;
  closeWebSocket();
  setWsStatus('connecting', 'Łączenie...');

  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const previewQuery = state.livePreviewEnabled ? '' : '?preview=off';
  const ws = new WebSocket(`${proto}//${location.host}/ws/teacher${previewQuery}`);
  ws.binaryType = 'arraybuffer';
  state.ws = ws;

  ws.addEventListener('open', () => {
    state.wsReconnectDelayMs = 1000;
    state.lastSentVisibleKey = '';
    setWsStatus('online', 'Połączono');
    if (state.focusStationId && els.dialogFocus.open) {
      sendWs({ type: 'watch_station', station_id: state.focusStationId });
    } else {
      syncVisibleStationsToServer(true);
    }
  });

  ws.addEventListener('message', (event) => {
    if (event.data instanceof ArrayBuffer) {
      handleBinaryScreenFrame(event.data);
      return;
    }
    try {
      const msg = JSON.parse(event.data);
      handleWsMessage(msg);
    } catch {
      // ignoruj niepoprawne ramki JSON
    }
  });

  ws.addEventListener('close', () => {
    if (state.ws !== ws) return;
    state.ws = null;
    if (state.voiceStreaming) {
      releaseLocalVoicePipeline();
      updateVoiceToggleUI();
    }
    if (!state.authenticated) return;
    setWsStatus('offline', 'Rozłączono');
    const delay = state.wsReconnectDelayMs;
    state.wsReconnectDelayMs = Math.min(10000, Math.round(state.wsReconnectDelayMs * 1.6));
    state.wsReconnectTimer = setTimeout(() => {
      connectWebSocket();
    }, delay);
  });

  ws.addEventListener('error', () => {
    // Obsługa rozłączenia nastąpi w zdarzeniu close
  });
}

export function handleWsMessage(msg) {
  if (!msg || typeof msg.type !== 'string') return;

  switch (msg.type) {
    case 'snapshot':
      applySnapshot(msg.data ? msg.data : msg);
      break;

    case 'station_update':
    case 'station_upsert':
      if (msg.station) {
        handleStationUpdate(msg.station);
      }
      break;

    case 'station_offline':
      if (msg.station_id && state.snapshot && Array.isArray(state.snapshot.stations)) {
        revokeStationFrame(msg.station_id);
        const st = state.snapshot.stations.find((s) => s.id === msg.station_id);
        if (st) {
          st.online = false;
          st.helper_connected = false;
          handleStationUpdate(st);
        }
      }
      break;

    case 'screen_frame':
      handleScreenFrame(msg);
      break;

    case 'shell_output':
      handleShellOutput(msg);
      break;

    case 'file_status':
    case 'file_transfer_status':
      handleFileStatus(msg);
      break;

    case 'collected_ready':
    case 'collected_files':
      handleCollectedReady(msg);
      break;

    case 'layout_updated':
      if (msg.layout) {
        state.snapshot.layout = msg.layout;
        renderStationsGrid();
      }
      break;

    case 'macros_updated':
      if (Array.isArray(msg.macros)) {
        state.snapshot.macros = msg.macros;
        renderMacrosDock();
      }
      break;

    case 'lesson_steps_updated':
      if (msg.lesson_steps) {
        state.snapshot.lesson_steps = msg.lesson_steps;
        updateStepsButtonUI();
        if (els.dialogSteps && els.dialogSteps.open) {
          syncDraftFromSnapshotSteps();
          renderStepsEditor();
        }
      }
      break;

    case 'classroom_mode_updated':
      if (msg.mode) {
        state.snapshot.classroom_mode = msg.mode;
        updateClassroomModeUI();
      }
      break;

    case 'update_status':
      handleUpdateStatus(msg);
      break;

    case 'chat_message':
      if (msg.message) {
        handleIncomingChatMessage(msg.message);
      }
      break;

    default:
      break;
  }
}

/* --- Aktualizacje stanu i renderowanie --- */

export function applySnapshot(data) {
  state.snapshot = {
    stations: Array.isArray(data.stations) ? data.stations : [],
    layout: data.layout || { rows: 4, cols: 5, placements: {} },
    macros: Array.isArray(data.macros) ? data.macros : [],
    quick_apps: Array.isArray(data.quick_apps) ? data.quick_apps : [],
    collected_batches: Array.isArray(data.collected_batches) ? data.collected_batches : [],
    lesson_steps: data.lesson_steps || state.snapshot.lesson_steps || {
      active: false,
      title: 'Instrukcja krok po kroku',
      steps: [],
      current_step: null
    },
    classroom_mode: data.classroom_mode || state.snapshot.classroom_mode || 'work',
    voice_active: Boolean(data.voice_active),
    server_version: data.server_version || state.snapshot.server_version || '3.1.0'
  };

  if (data.frames && typeof data.frames === 'object') {
    for (const [sid, frame] of Object.entries(data.frames)) {
      if (frame && frame.data_base64) {
        const mime = resolveImageMime(frame.mime, frame.format);
        setStationFrameEntry(sid, {
          url: `data:${mime};base64,${frame.data_base64}`,
          blob: null,
          width: frame.width || 0,
          height: frame.height || 0
        });
      }
    }
  }

  // Wyczyść nieistniejące ID z zaznaczenia i zwolnij stare ObjectURL-e
  const validIds = new Set(state.snapshot.stations.map((s) => s.id));
  for (const sid of Array.from(state.frames.keys())) {
    if (!validIds.has(sid)) {
      revokeStationFrame(sid);
    }
  }
  for (const id of Array.from(state.selectedIds)) {
    if (!validIds.has(id)) {
      state.selectedIds.delete(id);
    }
  }

  renderHeaderCounters();
  renderStationsGrid();
  renderMacrosDock();
  renderQuickApps();
  renderCollectedBatches();
  renderOtaTable();
  updateClassroomModeUI();
  updateAudioMuteUI();
  updateContentBlockToggleUI();
  updateExamModeToggleUI();
  updateDemoToggleUI();
  updateScreenLockToggleUI();
  updateStepsButtonUI();
  updateVoiceToggleUI();
  updatePersonalizationToggleUI();
  updateFileLockToggleUI();
  if (state.focusStationId) {
    updateFocusModalHeaderAndMetrics();
  }
}

export function handleStationUpdate(station) {
  const list = state.snapshot.stations || [];
  const idx = list.findIndex((s) => s.id === station.id);
  if (idx === -1) {
    list.push(station);
    renderHeaderCounters();
    renderStationsGrid();
    return;
  }

  const prevHand = Boolean(list[idx] && list[idx].hand_raised);
  const prevOnline = Boolean(list[idx] && list[idx].online);
  list[idx] = station;
  if (!prevHand && station.online && station.hand_raised) {
    showToast(`✋ ${station.name || station.id} podniósł rękę!`, 'info');
  }
  renderHeaderCountersOnly();

  // Jeśli kafelek istnieje w DOM, zaktualizuj go w miejscu bez migotania
  const refs = state.cardRefs.get(station.id);
  if (refs) {
    patchStationCard(refs, station);
    if (prevOnline !== Boolean(station.online)) {
      scheduleVisibleStationsSync();
    }
  } else {
    renderStationsGrid();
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

  if (state.focusStationId === station.id) {
    updateFocusModalHeaderAndMetrics();
  }
  if (els.dialogOta.open) {
    renderOtaTable();
  }
}


export async function refreshStateSilently() {
  try {
    const data = await apiGet('/api/state');
    applySnapshot(data);
  } catch {
    // ignoruj ciche błędy tła (401 obsłuży apiFetch)
  }
}

