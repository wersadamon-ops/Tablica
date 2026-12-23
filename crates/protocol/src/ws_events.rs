use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::model::{
    ChatMessage, ClassroomLayout, ClassroomMode, ClassroomPoll, LessonStepsConfig, LessonTemplate,
    LessonTimerState, MacroPreset, QuickApp, StationSummary,
};
use crate::protocol::{ImageFormat, InputEvent, OutputStream, UpdateStage};

/// Trwale zapamiętane stanowisko (do wyświetlania offline i Wake-on-LAN).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KnownStationRecord {
    pub id: String,
    pub name: String,
    pub hostname: String,
    pub ip: String,
    pub mac_addr: String,
}

/// Ostatnia klatka ekranu w formacie JSON/Base64 (wyłącznie dla zgodności schematu `Snapshot`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LastFrame {
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
    pub is_keyframe: bool,
    pub data_base64: String,
    pub timestamp_ms: i64,
}

/// Metadane pojedynczego zebranego pliku uczniowskiego.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CollectedFileInfo {
    pub file_name: String,
    pub size_bytes: u64,
    pub modified_ms: i64,
    pub download_url: String,
}

/// Partia zebranych prac w `data/collected_works/<batch>`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CollectedBatch {
    pub batch: String,
    pub file_count: usize,
    pub files: Vec<CollectedFileInfo>,
}

/// Okrojony podzbiór pól stanowiska widoczny w panelu Moderatora (bez IP, MAC, wersji i metryk systemowych).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModeratorStationSummary {
    pub id: String,
    pub name: String,
    pub os_user: String,
    pub online: bool,
    pub helper_connected: bool,
    pub hand_raised: bool,
    pub hand_note: String,
    pub hand_queue_pos: Option<u32>,
    pub hand_raised_at_ms: i64,
    pub active_window: String,
    pub is_moderator: bool,
    pub unread_chat_count: u16,
    #[serde(default)]
    pub student_name: String,
}

impl From<&StationSummary> for ModeratorStationSummary {
    fn from(summary: &StationSummary) -> Self {
        Self {
            id: summary.id.clone(),
            name: summary.name.clone(),
            os_user: summary.os_user.clone(),
            online: summary.online,
            helper_connected: summary.helper_connected,
            hand_raised: summary.hand_raised,
            hand_note: summary.hand_note.clone(),
            hand_queue_pos: summary.hand_queue_pos,
            hand_raised_at_ms: summary.hand_raised_at_ms,
            active_window: summary.active_window.clone(),
            is_moderator: summary.is_moderator,
            unread_chat_count: summary.unread_chat_count,
            student_name: summary.student_name.clone(),
        }
    }
}

/// Komendy wysyłane z panelu Nauczyciela do serwera przez `/ws/teacher`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TeacherWsCommand {
    WatchStation {
        station_id: Option<String>,
    },
    SetVisibleStations {
        station_ids: Vec<String>,
    },
    InjectInput {
        station_id: String,
        event: InputEvent,
    },
}

/// Aktywny filtr programu w module „Wizualne Pogotowie” (wybierany przez nauczyciela).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FirstAidProgram {
    #[default]
    All,
    Paint,
    Word,
    Browser,
}

/// Zdarzenia wysyłane przez Serwer do otwartych sesji WebSocket Nauczyciela (`/ws/teacher`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TeacherWsEvent {
    Snapshot {
        stations: Vec<StationSummary>,
        layout: ClassroomLayout,
        macros: Vec<MacroPreset>,
        quick_apps: Vec<QuickApp>,
        collected_batches: Vec<CollectedBatch>,
        watched_station_id: Option<String>,
        lesson_steps: LessonStepsConfig,
        voice_active: bool,
        classroom_mode: ClassroomMode,
        #[serde(default)]
        first_aid_program: FirstAidProgram,
        #[serde(default)]
        lesson_timer: LessonTimerState,
        #[serde(default)]
        active_poll: Option<ClassroomPoll>,
        #[serde(default)]
        lesson_templates: Vec<LessonTemplate>,
        frames: BTreeMap<String, LastFrame>,
    },
    StationUpsert {
        station: StationSummary,
    },
    StationOffline {
        station_id: String,
    },
    ScreenFrame {
        station_id: String,
        width: u32,
        height: u32,
        format: ImageFormat,
        is_keyframe: bool,
        data_base64: String,
        timestamp_ms: i64,
    },
    ShellOutput {
        station_id: String,
        request_id: String,
        stream: OutputStream,
        chunk: String,
        finished: bool,
        exit_code: Option<i32>,
    },
    FileTransferStatus {
        station_id: String,
        request_id: String,
        ok: bool,
        saved_path: String,
        error: Option<String>,
    },
    CollectedFiles {
        station_id: String,
        request_id: String,
        batch_folder: String,
        saved_files: Vec<String>,
        error: Option<String>,
    },
    UpdateStatus {
        station_id: String,
        version: String,
        stage: UpdateStage,
        message: String,
    },
    LayoutUpdated {
        layout: ClassroomLayout,
    },
    MacrosUpdated {
        macros: Vec<MacroPreset>,
    },
    LessonStepsUpdated {
        lesson_steps: LessonStepsConfig,
    },
    ClassroomModeUpdated {
        mode: ClassroomMode,
    },
    ChatMessage {
        message: ChatMessage,
    },
    ChatHistory {
        station_id: String,
        messages: Vec<ChatMessage>,
    },
    ModeratorStatusChanged {
        station_id: String,
        is_moderator: bool,
    },
    FirstAidStateUpdated {
        active_program: FirstAidProgram,
    },
    LessonTimerUpdated {
        timer: LessonTimerState,
    },
    PollUpdated {
        poll: Option<ClassroomPoll>,
    },
    LessonTemplatesUpdated {
        templates: Vec<LessonTemplate>,
    },
}

/// Komendy wysyłane z panelu Moderatora do serwera przez `/ws/moderator`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModeratorWsCommand {
    WatchStation { station_id: Option<String> },
}

/// Zdarzenia wysyłane przez Serwer do panelu Moderatora (`/ws/moderator`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModeratorWsEvent {
    Snapshot {
        moderator_station_id: String,
        moderator_name: String,
        stations: Vec<ModeratorStationSummary>,
        chat_threads: BTreeMap<String, Vec<ChatMessage>>,
    },
    StationUpsert {
        station: ModeratorStationSummary,
    },
    StationOffline {
        station_id: String,
    },
    ChatMessage {
        message: ChatMessage,
    },
    ModeratorRevoked,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teacher_and_moderator_ws_commands_roundtrip() {
        let cmd = TeacherWsCommand::InjectInput {
            station_id: "pc_01".to_string(),
            event: InputEvent::KeyEvent { vk: 27, down: true },
        };
        let json = serde_json::to_string(&cmd).expect("serialize");
        assert!(json.contains(r#""type":"inject_input""#));
        let dec: TeacherWsCommand = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(dec, cmd);

        let mod_cmd = ModeratorWsCommand::WatchStation {
            station_id: Some("pc_02".to_string()),
        };
        let mod_json = serde_json::to_string(&mod_cmd).expect("mod serialize");
        assert!(mod_json.contains(r#""type":"watch_station""#));
        let mod_dec: ModeratorWsCommand = serde_json::from_str(&mod_json).expect("mod dec");
        assert_eq!(mod_dec, mod_cmd);

        let revoked_json = serde_json::to_string(&ModeratorWsEvent::ModeratorRevoked).expect("rev");
        assert_eq!(revoked_json, r#"{"type":"moderator_revoked"}"#);
    }
}
