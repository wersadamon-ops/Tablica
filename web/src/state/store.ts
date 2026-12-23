import type {
  ChatMessage,
  ClassroomLayout,
  ClassroomMode,
  ClassroomPoll,
  CollectedBatch,
  DeskSlot,
  FirstAidProgram,
  LastFrame,
  LessonStepsConfig,
  LessonTemplate,
  LessonTimerState,
  MacroPreset,
  PairingResponse,
  QuickApp,
  StationSummary,
  UpdateStage,
} from '../types/protocol';

export type WsConnectionStatus = 'connecting' | 'online' | 'offline';
export type ItSidebarTab = 'policies' | 'tools';
export type GridDensity = 's' | 'm' | 'l';
export type GridSortMode = 'priority' | 'name' | 'steps' | 'offtask';

export const DEFAULT_OFFTASK_KEYWORDS = [
  'youtube',
  'discord',
  'tiktok',
  'instagram',
  'facebook',
  'twitch',
  'steam',
  'roblox',
  'minecraft',
  'epic games',
  'poki',
  'crazygames',
  'netflix',
  'spotify',
];

export interface CollectPreviewState {
  batch: string;
  files: string[];
  index: number;
}

export interface UiSnapshot {
  stations: StationSummary[];
  layout: ClassroomLayout;
  macros: MacroPreset[];
  quick_apps: QuickApp[];
  collected_batches: CollectedBatch[];
  lesson_steps: LessonStepsConfig;
  lesson_timer?: LessonTimerState | null;
  active_poll?: ClassroomPoll | null;
  lesson_templates?: LessonTemplate[];
  classroom_mode: ClassroomMode;
  first_aid_program: FirstAidProgram;
  voice_active: boolean;
  server_version: string;
  frames?: Record<string, LastFrame>;
}

export interface OtaStatusEntry {
  version: string;
  stage: UpdateStage | string;
  message: string;
}

export interface TerminalLogEntry {
  text: string;
  cssClass: string;
}

export type FocusRenderItem =
  | {
      kind: 'blob';
      blob: Blob;
      width: number;
      height: number;
      isFocusFull: boolean;
      stationId: string;
    }
  | {
      kind: 'tiles';
      payload: Uint8Array;
      stationId: string;
    };

export interface LessonDraft {
  title: string;
  steps: string[];
  current_step: number | null;
}

export interface NormalizedPoint {
  x_norm: number;
  y_norm: number;
}

export interface StationCardRefs {
  card: HTMLElement;
  cb: HTMLInputElement;
  nameEl: HTMLSpanElement;
  studentNameEl: HTMLSpanElement;
  statusPill: HTMLSpanElement;
  statusText: HTMLSpanElement;
  modPill: HTMLButtonElement;
  chatPill: HTMLButtonElement;
  menuModBtn: HTMLButtonElement;
  menuRenameStudentBtn: HTMLButtonElement;
  handPill: HTMLButtonElement;
  handNoteEl: HTMLDivElement;
  demoPill: HTMLButtonElement;
  voicePill: HTMLButtonElement;
  lockPill: HTMLButtonElement;
  examPill: HTMLButtonElement;
  stepsPill: HTMLSpanElement;
  submittedPill: HTMLButtonElement;
  warnPill: HTMLSpanElement;
  canvas: HTMLCanvasElement;
  placeholder: HTMLDivElement;
  placeholderText: HTMLSpanElement;
  activeWin: HTMLSpanElement;
  streamBadge: HTMLSpanElement;
  screenBlankedOverlay: HTMLDivElement;
  hoverLockBtn: HTMLButtonElement;
  hoverLockClosedIcon: SVGSVGElement;
  hoverLockOpenIcon: SVGSVGElement;
  hoverLockLabel: HTMLSpanElement;
  hoverMsgBtn: HTMLButtonElement;
  hoverPraiseBtn: HTMLButtonElement;
  stepsProgressBar: HTMLDivElement;
  handCornerBadge: HTMLSpanElement;
  submittedCornerBadge: HTMLSpanElement;
  offtaskCornerBadge: HTMLSpanElement;
  compactFocusBtn: HTMLButtonElement;
  menuBtn: HTMLButtonElement;
  cardMenu: HTMLDivElement;
}

export interface AppState {
  authenticated: boolean;
  user: string | null;
  ws: WebSocket | null;
  videoWs: WebSocket | null;
  wsStatus: WsConnectionStatus;
  wsReconnectDelayMs: number;
  wsReconnectTimer: number | null;
  videoWsReconnectDelayMs: number;
  videoWsReconnectTimer: number | null;
  snapshot: UiSnapshot;
  selectedIds: Set<string>;
  filterQuery: string;
  deskMapMode: boolean;
  audioMuted: boolean;
  itSidebarTab: ItSidebarTab;
  draftPlacements: Record<string, DeskSlot>;
  isDraggingCard: boolean;
  macroCategory: string;
  dockLogCount: number;
  cardRefs: Map<string, StationCardRefs>;
  otaStatuses: Map<string, OtaStatusEntry>;
  terminalLogs: Map<string, TerminalLogEntry[]>;
  termHistory: string[];
  termHistoryIdx: number;
  termDraftInput: string;
  focusStationId: string | null;
  remoteControlEnabled: boolean;
  arrowModeEnabled: boolean;
  arrowDragStart: NormalizedPoint | null;
  focusChatOpen: boolean;
  focusZoom1x1: boolean;
  chatThreads: Map<string, ChatMessage[]>;
  focusRenderQueue: FocusRenderItem[];
  focusRenderBusy: boolean;
  focusHasFullFrame: boolean;
  visibleStationIds: Set<string>;
  lastSentVisibleKey: string;
  visibleSyncTimer: number;
  livePreviewEnabled: boolean;
  gridDensity: GridDensity;
  gridSort: GridSortMode;
  uiSoundsEnabled: boolean;
  calmMode: boolean;
  offtaskRadarEnabled: boolean;
  offtaskKeywords: string[];
  offtaskFilterOnly: boolean;
  focusPausedByBg: boolean;
  bgStreamPaused: boolean;
  bgPauseTimer: number;
  gridObserver: IntersectionObserver | null;
  lessonDraft: LessonDraft;
  voiceStreaming: boolean;
  voiceAudioCtx: AudioContext | null;
  voiceMediaStream: MediaStream | null;
  voiceProcessor: ScriptProcessorNode | null;
  voiceWorkletNode: AudioWorkletNode | null;
  voiceSource: MediaStreamAudioSourceNode | null;
  voiceZeroGain: GainNode | null;
  voiceSeq: number;
  voicePhase: number;
  voicePrevSample: number;
  voiceUlawBuf: Uint8Array;
  voiceUlawFill: number;
  pendingMouseMove: NormalizedPoint | null;
  mouseMoveRafId: number;
  lastSentMouseMove: NormalizedPoint | null;
  activeTextKeys: Set<string>;
  pressedVks: Set<number>;
  pairingData: PairingResponse | null;
  pskRevealed: boolean;
  lastLockMessage: string;
  timerTickInterval: number;
  collectPreviewState: CollectPreviewState | null;
}

function loadLivePreviewPreference(): boolean {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem('tablica_v7_live_preview_enabled');
      if (raw === '0' || raw === 'false') return false;
      if (raw === '1' || raw === 'true') return true;
    }
  } catch {
    // brak dostępu do localStorage
  }
  return true;
}

function loadGridDensityPreference(): GridDensity {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem('tablica_v8_grid_density');
      if (raw === 's' || raw === 'm' || raw === 'l') return raw;
    }
  } catch {
    // brak dostępu do localStorage
  }
  return 'm';
}

function loadGridSortPreference(): GridSortMode {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem('tablica_v8_grid_sort');
      if (raw === 'priority' || raw === 'name' || raw === 'steps' || raw === 'offtask') return raw;
    }
  } catch {
    // brak dostępu do localStorage
  }
  return 'priority';
}

function loadUiSoundsEnabled(): boolean {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem('tablica_v8_ui_sounds');
      if (raw === '0' || raw === 'false') return false;
      if (raw === '1' || raw === 'true') return true;
    }
  } catch {
    // brak dostępu do localStorage
  }
  return true;
}

function loadCalmModeEnabled(): boolean {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem('tablica_v8_calm_mode');
      return raw === '1' || raw === 'true';
    }
  } catch {
    // brak dostępu do localStorage
  }
  return false;
}

function loadOfftaskRadarEnabled(): boolean {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem('tablica_v8_offtask_enabled');
      if (raw === '0' || raw === 'false') return false;
      if (raw === '1' || raw === 'true') return true;
    }
  } catch {
    // brak dostępu do localStorage
  }
  return true;
}

function loadOfftaskKeywords(): string[] {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem('tablica_v8_offtask_keywords');
      if (raw !== null) {
        const parsed = raw
          .split(',')
          .map((s) => s.trim().toLowerCase())
          .filter(Boolean);
        if (parsed.length > 0) return parsed;
      }
    }
  } catch {
    // brak dostępu do localStorage
  }
  return [...DEFAULT_OFFTASK_KEYWORDS];
}

export const state: AppState = {
  authenticated: false,
  user: null,
  ws: null,
  videoWs: null,
  wsStatus: 'connecting',
  wsReconnectDelayMs: 1000,
  wsReconnectTimer: null,
  videoWsReconnectDelayMs: 1000,
  videoWsReconnectTimer: null,
  snapshot: {
    stations: [],
    layout: { rows: 4, cols: 5, placements: {} },
    macros: [],
    quick_apps: [],
    collected_batches: [],
    lesson_steps: {
      active: false,
      title: 'Instrukcja krok po kroku',
      steps: [],
      current_step: null,
    },
    lesson_timer: null,
    active_poll: null,
    lesson_templates: [],
    classroom_mode: 'work',
    first_aid_program: 'all',
    voice_active: false,
    server_version: '4.1.0',
  },
  selectedIds: new Set(),
  filterQuery: '',
  deskMapMode: false,
  audioMuted: false,
  itSidebarTab: 'policies',
  draftPlacements: {},
  isDraggingCard: false,
  macroCategory: 'Wszystkie',
  dockLogCount: 0,
  cardRefs: new Map(),
  otaStatuses: new Map(),
  terminalLogs: new Map(),
  termHistory: [],
  termHistoryIdx: -1,
  termDraftInput: '',
  focusStationId: null,
  remoteControlEnabled: false,
  arrowModeEnabled: false,
  arrowDragStart: null,
  focusChatOpen: false,
  focusZoom1x1: false,
  chatThreads: new Map(),
  focusRenderQueue: [],
  focusRenderBusy: false,
  focusHasFullFrame: false,
  visibleStationIds: new Set(),
  lastSentVisibleKey: '',
  visibleSyncTimer: 0,
  livePreviewEnabled: loadLivePreviewPreference(),
  gridDensity: loadGridDensityPreference(),
  gridSort: loadGridSortPreference(),
  uiSoundsEnabled: loadUiSoundsEnabled(),
  calmMode: loadCalmModeEnabled(),
  offtaskRadarEnabled: loadOfftaskRadarEnabled(),
  offtaskKeywords: loadOfftaskKeywords(),
  offtaskFilterOnly: false,
  focusPausedByBg: false,
  bgStreamPaused: false,
  bgPauseTimer: 0,
  gridObserver: null,
  lessonDraft: {
    title: 'Instrukcja krok po kroku',
    steps: [''],
    current_step: null,
  },
  voiceStreaming: false,
  voiceAudioCtx: null,
  voiceMediaStream: null,
  voiceProcessor: null,
  voiceWorkletNode: null,
  voiceSource: null,
  voiceZeroGain: null,
  voiceSeq: 0,
  voicePhase: 0,
  voicePrevSample: 0,
  voiceUlawBuf: new Uint8Array(320),
  voiceUlawFill: 0,
  pendingMouseMove: null,
  mouseMoveRafId: 0,
  lastSentMouseMove: null,
  activeTextKeys: new Set(),
  pressedVks: new Set(),
  pairingData: null,
  pskRevealed: false,
  lastLockMessage: 'Pauza na chwilę — spójrz na tablicę',
  timerTickInterval: 0,
  collectPreviewState: null,
};

function elById<T extends HTMLElement>(id: string): T | null {
  return document.getElementById(id) as T | null;
}

export interface DomElements {
  bootScreen: HTMLElement | null;
  authView: HTMLElement | null;
  appShell: HTMLElement | null;
  loginForm: HTMLFormElement | null;
  loginPassword: HTMLInputElement | null;
  btnTogglePassword: HTMLButtonElement | null;
  loginError: HTMLElement | null;
  btnLoginSubmit: HTMLButtonElement | null;

  wsStatusPill: HTMLElement | null;
  wsStatusText: HTMLElement | null;
  onlineCounter: HTMLElement | null;
  classPulseBar: HTMLElement | null;
  pulseTimerBtn: HTMLButtonElement | null;
  pulseTimerText: HTMLElement | null;
  pulseStepsBtn: HTMLButtonElement | null;
  pulseStepsText: HTMLElement | null;
  pulsePollBtn: HTMLButtonElement | null;
  pulsePollText: HTMLElement | null;
  pulseHandsBtn: HTMLButtonElement | null;
  pulseHandsText: HTMLElement | null;
  pulseOfftaskBtn: HTMLButtonElement | null;
  pulseOfftaskText: HTMLElement | null;
  btnOfftaskRadar: HTMLButtonElement | null;
  btnUiSounds: HTMLButtonElement | null;
  btnCalmMode: HTMLButtonElement | null;
  selfUpdateBanner: HTMLElement | null;
  selfUpdateBannerText: HTMLSpanElement | null;
  btnSelfUpdateNow: HTMLButtonElement | null;
  btnSelfUpdateLater: HTMLButtonElement | null;
  selfUpdateVersionSelect: HTMLSelectElement | null;
  btnSelfUpdateInstallVersion: HTMLButtonElement | null;
  btnSelfUpdateRollbackBak: HTMLButtonElement | null;
  btnOfftaskConfig: HTMLButtonElement | null;
  dialogOfftaskConfig: HTMLDialogElement | null;
  btnCloseOfftaskConfig: HTMLButtonElement | null;
  btnCancelOfftaskConfig: HTMLButtonElement | null;
  formOfftaskConfig: HTMLFormElement | null;
  offtaskKeywordsInput: HTMLTextAreaElement | null;
  workspaceToolbar: HTMLElement | null;
  gridSortSelect: HTMLSelectElement | null;
  btnDensityS: HTMLButtonElement | null;
  btnDensityM: HTMLButtonElement | null;
  btnDensityL: HTMLButtonElement | null;
  btnRaisedHandsPill: HTMLButtonElement | null;
  raisedHandsCount: HTMLElement | null;
  handsQueuePopover: HTMLElement | null;
  handsQueueList: HTMLElement | null;
  btnHandsSelectAll: HTMLButtonElement | null;
  btnHandsLowerAll: HTMLButtonElement | null;
  serverVersionBadge: HTMLElement | null;

  stationFilter: HTMLInputElement | null;
  btnSelectAll: HTMLButtonElement | null;
  btnSelectOnline: HTMLButtonElement | null;
  btnSelectNone: HTMLButtonElement | null;
  btnToggleLivePreview: HTMLButtonElement | null;
  livePreviewLabel: HTMLElement | null;
  selectionScopeBadge: HTMLButtonElement | null;
  btnLogout: HTMLButtonElement | null;

  btnModeAttention: HTMLButtonElement | null;
  modeAttentionLabel: HTMLElement | null;
  btnModeDemo: HTMLButtonElement | null;
  btnModeExam: HTMLButtonElement | null;
  btnToggleItSidebar: HTMLButtonElement | null;
  itSidebar: HTMLElement | null;
  itSidebarBackdrop: HTMLElement | null;
  btnCloseItSidebar: HTMLButtonElement | null;
  itSidebarScopeLabel: HTMLElement | null;
  tabItPolicies: HTMLButtonElement | null;
  tabItTools: HTMLButtonElement | null;
  panelItPolicies: HTMLElement | null;
  panelItTools: HTMLElement | null;

  btnToggleContentBlock: HTMLButtonElement | null;
  btnQuickMute: HTMLButtonElement | null;
  btnQuickCloseBrowsers: HTMLButtonElement | null;
  btnQuickLightNavyTheme: HTMLButtonElement | null;
  btnToggleFileLock: HTMLButtonElement | null;
  btnToggleVoice: HTMLButtonElement | null;
  btnOpenSteps: HTMLButtonElement | null;
  btnOpenTimer: HTMLButtonElement | null;
  timerBtnLabel: HTMLElement | null;
  btnOpenPoll: HTMLButtonElement | null;
  pollBtnLabel: HTMLElement | null;
  btnOpenCheckin: HTMLButtonElement | null;
  btnEndLesson: HTMLButtonElement | null;
  btnOpenLockDialog: HTMLButtonElement | null;
  btnOpenMessage: HTMLButtonElement | null;
  btnOpenSendFile: HTMLButtonElement | null;
  btnOpenCollect: HTMLButtonElement | null;
  btnOpenLaunch: HTMLButtonElement | null;
  btnOpenPower: HTMLButtonElement | null;
  btnOpenOta: HTMLButtonElement | null;
  btnOpenPairing: HTMLButtonElement | null;
  btnToggleLayoutMode: HTMLButtonElement | null;
  layoutModeBtnText: HTMLElement | null;

  layoutToolbar: HTMLElement | null;
  layoutRows: HTMLInputElement | null;
  layoutCols: HTMLInputElement | null;
  rowSelectBar: HTMLElement | null;
  btnSaveLayout: HTMLButtonElement | null;
  btnResetLayout: HTMLButtonElement | null;
  teacherDeskBanner: HTMLElement | null;

  emptyPairingCard: HTMLElement | null;
  btnEmptyDownloadAgent: HTMLButtonElement | null;
  btnEmptyOpenPairing: HTMLButtonElement | null;
  stationsStage: HTMLElement | null;
  stationsContainer: HTMLElement | null;
  marqueeBox: HTMLElement | null;

  macrosDock: HTMLElement | null;
  dockBackdrop: HTMLElement | null;
  btnToggleDock: HTMLButtonElement | null;
  btnCloseDock: HTMLButtonElement | null;
  dockScopeLabel: HTMLElement | null;
  btnOpenNewMacro: HTMLButtonElement | null;
  macroCategoryTabs: HTMLElement | null;
  macrosList: HTMLElement | null;
  dockConsoleDetails: HTMLDetailsElement | null;
  dockLogCount: HTMLElement | null;
  dockConsoleLog: HTMLElement | null;
  btnClearDockConsole: HTMLButtonElement | null;

  toastRegion: HTMLElement | null;

  dialogFocus: HTMLDialogElement | null;
  focusTitle: HTMLElement | null;
  focusSubtitle: HTMLElement | null;
  btnFocusPrev: HTMLButtonElement | null;
  btnFocusNext: HTMLButtonElement | null;
  btnFocusNextHand: HTMLButtonElement | null;
  focusNextHandLabel: HTMLElement | null;
  btnFocusZoom: HTMLButtonElement | null;
  btnFocusInfoToggle: HTMLButtonElement | null;
  btnFocusTerminalToggle: HTMLButtonElement | null;
  focusMetricsBar: HTMLElement | null;
  focusTerminalDetails: HTMLDetailsElement | null;
  focusControlToggle: HTMLInputElement | null;
  btnFocusArrowMode: HTMLButtonElement | null;
  btnFocusChatToggle: HTMLButtonElement | null;
  focusChatBadge: HTMLElement | null;
  focusArrowBar: HTMLElement | null;
  focusArrowLabel: HTMLInputElement | null;
  focusArrowColor: HTMLSelectElement | null;
  btnFocusArrowClear: HTMLButtonElement | null;
  focusArrowOverlay: SVGSVGElement | null;
  focusChatPanel: HTMLElement | null;
  focusChatMessages: HTMLElement | null;
  formFocusChat: HTMLFormElement | null;
  inputFocusChat: HTMLInputElement | null;
  focusBtnSendEsc: HTMLButtonElement | null;
  focusBtnSendWin: HTMLButtonElement | null;
  focusBtnLock: HTMLButtonElement | null;
  focusBtnFullscreen: HTMLButtonElement | null;
  focusCloseBtn: HTMLButtonElement | null;
  focusMetricWindow: HTMLElement | null;
  focusMetricCpu: HTMLElement | null;
  focusMetricRam: HTMLElement | null;
  focusMetricUser: HTMLElement | null;
  focusMetricStream: HTMLElement | null;
  focusScreenStage: HTMLElement | null;
  focusFullscreenHud: HTMLElement | null;
  focusFsTitle: HTMLElement | null;
  focusFsControlBtn: HTMLButtonElement | null;
  focusFsExitBtn: HTMLButtonElement | null;
  focusScreenCanvas: HTMLCanvasElement | null;
  focusScreenEmpty: HTMLElement | null;
  focusControlBanner: HTMLElement | null;
  focusQuickReactions: HTMLElement | null;
  focusMsgForm: HTMLFormElement | null;
  focusMsgInput: HTMLInputElement | null;
  focusTermContext: HTMLSelectElement | null;
  focusTermShell: HTMLSelectElement | null;
  focusBtnDiag: HTMLButtonElement | null;
  focusTermClear: HTMLButtonElement | null;
  focusTermOutput: HTMLElement | null;
  focusTermForm: HTMLFormElement | null;
  focusTermPrompt: HTMLElement | null;
  focusTermInput: HTMLInputElement | null;

  dialogLock: HTMLDialogElement | null;
  lockTargetSummary: HTMLElement | null;
  formLock: HTMLFormElement | null;
  lockMessageInput: HTMLInputElement | null;
  btnDialogUnlock: HTMLButtonElement | null;

  dialogMessage: HTMLDialogElement | null;
  messageTargetSummary: HTMLElement | null;
  formMessage: HTMLFormElement | null;
  studentMessageInput: HTMLInputElement | null;
  studentMessageDuration: HTMLSelectElement | null;
  studentMessageClearHand: HTMLInputElement | null;
  btnLowerHands: HTMLButtonElement | null;

  dialogSendFile: HTMLDialogElement | null;
  sendFileTargetSummary: HTMLElement | null;
  formSendFile: HTMLFormElement | null;
  sendFileInput: HTMLInputElement | null;
  sendQuickName: HTMLInputElement | null;
  sendCustomPathWrap: HTMLElement | null;
  sendCustomPath: HTMLInputElement | null;
  sendQuickContent: HTMLTextAreaElement | null;
  sendOpenAfter: HTMLInputElement | null;
  btnSubmitSendFile: HTMLButtonElement | null;

  dialogCollect: HTMLDialogElement | null;
  collectTargetSummary: HTMLElement | null;
  formCollect: HTMLFormElement | null;
  collectSubpath: HTMLInputElement | null;
  btnSubmitCollect: HTMLButtonElement | null;
  collectedBatchesList: HTMLElement | null;
  collectPreviewPane: HTMLElement | null;
  collectPreviewTitle: HTMLElement | null;
  btnCollectPreviewPrev: HTMLButtonElement | null;
  btnCollectPreviewNext: HTMLButtonElement | null;
  btnCollectPreviewDownload: HTMLAnchorElement | null;
  btnCollectPreviewClose: HTMLButtonElement | null;
  collectPreviewBody: HTMLElement | null;

  dialogLaunch: HTMLDialogElement | null;
  launchTargetSummary: HTMLElement | null;
  quickAppsGrid: HTMLElement | null;
  formCustomLaunch: HTMLFormElement | null;
  launchCustomKind: HTMLSelectElement | null;
  launchCustomValue: HTMLInputElement | null;

  dialogPower: HTMLDialogElement | null;
  powerTargetSummary: HTMLElement | null;
  wolStatusText: HTMLElement | null;
  btnWolWake: HTMLButtonElement | null;
  formPower: HTMLFormElement | null;
  powerDelaySecs: HTMLInputElement | null;
  btnSubmitPower: HTMLButtonElement | null;

  dialogOta: HTMLDialogElement | null;
  otaTargetSummary: HTMLElement | null;
  otaMetaInfo: HTMLElement | null;
  btnTriggerOta: HTMLButtonElement | null;
  otaStatusTbody: HTMLElement | null;

  dialogPairing: HTMLDialogElement | null;
  btnDownloadAgent: HTMLButtonElement | null;
  pairDownloadNote: HTMLElement | null;
  pairHost: HTMLElement | null;
  pairPorts: HTMLElement | null;
  pairLanIps: HTMLElement | null;
  pairTailscaleIps: HTMLElement | null;
  pairPsk: HTMLElement | null;
  btnTogglePsk: HTMLButtonElement | null;
  btnCopyPsk: HTMLButtonElement | null;
  pairCert: HTMLElement | null;
  btnCopyCert: HTMLButtonElement | null;
  pairCmdLan: HTMLElement | null;
  btnCopyCmdLan: HTMLButtonElement | null;
  pairCmdTailscale: HTMLElement | null;
  btnCopyCmdTailscale: HTMLButtonElement | null;

  dialogNewMacro: HTMLDialogElement | null;
  formNewMacro: HTMLFormElement | null;
  macroName: HTMLInputElement | null;
  macroIcon: HTMLInputElement | null;
  macroCategory: HTMLInputElement | null;
  macroContext: HTMLSelectElement | null;
  macroShell: HTMLSelectElement | null;
  macroDescription: HTMLInputElement | null;
  macroScript: HTMLTextAreaElement | null;

  dialogSteps: HTMLDialogElement | null;
  btnCloseSteps: HTMLButtonElement | null;
  formSteps: HTMLFormElement | null;
  stepsTitleInput: HTMLInputElement | null;
  btnAddStep: HTMLButtonElement | null;
  stepsEditorList: HTMLElement | null;
  btnHideSteps: HTMLButtonElement | null;
  btnPublishSteps: HTMLButtonElement | null;
  stepsTemplateSelect: HTMLSelectElement | null;
  btnLoadTemplate: HTMLButtonElement | null;
  btnSaveTemplate: HTMLButtonElement | null;
  btnDeleteTemplate: HTMLButtonElement | null;
  stepsTemplateNameInput: HTMLInputElement | null;
  stepsTemplateUrlsInput: HTMLTextAreaElement | null;
  stepsTemplateTimerInput: HTMLInputElement | null;
  stepsProgressSummary: HTMLElement | null;

  dialogTimer: HTMLDialogElement | null;
  timerDisplay: HTMLElement | null;
  timerMinutesInput: HTMLInputElement | null;
  timerLabelInput: HTMLInputElement | null;
  timerFinishAction: HTMLSelectElement | null;
  timerCollectSubpathWrap: HTMLElement | null;
  timerCollectSubpathInput: HTMLInputElement | null;
  btnTimerStart: HTMLButtonElement | null;
  btnTimerPause: HTMLButtonElement | null;
  btnTimerPlusMin: HTMLButtonElement | null;
  btnTimerStop: HTMLButtonElement | null;

  dialogPoll: HTMLDialogElement | null;
  pollCreateSection: HTMLElement | null;
  pollQuestionInput: HTMLInputElement | null;
  pollOptionsInput: HTMLTextAreaElement | null;
  btnPollStart: HTMLButtonElement | null;
  pollResultsSection: HTMLElement | null;
  pollResultsQuestion: HTMLElement | null;
  pollResultsMeta: HTMLElement | null;
  pollResultsBars: HTMLElement | null;
  btnPollStop: HTMLButtonElement | null;
  btnPollClear: HTMLButtonElement | null;

  dialogCheckin: HTMLDialogElement | null;
  checkinPromptInput: HTMLInputElement | null;
  btnCheckinSend: HTMLButtonElement | null;
  checkinStatusList: HTMLElement | null;

  firstAidProgramGroup: HTMLElement | null;
  btnDownloadAssistant: HTMLButtonElement | null;
}

export const els: DomElements = {
  bootScreen: elById('boot-screen'),
  authView: elById('auth-view'),
  appShell: elById('app-shell'),
  loginForm: elById('login-form'),
  loginPassword: elById('login-password'),
  btnTogglePassword: elById('btn-toggle-password'),
  loginError: elById('login-error'),
  btnLoginSubmit: elById('btn-login-submit'),

  wsStatusPill: elById('ws-status-pill'),
  wsStatusText: elById('ws-status-text'),
  onlineCounter: elById('online-counter'),
  btnRaisedHandsPill: elById('btn-raised-hands-pill'),
  raisedHandsCount: elById('raised-hands-count'),
  handsQueuePopover: elById('hands-queue-popover'),
  handsQueueList: elById('hands-queue-list'),
  btnHandsSelectAll: elById('btn-hands-select-all'),
  btnHandsLowerAll: elById('btn-hands-lower-all'),
  serverVersionBadge: elById('server-version-badge'),

  stationFilter: elById('station-filter'),
  btnSelectAll: elById('btn-select-all'),
  btnSelectOnline: elById('btn-select-online'),
  btnSelectNone: elById('btn-select-none'),
  btnToggleLivePreview: elById('btn-toggle-live-preview'),
  livePreviewLabel: elById('live-preview-label'),
  selectionScopeBadge: elById('selection-scope-badge'),
  btnLogout: elById('btn-logout'),

  btnModeAttention: elById('btn-mode-attention'),
  modeAttentionLabel: elById('mode-attention-label'),
  btnModeDemo: elById('btn-mode-demo'),
  btnModeExam: elById('btn-mode-exam'),
  btnToggleItSidebar: elById('btn-toggle-it-sidebar'),
  itSidebar: elById('it-sidebar'),
  itSidebarBackdrop: elById('it-sidebar-backdrop'),
  btnCloseItSidebar: elById('btn-close-it-sidebar'),
  itSidebarScopeLabel: elById('it-sidebar-scope-label'),
  tabItPolicies: elById('tab-it-policies'),
  tabItTools: elById('tab-it-tools'),
  panelItPolicies: elById('panel-it-policies'),
  panelItTools: elById('panel-it-tools'),

  btnToggleContentBlock: elById('btn-toggle-content-block'),
  btnQuickMute: elById('btn-quick-mute'),
  btnQuickCloseBrowsers: elById('btn-quick-close-browsers'),
  btnQuickLightNavyTheme: elById('btn-quick-light-navy-theme'),
  btnToggleFileLock: elById('btn-toggle-file-lock'),
  btnToggleVoice: elById('btn-toggle-voice'),
  btnOpenSteps: elById('btn-open-steps'),
  btnOpenTimer: elById('btn-open-timer'),
  timerBtnLabel: elById('timer-btn-label'),
  btnOpenPoll: elById('btn-open-poll'),
  pollBtnLabel: elById('poll-btn-label'),
  btnOpenCheckin: elById('btn-open-checkin'),
  btnEndLesson: elById('btn-end-lesson'),
  btnOpenLockDialog: elById('btn-open-lock-dialog'),
  btnOpenMessage: elById('btn-open-message'),
  btnOpenSendFile: elById('btn-open-send-file'),
  btnOpenCollect: elById('btn-open-collect'),
  btnOpenLaunch: elById('btn-open-launch'),
  btnOpenPower: elById('btn-open-power'),
  btnOpenOta: elById('btn-open-ota'),
  btnOpenPairing: elById('btn-open-pairing'),
  btnToggleLayoutMode: elById('btn-toggle-layout-mode'),
  layoutModeBtnText: elById('layout-mode-btn-text'),

  layoutToolbar: elById('layout-toolbar'),
  layoutRows: elById('layout-rows'),
  layoutCols: elById('layout-cols'),
  rowSelectBar: elById('row-select-bar'),
  btnSaveLayout: elById('btn-save-layout'),
  btnResetLayout: elById('btn-reset-layout'),
  teacherDeskBanner: elById('teacher-desk-banner'),

  emptyPairingCard: elById('empty-pairing-card'),
  btnEmptyDownloadAgent: elById('btn-empty-download-agent'),
  btnEmptyOpenPairing: elById('btn-empty-open-pairing'),
  stationsStage: elById('stations-stage'),
  stationsContainer: elById('stations-container'),
  marqueeBox: elById('marquee-box'),

  macrosDock: elById('macros-dock'),
  dockBackdrop: elById('dock-backdrop'),
  btnToggleDock: elById('btn-toggle-dock'),
  btnCloseDock: elById('btn-close-dock'),
  dockScopeLabel: elById('dock-scope-label'),
  btnOpenNewMacro: elById('btn-open-new-macro'),
  macroCategoryTabs: elById('macro-category-tabs'),
  macrosList: elById('macros-list'),
  dockConsoleDetails: elById('dock-console-details'),
  dockLogCount: elById('dock-log-count'),
  dockConsoleLog: elById('dock-console-log'),
  btnClearDockConsole: elById('btn-clear-dock-console'),

  toastRegion: elById('toast-region'),

  dialogFocus: elById('dialog-focus'),
  focusTitle: elById('focus-title'),
  focusSubtitle: elById('focus-subtitle'),
  btnFocusPrev: elById('btn-focus-prev'),
  btnFocusNext: elById('btn-focus-next'),
  btnFocusNextHand: elById('btn-focus-next-hand'),
  focusNextHandLabel: elById('focus-next-hand-label'),
  focusControlToggle: elById('focus-control-toggle'),
  btnFocusArrowMode: elById('btn-focus-arrow-mode'),
  btnFocusChatToggle: elById('btn-focus-chat-toggle'),
  focusChatBadge: elById('focus-chat-badge'),
  btnFocusZoom: elById('btn-focus-zoom'),
  btnFocusInfoToggle: elById('btn-focus-info-toggle'),
  btnFocusTerminalToggle: elById('btn-focus-terminal-toggle'),
  focusMetricsBar: elById('focus-metrics-bar'),
  focusTerminalDetails: elById('focus-terminal-details'),
  focusArrowBar: elById('focus-arrow-bar'),
  focusArrowLabel: elById('focus-arrow-label'),
  focusArrowColor: elById('focus-arrow-color'),
  btnFocusArrowClear: elById('btn-focus-arrow-clear'),
  focusArrowOverlay: document.getElementById('focus-arrow-overlay') as SVGSVGElement | null,
  focusChatPanel: elById('focus-chat-panel'),
  focusChatMessages: elById('focus-chat-messages'),
  formFocusChat: elById('form-focus-chat'),
  inputFocusChat: elById('input-focus-chat'),
  focusBtnSendEsc: elById('focus-btn-send-esc'),
  focusBtnSendWin: elById('focus-btn-send-win'),
  focusBtnLock: elById('focus-btn-lock'),
  focusBtnFullscreen: elById('focus-btn-fullscreen'),
  focusCloseBtn: elById('focus-close-btn'),
  focusMetricWindow: elById('focus-metric-window'),
  focusMetricCpu: elById('focus-metric-cpu'),
  focusMetricRam: elById('focus-metric-ram'),
  focusMetricUser: elById('focus-metric-user'),
  focusMetricStream: elById('focus-metric-stream'),
  focusScreenStage: elById('focus-screen-stage'),
  focusFullscreenHud: elById('focus-fullscreen-hud'),
  focusFsTitle: elById('focus-fs-title'),
  focusFsControlBtn: elById('focus-fs-control-btn'),
  focusFsExitBtn: elById('focus-fs-exit-btn'),
  focusScreenCanvas: elById('focus-screen-canvas'),
  focusScreenEmpty: elById('focus-screen-empty'),
  focusControlBanner: elById('focus-control-banner'),
  focusQuickReactions: elById('focus-quick-reactions'),
  focusMsgForm: elById('focus-msg-form'),
  focusMsgInput: elById('focus-msg-input'),
  focusTermContext: elById('focus-term-context'),
  focusTermShell: elById('focus-term-shell'),
  focusBtnDiag: elById('focus-btn-diag'),
  focusTermClear: elById('focus-term-clear'),
  focusTermOutput: elById('focus-term-output'),
  focusTermForm: elById('focus-term-form'),
  focusTermPrompt: elById('focus-term-prompt'),
  focusTermInput: elById('focus-term-input'),

  dialogLock: elById('dialog-lock'),
  lockTargetSummary: elById('lock-target-summary'),
  formLock: elById('form-lock'),
  lockMessageInput: elById('lock-message-input'),
  btnDialogUnlock: elById('btn-dialog-unlock'),

  dialogMessage: elById('dialog-message'),
  messageTargetSummary: elById('message-target-summary'),
  formMessage: elById('form-message'),
  studentMessageInput: elById('student-message-input'),
  studentMessageDuration: elById('student-message-duration'),
  studentMessageClearHand: elById('student-message-clear-hand'),
  btnLowerHands: elById('btn-lower-hands'),

  dialogSendFile: elById('dialog-send-file'),
  sendFileTargetSummary: elById('send-file-target-summary'),
  formSendFile: elById('form-send-file'),
  sendFileInput: elById('send-file-input'),
  sendQuickName: elById('send-quick-name'),
  sendCustomPathWrap: elById('send-custom-path-wrap'),
  sendCustomPath: elById('send-custom-path'),
  sendQuickContent: elById('send-quick-content'),
  sendOpenAfter: elById('send-open-after'),
  btnSubmitSendFile: elById('btn-submit-send-file'),

  dialogCollect: elById('dialog-collect'),
  collectTargetSummary: elById('collect-target-summary'),
  formCollect: elById('form-collect'),
  collectSubpath: elById('collect-subpath'),
  btnSubmitCollect: elById('btn-submit-collect'),
  collectedBatchesList: elById('collected-batches-list'),
  collectPreviewPane: elById('collect-preview-pane'),
  collectPreviewTitle: elById('collect-preview-title'),
  btnCollectPreviewPrev: elById('btn-collect-preview-prev'),
  btnCollectPreviewNext: elById('btn-collect-preview-next'),
  btnCollectPreviewDownload: elById('btn-collect-preview-download'),
  btnCollectPreviewClose: elById('btn-collect-preview-close'),
  collectPreviewBody: elById('collect-preview-body'),

  dialogLaunch: elById('dialog-launch'),
  launchTargetSummary: elById('launch-target-summary'),
  quickAppsGrid: elById('quick-apps-grid'),
  formCustomLaunch: elById('form-custom-launch'),
  launchCustomKind: elById('launch-custom-kind'),
  launchCustomValue: elById('launch-custom-value'),

  dialogPower: elById('dialog-power'),
  powerTargetSummary: elById('power-target-summary'),
  wolStatusText: elById('wol-status-text'),
  btnWolWake: elById('btn-wol-wake'),
  formPower: elById('form-power'),
  powerDelaySecs: elById('power-delay-secs'),
  btnSubmitPower: elById('btn-submit-power'),

  dialogOta: elById('dialog-ota'),
  otaTargetSummary: elById('ota-target-summary'),
  otaMetaInfo: elById('ota-meta-info'),
  btnTriggerOta: elById('btn-trigger-ota'),
  otaStatusTbody: elById('ota-status-tbody'),

  dialogPairing: elById('dialog-pairing'),
  btnDownloadAgent: elById('btn-download-agent'),
  pairDownloadNote: elById('pair-download-note'),
  pairHost: elById('pair-host'),
  pairPorts: elById('pair-ports'),
  pairLanIps: elById('pair-lan-ips'),
  pairTailscaleIps: elById('pair-tailscale-ips'),
  pairPsk: elById('pair-psk'),
  btnTogglePsk: elById('btn-toggle-psk'),
  btnCopyPsk: elById('btn-copy-psk'),
  pairCert: elById('pair-cert'),
  btnCopyCert: elById('btn-copy-cert'),
  pairCmdLan: elById('pair-cmd-lan'),
  btnCopyCmdLan: elById('btn-copy-cmd-lan'),
  pairCmdTailscale: elById('pair-cmd-tailscale'),
  btnCopyCmdTailscale: elById('btn-copy-cmd-tailscale'),

  dialogNewMacro: elById('dialog-new-macro'),
  formNewMacro: elById('form-new-macro'),
  macroName: elById('macro-name'),
  macroIcon: elById('macro-icon'),
  macroCategory: elById('macro-category'),
  macroContext: elById('macro-context'),
  macroShell: elById('macro-shell'),
  macroDescription: elById('macro-description'),
  macroScript: elById('macro-script'),

  dialogSteps: elById('dialog-steps'),
  btnCloseSteps: elById('btn-close-steps'),
  formSteps: elById('form-steps'),
  stepsTitleInput: elById('steps-title-input'),
  btnAddStep: elById('btn-add-step'),
  stepsEditorList: elById('steps-editor-list'),
  btnHideSteps: elById('btn-hide-steps'),
  btnPublishSteps: elById('btn-publish-steps'),
  stepsTemplateSelect: elById('steps-template-select'),
  btnLoadTemplate: elById('btn-load-template'),
  btnSaveTemplate: elById('btn-save-template'),
  btnDeleteTemplate: elById('btn-delete-template'),
  stepsTemplateNameInput: elById('steps-template-name-input'),
  stepsTemplateUrlsInput: elById('steps-template-urls-input'),
  stepsTemplateTimerInput: elById('steps-template-timer-input'),
  stepsProgressSummary: elById('steps-progress-summary'),

  dialogTimer: elById('dialog-timer'),
  timerDisplay: elById('timer-display'),
  timerMinutesInput: elById('timer-minutes-input'),
  timerLabelInput: elById('timer-label-input'),
  timerFinishAction: elById('timer-finish-action'),
  timerCollectSubpathWrap: elById('timer-collect-subpath-wrap'),
  timerCollectSubpathInput: elById('timer-collect-subpath-input'),
  btnTimerStart: elById('btn-timer-start'),
  btnTimerPause: elById('btn-timer-pause'),
  btnTimerPlusMin: elById('btn-timer-plus-min'),
  btnTimerStop: elById('btn-timer-stop'),

  dialogPoll: elById('dialog-poll'),
  pollCreateSection: elById('poll-create-section'),
  pollQuestionInput: elById('poll-question-input'),
  pollOptionsInput: elById('poll-options-input'),
  btnPollStart: elById('btn-poll-start'),
  pollResultsSection: elById('poll-results-section'),
  pollResultsQuestion: elById('poll-results-question'),
  pollResultsMeta: elById('poll-results-meta'),
  pollResultsBars: elById('poll-results-bars'),
  btnPollStop: elById('btn-poll-stop'),
  btnPollClear: elById('btn-poll-clear'),

  dialogCheckin: elById('dialog-checkin'),
  checkinPromptInput: elById('checkin-prompt-input'),
  btnCheckinSend: elById('btn-checkin-send'),
  checkinStatusList: elById('checkin-status-list'),

  firstAidProgramGroup: elById('first-aid-program-group'),
  btnDownloadAssistant: elById('btn-download-assistant'),

  classPulseBar: elById('class-pulse-bar'),
  pulseTimerBtn: elById('pulse-timer-btn'),
  pulseTimerText: elById('pulse-timer-text'),
  pulseStepsBtn: elById('pulse-steps-btn'),
  pulseStepsText: elById('pulse-steps-text'),
  pulsePollBtn: elById('pulse-poll-btn'),
  pulsePollText: elById('pulse-poll-text'),
  pulseHandsBtn: elById('pulse-hands-btn'),
  pulseHandsText: elById('pulse-hands-text'),
  pulseOfftaskBtn: elById('pulse-offtask-btn'),
  pulseOfftaskText: elById('pulse-offtask-text'),
  workspaceToolbar: elById('workspace-toolbar'),
  gridSortSelect: elById('grid-sort-select'),
  btnOfftaskRadar: elById('btn-offtask-radar'),
  btnUiSounds: elById('btn-ui-sounds'),
  btnCalmMode: elById('btn-calm-mode'),
  selfUpdateBanner: elById('self-update-banner'),
  selfUpdateBannerText: elById('self-update-banner-text'),
  btnSelfUpdateNow: elById('btn-self-update-now'),
  btnSelfUpdateLater: elById('btn-self-update-later'),
  selfUpdateVersionSelect: elById('self-update-version-select'),
  btnSelfUpdateInstallVersion: elById('btn-self-update-install-version'),
  btnSelfUpdateRollbackBak: elById('btn-self-update-rollback-bak'),
  btnOfftaskConfig: elById('btn-offtask-config'),
  dialogOfftaskConfig: elById('dialog-offtask-config'),
  btnCloseOfftaskConfig: elById('btn-close-offtask-config'),
  btnCancelOfftaskConfig: elById('btn-cancel-offtask-config'),
  formOfftaskConfig: elById('form-offtask-config'),
  offtaskKeywordsInput: elById('offtask-keywords-input'),
  btnDensityS: elById('btn-density-s'),
  btnDensityM: elById('btn-density-m'),
  btnDensityL: elById('btn-density-l'),
};
