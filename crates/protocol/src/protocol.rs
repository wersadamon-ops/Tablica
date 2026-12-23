use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::model::{ChatMessage, LessonStepsConfig, PollPrompt, ScreenArrow};
use crate::{SharedError, MAX_PIPE_FRAME_BYTES, MAX_WS_FRAME_BYTES};

fn default_true() -> bool {
    true
}

/// Kontekst wykonania powłoki na komputerze ucznia.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecContext {
    /// Konto systemowe usługi (`NT AUTHORITY\SYSTEM`).
    System,
    /// Aktywna sesja pulpitu zalogowanego ucznia (`explorer.exe`).
    User,
}

/// Rodzaj powłoki do wykonania polecenia.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShellKind {
    PowerShell,
    Cmd,
}

/// Tryb strumieniowania ekranu stanowiska.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum StreamMode {
    /// Brak aktywnych widzów w panelu — agent nie obciąża GPU/CPU.
    #[default]
    Off,
    /// Podgląd całej siatki klasy (lekkie miniatury co 1.2–1.5 s).
    Grid,
    /// Otwarta karta jednego stanowiska + płynny podgląd o niskim opóźnieniu.
    Focus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    WebP,
    Jpeg,
    TileDelta,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileDestination {
    Desktop,
    Custom(String),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PowerKind {
    Shutdown,
    Restart,
    Logoff,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStage {
    Downloading,
    Verifying,
    Applying,
    Restarting,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MouseBtn {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputEvent {
    MouseMove {
        x_norm: f32,
        y_norm: f32,
    },
    MouseButton {
        button: MouseBtn,
        down: bool,
        x_norm: f32,
        y_norm: f32,
    },
    MouseWheel {
        delta_y: i32,
    },
    KeyEvent {
        vk: u16,
        down: bool,
    },
    TextInput {
        ch: char,
    },
}

/// Rola stanowiska w dystrybucji LAN Relay Tree dla Pokazu ekranu nauczyciela.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DemoRelayRole {
    #[default]
    Off,
    Direct,
    Root,
    Leaf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectedFileEntry {
    pub relative_path: String,
    pub bytes: Vec<u8>,
}

/// Komunikaty wysyłane przez Agenta (`agent-service`) do Serwera Nauczyciela (`server`) przez WSS/MessagePack.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMessage {
    Auth {
        station_id: String,
        station_name: String,
        hostname: String,
        os_user: String,
        agent_version: String,
        nonce: String,
        timestamp_ms: i64,
        hmac_hex: String,
        #[serde(default)]
        mac_addr: String,
    },
    VideoAuth {
        station_id: String,
        video_token: String,
    },
    Telemetry {
        session_id: u32,
        os_user: String,
        helper_connected: bool,
        locked: bool,
        active_window: String,
        cpu_percent: f32,
        ram_percent: f32,
        ram_used_mb: u64,
        ram_total_mb: u64,
        #[serde(default)]
        content_blocked: bool,
        #[serde(default)]
        hand_raised: bool,
        #[serde(default)]
        hand_note: String,
        #[serde(default = "default_true")]
        personalization_locked: bool,
        #[serde(default = "default_true")]
        file_lock_active: bool,
        #[serde(default)]
        steps_done: u16,
        #[serde(default)]
        steps_total: u16,
        #[serde(default)]
        steps_mask: u32,
        #[serde(default)]
        exam_mode: bool,
        #[serde(default)]
        screen_blanked: bool,
    },
    ScreenFrame {
        width: u32,
        height: u32,
        format: ImageFormat,
        is_keyframe: bool,
        bytes: Vec<u8>,
    },
    ShellOutput {
        request_id: String,
        stream: OutputStream,
        chunk: String,
        finished: bool,
        exit_code: Option<i32>,
    },
    FileTransferStatus {
        request_id: String,
        ok: bool,
        saved_path: String,
        error: Option<String>,
    },
    CollectedFiles {
        request_id: String,
        batch_folder: String,
        files: Vec<CollectedFileEntry>,
        error: Option<String>,
    },
    UpdateStatus {
        version: String,
        stage: UpdateStage,
        message: String,
    },
    DemoRelayState {
        via_relay: bool,
        active_peers: u16,
    },
    StudentChatMessage {
        text: String,
    },
    StudentPollVote {
        poll_id: String,
        option_id: String,
    },
    StudentCheckin {
        student_name: String,
    },
    StudentWorkSubmit {
        file_name: String,
        bytes: Vec<u8>,
    },
    Pong {
        seq: u64,
    },
}

/// Komendy wysyłane przez Serwer Nauczyciela (`server`) do Agenta (`agent-service`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerCommand {
    AuthResult {
        accepted: bool,
        reason: String,
        assigned_id: String,
        #[serde(default)]
        video_token: Option<String>,
    },
    RunShell {
        request_id: String,
        context: ExecContext,
        shell: ShellKind,
        script: String,
        timeout_secs: u64,
    },
    SetScreenStream {
        mode: StreamMode,
        target_width: u32,
        quality: u8,
        interval_ms: u64,
    },
    InjectInput {
        event: InputEvent,
    },
    SendFile {
        request_id: String,
        destination: FileDestination,
        file_name: String,
        bytes: Vec<u8>,
        open_after: bool,
    },
    CollectFiles {
        request_id: String,
        batch_folder: String,
        source_subpath: String,
    },
    SetLockScreen {
        active: bool,
        message: String,
        #[serde(default)]
        soft_pause: bool,
        #[serde(default)]
        grace_secs: u8,
    },
    SetContentBlock {
        active: bool,
    },
    SetExamMode {
        active: bool,
    },
    SetAudioMute {
        muted: bool,
    },
    SetHandRaised {
        raised: bool,
    },
    SetHandQueueStatus {
        position: Option<u32>,
        total: u32,
    },
    ShowMessage {
        message: String,
        duration_secs: u32,
    },
    LaunchTarget {
        kind: String,
        target: String,
    },
    SetDemoMode {
        active: bool,
    },
    DemoFrame {
        width: u32,
        height: u32,
        jpeg_bytes: Vec<u8>,
    },
    DemoTiles {
        payload: Vec<u8>,
    },
    DemoCursor {
        x: u16,
        y: u16,
        canvas_w: u16,
        canvas_h: u16,
        visible: bool,
    },
    ConfigureDemoRelay {
        role: DemoRelayRole,
        session_token: String,
        parent_addr: String,
        listen_port: u16,
    },
    TriggerUpdate {
        version: String,
        service_url: String,
        service_sha256: String,
        helper_url: String,
        helper_sha256: String,
    },
    PowerAction {
        action: PowerKind,
        delay_secs: u32,
    },
    SetPersonalizationPolicy {
        locked: bool,
    },
    SetFileLock {
        active: bool,
    },
    SetLessonSteps {
        config: LessonStepsConfig,
    },
    SetVoiceActive {
        active: bool,
    },
    VoiceAudio {
        seq: u16,
        sample_rate: u16,
        ulaw_bytes: Vec<u8>,
    },
    SetModeratorStatus {
        active: bool,
        panel_url: Option<String>,
        open_now: bool,
    },
    DeliverChatMessage {
        message: ChatMessage,
    },
    ShowScreenArrow {
        arrow: ScreenArrow,
    },
    ClearScreenArrows,
    SetLessonTimer {
        active: bool,
        label: String,
        remaining_secs: u32,
        paused: bool,
        #[serde(default)]
        duration_secs: u32,
    },
    SetPoll {
        poll: PollPrompt,
    },
    RequestStudentCheckin {
        prompt: String,
    },
    SetTeacherPresence {
        viewing: bool,
        controlling: bool,
    },
    ClearStudentSession,
    Ping {
        seq: u64,
    },
}

/// Żądania IPC przesyłane pomiędzy `agent-service` (SYSTEM) a `agent-helper` (sesja ucznia) przez Named Pipe.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PipeRequest {
    WelcomeAck {
        accepted: bool,
        reason: String,
    },
    SetScreenStream {
        mode: StreamMode,
        target_width: u32,
        quality: u8,
        interval_ms: u64,
    },
    InjectInput {
        event: InputEvent,
    },
    SetLockScreen {
        active: bool,
        message: String,
        unlock_pin_hash: String,
        #[serde(default)]
        soft_pause: bool,
        #[serde(default)]
        grace_secs: u8,
    },
    SetContentBlock {
        active: bool,
    },
    SetExamMode {
        active: bool,
    },
    SetAudioMute {
        muted: bool,
    },
    SetHandRaised {
        raised: bool,
    },
    SetHandQueueStatus {
        position: Option<u32>,
        total: u32,
    },
    ShowMessage {
        message: String,
        duration_secs: u32,
    },
    LaunchUserTarget {
        kind: String,
        target: String,
    },
    SetDemoMode {
        active: bool,
    },
    DemoFrame {
        width: u32,
        height: u32,
        jpeg_bytes: Vec<u8>,
    },
    DemoTiles {
        payload: Vec<u8>,
    },
    DemoCursor {
        x: u16,
        y: u16,
        canvas_w: u16,
        canvas_h: u16,
        visible: bool,
    },
    RunUserShell {
        request_id: String,
        shell: ShellKind,
        script: String,
        timeout_secs: u64,
    },
    SaveUserFile {
        request_id: String,
        destination: FileDestination,
        file_name: String,
        bytes: Vec<u8>,
        open_after: bool,
    },
    CollectUserFiles {
        request_id: String,
        batch_folder: String,
        source_subpath: String,
    },
    SetPersonalizationPolicy {
        locked: bool,
    },
    SetFileLock {
        active: bool,
    },
    SetLessonSteps {
        config: LessonStepsConfig,
    },
    SetVoiceActive {
        active: bool,
    },
    VoiceAudio {
        seq: u16,
        sample_rate: u16,
        ulaw_bytes: Vec<u8>,
    },
    SetModeratorStatus {
        active: bool,
        panel_url: Option<String>,
        open_now: bool,
    },
    DeliverChatMessage {
        message: ChatMessage,
    },
    ShowScreenArrow {
        arrow: ScreenArrow,
    },
    ClearScreenArrows,
    SetLessonTimer {
        active: bool,
        label: String,
        remaining_secs: u32,
        paused: bool,
        #[serde(default)]
        duration_secs: u32,
    },
    SetPoll {
        poll: PollPrompt,
    },
    RequestStudentCheckin {
        prompt: String,
    },
    SetTeacherPresence {
        viewing: bool,
        controlling: bool,
    },
    ClearStudentSession,
    ShutdownHelper,
}

/// Odpowiedzi i zdarzenia przesyłane przez `agent-helper` do `agent-service` przez Named Pipe.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PipeResponse {
    HelperHello {
        pipe_secret: String,
        session_id: u32,
        os_user: String,
        pid: u32,
    },
    Telemetry {
        os_user: String,
        locked: bool,
        active_window: String,
        cpu_percent: f32,
        ram_percent: f32,
        ram_used_mb: u64,
        ram_total_mb: u64,
        #[serde(default)]
        hand_raised: bool,
        #[serde(default)]
        hand_note: String,
        #[serde(default = "default_true")]
        personalization_locked: bool,
        #[serde(default = "default_true")]
        file_lock_active: bool,
        #[serde(default)]
        steps_done: u16,
        #[serde(default)]
        steps_total: u16,
        #[serde(default)]
        steps_mask: u32,
        #[serde(default)]
        screen_blanked: bool,
    },
    ScreenFrame {
        width: u32,
        height: u32,
        format: ImageFormat,
        is_keyframe: bool,
        bytes: Vec<u8>,
    },
    ShellOutput {
        request_id: String,
        stream: OutputStream,
        chunk: String,
        finished: bool,
        exit_code: Option<i32>,
    },
    FileTransferStatus {
        request_id: String,
        ok: bool,
        saved_path: String,
        error: Option<String>,
    },
    CollectedFiles {
        request_id: String,
        batch_folder: String,
        files: Vec<CollectedFileEntry>,
        error: Option<String>,
    },
    StudentChatMessage {
        text: String,
    },
    StudentPollVote {
        poll_id: String,
        option_id: String,
    },
    StudentCheckin {
        student_name: String,
    },
    StudentWorkSubmit {
        file_name: String,
        bytes: Vec<u8>,
    },
}

/// Serializuje komunikat do formatu MessagePack z kontrolą limitu rozmiaru WebSocket.
pub fn encode_msgpack<T: Serialize>(value: &T) -> Result<Vec<u8>, SharedError> {
    let bytes =
        rmp_serde::to_vec_named(value).map_err(|e| SharedError::Serialization(e.to_string()))?;
    if bytes.len() > MAX_WS_FRAME_BYTES {
        return Err(SharedError::FrameTooLarge(bytes.len()));
    }
    Ok(bytes)
}

/// Deserializuje ramkę MessagePack z kontrolą limitu rozmiaru.
pub fn decode_msgpack<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, SharedError> {
    if bytes.len() > MAX_WS_FRAME_BYTES {
        return Err(SharedError::FrameTooLarge(bytes.len()));
    }
    rmp_serde::from_slice(bytes).map_err(|e| SharedError::Serialization(e.to_string()))
}

/// Koduje ramkę Named Pipe z 4-bajtowym nagłówkiem długości Little-Endian.
pub fn encode_pipe_frame<T: Serialize>(value: &T) -> Result<Vec<u8>, SharedError> {
    let payload =
        rmp_serde::to_vec_named(value).map_err(|e| SharedError::Serialization(e.to_string()))?;
    if payload.len() > MAX_PIPE_FRAME_BYTES {
        return Err(SharedError::FrameTooLarge(payload.len()));
    }
    let len = payload.len() as u32;
    let mut framed = Vec::with_capacity(4 + payload.len());
    framed.extend_from_slice(&len.to_le_bytes());
    framed.extend_from_slice(&payload);
    Ok(framed)
}

/// Waliduje 4-bajtowy nagłówek długości ramki Named Pipe.
pub fn decode_pipe_header(header: [u8; 4]) -> Result<usize, SharedError> {
    let len = u32::from_le_bytes(header) as usize;
    if len == 0 || len > MAX_PIPE_FRAME_BYTES {
        return Err(SharedError::FrameTooLarge(len));
    }
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msgpack_and_pipe_framing_roundtrip() {
        let cmd = ServerCommand::RunShell {
            request_id: "req-1".to_string(),
            context: ExecContext::User,
            shell: ShellKind::PowerShell,
            script: "Get-Process".to_string(),
            timeout_secs: 30,
        };
        let encoded = encode_msgpack(&cmd).expect("encode");
        let decoded: ServerCommand = decode_msgpack(&encoded).expect("decode");
        match decoded {
            ServerCommand::RunShell {
                request_id,
                context,
                shell,
                script,
                timeout_secs,
            } => {
                assert_eq!(request_id, "req-1");
                assert_eq!(context, ExecContext::User);
                assert_eq!(shell, ShellKind::PowerShell);
                assert_eq!(script, "Get-Process");
                assert_eq!(timeout_secs, 30);
            }
            _ => panic!("Nieoczekiwany wariant"),
        }

        let pipe_req = PipeRequest::SetLockScreen {
            active: true,
            message: "Oczy na tablice".to_string(),
            unlock_pin_hash: "hash".to_string(),
            soft_pause: true,
            grace_secs: 5,
        };
        let framed = encode_pipe_frame(&pipe_req).expect("pipe frame");
        let len = decode_pipe_header([framed[0], framed[1], framed[2], framed[3]]).expect("hdr");
        assert_eq!(len, framed.len() - 4);
        let pipe_dec: PipeRequest = decode_msgpack(&framed[4..]).expect("pipe dec");
        assert!(matches!(
            pipe_dec,
            PipeRequest::SetLockScreen { active: true, .. }
        ));
    }

    #[test]
    fn telemetry_defaults_content_blocked_when_missing_from_legacy_agent() {
        #[derive(Serialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum LegacyAgentMsg {
            Telemetry {
                session_id: u32,
                os_user: String,
                helper_connected: bool,
                locked: bool,
                active_window: String,
                cpu_percent: f32,
                ram_percent: f32,
                ram_used_mb: u64,
                ram_total_mb: u64,
            },
        }

        let legacy = LegacyAgentMsg::Telemetry {
            session_id: 1,
            os_user: "uczen".to_string(),
            helper_connected: true,
            locked: false,
            active_window: "Chrome".to_string(),
            cpu_percent: 12.5,
            ram_percent: 45.0,
            ram_used_mb: 2048,
            ram_total_mb: 8192,
        };
        let encoded = encode_msgpack(&legacy).expect("encode legacy");
        let decoded: AgentMessage = decode_msgpack(&encoded).expect("decode new");
        match decoded {
            AgentMessage::Telemetry {
                session_id,
                os_user,
                content_blocked,
                hand_raised,
                ..
            } => {
                assert_eq!(session_id, 1);
                assert_eq!(os_user, "uczen");
                assert!(!content_blocked);
                assert!(!hand_raised);
            }
            _ => panic!("Nieoczekiwany wariant"),
        }

        let cmd_enc =
            encode_msgpack(&ServerCommand::SetContentBlock { active: true }).expect("cmd enc");
        let cmd_dec: ServerCommand = decode_msgpack(&cmd_enc).expect("cmd dec");
        assert!(matches!(
            cmd_dec,
            ServerCommand::SetContentBlock { active: true }
        ));

        let msg_cmd = ServerCommand::ShowMessage {
            message: "Zaraz podejdę".to_string(),
            duration_secs: 10,
        };
        let msg_enc = encode_msgpack(&msg_cmd).expect("msg enc");
        let msg_dec: ServerCommand = decode_msgpack(&msg_enc).expect("msg dec");
        assert!(matches!(
            msg_dec,
            ServerCommand::ShowMessage {
                duration_secs: 10,
                ..
            }
        ));

        let pipe_enc =
            encode_pipe_frame(&PipeRequest::SetContentBlock { active: false }).expect("pipe enc");
        let pipe_dec: PipeRequest = decode_msgpack(&pipe_enc[4..]).expect("pipe dec");
        assert!(matches!(
            pipe_dec,
            PipeRequest::SetContentBlock { active: false }
        ));

        let launch_enc = encode_pipe_frame(&PipeRequest::LaunchUserTarget {
            kind: "url".to_string(),
            target: "https://scratch.mit.edu".to_string(),
        })
        .expect("launch enc");
        let launch_dec: PipeRequest = decode_msgpack(&launch_enc[4..]).expect("launch dec");
        assert!(matches!(launch_dec, PipeRequest::LaunchUserTarget { .. }));

        let demo_cmd = ServerCommand::DemoFrame {
            width: 1280,
            height: 720,
            jpeg_bytes: vec![0xFF, 0xD8, 0xFF],
        };
        let demo_enc = encode_msgpack(&demo_cmd).expect("demo enc");
        let demo_dec: ServerCommand = decode_msgpack(&demo_enc).expect("demo dec");
        assert!(matches!(
            demo_dec,
            ServerCommand::DemoFrame {
                width: 1280,
                height: 720,
                ..
            }
        ));

        let demo_pipe = encode_pipe_frame(&PipeRequest::SetDemoMode { active: true }).expect("dp");
        let demo_pipe_dec: PipeRequest = decode_msgpack(&demo_pipe[4..]).expect("dp dec");
        assert!(matches!(
            demo_pipe_dec,
            PipeRequest::SetDemoMode { active: true }
        ));

        let tiles_cmd = ServerCommand::DemoTiles {
            payload: vec![b'T', b'D', b'T', b'1', 1, 2, 3],
        };
        let tiles_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&tiles_cmd).expect("enc")).expect("dec");
        assert!(
            matches!(tiles_dec, ServerCommand::DemoTiles { ref payload } if payload == b"TDT1\x01\x02\x03")
        );

        let cur_cmd = ServerCommand::DemoCursor {
            x: 640,
            y: 360,
            canvas_w: 1920,
            canvas_h: 1080,
            visible: true,
        };
        let cur_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&cur_cmd).expect("enc")).expect("dec");
        assert!(matches!(
            cur_dec,
            ServerCommand::DemoCursor {
                x: 640,
                y: 360,
                canvas_w: 1920,
                canvas_h: 1080,
                visible: true
            }
        ));

        let relay_cmd = ServerCommand::ConfigureDemoRelay {
            role: DemoRelayRole::Root,
            session_token: "tok123".to_string(),
            parent_addr: String::new(),
            listen_port: 4502,
        };
        let relay_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&relay_cmd).expect("enc")).expect("dec");
        assert!(matches!(
            relay_dec,
            ServerCommand::ConfigureDemoRelay {
                role: DemoRelayRole::Root,
                listen_port: 4502,
                ..
            }
        ));

        let relay_state = AgentMessage::DemoRelayState {
            via_relay: true,
            active_peers: 12,
        };
        let relay_state_dec: AgentMessage =
            decode_msgpack(&encode_msgpack(&relay_state).expect("enc")).expect("dec");
        assert!(matches!(
            relay_state_dec,
            AgentMessage::DemoRelayState {
                via_relay: true,
                active_peers: 12
            }
        ));

        let ptiles = encode_pipe_frame(&PipeRequest::DemoTiles {
            payload: vec![9, 8, 7],
        })
        .expect("pt");
        let ptiles_dec: PipeRequest = decode_msgpack(&ptiles[4..]).expect("pt dec");
        assert!(
            matches!(ptiles_dec, PipeRequest::DemoTiles { ref payload } if payload == &[9, 8, 7])
        );

        let pcur = encode_pipe_frame(&PipeRequest::DemoCursor {
            x: 10,
            y: 20,
            canvas_w: 1920,
            canvas_h: 1080,
            visible: false,
        })
        .expect("pc");
        let pcur_dec: PipeRequest = decode_msgpack(&pcur[4..]).expect("pc dec");
        assert!(matches!(
            pcur_dec,
            PipeRequest::DemoCursor {
                x: 10,
                y: 20,
                visible: false,
                ..
            }
        ));

        let steps_cmd = ServerCommand::SetLessonSteps {
            config: LessonStepsConfig {
                active: true,
                title: "Zadanie 1".to_string(),
                steps: vec!["Otwórz plik".to_string(), "Zapisz pracę".to_string()],
                current_step: Some(1),
            },
        };
        let steps_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&steps_cmd).expect("steps")).expect("steps dec");
        assert!(matches!(
            steps_dec,
            ServerCommand::SetLessonSteps { ref config } if config.active && config.steps.len() == 2 && config.current_step == Some(1)
        ));

        let voice_cmd = ServerCommand::VoiceAudio {
            seq: 7,
            sample_rate: 16_000,
            ulaw_bytes: vec![0x7F; 320],
        };
        let voice_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&voice_cmd).expect("voice")).expect("voice dec");
        assert!(matches!(
            voice_dec,
            ServerCommand::VoiceAudio {
                seq: 7,
                sample_rate: 16_000,
                ..
            }
        ));

        let file_lock_cmd = ServerCommand::SetFileLock { active: true };
        let file_lock_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&file_lock_cmd).expect("fl")).expect("fl dec");
        assert!(matches!(
            file_lock_dec,
            ServerCommand::SetFileLock { active: true }
        ));

        let pipe_fl =
            encode_pipe_frame(&PipeRequest::SetFileLock { active: false }).expect("pipe fl");
        let pipe_fl_dec: PipeRequest = decode_msgpack(&pipe_fl[4..]).expect("pipe fl dec");
        assert!(matches!(
            pipe_fl_dec,
            PipeRequest::SetFileLock { active: false }
        ));

        let exam_dec: ServerCommand = decode_msgpack(
            &encode_msgpack(&ServerCommand::SetExamMode { active: true }).expect("ex"),
        )
        .expect("ex dec");
        assert!(matches!(
            exam_dec,
            ServerCommand::SetExamMode { active: true }
        ));

        let mute_dec: ServerCommand = decode_msgpack(
            &encode_msgpack(&ServerCommand::SetAudioMute { muted: true }).expect("mu"),
        )
        .expect("mu dec");
        assert!(matches!(
            mute_dec,
            ServerCommand::SetAudioMute { muted: true }
        ));

        let pipe_mute = encode_pipe_frame(&PipeRequest::SetAudioMute { muted: false }).expect("pm");
        let pipe_mute_dec: PipeRequest = decode_msgpack(&pipe_mute[4..]).expect("pm dec");
        assert!(matches!(
            pipe_mute_dec,
            PipeRequest::SetAudioMute { muted: false }
        ));

        use crate::model::{ChatMessage, ChatSenderRole, ScreenArrow};
        let mod_cmd = ServerCommand::SetModeratorStatus {
            active: true,
            panel_url: Some("https://192.168.1.10:4500/moderator?token=abc".to_string()),
            open_now: true,
        };
        let mod_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&mod_cmd).expect("mod")).expect("mod dec");
        assert!(matches!(
            mod_dec,
            ServerCommand::SetModeratorStatus {
                active: true,
                open_now: true,
                ..
            }
        ));

        let chat_msg = ChatMessage {
            id: "msg-1".to_string(),
            station_id: "st_01".to_string(),
            sender_role: ChatSenderRole::Moderator,
            sender_id: "st_03".to_string(),
            sender_name: "Moderator (Stanowisko 03)".to_string(),
            text: "Kliknij Plik -> Zapisz".to_string(),
            timestamp_ms: 1_700_000_000_000,
        };
        let chat_cmd = ServerCommand::DeliverChatMessage {
            message: chat_msg.clone(),
        };
        let chat_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&chat_cmd).expect("chat")).expect("chat dec");
        assert!(matches!(
            chat_dec,
            ServerCommand::DeliverChatMessage { ref message } if message == &chat_msg
        ));

        let arrow = ScreenArrow {
            id: "arr-1".to_string(),
            from_x: 0.2,
            from_y: 0.3,
            to_x: 0.5,
            to_y: 0.6,
            label: "Tutaj".to_string(),
            color: "#2563eb".to_string(),
            sender_name: "Moderator".to_string(),
            duration_secs: 10,
        };
        let arrow_pipe = encode_pipe_frame(&PipeRequest::ShowScreenArrow {
            arrow: arrow.clone(),
        })
        .expect("arrow pipe");
        let arrow_pipe_dec: PipeRequest = decode_msgpack(&arrow_pipe[4..]).expect("arrow dec");
        assert!(matches!(
            arrow_pipe_dec,
            PipeRequest::ShowScreenArrow { arrow: ref a } if a == &arrow
        ));

        let student_chat = encode_pipe_frame(&PipeResponse::StudentChatMessage {
            text: "Nie mogę znaleźć przycisku".to_string(),
        })
        .expect("sc pipe");
        let student_chat_dec: PipeResponse = decode_msgpack(&student_chat[4..]).expect("sc dec");
        assert!(matches!(
            student_chat_dec,
            PipeResponse::StudentChatMessage { ref text } if text == "Nie mogę znaleźć przycisku"
        ));
    }

    #[test]
    fn auth_result_backward_compat_and_video_auth_roundtrip() {
        #[derive(Serialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum LegacyServerCommand {
            AuthResult {
                accepted: bool,
                reason: String,
                assigned_id: String,
            },
        }

        let legacy = LegacyServerCommand::AuthResult {
            accepted: true,
            reason: "OK".to_string(),
            assigned_id: "pc_01".to_string(),
        };
        let bytes = encode_msgpack(&legacy).expect("encode legacy auth result");
        let decoded: ServerCommand = decode_msgpack(&bytes).expect("decode v4 auth result");
        match decoded {
            ServerCommand::AuthResult {
                accepted,
                reason,
                assigned_id,
                video_token,
            } => {
                assert!(accepted);
                assert_eq!(reason, "OK");
                assert_eq!(assigned_id, "pc_01");
                assert_eq!(video_token, None);
            }
            other => panic!("Nieoczekiwany wariant: {other:?}"),
        }

        let v4_auth = ServerCommand::AuthResult {
            accepted: true,
            reason: "OK".to_string(),
            assigned_id: "pc_01".to_string(),
            video_token: Some("vtok-123".to_string()),
        };
        let v4_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&v4_auth).expect("enc v4")).expect("dec v4");
        assert!(matches!(
            v4_dec,
            ServerCommand::AuthResult {
                video_token: Some(ref tok),
                ..
            } if tok == "vtok-123"
        ));

        let video_auth = AgentMessage::VideoAuth {
            station_id: "pc_01".to_string(),
            video_token: "vtok-123".to_string(),
        };
        let va_dec: AgentMessage =
            decode_msgpack(&encode_msgpack(&video_auth).expect("enc va")).expect("dec va");
        assert!(matches!(
            va_dec,
            AgentMessage::VideoAuth {
                ref station_id,
                ref video_token
            } if station_id == "pc_01" && video_token == "vtok-123"
        ));
    }

    #[test]
    fn v41_commands_and_telemetry_backward_compat_roundtrip() {
        use crate::model::PollOption;

        #[derive(Serialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum LegacyAgentMessage {
            Telemetry {
                session_id: u32,
                os_user: String,
                helper_connected: bool,
                locked: bool,
                active_window: String,
                cpu_percent: f32,
                ram_percent: f32,
                ram_used_mb: u64,
                ram_total_mb: u64,
            },
        }

        let legacy_tel = LegacyAgentMessage::Telemetry {
            session_id: 1,
            os_user: "Uczen".to_string(),
            helper_connected: true,
            locked: false,
            active_window: "Paint".to_string(),
            cpu_percent: 5.0,
            ram_percent: 25.0,
            ram_used_mb: 2048,
            ram_total_mb: 8192,
        };
        let tel_dec: AgentMessage =
            decode_msgpack(&encode_msgpack(&legacy_tel).expect("enc legacy tel")).expect("dec tel");
        assert!(matches!(
            tel_dec,
            AgentMessage::Telemetry { steps_mask: 0, .. }
        ));

        let timer_cmd = ServerCommand::SetLessonTimer {
            active: true,
            label: "Ćwiczenie 1".to_string(),
            remaining_secs: 300,
            paused: false,
            duration_secs: 300,
        };
        let timer_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&timer_cmd).expect("enc timer")).expect("dec timer");
        assert!(matches!(
            timer_dec,
            ServerCommand::SetLessonTimer {
                active: true,
                remaining_secs: 300,
                paused: false,
                ..
            }
        ));

        let poll_cmd = ServerCommand::SetPoll {
            poll: PollPrompt {
                id: "poll-1".to_string(),
                active: true,
                question: "Jak idzie?".to_string(),
                options: vec![
                    PollOption {
                        id: "ok".to_string(),
                        label: "Dobrze".to_string(),
                        color: "#16a34a".to_string(),
                    },
                    PollOption {
                        id: "help".to_string(),
                        label: "Pomoc".to_string(),
                        color: "#dc2626".to_string(),
                    },
                ],
            },
        };
        let poll_dec: ServerCommand =
            decode_msgpack(&encode_msgpack(&poll_cmd).expect("enc poll")).expect("dec poll");
        assert!(matches!(poll_dec, ServerCommand::SetPoll { .. }));

        let vote = AgentMessage::StudentPollVote {
            poll_id: "poll-1".to_string(),
            option_id: "ok".to_string(),
        };
        let vote_dec: AgentMessage =
            decode_msgpack(&encode_msgpack(&vote).expect("enc vote")).expect("dec vote");
        assert!(matches!(
            vote_dec,
            AgentMessage::StudentPollVote { ref poll_id, ref option_id }
            if poll_id == "poll-1" && option_id == "ok"
        ));

        let checkin = AgentMessage::StudentCheckin {
            student_name: "Jan Kowalski".to_string(),
        };
        let checkin_dec: AgentMessage =
            decode_msgpack(&encode_msgpack(&checkin).expect("enc checkin")).expect("dec checkin");
        assert!(matches!(
            checkin_dec,
            AgentMessage::StudentCheckin { ref student_name } if student_name == "Jan Kowalski"
        ));

        let submit = AgentMessage::StudentWorkSubmit {
            file_name: "projekt.py".to_string(),
            bytes: b"print('hi')".to_vec(),
        };
        let submit_dec: AgentMessage =
            decode_msgpack(&encode_msgpack(&submit).expect("enc submit")).expect("dec submit");
        assert!(matches!(
            submit_dec,
            AgentMessage::StudentWorkSubmit { ref file_name, ref bytes }
            if file_name == "projekt.py" && bytes == b"print('hi')"
        ));
    }
}
