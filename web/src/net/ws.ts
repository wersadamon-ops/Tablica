import { apiGet, decodeBase64ToBytes, showToast } from '../net/http';
import { els, state } from '../state/store';
import type {
  ClassroomLayout,
  ClassroomMode,
  ClassroomPoll,
  CollectedBatch,
  FirstAidProgram,
  GetStateResponse,
  LastFrame,
  LessonStepsConfig,
  LessonTemplate,
  LessonTimerState,
  MacroPreset,
  QuickApp,
  StationSummary,
  TeacherWsEvent,
} from '../types/protocol';
import {
  ensureTimerTickRunning,
  renderCheckinStatusList,
  renderPollResults,
  updatePollUI,
  updateTimerUI,
} from '../ui/classroomTools';
import {
  type CollectedReadyPayload,
  handleBinaryScreenFrame,
  handleCollectedReady,
  handleFileStatus,
  handleIncomingChatMessage,
  handleScreenFrame,
  handleShellOutput,
  handleUpdateStatus,
  type JsonScreenFrameInput,
  renderFocusChatMessages,
  updateFocusModalHeaderAndMetrics,
} from '../ui/focus';
import {
  patchStationCard,
  renderHeaderCounters,
  renderHeaderCountersOnly,
  renderStationsGrid,
  scheduleVisibleStationsSync,
  syncVisibleStationsToServer,
} from '../ui/grid';
import {
  enqueueGridFrame,
  pruneGridFrameSlots,
  releaseGridCanvas,
  resolveImageMime,
} from '../ui/gridCanvas';
import {
  renderCollectedBatches,
  renderMacrosDock,
  renderOtaTable,
  renderQuickApps,
} from '../ui/modals';
import {
  updateAudioMuteUI,
  updateClassroomModeUI,
  updateContentBlockToggleUI,
  updateExamModeToggleUI,
  updateFileLockToggleUI,
  updatePersonalizationToggleUI,
} from '../ui/policies';
import { playUiSound } from '../ui/soundFx';
import {
  refreshStepsProgressBadgesOnly,
  releaseLocalVoicePipeline,
  renderLessonTemplatesSelect,
  renderStepsEditor,
  syncDraftFromSnapshotSteps,
  updateStepsButtonUI,
  updateStepsProgressSummary,
  updateVoiceToggleUI,
} from '../ui/voiceSteps';
import { connectWebSockets, registerWsTransportHooks, sendWs } from './wsTransport';

function isRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === 'object' && val !== null;
}

function updateFirstAidProgramUI(): void {
  const active = state.snapshot.first_aid_program ?? 'all';
  const group = els.firstAidProgramGroup;
  if (!group) return;
  for (const btn of group.querySelectorAll<HTMLButtonElement>('[data-first-aid-program]')) {
    const isSelected = btn.dataset.firstAidProgram === active;
    btn.classList.toggle('is-active', isSelected);
    btn.setAttribute('aria-pressed', isSelected ? 'true' : 'false');
  }
}

export interface SnapshotInput {
  stations?: StationSummary[];
  layout?: ClassroomLayout;
  macros?: MacroPreset[];
  quick_apps?: QuickApp[];
  collected_batches?: CollectedBatch[];
  lesson_steps?: LessonStepsConfig;
  lesson_timer?: LessonTimerState | null;
  active_poll?: ClassroomPoll | null;
  lesson_templates?: LessonTemplate[];
  classroom_mode?: ClassroomMode;
  first_aid_program?: FirstAidProgram;
  voice_active?: boolean;
  server_version?: string;
  frames?: Record<string, LastFrame>;
}

export function applySnapshot(data: SnapshotInput): void {
  state.snapshot = {
    stations: Array.isArray(data.stations) ? data.stations : [],
    layout: data.layout ?? { rows: 4, cols: 5, placements: {} },
    macros: Array.isArray(data.macros) ? data.macros : [],
    quick_apps: Array.isArray(data.quick_apps) ? data.quick_apps : [],
    collected_batches: Array.isArray(data.collected_batches) ? data.collected_batches : [],
    lesson_steps: data.lesson_steps ?? state.snapshot.lesson_steps,
    lesson_timer:
      data.lesson_timer !== undefined ? data.lesson_timer : (state.snapshot.lesson_timer ?? null),
    active_poll:
      data.active_poll !== undefined ? data.active_poll : (state.snapshot.active_poll ?? null),
    lesson_templates: Array.isArray(data.lesson_templates)
      ? data.lesson_templates
      : (state.snapshot.lesson_templates ?? []),
    classroom_mode: data.classroom_mode ?? state.snapshot.classroom_mode ?? 'work',
    first_aid_program: data.first_aid_program ?? state.snapshot.first_aid_program ?? 'all',
    voice_active: Boolean(data.voice_active),
    server_version: data.server_version ?? state.snapshot.server_version ?? '4.1.0',
  };

  if (data.frames && typeof data.frames === 'object') {
    for (const [sid, frame] of Object.entries(data.frames)) {
      if (frame && frame.data_base64) {
        try {
          const bytes = decodeBase64ToBytes(frame.data_base64);
          const mime = resolveImageMime(undefined, frame.format);
          const blob = new Blob([bytes], { type: mime });
          enqueueGridFrame(sid, blob, frame.width || 0, frame.height || 0, false);
        } catch {
          // ignoruj niepoprawne base64 klatki
        }
      }
    }
  }

  const validIds = new Set(state.snapshot.stations.map((s) => s.id));
  pruneGridFrameSlots(validIds);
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
  updateStepsButtonUI();
  updateVoiceToggleUI();
  updatePersonalizationToggleUI();
  updateFileLockToggleUI();
  updateFirstAidProgramUI();
  updateTimerUI();
  ensureTimerTickRunning();
  updatePollUI();
  renderLessonTemplatesSelect();
  updateStepsProgressSummary();
  if (els.dialogCheckin?.open) {
    renderCheckinStatusList();
  }
  if (state.focusStationId) {
    updateFocusModalHeaderAndMetrics();
  }
}

export function handleStationUpdate(station: StationSummary): void {
  const list = state.snapshot.stations;
  const idx = list.findIndex((s) => s.id === station.id);
  if (idx === -1) {
    list.push(station);
    renderHeaderCounters();
    renderStationsGrid();
    return;
  }

  const prev = list[idx];
  const prevHand = Boolean(prev?.hand_raised);
  const prevOnline = Boolean(prev?.online);
  const prevSubmitted = Number(prev?.work_submitted_count || 0);
  const nextSubmitted = Number(station.work_submitted_count || 0);
  list[idx] = station;
  if (!prevHand && station.online && station.hand_raised) {
    playUiSound('hand', state.uiSoundsEnabled);
    showToast(`✋ ${station.name || station.id} podniósł rękę!`, 'info');
  } else if (station.online && nextSubmitted > prevSubmitted) {
    playUiSound('submit', state.uiSoundsEnabled);
  }
  renderHeaderCountersOnly();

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
  updateVoiceToggleUI();
  updatePersonalizationToggleUI();
  updateFileLockToggleUI();
  updateFirstAidProgramUI();

  if (state.focusStationId === station.id) {
    updateFocusModalHeaderAndMetrics();
  }
  if (els.dialogOta?.open) {
    renderOtaTable();
  }
  if (els.dialogSteps?.open) {
    refreshStepsProgressBadgesOnly();
  }
  if (els.dialogCheckin?.open) {
    renderCheckinStatusList();
  }
  if (els.dialogPoll?.open) {
    renderPollResults();
  }
}

export function handleWsMessage(raw: unknown): void {
  if (!isRecord(raw) || typeof raw.type !== 'string') return;
  const msg = raw as TeacherWsEvent | (Record<string, unknown> & { type: string });

  switch (msg.type) {
    case 'snapshot': {
      const payload = isRecord(raw.data) ? raw.data : raw;
      applySnapshot(payload as SnapshotInput);
      break;
    }

    case 'station_upsert': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'station_upsert' }>;
      if (ev.station) {
        handleStationUpdate(ev.station);
      }
      break;
    }

    case 'station_update': {
      if (isRecord(raw.station)) {
        handleStationUpdate(raw.station as unknown as StationSummary);
      }
      break;
    }

    case 'station_offline': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'station_offline' }>;
      if (ev.station_id) {
        releaseGridCanvas(ev.station_id, true);
        const st = state.snapshot.stations.find((s) => s.id === ev.station_id);
        if (st) {
          st.online = false;
          st.helper_connected = false;
          handleStationUpdate(st);
        }
      }
      break;
    }

    case 'screen_frame': {
      handleScreenFrame(raw as unknown as JsonScreenFrameInput);
      break;
    }

    case 'shell_output': {
      handleShellOutput(msg as Extract<TeacherWsEvent, { type: 'shell_output' }>);
      break;
    }

    case 'file_transfer_status':
    case 'file_status': {
      handleFileStatus(msg as Extract<TeacherWsEvent, { type: 'file_transfer_status' }>);
      break;
    }

    case 'collected_files':
    case 'collected_ready': {
      handleCollectedReady(raw as unknown as CollectedReadyPayload);
      break;
    }

    case 'layout_updated': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'layout_updated' }>;
      if (ev.layout) {
        state.snapshot.layout = ev.layout;
        renderStationsGrid();
      }
      break;
    }

    case 'macros_updated': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'macros_updated' }>;
      if (Array.isArray(ev.macros)) {
        state.snapshot.macros = ev.macros;
        renderMacrosDock();
      }
      break;
    }

    case 'lesson_steps_updated': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'lesson_steps_updated' }>;
      if (ev.lesson_steps) {
        state.snapshot.lesson_steps = ev.lesson_steps;
        updateStepsButtonUI();
        updateStepsProgressSummary();
        if (els.dialogSteps?.open) {
          syncDraftFromSnapshotSteps();
          renderStepsEditor();
        }
      }
      break;
    }

    case 'lesson_timer_updated': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'lesson_timer_updated' }>;
      state.snapshot.lesson_timer = ev.timer ?? null;
      updateTimerUI();
      ensureTimerTickRunning();
      break;
    }

    case 'poll_updated': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'poll_updated' }>;
      state.snapshot.active_poll = ev.poll ?? null;
      updatePollUI();
      break;
    }

    case 'lesson_templates_updated': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'lesson_templates_updated' }>;
      if (Array.isArray(ev.templates)) {
        state.snapshot.lesson_templates = ev.templates;
        renderLessonTemplatesSelect();
      }
      break;
    }

    case 'classroom_mode_updated': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'classroom_mode_updated' }>;
      if (ev.mode) {
        state.snapshot.classroom_mode = ev.mode;
        updateClassroomModeUI();
      }
      break;
    }

    case 'update_status': {
      handleUpdateStatus(msg as Extract<TeacherWsEvent, { type: 'update_status' }>);
      break;
    }

    case 'chat_message': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'chat_message' }>;
      if (ev.message) {
        handleIncomingChatMessage(ev.message);
      }
      break;
    }

    case 'chat_history': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'chat_history' }>;
      if (ev.station_id && Array.isArray(ev.messages)) {
        state.chatThreads.set(ev.station_id, ev.messages);
        if (state.focusStationId === ev.station_id && els.dialogFocus?.open) {
          renderFocusChatMessages();
        }
      }
      break;
    }

    case 'moderator_status_changed': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'moderator_status_changed' }>;
      const st = state.snapshot.stations.find((s) => s.id === ev.station_id);
      if (st) {
        st.is_moderator = Boolean(ev.is_moderator);
        handleStationUpdate(st);
      }
      break;
    }

    case 'first_aid_state_updated': {
      const ev = msg as Extract<TeacherWsEvent, { type: 'first_aid_state_updated' }>;
      if (ev.active_program) {
        state.snapshot.first_aid_program = ev.active_program;
        updateFirstAidProgramUI();
      }
      break;
    }

    default:
      break;
  }
}

export async function refreshStateSilently(): Promise<void> {
  try {
    const data = await apiGet<GetStateResponse>('/api/state');
    applySnapshot(data);
  } catch {
    // ignoruj ciche błędy tła (401 obsłuży apiFetch)
  }
}

export function initWsDispatcher(): void {
  registerWsTransportHooks({
    onControlOpen: () => {
      if (state.focusStationId && els.dialogFocus?.open) {
        sendWs({ type: 'watch_station', station_id: state.focusStationId });
      } else {
        syncVisibleStationsToServer(true);
      }
    },
    onControlJson: handleWsMessage,
    onBinaryFrame: (buffer) => {
      handleBinaryScreenFrame(buffer);
    },
    onVoiceDisconnected: () => {
      if (state.voiceStreaming) {
        releaseLocalVoicePipeline();
        updateVoiceToggleUI();
      }
    },
  });
}

export { connectWebSockets };
