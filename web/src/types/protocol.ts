/**
 * Kanoniczny kontrakt typów v4.0.0 odzwierciedlający 1:1 `crates/protocol`
 * (`model.rs`, `protocol.rs`, `ws_events.rs`, `video_frame.rs`, `voice_codec.rs`)
 * oraz wszystkie DTO REST API z `crates/server/src/routes/`.
 */

/* ============================================================================
 * 1. Podstawowe enumy protokołu i modelu
 * ============================================================================ */

export type ExecContext = 'system' | 'user';

export type ShellKind = 'power_shell' | 'cmd';

export type StreamMode = 'off' | 'grid' | 'focus';

export type OutputStream = 'stdout' | 'stderr';

export type ImageFormat = 'web_p' | 'jpeg' | 'tile_delta';

export type FileDestination = 'desktop' | { custom: string };

export type PowerKind = 'shutdown' | 'restart' | 'logoff';

export type UpdateStage =
  'downloading' | 'verifying' | 'applying' | 'restarting' | 'completed' | 'failed';

export type MouseBtn = 'left' | 'right' | 'middle';

export type InputEvent =
  | { kind: 'mouse_move'; x_norm: number; y_norm: number }
  | { kind: 'mouse_button'; button: MouseBtn; down: boolean; x_norm: number; y_norm: number }
  | { kind: 'mouse_wheel'; delta_y: number }
  | { kind: 'key_event'; vk: number; down: boolean }
  | { kind: 'text_input'; ch: string };

export type DemoRelayRole = 'off' | 'direct' | 'root' | 'leaf';

export type ClassroomMode = 'work' | 'attention' | 'demo' | 'exam';

export type ChatSenderRole = 'teacher' | 'moderator' | 'student';

export type FirstAidProgram = 'all' | 'paint' | 'word' | 'browser';

export type TimerFinishAction = 'none' | 'lock_screens' | 'collect_files';

/* ============================================================================
 * 2. Struktury domenowe (model.rs + ws_events.rs)
 * ============================================================================ */

export interface DeskSlot {
  row: number;
  col: number;
}

export interface ClassroomLayout {
  rows: number;
  cols: number;
  placements: Record<string, DeskSlot>;
}

export interface LessonStepsConfig {
  active: boolean;
  title: string;
  steps: string[];
  current_step: number | null;
}

export interface LessonTimerState {
  active: boolean;
  label: string;
  duration_secs: number;
  remaining_secs: number;
  ends_at_ms: number;
  paused: boolean;
  on_finish: TimerFinishAction;
  collect_subpath: string;
}

export interface PollOption {
  id: string;
  label: string;
  color: string;
}

export interface ClassroomPoll {
  id: string;
  active: boolean;
  question: string;
  options: PollOption[];
  created_at_ms: number;
  responses: Record<string, string>;
}

export interface LessonTemplate {
  id: string;
  name: string;
  title: string;
  steps: string[];
  quick_urls: string[];
  timer_mins: number | null;
  created_at_ms: number;
}

export interface ChatMessage {
  id: string;
  station_id: string;
  sender_role: ChatSenderRole;
  sender_id: string;
  sender_name: string;
  text: string;
  timestamp_ms: number;
}

export interface ScreenArrow {
  id: string;
  from_x: number;
  from_y: number;
  to_x: number;
  to_y: number;
  label: string;
  color: string;
  sender_name: string;
  duration_secs: number;
}

export interface StationSummary {
  id: string;
  name: string;
  hostname: string;
  os_user: string;
  ip: string;
  online: boolean;
  session_id: number;
  helper_connected: boolean;
  locked: boolean;
  lock_message: string;
  active_window: string;
  cpu_percent: number;
  ram_percent: number;
  ram_used_mb: number;
  ram_total_mb: number;
  content_blocked: boolean;
  exam_mode: boolean;
  hand_raised: boolean;
  hand_note: string;
  hand_queue_pos: number | null;
  hand_raised_at_ms: number;
  demo_mode: boolean;
  personalization_locked: boolean;
  file_lock_active: boolean;
  steps_done: number;
  steps_total: number;
  steps_mask?: number;
  voice_receiving: boolean;
  is_moderator: boolean;
  unread_chat_count: number;
  student_name?: string;
  work_submitted_count?: number;
  screen_blanked?: boolean;
  mac_addr: string;
  agent_version: string;
  stream_mode: StreamMode;
  last_seen_ms: number;
  desk_slot: DeskSlot | null;
}

export interface ModeratorStationSummary {
  id: string;
  name: string;
  os_user: string;
  online: boolean;
  helper_connected: boolean;
  hand_raised: boolean;
  hand_note: string;
  hand_queue_pos: number | null;
  hand_raised_at_ms: number;
  active_window: string;
  is_moderator: boolean;
  unread_chat_count: number;
  student_name?: string;
}

export interface MacroPreset {
  id: string;
  name: string;
  icon: string;
  category: string;
  description: string;
  context: ExecContext;
  shell: ShellKind;
  script: string;
  builtin: boolean;
}

export interface QuickApp {
  id: string;
  label: string;
  icon: string;
  kind: string;
  command_or_url: string;
}

export interface CollectedFileInfo {
  file_name: string;
  size_bytes: number;
  modified_ms: number;
  download_url: string;
}

export interface CollectedBatch {
  batch: string;
  file_count: number;
  files: CollectedFileInfo[];
}

export interface LastFrame {
  width: number;
  height: number;
  format: ImageFormat;
  is_keyframe: boolean;
  data_base64: string;
  timestamp_ms: number;
}

/* ============================================================================
 * 3. Komunikaty WebSocket (/ws/teacher, /ws/moderator)
 * ============================================================================ */

export type TeacherWsCommand =
  | { type: 'watch_station'; station_id: string | null }
  | { type: 'set_visible_stations'; station_ids: string[] }
  | { type: 'inject_input'; station_id: string; event: InputEvent };

export type TeacherWsEvent =
  | {
      type: 'snapshot';
      stations: StationSummary[];
      layout: ClassroomLayout;
      macros: MacroPreset[];
      quick_apps: QuickApp[];
      collected_batches: CollectedBatch[];
      watched_station_id: string | null;
      lesson_steps: LessonStepsConfig;
      voice_active: boolean;
      classroom_mode: ClassroomMode;
      first_aid_program?: FirstAidProgram;
      lesson_timer?: LessonTimerState;
      active_poll?: ClassroomPoll | null;
      lesson_templates?: LessonTemplate[];
      frames: Record<string, LastFrame>;
    }
  | { type: 'station_upsert'; station: StationSummary }
  | { type: 'station_offline'; station_id: string }
  | {
      type: 'screen_frame';
      station_id: string;
      width: number;
      height: number;
      format: ImageFormat;
      is_keyframe: boolean;
      data_base64: string;
      timestamp_ms: number;
    }
  | {
      type: 'shell_output';
      station_id: string;
      request_id: string;
      stream: OutputStream;
      chunk: string;
      finished: boolean;
      exit_code: number | null;
    }
  | {
      type: 'file_transfer_status';
      station_id: string;
      request_id: string;
      ok: boolean;
      saved_path: string;
      error: string | null;
    }
  | {
      type: 'collected_files';
      station_id: string;
      request_id: string;
      batch_folder: string;
      saved_files: string[];
      error: string | null;
    }
  | {
      type: 'update_status';
      station_id: string;
      version: string;
      stage: UpdateStage;
      message: string;
    }
  | { type: 'layout_updated'; layout: ClassroomLayout }
  | { type: 'macros_updated'; macros: MacroPreset[] }
  | { type: 'lesson_steps_updated'; lesson_steps: LessonStepsConfig }
  | { type: 'classroom_mode_updated'; mode: ClassroomMode }
  | { type: 'chat_message'; message: ChatMessage }
  | { type: 'chat_history'; station_id: string; messages: ChatMessage[] }
  | { type: 'moderator_status_changed'; station_id: string; is_moderator: boolean }
  | { type: 'first_aid_state_updated'; active_program: FirstAidProgram }
  | { type: 'lesson_timer_updated'; timer: LessonTimerState }
  | { type: 'poll_updated'; poll: ClassroomPoll | null }
  | { type: 'lesson_templates_updated'; templates: LessonTemplate[] };

export type ModeratorWsCommand = {
  type: 'watch_station';
  station_id: string | null;
};

export type ModeratorWsEvent =
  | {
      type: 'snapshot';
      moderator_station_id: string;
      moderator_name: string;
      stations: ModeratorStationSummary[];
      chat_threads: Record<string, ChatMessage[]>;
    }
  | { type: 'station_upsert'; station: ModeratorStationSummary }
  | { type: 'station_offline'; station_id: string }
  | { type: 'chat_message'; message: ChatMessage }
  | { type: 'moderator_revoked' };

/* ============================================================================
 * 4. REST API Request / Response DTO (/api/*)
 * ============================================================================ */

export interface ApiErrorResponse {
  ok: false;
  error: string;
}

export interface OkResponse {
  ok: boolean;
}

export interface DispatchedTarget {
  station_id: string;
  request_id: string;
}

/* --- Auth --- */
export interface AuthMeResponse {
  authenticated: boolean;
  user?: string;
}

export interface AuthLoginRequest {
  password: string;
}

export interface AuthLoginResponse {
  ok: boolean;
  user: string;
}

/* --- State & Pairing --- */
export interface GetStateResponse {
  stations: StationSummary[];
  layout: ClassroomLayout;
  macros: MacroPreset[];
  quick_apps: QuickApp[];
  collected_batches: CollectedBatch[];
  watched_station_id: string | null;
  lesson_steps: LessonStepsConfig;
  lesson_timer?: LessonTimerState;
  active_poll?: ClassroomPoll | null;
  lesson_templates?: LessonTemplate[];
  voice_active: boolean;
  classroom_mode: ClassroomMode;
  first_aid_program?: FirstAidProgram;
  active_teachers: number;
  server_version: string;
  frames: Record<string, LastFrame>;
}

export interface PairingResponse {
  psk: string;
  cert_sha256: string;
  tls_port: number;
  local_ui_port: number;
  udp_port: number;
  teacher_host: string;
  lan_ips: string[];
  tailscale_ips: string[];
  install_command_lan: string;
  install_command_tailscale: string;
  agent_download_available: boolean;
  download_agent_url: string;
}

export type PairingDownloadMode = 'both' | 'lan' | 'tailscale';

/* --- Layout & Macros --- */
export type PostLayoutRequest = ClassroomLayout;
export type PostLayoutResponse = ClassroomLayout;

export type GetMacrosResponse = MacroPreset[];

export interface UpsertMacroRequest {
  id?: string;
  name: string;
  icon?: string;
  category?: string;
  description?: string;
  context: ExecContext;
  shell: ShellKind;
  script: string;
}

export interface UpsertMacroResponse {
  ok: boolean;
  macro: MacroPreset;
  macros: MacroPreset[];
}

export interface DeleteMacroResponse {
  ok: boolean;
  macros: MacroPreset[];
}

/* --- Shell, Hand, Message, Launch, WoL, Power --- */
export interface RunShellRequest {
  station_ids?: string[];
  all?: boolean;
  context: ExecContext;
  shell: ShellKind;
  script: string;
  timeout_secs?: number;
}

export interface RunShellResponse {
  ok: boolean;
  count: number;
  sent_count: number;
  dispatched: DispatchedTarget[];
}

export interface LockRequest {
  station_ids?: string[];
  all?: boolean;
  active: boolean;
  message?: string;
  soft_pause?: boolean;
  grace_secs?: number;
}

export interface DispatchCountResponse {
  ok: boolean;
  count: number;
  sent_count: number;
}

export interface ContentBlockRequest {
  station_ids?: string[];
  all?: boolean;
  active: boolean;
}

export interface ContentBlockResponse {
  ok: boolean;
  active: boolean;
  count: number;
  sent_count: number;
  outdated_stations: string[];
}

export type ExamModeRequest = ContentBlockRequest;

export interface ExamModeResponse {
  ok: boolean;
  active: boolean;
  count: number;
  sent_count: number;
}

export interface ClassroomModeRequest {
  mode: ClassroomMode;
  message?: string;
  soft_pause?: boolean;
  grace_secs?: number;
}

export interface ClassroomModeResponse {
  ok: boolean;
  mode: ClassroomMode;
  count: number;
  sent_count: number;
  demo?: DemoResponse;
  outdated_stations: string[];
}

export interface AudioMuteRequest {
  station_ids?: string[];
  all?: boolean;
  muted: boolean;
}

export interface AudioMuteResponse {
  ok: boolean;
  muted: boolean;
  count: number;
  sent_count: number;
  outdated_stations: string[];
}

export interface ResetRoomRequest {
  close_browsers?: boolean;
}

export interface ResetRoomResponse {
  ok: boolean;
  mode: ClassroomMode;
  lesson_steps: LessonStepsConfig;
  count: number;
  sent_count: number;
}

export interface PersonalizationPolicyRequest {
  station_ids?: string[];
  all?: boolean;
  locked: boolean;
}

export interface PersonalizationPolicyResponse {
  ok: boolean;
  locked: boolean;
  count: number;
  sent_count: number;
}

export interface FileLockRequest {
  station_ids?: string[];
  all?: boolean;
  active: boolean;
}

export interface FileLockResponse {
  ok: boolean;
  active: boolean;
  count: number;
  sent_count: number;
}

export interface LessonStepsRequest {
  active: boolean;
  title?: string;
  steps?: string[];
  current_step?: number | null;
  station_ids?: string[];
  all?: boolean;
}

export interface LessonStepsResponse {
  ok: boolean;
  lesson_steps: LessonStepsConfig;
  count: number;
  sent_count: number;
  outdated_stations: string[];
}

export interface VoiceRequest {
  station_ids?: string[];
  all?: boolean;
  active: boolean;
}

export interface VoiceResponse {
  ok: boolean;
  active: boolean;
  count: number;
  sent_count: number;
  outdated_stations: string[];
}

export interface HandRequest {
  station_ids?: string[];
  all?: boolean;
  raised?: boolean;
}

export interface HandResponse {
  ok: boolean;
  raised: boolean;
  count: number;
  sent_count: number;
}

export interface MessageRequest {
  station_ids?: string[];
  all?: boolean;
  message: string;
  duration_secs?: number;
  clear_hand?: boolean;
}

export interface MessageResponse {
  ok: boolean;
  count: number;
  sent_count: number;
  duration_secs: number;
}

export interface LaunchRequest {
  station_ids?: string[];
  all?: boolean;
  kind?: 'app' | 'url' | string;
  target: string;
}

export interface LaunchResponse {
  ok: boolean;
  kind: string;
  target: string;
  count: number;
  sent_count: number;
}

export interface WolRequest {
  station_ids?: string[];
  all?: boolean;
}

export interface WolResponse {
  ok: boolean;
  sent_count: number;
  woken_stations: string[];
  missing_mac_stations: string[];
}

export interface DemoRequest {
  station_ids?: string[];
  all?: boolean;
  active: boolean;
}

export interface DemoResponse {
  ok: boolean;
  active: boolean;
  count: number;
  sent_count: number;
  demo_pro_count?: number;
  relay_roots?: number;
  relay_leaves?: number;
  relay_direct?: number;
  outdated_stations?: string[];
}

export interface PowerRequest {
  station_ids?: string[];
  all?: boolean;
  action: PowerKind;
  delay_secs?: number;
}

/* --- Files & OTA --- */
export interface JsonSendFileRequest {
  station_ids?: string[];
  all?: boolean;
  destination?: FileDestination | string | null;
  file_name: string;
  bytes_base64: string;
  open_after?: boolean;
}

export interface SendFileResponse {
  ok: boolean;
  file_name: string;
  count: number;
  sent_count: number;
  dispatched: DispatchedTarget[];
}

export interface CollectFilesRequest {
  station_ids?: string[];
  all?: boolean;
  batch_folder?: string;
  source_subpath?: string;
}

export interface CollectFilesResponse {
  ok: boolean;
  batch_folder: string;
  count: number;
  sent_count: number;
  dispatched: DispatchedTarget[];
}

export interface OtaTriggerRequest {
  station_ids?: string[];
  version?: string;
  base_url?: string;
}

export interface OtaTriggerResponse {
  ok: boolean;
  mode: 'single' | 'split';
  version: string;
  service_sha256: string;
  helper_sha256: string;
  count: number;
  sent_count: number;
  stations: string[];
}

/* --- Moderator, Chat & Screen Pointer --- */
export interface SetModeratorRequest {
  station_id: string;
  active: boolean;
  open_now?: boolean;
}

export interface SetModeratorResponse {
  ok: boolean;
  station_id: string;
  active: boolean;
  panel_url: string | null;
}

export interface ChatHistoryResponse {
  ok: boolean;
  station_id: string;
  messages: ChatMessage[];
}

export interface ChatSendRequest {
  station_ids?: string[];
  all?: boolean;
  text: string;
  show_toast?: boolean;
}

export interface ChatSendResponse {
  ok: boolean;
  count: number;
  messages: ChatMessage[];
}

export interface ChatReadRequest {
  station_id: string;
}

export interface ChatReadResponse {
  ok: boolean;
  station_id: string;
}

export interface ArrowRequest {
  station_id: string;
  from_x: number;
  from_y: number;
  to_x: number;
  to_y: number;
  label?: string;
  color?: string;
  duration_secs?: number;
}

export interface ArrowResponse {
  ok: boolean;
  arrow: ScreenArrow;
}

export interface ClearArrowsRequest {
  station_id: string;
}

export interface ClearArrowsResponse {
  ok: boolean;
  station_id: string;
}

export interface ModeratorAuthRequest {
  token: string;
}

export interface ModeratorAuthResponse {
  ok: boolean;
  station_id: string;
  name: string;
}

export interface ModeratorMeResponse {
  authenticated: boolean;
  station_id: string;
  name: string;
}

export interface ModeratorSnapshotResponse {
  type: 'snapshot';
  moderator_station_id: string;
  moderator_name: string;
  stations: ModeratorStationSummary[];
  chat_threads: Record<string, ChatMessage[]>;
}

export interface ModeratorLowerHandRequest {
  station_id: string;
}

export interface ModeratorLowerHandResponse {
  ok: boolean;
  station_id: string;
  raised: boolean;
}

/* --- Wizualne Pogotowie --- */
export interface FirstAidStateResponse {
  ok: boolean;
  active_program: FirstAidProgram;
  assistant_available: boolean;
}

export interface SetFirstAidProgramRequest {
  active_program: FirstAidProgram;
}

export interface SetFirstAidProgramResponse {
  ok: boolean;
  active_program: FirstAidProgram;
}

export interface FirstAidHelpRequest {
  station_name?: string;
  symptom_id: string;
  symptom_label: string;
  program?: FirstAidProgram;
}

export interface FirstAidHelpResponse {
  ok: boolean;
  station_id: string;
  station_name: string;
  symptom_id: string;
  note: string;
  queue_pos: number | null;
}

/* --- Minutnik, Ankieta, Szablony i Meldunek (v4.1.0) --- */
export type TimerActionKind = 'start' | 'pause' | 'resume' | 'add_seconds' | 'stop';

export interface TimerActionRequest {
  action: TimerActionKind;
  duration_secs?: number;
  delta_secs?: number;
  label?: string;
  on_finish?: TimerFinishAction;
  collect_subpath?: string;
}

export interface TimerResponse {
  ok: boolean;
  timer: LessonTimerState;
  sent_count: number;
  outdated_stations?: string[];
}

export type PollPresetKind = 'thermometer' | 'yes_no' | 'abcd' | 'custom';

export interface PollStartRequest {
  preset?: PollPresetKind;
  question: string;
  options?: PollOption[];
}

export interface PollStopRequest {
  clear?: boolean;
}

export interface PollResponse {
  ok: boolean;
  poll: ClassroomPoll | null;
  sent_count: number;
  outdated_stations?: string[];
}

export interface LessonTemplatesResponse {
  ok: boolean;
  template?: LessonTemplate;
  templates: LessonTemplate[];
}

export interface CheckinRequest {
  station_ids?: string[];
  all?: boolean;
  prompt?: string;
}

export interface CheckinSetRequest {
  station_id: string;
  student_name: string;
}

export interface CheckinResponse {
  ok: boolean;
  sent_count?: number;
  outdated_stations?: string[];
  station?: StationSummary;
}

/* ============================================================================
 * 5. Protokół binarny (video_frame.rs & voice_codec.rs)
 * ============================================================================ */

export const TEACHER_VIDEO_FRAME_MAGIC = 0x01 as const;
export const VOICE_PACKET_MAGIC = 0x03 as const;
export const VOICE_CODEC_ULAW = 0x01 as const;
export const VOICE_MAX_PAYLOAD_BYTES = 4096 as const;

export interface ParsedVideoFrame {
  format: ImageFormat;
  width: number;
  height: number;
  isKeyframe: boolean;
  stationId: string;
  payload: Uint8Array;
}

const textDecoder = new TextDecoder();

/**
 * Dekoduje 8-bajtowy nagłówek binarnej ramki wideo z `/ws/teacher` lub `/ws/teacher/video` (magic `0x01`).
 * Zwraca `null` przy nieprawidłowym nagłówku, nieznanym formacie lub uciętej ramce.
 */
export function parseTeacherBinaryFrame(buffer: ArrayBuffer): ParsedVideoFrame | null {
  const bytes = new Uint8Array(buffer);
  if (bytes.length < 8) {
    return null;
  }
  const magic = bytes[0];
  const fmtByte = bytes[1];
  const wLo = bytes[2];
  const wHi = bytes[3];
  const hLo = bytes[4];
  const hHi = bytes[5];
  const flags = bytes[6];
  const sidLen = bytes[7];
  if (
    magic !== TEACHER_VIDEO_FRAME_MAGIC ||
    fmtByte === undefined ||
    wLo === undefined ||
    wHi === undefined ||
    hLo === undefined ||
    hHi === undefined ||
    flags === undefined ||
    sidLen === undefined
  ) {
    return null;
  }

  let format: ImageFormat;
  if (fmtByte === 0) {
    format = 'jpeg';
  } else if (fmtByte === 1) {
    format = 'web_p';
  } else if (fmtByte === 2) {
    format = 'tile_delta';
  } else {
    return null;
  }

  const payloadOffset = 8 + sidLen;
  if (payloadOffset > bytes.length) {
    return null;
  }

  const width = wLo | (wHi << 8);
  const height = hLo | (hHi << 8);
  const isKeyframe = (flags & 0x01) !== 0;
  const stationId = textDecoder.decode(bytes.subarray(8, payloadOffset));
  const payload = bytes.subarray(payloadOffset);

  return {
    format,
    width,
    height,
    isKeyframe,
    stationId,
    payload,
  };
}

/**
 * Pakuje ramkę audio G.711 μ-law do 8-bajtowego nagłówka WebSocket (`/ws/teacher`)
 * zgodnego z `crates/protocol/src/voice_codec.rs` (`VOICE_PACKET_MAGIC = 0x03`, `VOICE_CODEC_ULAW = 0x01`).
 */
export function packVoicePacket(
  seq: number,
  sampleRate: number,
  ulawBytes: Uint8Array,
): ArrayBuffer {
  const len = Math.min(ulawBytes.length, VOICE_MAX_PAYLOAD_BYTES);
  const out = new Uint8Array(8 + len);
  const seqU16 = seq & 0xffff;
  const rateU16 = sampleRate & 0xffff;

  out[0] = VOICE_PACKET_MAGIC;
  out[1] = VOICE_CODEC_ULAW;
  out[2] = seqU16 & 0xff;
  out[3] = (seqU16 >> 8) & 0xff;
  out[4] = rateU16 & 0xff;
  out[5] = (rateU16 >> 8) & 0xff;
  out[6] = len & 0xff;
  out[7] = (len >> 8) & 0xff;
  out.set(ulawBytes.subarray(0, len), 8);

  return out.buffer;
}
