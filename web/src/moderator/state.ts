import type { ChatMessage, ModeratorStationSummary } from '../types/protocol';

export interface ModNormalizedPoint {
  x_norm: number;
  y_norm: number;
}

export type ModRenderItem =
  | { kind: 'blob'; blob: Blob; stationId: string }
  | { kind: 'tiles'; payload: Uint8Array; stationId: string };

export interface ModState {
  myStationId: string;
  myName: string;
  stations: ModeratorStationSummary[];
  selectedIds: Set<string>;
  targetStationId: string | null;
  previewEnabled: boolean;
  arrowModeEnabled: boolean;
  arrowDragStart: ModNormalizedPoint | null;
  chatThreads: Map<string, ChatMessage[]>;
  ws: WebSocket | null;
  revoked: boolean;
  reconnectTimer: number | null;
  renderQueue: ModRenderItem[];
  renderBusy: boolean;
  hasFullFrame: boolean;
}

export const modState: ModState = {
  myStationId: '',
  myName: '',
  stations: [],
  selectedIds: new Set(),
  targetStationId: null,
  previewEnabled: true,
  arrowModeEnabled: true,
  arrowDragStart: null,
  chatThreads: new Map(),
  ws: null,
  revoked: false,
  reconnectTimer: null,
  renderQueue: [],
  renderBusy: false,
  hasFullFrame: false,
};

function modEl<T extends HTMLElement>(id: string): T | null {
  return document.getElementById(id) as T | null;
}

export interface ModElements {
  revokedScreen: HTMLElement | null;
  revokedReason: HTMLElement | null;
  appShell: HTMLElement | null;
  identityLabel: HTMLElement | null;
  wsPill: HTMLElement | null;
  wsText: HTMLElement | null;
  btnLogout: HTMLButtonElement | null;

  raisedSection: HTMLElement | null;
  raisedCount: HTMLElement | null;
  raisedList: HTMLElement | null;

  onlineCount: HTMLElement | null;
  searchInput: HTMLInputElement | null;
  studentsList: HTMLElement | null;

  broadcastScope: HTMLElement | null;
  formBroadcast: HTMLFormElement | null;
  inputBroadcast: HTMLTextAreaElement | null;
  broadcastToast: HTMLInputElement | null;

  emptyStage: HTMLElement | null;
  workspace: HTMLElement | null;
  targetName: HTMLElement | null;
  targetWindow: HTMLElement | null;
  btnLowerHand: HTMLButtonElement | null;
  btnPreviewToggle: HTMLButtonElement | null;

  btnArrowMode: HTMLButtonElement | null;
  arrowLabel: HTMLInputElement | null;
  arrowColor: HTMLSelectElement | null;
  btnArrowClear: HTMLButtonElement | null;

  screenStage: HTMLElement | null;
  screenCanvas: HTMLCanvasElement | null;
  arrowOverlay: SVGSVGElement | null;
  screenEmpty: HTMLElement | null;

  chatMessages: HTMLElement | null;
  formChat: HTMLFormElement | null;
  inputChat: HTMLInputElement | null;
  toastRegion: HTMLElement | null;
}

export const els: ModElements = {
  revokedScreen: modEl('mod-revoked-screen'),
  revokedReason: modEl('mod-revoked-reason'),
  appShell: modEl('mod-app-shell'),
  identityLabel: modEl('mod-identity-label'),
  wsPill: modEl('mod-ws-pill'),
  wsText: modEl('mod-ws-text'),
  btnLogout: modEl('btn-mod-logout'),

  raisedSection: modEl('mod-raised-section'),
  raisedCount: modEl('mod-raised-count'),
  raisedList: modEl('mod-raised-list'),

  onlineCount: modEl('mod-online-count'),
  searchInput: modEl('mod-search-input'),
  studentsList: modEl('mod-students-list'),

  broadcastScope: modEl('mod-broadcast-scope'),
  formBroadcast: modEl('form-mod-broadcast'),
  inputBroadcast: modEl('input-mod-broadcast'),
  broadcastToast: modEl('mod-broadcast-toast'),

  emptyStage: modEl('mod-empty-stage'),
  workspace: modEl('mod-workspace'),
  targetName: modEl('mod-target-name'),
  targetWindow: modEl('mod-target-window'),
  btnLowerHand: modEl('btn-mod-lower-hand'),
  btnPreviewToggle: modEl('btn-mod-preview-toggle'),

  btnArrowMode: modEl('btn-mod-arrow-mode'),
  arrowLabel: modEl('mod-arrow-label'),
  arrowColor: modEl('mod-arrow-color'),
  btnArrowClear: modEl('btn-mod-arrow-clear'),

  screenStage: modEl('mod-screen-stage'),
  screenCanvas: modEl('mod-screen-canvas'),
  arrowOverlay: document.getElementById('mod-arrow-overlay') as SVGSVGElement | null,
  screenEmpty: modEl('mod-screen-empty'),

  chatMessages: modEl('mod-chat-messages'),
  formChat: modEl('form-mod-chat'),
  inputChat: modEl('input-mod-chat'),
  toastRegion: modEl('mod-toast-region'),
};
