use anyhow::{Context, Result};
use bytes::Bytes;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tablica_protocol::auth::now_epoch_ms;
use tablica_protocol::model::{
    default_lesson_templates, default_macros, default_quick_apps, sanitize_single_segment,
    sanitize_station_id, ChatMessage, ChatSenderRole, ClassroomLayout, ClassroomMode,
    ClassroomPoll, LessonStepsConfig, LessonTemplate, LessonTimerState, MacroPreset, QuickApp,
    ServerConfig, StationSummary,
};
use tablica_protocol::protocol::{DemoRelayRole, ImageFormat, ServerCommand, StreamMode};
pub use tablica_protocol::video_frame::encode_teacher_binary_frame;
pub use tablica_protocol::ws_events::{
    CollectedBatch, CollectedFileInfo, FirstAidProgram, KnownStationRecord, LastFrame,
    TeacherWsEvent,
};
use tokio::sync::{broadcast, mpsc, watch, RwLock};

use crate::config::ServerPaths;

pub type SharedState = Arc<RwLock<AppState>>;

const FOCUS_STREAM_WIDTH: u32 = 1920;
const FOCUS_STREAM_QUALITY: u8 = 86;
const FOCUS_STREAM_INTERVAL_MS: u64 = 66;

const NONCE_RETENTION_MS: i64 = 300_000;

/// Zbuforowany gotowy pakiet binarny najnowszej klatki stanowiska (zero-copy `Bytes`).
#[derive(Debug, Clone)]
pub struct StoredFrame {
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
    pub is_keyframe: bool,
    pub packet: Bytes,
    pub timestamp_ms: i64,
}

/// Aktywny lub zapamiętany stan połączenia agenta w pamięci serwera.
#[derive(Debug, Clone)]
pub struct AgentConn {
    pub conn_id: u64,
    pub video_token: Option<String>,
    pub conn_shutdown_tx: Option<watch::Sender<bool>>,
    pub summary: StationSummary,
    pub cmd_tx: Option<mpsc::Sender<ServerCommand>>,
    pub input_tx: Option<mpsc::Sender<ServerCommand>>,
    pub demo_raw_tx: Option<mpsc::Sender<Bytes>>,
    pub demo_cursor_tx: Option<watch::Sender<Option<Bytes>>>,
    pub demo_via_relay: bool,
    pub demo_needs_keyframe: bool,
    pub demo_relay_role: DemoRelayRole,
    pub voice_raw_tx: Option<mpsc::Sender<Bytes>>,
    pub peer_ip: String,
}

/// Rodzaj sesji WebSocket nauczyciela (klasyczna połączona lub rozdzielona na sterowanie i wideo w v4.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeacherSessionKind {
    Combined,
    ControlOnly,
    VideoOnly,
}

/// Śledzona w toku aktualizacja OTA dla danego stanowiska.
#[derive(Debug, Clone)]
pub struct PendingOta {
    pub conn_id: u64,
    pub target_version: String,
    pub expected_sha256: String,
    pub is_legacy_v200: bool,
    pub rescue_dispatched: bool,
}

/// Opcjonalne syntetyczne źródło klatki BGRA ekranu nauczyciela (do testów deterministycznych bez GDI).
#[derive(Debug, Clone)]
pub struct SyntheticDemoFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub cursor: Option<(i32, i32)>,
}

/// Główny współdzielony stan aplikacji serwera RMM.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct ReleaseEntry {
    pub tag: String,
    pub title: String,
    pub notes: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SelfUpdateStatus {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub release_notes: String,
    pub has_local_backup: bool,
    pub available_releases: Vec<ReleaseEntry>,
    pub checked: bool,
    pub applying: bool,
    pub error: Option<String>,
}

impl Default for SelfUpdateStatus {
    fn default() -> Self {
        Self {
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            latest_version: None,
            update_available: false,
            release_notes: String::new(),
            has_local_backup: false,
            available_releases: Vec::new(),
            checked: false,
            applying: false,
            error: None,
        }
    }
}

pub struct AppState {
    pub config: ServerConfig,
    pub paths: ServerPaths,
    pub cert_sha256: String,
    pub teacher_host: String,
    pub agents: HashMap<String, AgentConn>,
    pub input_routes: Arc<RwLock<HashMap<String, mpsc::Sender<ServerCommand>>>>,
    pub latest_frames: Arc<RwLock<HashMap<String, StoredFrame>>>,
    pub ota_pending: HashMap<String, PendingOta>,
    pub auto_ota_attempted: std::collections::HashSet<String>,
    pub self_update_status: SelfUpdateStatus,
    pub shutdown_tx: Option<tokio::sync::watch::Sender<bool>>,
    pub used_nonces: HashMap<String, i64>,
    pub macros: Vec<MacroPreset>,
    pub quick_apps: Vec<QuickApp>,
    pub layout: ClassroomLayout,
    pub collected_batches: Vec<CollectedBatch>,
    pub teacher_tx: broadcast::Sender<String>,
    pub moderator_tx: broadcast::Sender<String>,
    pub moderator_revoke_tx: broadcast::Sender<String>,
    pub frame_tx: broadcast::Sender<Bytes>,
    pub accepting_frames: Arc<AtomicBool>,
    pub active_teachers: usize,
    pub active_teacher_video: usize,
    pub active_grid_tier: Option<u8>,
    pub watched_station_id: Option<String>,
    pub visible_station_ids: Option<HashSet<String>>,
    pub moderators: HashSet<String>,
    pub moderator_watches: HashMap<u64, String>,
    pub chat_threads: HashMap<String, Vec<ChatMessage>>,
    pub demo_active: bool,
    pub demo_target_ids: HashSet<String>,
    pub demo_stop_tx: Option<watch::Sender<bool>>,
    pub demo_latest_keyframe_ws: Option<Bytes>,
    pub demo_session_token: String,
    pub demo_synthetic_source: Option<Arc<SyntheticDemoFrame>>,
    pub lesson_steps: LessonStepsConfig,
    pub lesson_timer: LessonTimerState,
    pub timer_cancel_tx: Option<watch::Sender<bool>>,
    pub active_poll: Option<ClassroomPoll>,
    pub lesson_templates: Vec<LessonTemplate>,
    pub voice_active: bool,
    pub voice_target_ids: HashSet<String>,
    pub classroom_mode: ClassroomMode,
    pub classroom_lock_message: String,
    pub first_aid_program: FirstAidProgram,
    next_conn_id: u64,
    next_mod_session_id: u64,
}

impl AppState {
    /// Tworzy nowy `AppState`, ładując z dysku makra, układ ławek, zapamiętane stanowiska oraz zebrane prace.
    pub fn new(
        config: ServerConfig,
        paths: ServerPaths,
        cert_sha256: String,
        teacher_host: String,
    ) -> Result<Self> {
        let macros = load_or_init_macros(&paths.macros_file)?;
        let layout = load_or_init_layout(&paths.layout_file)?;
        let lesson_steps = load_or_init_lesson_steps(&paths.lesson_steps_file);
        let lesson_templates = load_or_init_lesson_templates(&paths.lesson_templates_file);
        let collected_batches = scan_collected_batches(&paths.collected_dir);
        let known_stations = load_known_stations(&paths.known_stations_file);
        let (teacher_tx, _) = broadcast::channel(512);
        let (moderator_tx, _) = broadcast::channel(512);
        let (moderator_revoke_tx, _) = broadcast::channel(32);
        let (frame_tx, _) = broadcast::channel(256);

        let mut agents = HashMap::new();
        let mut next_conn_id = 1u64;
        for ks in known_stations {
            let sid = sanitize_station_id(&ks.id);
            if sid.is_empty() {
                continue;
            }
            let desk_slot = layout.placements.get(&sid).cloned();
            let conn_id = next_conn_id;
            next_conn_id = next_conn_id.wrapping_add(1).max(1);
            agents.insert(
                sid.clone(),
                AgentConn {
                    conn_id,
                    video_token: None,
                    conn_shutdown_tx: None,
                    summary: StationSummary {
                        id: sid,
                        name: if ks.name.trim().is_empty() {
                            ks.hostname.clone()
                        } else {
                            ks.name
                        },
                        hostname: ks.hostname,
                        os_user: String::new(),
                        ip: ks.ip.clone(),
                        online: false,
                        session_id: 0,
                        helper_connected: false,
                        locked: false,
                        lock_message: String::new(),
                        active_window: String::new(),
                        cpu_percent: 0.0,
                        ram_percent: 0.0,
                        ram_used_mb: 0,
                        ram_total_mb: 0,
                        content_blocked: false,
                        exam_mode: false,
                        hand_raised: false,
                        hand_note: String::new(),
                        hand_queue_pos: None,
                        hand_raised_at_ms: 0,
                        demo_mode: false,
                        personalization_locked: true,
                        file_lock_active: true,
                        steps_done: 0,
                        steps_total: 0,
                        steps_mask: 0,
                        voice_receiving: false,
                        is_moderator: false,
                        unread_chat_count: 0,
                        student_name: String::new(),
                        work_submitted_count: 0,
                        screen_blanked: false,
                        mac_addr: ks.mac_addr,
                        agent_version: String::new(),
                        stream_mode: StreamMode::Off,
                        last_seen_ms: 0,
                        desk_slot,
                    },
                    cmd_tx: None,
                    input_tx: None,
                    demo_raw_tx: None,
                    demo_cursor_tx: None,
                    demo_via_relay: false,
                    demo_needs_keyframe: false,
                    demo_relay_role: DemoRelayRole::Off,
                    voice_raw_tx: None,
                    peer_ip: ks.ip,
                },
            );
        }

        Ok(Self {
            config,
            paths,
            cert_sha256,
            teacher_host,
            agents,
            input_routes: Arc::new(RwLock::new(HashMap::new())),
            latest_frames: Arc::new(RwLock::new(HashMap::new())),
            ota_pending: HashMap::new(),
            auto_ota_attempted: std::collections::HashSet::new(),
            self_update_status: SelfUpdateStatus::default(),
            shutdown_tx: None,
            used_nonces: HashMap::new(),
            macros,
            quick_apps: default_quick_apps(),
            layout,
            collected_batches,
            teacher_tx,
            moderator_tx,
            moderator_revoke_tx,
            frame_tx,
            accepting_frames: Arc::new(AtomicBool::new(false)),
            active_teachers: 0,
            active_teacher_video: 0,
            active_grid_tier: None,
            watched_station_id: None,
            visible_station_ids: None,
            moderators: HashSet::new(),
            moderator_watches: HashMap::new(),
            chat_threads: HashMap::new(),
            demo_active: false,
            demo_target_ids: HashSet::new(),
            demo_stop_tx: None,
            demo_latest_keyframe_ws: None,
            demo_session_token: String::new(),
            demo_synthetic_source: None,
            lesson_steps,
            lesson_timer: LessonTimerState::default(),
            timer_cancel_tx: None,
            active_poll: None,
            lesson_templates,
            voice_active: false,
            voice_target_ids: HashSet::new(),
            classroom_mode: ClassroomMode::Work,
            classroom_lock_message: "Pauza na chwilę — spójrz na tablicę".to_string(),
            first_aid_program: FirstAidProgram::All,
            next_conn_id,
            next_mod_session_id: 1,
        })
    }

    /// Zapisuje lub aktualizuje stanowisko (w tym adres MAC dla Wake-on-LAN) w pliku `known_stations.json`.
    pub fn record_known_station(&self) {
        let list: Vec<KnownStationRecord> = self
            .agents
            .values()
            .map(|c| KnownStationRecord {
                id: c.summary.id.clone(),
                name: c.summary.name.clone(),
                hostname: c.summary.hostname.clone(),
                ip: c.summary.ip.clone(),
                mac_addr: c.summary.mac_addr.clone(),
            })
            .collect();
        if let Ok(json) = serde_json::to_string_pretty(&list) {
            let _ = std::fs::write(&self.paths.known_stations_file, json);
        }
    }

    /// Zapisuje aktualną instrukcję krok po kroku (`lesson_steps.json`).
    pub fn save_lesson_steps(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.lesson_steps) {
            let _ = std::fs::write(&self.paths.lesson_steps_file, json);
        }
    }

    /// Zapisuje bibliotekę szablonów lekcji (`lesson_templates.json`).
    pub fn save_lesson_templates(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.lesson_templates) {
            let _ = std::fs::write(&self.paths.lesson_templates_file, json);
        }
    }

    /// Zwraca bieżący stan minutnika lekcyjnego z przeliczonym `remaining_secs`.
    pub fn current_timer_snapshot(&self) -> LessonTimerState {
        let mut t = self.lesson_timer.clone();
        t.remaining_secs = t.remaining_secs_at(now_epoch_ms());
        t
    }

    /// Zwraca liczbę aktualnie podłączonych stanowisk.
    pub fn online_station_count(&self) -> usize {
        self.agents.values().filter(|c| c.summary.online).count()
    }

    /// Zwraca kolejne unikalne ID sesji połączenia WebSocket agenta.
    pub fn allocate_conn_id(&mut self) -> u64 {
        let id = self.next_conn_id;
        self.next_conn_id = self.next_conn_id.wrapping_add(1).max(1);
        id
    }

    /// Sprawdza i rejestruje jednorazowy `nonce` agenta przeciwko replay attack.
    pub fn check_and_record_nonce(
        &mut self,
        station_id: &str,
        nonce: &str,
        timestamp_ms: i64,
    ) -> bool {
        let clean_nonce = nonce.trim();
        if clean_nonce.is_empty() || clean_nonce.len() > 256 {
            return false;
        }
        let now = now_epoch_ms();
        self.used_nonces
            .retain(|_, ts| now.saturating_sub(*ts) <= NONCE_RETENTION_MS);

        let key = format!("{station_id}:{clean_nonce}");
        if self.used_nonces.contains_key(&key) {
            return false;
        }
        self.used_nonces.insert(key, timestamp_ms);
        true
    }

    /// Zwraca posortowaną listę podsumowań wszystkich znanych stanowisk.
    pub fn sorted_stations(&self) -> Vec<StationSummary> {
        let mut stations: Vec<StationSummary> = self
            .agents
            .values()
            .map(|conn| conn.summary.clone())
            .collect();
        stations.sort_by(|a, b| {
            b.online
                .cmp(&a.online)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.id.cmp(&b.id))
        });
        stations
    }

    /// Tworzy zdarzenie `Snapshot` dla nowo połączonego panelu nauczyciela (klatki wideo płyną oddzielnym kanałem binarnym).
    pub fn build_snapshot(&self) -> TeacherWsEvent {
        TeacherWsEvent::Snapshot {
            stations: self.sorted_stations(),
            layout: self.layout.clone(),
            macros: self.macros.clone(),
            quick_apps: self.quick_apps.clone(),
            collected_batches: self.collected_batches.clone(),
            watched_station_id: self.watched_station_id.clone(),
            lesson_steps: self.lesson_steps.clone(),
            voice_active: self.voice_active,
            classroom_mode: self.classroom_mode,
            first_aid_program: self.first_aid_program,
            lesson_timer: self.current_timer_snapshot(),
            active_poll: self.active_poll.clone(),
            lesson_templates: self.lesson_templates.clone(),
            frames: BTreeMap::new(),
        }
    }

    /// Emituje zdarzenie JSON do kanału `broadcast` nauczycieli (pomiń serializację gdy brak podłączonego panelu).
    pub fn emit_teacher_event(&self, event: &TeacherWsEvent) {
        if self.teacher_tx.receiver_count() == 0 {
            return;
        }
        match serde_json::to_string(event) {
            Ok(json) => {
                let _ = self.teacher_tx.send(json);
            }
            Err(err) => {
                tracing::error!(error = %err, "Błąd serializacji TeacherWsEvent");
            }
        }
    }

    /// Tworzy bezpieczny podzbiór pól stanowiska widoczny w panelu Moderatora (bez IP, MAC, wersji i szczegółów systemowych).
    pub fn moderator_station_json(summary: &StationSummary) -> serde_json::Value {
        serde_json::json!({
            "id": summary.id,
            "name": summary.name,
            "os_user": summary.os_user,
            "online": summary.online,
            "helper_connected": summary.helper_connected,
            "hand_raised": summary.hand_raised,
            "hand_note": summary.hand_note,
            "hand_queue_pos": summary.hand_queue_pos,
            "hand_raised_at_ms": summary.hand_raised_at_ms,
            "active_window": summary.active_window,
            "is_moderator": summary.is_moderator,
            "unread_chat_count": summary.unread_chat_count,
            "student_name": summary.student_name,
        })
    }

    /// Emituje bezpieczne zdarzenie JSON do kanału `broadcast` Moderatorów.
    pub fn emit_moderator_event(&self, payload: &serde_json::Value) {
        if self.moderator_tx.receiver_count() == 0 {
            return;
        }
        if let Ok(json) = serde_json::to_string(payload) {
            let _ = self.moderator_tx.send(json);
        }
    }

    /// Emituje aktualizację stanowiska jednocześnie do nauczycieli oraz (w okrojonej formie) do moderatorów.
    pub fn emit_station_upsert(&self, summary: &StationSummary) {
        self.emit_teacher_event(&TeacherWsEvent::StationUpsert {
            station: summary.clone(),
        });
        self.emit_moderator_event(&serde_json::json!({
            "type": "station_upsert",
            "station": Self::moderator_station_json(summary),
        }));
    }

    /// Przelicza pozycje FIFO kolejki podniesionych rąk (`#1`, `#2`, ...) i zwraca aktualizacje do wysłania.
    pub fn recompute_hand_queue(
        &mut self,
    ) -> (
        Vec<(mpsc::Sender<ServerCommand>, ServerCommand)>,
        Vec<StationSummary>,
    ) {
        let mut raised_order: Vec<(i64, String)> = self
            .agents
            .iter()
            .filter(|(_, c)| c.summary.online && c.summary.hand_raised)
            .map(|(id, c)| (c.summary.hand_raised_at_ms, id.clone()))
            .collect();
        raised_order.sort();

        let total = raised_order.len() as u32;
        let mut pos_map: HashMap<String, u32> = HashMap::with_capacity(raised_order.len());
        for (idx, (_, id)) in raised_order.into_iter().enumerate() {
            pos_map.insert(id, (idx + 1) as u32);
        }

        let mut cmds = Vec::new();
        let mut upserts = Vec::new();

        for (id, conn) in self.agents.iter_mut() {
            let new_pos = if conn.summary.online && conn.summary.hand_raised {
                pos_map.get(id).copied()
            } else {
                None
            };
            let prev_pos = conn.summary.hand_queue_pos;

            if new_pos.is_none() {
                conn.summary.hand_raised_at_ms = 0;
                if !conn.summary.hand_raised {
                    conn.summary.hand_note.clear();
                }
            }

            if new_pos != prev_pos {
                conn.summary.hand_queue_pos = new_pos;
                upserts.push(conn.summary.clone());
            }

            if conn.summary.online && (new_pos.is_some() || prev_pos.is_some()) {
                if let Some(ref tx) = conn.cmd_tx {
                    cmds.push((
                        tx.clone(),
                        ServerCommand::SetHandQueueStatus {
                            position: new_pos,
                            total,
                        },
                    ));
                }
            }
        }

        (cmds, upserts)
    }

    /// Przydziela unikalny identyfikator sesji WebSocket moderatora.
    pub fn allocate_mod_session_id(&mut self) -> u64 {
        let id = self.next_mod_session_id;
        self.next_mod_session_id = self.next_mod_session_id.wrapping_add(1).max(1);
        id
    }

    /// Sprawdza, czy dane stanowisko jest obecnie oglądane przez co najmniej jednego moderatora.
    pub fn is_watched_by_moderator(&self, station_id: &str) -> bool {
        self.moderator_watches.values().any(|v| v == station_id)
    }

    /// Buduje bezpieczny snapshot początkowy dla panelu Moderatora.
    pub fn build_moderator_snapshot(&self, moderator_station_id: &str) -> serde_json::Value {
        let mod_name = self
            .agents
            .get(moderator_station_id)
            .map(|c| c.summary.name.clone())
            .unwrap_or_else(|| moderator_station_id.to_string());
        let stations: Vec<serde_json::Value> = self
            .sorted_stations()
            .iter()
            .map(Self::moderator_station_json)
            .collect();
        serde_json::json!({
            "type": "snapshot",
            "moderator_station_id": moderator_station_id,
            "moderator_name": mod_name,
            "stations": stations,
            "chat_threads": self.chat_threads,
        })
    }

    /// Zapisuje nową wiadomość czatu w wątku ucznia, aktualizuje licznik nieprzeczytanych i powiadamia panele.
    pub fn push_chat_message(&mut self, msg: ChatMessage) {
        let thread = self.chat_threads.entry(msg.station_id.clone()).or_default();
        thread.push(msg.clone());
        if thread.len() > 100 {
            let excess = thread.len() - 100;
            thread.drain(0..excess);
        }

        let updated_summary = if msg.sender_role == ChatSenderRole::Student {
            if let Some(conn) = self.agents.get_mut(&msg.station_id) {
                conn.summary.unread_chat_count = conn.summary.unread_chat_count.saturating_add(1);
                Some(conn.summary.clone())
            } else {
                None
            }
        } else {
            None
        };

        if let Some(summary) = updated_summary {
            self.emit_station_upsert(&summary);
        }
        self.emit_teacher_event(&TeacherWsEvent::ChatMessage {
            message: msg.clone(),
        });
        self.emit_moderator_event(&serde_json::json!({
            "type": "chat_message",
            "message": msg,
        }));
    }

    /// Zeruje licznik nieprzeczytanych wiadomości czatu dla wybranego stanowiska.
    pub fn mark_chat_read(&mut self, station_id: &str) {
        let clean = sanitize_station_id(station_id);
        let updated = if let Some(conn) = self.agents.get_mut(&clean) {
            if conn.summary.unread_chat_count > 0 {
                conn.summary.unread_chat_count = 0;
                Some(conn.summary.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(summary) = updated {
            self.emit_station_upsert(&summary);
        }
    }

    /// Ustawia lub zmienia stanowisko oglądane przez sesję moderatora, aktualizując tylko dotknięte stacje.
    pub fn set_moderator_watch(
        &mut self,
        mod_session_id: u64,
        target_station_id: Option<String>,
    ) -> Vec<(mpsc::Sender<ServerCommand>, ServerCommand)> {
        let prev_target = self.moderator_watches.remove(&mod_session_id);
        let next_target = target_station_id
            .map(|s| sanitize_station_id(&s))
            .filter(|s| !s.is_empty())
            .filter(|s| self.agents.get(s).is_some_and(|c| c.summary.online));

        if let Some(ref target) = next_target {
            self.moderator_watches
                .insert(mod_session_id, target.clone());
        }

        let mut affected = HashSet::new();
        if let Some(prev) = prev_target {
            affected.insert(prev);
        }
        if let Some(next) = next_target {
            affected.insert(next);
        }

        let mut outgoing = Vec::new();
        for sid in affected {
            let cmd = self.desired_stream_command(&sid);
            let target_mode = match &cmd {
                ServerCommand::SetScreenStream { mode, .. } => *mode,
                _ => StreamMode::Off,
            };
            if let Some(conn) = self.agents.get_mut(&sid) {
                if conn.summary.online {
                    if let Some(tx) = &conn.cmd_tx {
                        if conn.summary.stream_mode != target_mode
                            || target_mode == StreamMode::Focus
                        {
                            conn.summary.stream_mode = target_mode;
                            outgoing.push((tx.clone(), cmd));
                        }
                    }
                }
            }
        }
        self.sync_accepting_frames();
        outgoing
    }

    /// Usuwa podgląd przypisany do zakończonej sesji moderatora.
    pub fn clear_moderator_watch(
        &mut self,
        mod_session_id: u64,
    ) -> Vec<(mpsc::Sender<ServerCommand>, ServerCommand)> {
        self.set_moderator_watch(mod_session_id, None)
    }

    /// Synchronizuje flagę `accepting_frames`, która pozwala natychmiast odrzucać klatki przy braku obserwatorów lub zapauzowanym podglądzie.
    pub fn sync_accepting_frames(&self) -> bool {
        let paused_grid = self.watched_station_id.is_none()
            && matches!(&self.visible_station_ids, Some(set) if set.is_empty());
        let teacher_accepting = self.active_teacher_video > 0 && !paused_grid;
        let accepting = teacher_accepting || !self.moderator_watches.is_empty();
        self.accepting_frames.store(accepting, Ordering::SeqCst);
        accepting
    }

    fn is_station_visible(&self, station_id: &str) -> bool {
        match &self.visible_station_ids {
            None => true,
            Some(set) => set.contains(station_id),
        }
    }

    /// Zwraca liczbę stanowisk używaną do doboru profilu jakości `Grid` (z uwzględnieniem Viewport Culling).
    pub fn effective_grid_count(&self) -> usize {
        match &self.visible_station_ids {
            None => self.online_station_count(),
            Some(set) => self
                .agents
                .iter()
                .filter(|(id, c)| {
                    c.summary.online && !c.summary.demo_mode && set.contains(id.as_str())
                })
                .count()
                .max(1),
        }
    }

    /// Zwraca docelową komendę `SetScreenStream` dla danego stanowiska zgodnie z aktualnym stanem nauczycieli, moderatorów, Focus, Demo i widoczności kart.
    pub fn desired_stream_command(&self, station_id: &str) -> ServerCommand {
        if self.demo_target_ids.contains(station_id) {
            return stream_off_command();
        }
        if self.is_watched_by_moderator(station_id) {
            return stream_focus_command();
        }
        if self.active_teacher_video == 0 {
            return stream_off_command();
        }
        if let Some(watched) = self.watched_station_id.as_deref() {
            if watched == station_id {
                return stream_focus_command();
            }
            return stream_off_command();
        }
        if !self.is_station_visible(station_id) {
            return stream_off_command();
        }
        grid_stream_command_for_count(self.effective_grid_count())
    }

    /// Rejestruje otwarcie połączenia `/ws/teacher`. Przy `0 -> 1` przygotowuje adaptacyjne komendy `Grid` dla agentów.
    pub fn enter_teacher_session(&mut self) -> Vec<(mpsc::Sender<ServerCommand>, ServerCommand)> {
        self.enter_teacher_session_kind(TeacherSessionKind::Combined, false)
    }

    /// Rejestruje otwarcie połączenia `/ws/teacher` z opcjonalnym startem w trybie wstrzymanego podglądu (`?preview=off`).
    pub fn enter_teacher_session_with_preview(
        &mut self,
        start_paused: bool,
    ) -> Vec<(mpsc::Sender<ServerCommand>, ServerCommand)> {
        self.enter_teacher_session_kind(TeacherSessionKind::Combined, start_paused)
    }

    /// Rejestruje otwarcie sesji WebSocket nauczyciela (`Combined`, `ControlOnly` lub `VideoOnly`).
    pub fn enter_teacher_session_kind(
        &mut self,
        kind: TeacherSessionKind,
        start_paused: bool,
    ) -> Vec<(mpsc::Sender<ServerCommand>, ServerCommand)> {
        let counts_control = matches!(
            kind,
            TeacherSessionKind::Combined | TeacherSessionKind::ControlOnly
        );
        let counts_video = matches!(
            kind,
            TeacherSessionKind::Combined | TeacherSessionKind::VideoOnly
        );

        if counts_control {
            self.active_teachers = self.active_teachers.saturating_add(1);
        }
        if !counts_video {
            if start_paused && self.active_teacher_video == 0 {
                self.visible_station_ids = Some(HashSet::new());
                self.active_grid_tier = None;
            }
            self.sync_accepting_frames();
            return Vec::new();
        }

        let was_video_zero = self.active_teacher_video == 0;
        self.active_teacher_video = self.active_teacher_video.saturating_add(1);
        if !was_video_zero {
            let unpaused_from_empty = if !start_paused {
                if let Some(set) = &self.visible_station_ids {
                    if set.is_empty() {
                        self.visible_station_ids = None;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if !unpaused_from_empty {
                self.sync_accepting_frames();
                return Vec::new();
            }
        }

        if was_video_zero && start_paused {
            self.visible_station_ids = Some(HashSet::new());
            self.active_grid_tier = None;
            self.sync_accepting_frames();
            return Vec::new();
        }

        if !start_paused && matches!(&self.visible_station_ids, Some(set) if set.is_empty()) {
            self.visible_station_ids = None;
        }

        let online_count = self.effective_grid_count();
        self.active_grid_tier = if self.watched_station_id.is_none() {
            Some(grid_tier_for_count(online_count))
        } else {
            None
        };
        let grid_cmd = grid_stream_command_for_count(online_count);
        let focus_cmd = stream_focus_command();
        let visible_snapshot = self.visible_station_ids.clone();
        let watched = self.watched_station_id.clone();
        let mod_watched: HashSet<String> = self.moderator_watches.values().cloned().collect();
        let mut outgoing = Vec::new();
        for (id, conn) in &mut self.agents {
            if !conn.summary.online || conn.summary.demo_mode || mod_watched.contains(id.as_str()) {
                continue;
            }
            let Some(tx) = &conn.cmd_tx else {
                continue;
            };
            if let Some(ref watched_id) = watched {
                if watched_id == id {
                    conn.summary.stream_mode = StreamMode::Focus;
                    outgoing.push((tx.clone(), focus_cmd.clone()));
                }
            } else {
                let is_vis = match &visible_snapshot {
                    None => true,
                    Some(set) => set.contains(id.as_str()),
                };
                if is_vis {
                    conn.summary.stream_mode = StreamMode::Grid;
                    outgoing.push((tx.clone(), grid_cmd.clone()));
                }
            }
        }
        self.sync_accepting_frames();
        outgoing
    }

    /// Rejestruje zamknięcie połączenia `/ws/teacher`. Przy `1 -> 0` przygotowuje komendy `Off` dla agentów (z zachowaniem Focus dla moderatorów).
    pub fn leave_teacher_session(&mut self) -> Vec<(mpsc::Sender<ServerCommand>, ServerCommand)> {
        self.leave_teacher_session_kind(TeacherSessionKind::Combined)
    }

    /// Rejestruje zamknięcie sesji WebSocket nauczyciela niezależnie od kolejności rozłączania `/ws/teacher` i `/ws/teacher/video`.
    pub fn leave_teacher_session_kind(
        &mut self,
        kind: TeacherSessionKind,
    ) -> Vec<(mpsc::Sender<ServerCommand>, ServerCommand)> {
        let counts_control = matches!(
            kind,
            TeacherSessionKind::Combined | TeacherSessionKind::ControlOnly
        );
        let counts_video = matches!(
            kind,
            TeacherSessionKind::Combined | TeacherSessionKind::VideoOnly
        );

        if counts_control {
            self.active_teachers = self.active_teachers.saturating_sub(1);
        }
        if counts_video {
            self.active_teacher_video = self.active_teacher_video.saturating_sub(1);
        }

        let stop_voice = counts_control && self.active_teachers == 0;
        let stop_video = counts_video && self.active_teacher_video == 0;

        if self.active_teachers == 0 && self.active_teacher_video == 0 {
            self.watched_station_id = None;
            self.active_grid_tier = None;
            self.visible_station_ids = None;
        } else if stop_video {
            self.active_grid_tier = None;
            if self.active_teachers == 0 {
                self.watched_station_id = None;
                self.visible_station_ids = None;
            }
        }

        if stop_voice {
            self.voice_active = false;
            self.voice_target_ids.clear();
        }

        self.sync_accepting_frames();
        if !stop_voice && !stop_video {
            return Vec::new();
        }

        let cmd = stream_off_command();
        let focus_cmd = stream_focus_command();
        let mod_watched: HashSet<String> = self.moderator_watches.values().cloned().collect();
        let mut outgoing = Vec::new();
        for (id, conn) in &mut self.agents {
            let was_voice = conn.summary.voice_receiving;
            if stop_voice {
                conn.summary.voice_receiving = false;
            }
            if conn.summary.online {
                if let Some(tx) = &conn.cmd_tx {
                    if stop_video {
                        if mod_watched.contains(id.as_str()) && !conn.summary.demo_mode {
                            conn.summary.stream_mode = StreamMode::Focus;
                            outgoing.push((tx.clone(), focus_cmd.clone()));
                        } else {
                            conn.summary.stream_mode = StreamMode::Off;
                            outgoing.push((tx.clone(), cmd.clone()));
                        }
                    }
                    if stop_voice && was_voice {
                        outgoing
                            .push((tx.clone(), ServerCommand::SetVoiceActive { active: false }));
                    }
                }
            }
        }
        outgoing
    }

    /// Przełącza wybrane stanowisko w tryb `Focus` (hybrydowe `JPEG` + `TDT1` 1600px / 66ms) z wyciszeniem pozostałych stacji do `Off`,
    /// a po zamknięciu Focus przywraca adaptacyjny strumień `Grid` widocznym kartom (pomijając stanowiska w trybie Demo i oglądane przez moderatorów).
    pub fn watch_station(
        &mut self,
        station_id: Option<String>,
    ) -> Vec<(mpsc::Sender<ServerCommand>, ServerCommand)> {
        let target = station_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| sanitize_station_id(&s));

        self.watched_station_id = target;
        let grid_count = self.effective_grid_count();
        self.active_grid_tier =
            if self.active_teacher_video > 0 && self.watched_station_id.is_none() {
                Some(grid_tier_for_count(grid_count))
            } else {
                None
            };

        let grid_cmd = grid_stream_command_for_count(grid_count);
        let focus_cmd = stream_focus_command();
        let off_cmd = stream_off_command();
        let visible_snapshot = self.visible_station_ids.clone();
        let mod_watched: HashSet<String> = self.moderator_watches.values().cloned().collect();

        let mut outgoing = Vec::new();
        for (id, conn) in &mut self.agents {
            if !conn.summary.online {
                continue;
            }
            let Some(tx) = &conn.cmd_tx else {
                continue;
            };
            let is_vis = match &visible_snapshot {
                None => true,
                Some(set) => set.contains(id.as_str()),
            };
            let (mode, cmd) = if conn.summary.demo_mode {
                (StreamMode::Off, off_cmd.clone())
            } else if mod_watched.contains(id.as_str()) {
                (StreamMode::Focus, focus_cmd.clone())
            } else if self.active_teacher_video == 0 {
                (StreamMode::Off, off_cmd.clone())
            } else if let Some(watched) = self.watched_station_id.as_deref() {
                if watched == id.as_str() {
                    (StreamMode::Focus, focus_cmd.clone())
                } else {
                    (StreamMode::Off, off_cmd.clone())
                }
            } else if is_vis {
                (StreamMode::Grid, grid_cmd.clone())
            } else {
                (StreamMode::Off, off_cmd.clone())
            };
            conn.summary.stream_mode = mode;
            outgoing.push((tx.clone(), cmd));
        }
        self.sync_accepting_frames();
        outgoing
    }

    /// Aktualizuje zbiór stanowisk aktualnie widocznych w przeglądarce (`Viewport Culling`).
    /// Gdy nauczyciel nie jest w trybie `Focus`, włącza `Grid` tylko dla widocznych stacji,
    /// a niewidoczne wycisza do `Off`, dobierając jakość `Grid` wyłącznie do liczby widocznych kart.
    pub fn set_visible_stations(
        &mut self,
        station_ids: Vec<String>,
    ) -> Vec<(mpsc::Sender<ServerCommand>, ServerCommand)> {
        let next_visible = if station_ids.is_empty() {
            None
        } else if station_ids.iter().any(|s| s.trim() == "__paused__") {
            Some(HashSet::new())
        } else {
            let clean: HashSet<String> = station_ids
                .into_iter()
                .map(|s| sanitize_station_id(&s))
                .filter(|s| !s.is_empty())
                .collect();
            if clean.is_empty() {
                None
            } else {
                Some(clean)
            }
        };

        self.visible_station_ids = next_visible;
        if self.active_teacher_video == 0 || self.watched_station_id.is_some() {
            self.sync_accepting_frames();
            return Vec::new();
        }

        let count = self.effective_grid_count();
        let next_tier = grid_tier_for_count(count);
        let tier_changed = self.active_grid_tier != Some(next_tier);
        self.active_grid_tier = Some(next_tier);

        let grid_cmd = grid_stream_command_for_count(count);
        let off_cmd = stream_off_command();
        let visible_snapshot = self.visible_station_ids.clone();
        let mod_watched: HashSet<String> = self.moderator_watches.values().cloned().collect();
        let mut outgoing = Vec::new();

        for (id, conn) in &mut self.agents {
            if !conn.summary.online || conn.summary.demo_mode || mod_watched.contains(id.as_str()) {
                continue;
            }
            let Some(tx) = &conn.cmd_tx else {
                continue;
            };
            let should_grid = match &visible_snapshot {
                None => true,
                Some(set) => set.contains(id.as_str()),
            };
            if should_grid {
                if conn.summary.stream_mode != StreamMode::Grid || tier_changed {
                    conn.summary.stream_mode = StreamMode::Grid;
                    outgoing.push((tx.clone(), grid_cmd.clone()));
                }
            } else if conn.summary.stream_mode != StreamMode::Off {
                conn.summary.stream_mode = StreamMode::Off;
                outgoing.push((tx.clone(), off_cmd.clone()));
            }
        }
        self.sync_accepting_frames();
        outgoing
    }

    /// Przelicza adaptacyjny profil `Grid` przy zmianie liczby stacji online ponad/poniżej progów 15 i 40.
    pub fn maybe_rebalance_grid_streams(
        &mut self,
        exclude_station_id: Option<&str>,
    ) -> Vec<(mpsc::Sender<ServerCommand>, ServerCommand)> {
        if self.active_teacher_video == 0 || self.watched_station_id.is_some() {
            return Vec::new();
        }
        let online_count = self.effective_grid_count();
        let next_tier = grid_tier_for_count(online_count);
        if self.active_grid_tier == Some(next_tier) {
            return Vec::new();
        }
        self.active_grid_tier = Some(next_tier);
        let cmd = grid_stream_command_for_count(online_count);
        let visible_snapshot = self.visible_station_ids.clone();
        let mod_watched: HashSet<String> = self.moderator_watches.values().cloned().collect();
        let mut outgoing = Vec::new();
        for (id, conn) in &mut self.agents {
            let is_vis = match &visible_snapshot {
                None => true,
                Some(set) => set.contains(id.as_str()),
            };
            if exclude_station_id == Some(id.as_str())
                || !conn.summary.online
                || conn.summary.demo_mode
                || mod_watched.contains(id.as_str())
                || !is_vis
            {
                continue;
            }
            if let Some(tx) = &conn.cmd_tx {
                conn.summary.stream_mode = StreamMode::Grid;
                outgoing.push((tx.clone(), cmd.clone()));
            }
        }
        outgoing
    }

    /// Zbiera kanały `cmd_tx` aktywnych stacji dla podanej listy ID (lub wszystkich online gdy `select_all_if_empty` lub podano `"all"`).
    pub fn collect_target_senders(
        &self,
        station_ids: &[String],
        select_all_if_empty: bool,
    ) -> Vec<(String, String, mpsc::Sender<ServerCommand>)> {
        let mut out = Vec::new();
        let has_all_token = station_ids
            .iter()
            .any(|s| s.trim().eq_ignore_ascii_case("all"));
        if has_all_token || (station_ids.is_empty() && select_all_if_empty) {
            for (id, conn) in &self.agents {
                if conn.summary.online {
                    if let Some(tx) = &conn.cmd_tx {
                        out.push((id.clone(), conn.peer_ip.clone(), tx.clone()));
                    }
                }
            }
            return out;
        }

        for raw_id in station_ids {
            let norm_id = if self.agents.contains_key(raw_id) {
                raw_id.clone()
            } else {
                sanitize_station_id(raw_id)
            };
            if let Some(conn) = self.agents.get(&norm_id) {
                if conn.summary.online {
                    if let Some(tx) = &conn.cmd_tx {
                        out.push((norm_id, conn.peer_ip.clone(), tx.clone()));
                    }
                }
            }
        }
        out
    }

    /// Aktualizuje i zapisuje układ ławek na dysku oraz w obiektach stanowisk.
    pub fn apply_and_save_layout(&mut self, layout: ClassroomLayout) -> Result<ClassroomLayout> {
        let validated = layout.validated();
        for (id, conn) in &mut self.agents {
            conn.summary.desk_slot = validated.placements.get(id).cloned();
        }
        self.layout = validated.clone();
        let json =
            serde_json::to_string_pretty(&self.layout).context("Błąd serializacji układu ławek")?;
        std::fs::write(&self.paths.layout_file, json).with_context(|| {
            format!(
                "Nie udało się zapisać układu ławek do {}",
                self.paths.layout_file.display()
            )
        })?;
        self.emit_teacher_event(&TeacherWsEvent::LayoutUpdated {
            layout: self.layout.clone(),
        });
        Ok(validated)
    }

    /// Zapisuje listę makr do `data/macros.json` i powiadamia podłączonych nauczycieli.
    pub fn save_macros(&self) -> Result<()> {
        let json = serde_json::to_string_pretty(&self.macros).context("Błąd serializacji makr")?;
        std::fs::write(&self.paths.macros_file, json).with_context(|| {
            format!(
                "Nie udało się zapisać makr do {}",
                self.paths.macros_file.display()
            )
        })?;
        self.emit_teacher_event(&TeacherWsEvent::MacrosUpdated {
            macros: self.macros.clone(),
        });
        Ok(())
    }

    /// Odświeża listę partii zebranych prac z dysku.
    pub fn refresh_collected_batches(&mut self) {
        self.collected_batches = scan_collected_batches(&self.paths.collected_dir);
    }
}

pub fn grid_tier_for_count(online_count: usize) -> u8 {
    if online_count <= 15 {
        0
    } else if online_count <= 40 {
        1
    } else {
        2
    }
}

pub fn grid_stream_command_for_count(online_count: usize) -> ServerCommand {
    let (target_width, quality, interval_ms) = match grid_tier_for_count(online_count) {
        0 => (640, 68, 1200),
        1 => (540, 62, 1800),
        _ => (384, 52, 3000),
    };
    ServerCommand::SetScreenStream {
        mode: StreamMode::Grid,
        target_width,
        quality,
        interval_ms,
    }
}

pub fn stream_off_command() -> ServerCommand {
    ServerCommand::SetScreenStream {
        mode: StreamMode::Off,
        target_width: 320,
        quality: 42,
        interval_ms: 3500,
    }
}

pub fn stream_grid_command() -> ServerCommand {
    grid_stream_command_for_count(0)
}

pub fn stream_focus_command() -> ServerCommand {
    ServerCommand::SetScreenStream {
        mode: StreamMode::Focus,
        target_width: FOCUS_STREAM_WIDTH,
        quality: FOCUS_STREAM_QUALITY,
        interval_ms: FOCUS_STREAM_INTERVAL_MS,
    }
}

/// Bezpiecznie rozsyła przygotowane komendy poza blokadą `RwLock`.
pub async fn dispatch_commands(commands: Vec<(mpsc::Sender<ServerCommand>, ServerCommand)>) {
    for (tx, cmd) in commands {
        if let Err(err) = tx.send(cmd).await {
            tracing::debug!(error = %err, "Kanał agenta zamknięty przy wysyłaniu komendy");
        }
    }
}

/// Przelicza kolejkę podniesionych rąk, emituje aktualizacje do UI i rozsyła pozycje do agentów.
pub async fn sync_hand_queue(state: &SharedState) {
    let cmds = {
        let mut guard = state.write().await;
        let (cmds, upserts) = guard.recompute_hand_queue();
        for summary in upserts {
            guard.emit_station_upsert(&summary);
        }
        cmds
    };
    dispatch_commands(cmds).await;
}

fn load_or_init_macros(path: &Path) -> Result<Vec<MacroPreset>> {
    let defaults = default_macros();
    if path.is_file() {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(mut parsed) = serde_json::from_str::<Vec<MacroPreset>>(&raw) {
                let mut upgraded = false;
                for m in &mut parsed {
                    if matches!(m.id.as_str(), "block_distracting_hosts" | "unblock_hosts")
                        && (!m.script.contains("URLBlocklist") || !m.script.contains("QuicAllowed"))
                    {
                        if let Some(fresh) = defaults.iter().find(|d| d.id == m.id) {
                            *m = fresh.clone();
                            upgraded = true;
                        }
                    }
                }
                for def in &defaults {
                    if def.builtin && !parsed.iter().any(|m| m.id == def.id) {
                        parsed.push(def.clone());
                        upgraded = true;
                    }
                }
                if upgraded {
                    if let Ok(serialized) = serde_json::to_string_pretty(&parsed) {
                        let _ = std::fs::write(path, serialized);
                    }
                }
                return Ok(parsed);
            }
        }
        tracing::warn!(
            path = %path.display(),
            "Nie udało się odczytać macros.json — przywracanie domyślnych makr"
        );
    }

    let serialized =
        serde_json::to_string_pretty(&defaults).context("Błąd serializacji domyślnych makr")?;
    std::fs::write(path, serialized)
        .with_context(|| format!("Nie można zapisać {}", path.display()))?;
    Ok(defaults)
}

fn load_or_init_layout(path: &Path) -> Result<ClassroomLayout> {
    if path.is_file() {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(parsed) = serde_json::from_str::<ClassroomLayout>(&raw) {
                return Ok(parsed.validated());
            }
        }
        tracing::warn!(
            path = %path.display(),
            "Nie udało się odczytać layout.json — użycie domyślnej siatki 4x5"
        );
    }

    let layout = ClassroomLayout::default();
    let serialized =
        serde_json::to_string_pretty(&layout).context("Błąd serializacji domyślnego layoutu")?;
    std::fs::write(path, serialized)
        .with_context(|| format!("Nie można zapisać {}", path.display()))?;
    Ok(layout)
}

/// Skanuje katalog `data/collected_works` w poszukiwaniu partii zebranych prac.
pub fn scan_collected_batches(collected_dir: &Path) -> Vec<CollectedBatch> {
    let Ok(entries) = std::fs::read_dir(collected_dir) else {
        return Vec::new();
    };

    let mut batches = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let raw_name = entry.file_name().to_string_lossy().to_string();
        let Some(batch_name) = sanitize_single_segment(&raw_name) else {
            continue;
        };
        if batch_name != raw_name {
            continue;
        }

        let mut files = Vec::new();
        if let Ok(file_entries) = std::fs::read_dir(&path) {
            for f_entry in file_entries.flatten() {
                let f_path = f_entry.path();
                if !f_path.is_file() {
                    continue;
                }
                let f_name = f_entry.file_name().to_string_lossy().to_string();
                if sanitize_single_segment(&f_name).as_deref() != Some(f_name.as_str()) {
                    continue;
                }
                let Ok(meta) = f_entry.metadata() else {
                    continue;
                };
                let modified_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);

                files.push(CollectedFileInfo {
                    download_url: format!("/api/collected/{batch_name}/{f_name}"),
                    file_name: f_name,
                    size_bytes: meta.len(),
                    modified_ms,
                });
            }
        }

        files.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        batches.push(CollectedBatch {
            batch: batch_name,
            file_count: files.len(),
            files,
        });
    }

    batches.sort_by(|a, b| b.batch.cmp(&a.batch));
    batches
}

fn load_known_stations(path: &Path) -> Vec<KnownStationRecord> {
    if !path.is_file() {
        return Vec::new();
    }
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str::<Vec<KnownStationRecord>>(&raw).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn load_or_init_lesson_steps(path: &Path) -> LessonStepsConfig {
    if !path.is_file() {
        return LessonStepsConfig::default();
    }
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str::<LessonStepsConfig>(&raw)
            .map(|c| c.sanitized())
            .unwrap_or_default(),
        Err(_) => LessonStepsConfig::default(),
    }
}

fn load_or_init_lesson_templates(path: &Path) -> Vec<LessonTemplate> {
    if !path.is_file() {
        let defaults = default_lesson_templates();
        if let Ok(json) = serde_json::to_string_pretty(&defaults) {
            let _ = std::fs::write(path, json);
        }
        return defaults;
    }
    match std::fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str::<Vec<LessonTemplate>>(&raw) {
            Ok(list) => list
                .into_iter()
                .map(|t| t.sanitized())
                .filter(|t| !t.id.is_empty() && !t.steps.is_empty())
                .collect(),
            Err(_) => default_lesson_templates(),
        },
        Err(_) => default_lesson_templates(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tablica_protocol::model::DeskSlot;

    fn make_test_conn(id: &str, conn_id: u64) -> (AgentConn, mpsc::Receiver<ServerCommand>) {
        let (tx, rx) = mpsc::channel(8);
        let (itx, _irx) = mpsc::channel(8);
        (
            AgentConn {
                conn_id,
                video_token: None,
                conn_shutdown_tx: None,
                summary: StationSummary {
                    id: id.to_string(),
                    name: id.to_string(),
                    hostname: id.to_string(),
                    os_user: "uczen".to_string(),
                    ip: "192.168.1.10".to_string(),
                    online: true,
                    session_id: 1,
                    helper_connected: true,
                    locked: false,
                    lock_message: String::new(),
                    active_window: String::new(),
                    cpu_percent: 5.0,
                    ram_percent: 30.0,
                    ram_used_mb: 2048,
                    ram_total_mb: 8192,
                    content_blocked: false,
                    exam_mode: false,
                    hand_raised: false,
                    hand_note: String::new(),
                    hand_queue_pos: None,
                    hand_raised_at_ms: 0,
                    demo_mode: false,
                    personalization_locked: true,
                    file_lock_active: true,
                    steps_done: 0,
                    steps_total: 0,
                    steps_mask: 0,
                    voice_receiving: false,
                    is_moderator: false,
                    unread_chat_count: 0,
                    student_name: String::new(),
                    work_submitted_count: 0,
                    screen_blanked: false,
                    mac_addr: String::new(),
                    agent_version: "2.5.0".to_string(),
                    stream_mode: StreamMode::Off,
                    last_seen_ms: 0,
                    desk_slot: Some(DeskSlot { row: 0, col: 0 }),
                },
                cmd_tx: Some(tx),
                input_tx: Some(itx),
                demo_raw_tx: None,
                demo_cursor_tx: None,
                demo_via_relay: false,
                demo_needs_keyframe: false,
                demo_relay_role: DemoRelayRole::Off,
                voice_raw_tx: None,
                peer_ip: "192.168.1.10".to_string(),
            },
            rx,
        )
    }

    #[test]
    fn teacher_session_transitions_stream_modes_and_watch_focus() {
        let temp_root =
            std::env::temp_dir().join(format!("tablica_state_{}", uuid::Uuid::new_v4()));
        let paths = ServerPaths::from_base_dir(&temp_root);
        paths.ensure_dirs().expect("dirs");
        let mut state = AppState::new(
            ServerConfig::default(),
            paths,
            "00".repeat(32),
            "NAUCZYCIEL".to_string(),
        )
        .expect("state");

        for id in ["st_01", "st_02"] {
            let conn_id = state.allocate_conn_id();
            let (conn, _rx) = make_test_conn(id, conn_id);
            state.agents.insert(id.to_string(), conn);
        }

        // 0 -> 1 wysyła adaptacyjny Grid (<=15 stacji: 640px, Q=68, 1200ms)
        let cmds = state.enter_teacher_session();
        assert_eq!(cmds.len(), 2);
        assert!(cmds.iter().all(|(_, c)| matches!(
            c,
            ServerCommand::SetScreenStream {
                mode: StreamMode::Grid,
                target_width: 640,
                quality: 68,
                interval_ms: 1200
            }
        )));

        // 1 -> 2 nie rozsyła ponownie Grid
        let cmds2 = state.enter_teacher_session();
        assert!(cmds2.is_empty());

        // Focus Exclusivity na st_01: st_01 -> Focus (1600px/66ms), st_02 -> Off
        let watch_cmds = state.watch_station(Some("st_01".to_string()));
        assert_eq!(watch_cmds.len(), 2);
        assert_eq!(
            state.agents.get("st_01").expect("st1").summary.stream_mode,
            StreamMode::Focus
        );
        assert_eq!(
            state.agents.get("st_02").expect("st2").summary.stream_mode,
            StreamMode::Off
        );

        // Zamknięcie Focus przywraca Grid wszystkim online
        let unwatch_cmds = state.watch_station(None);
        assert_eq!(unwatch_cmds.len(), 2);
        assert_eq!(
            state.agents.get("st_02").expect("st2").summary.stream_mode,
            StreamMode::Grid
        );

        // 2 -> 1 nadal trzyma nauczycieli
        assert!(state.leave_teacher_session().is_empty());
        // 1 -> 0 wyłącza stream wszystkim
        let off_cmds = state.leave_teacher_session();
        assert_eq!(off_cmds.len(), 2);
        assert!(off_cmds.iter().all(|(_, c)| matches!(
            c,
            ServerCommand::SetScreenStream {
                mode: StreamMode::Off,
                ..
            }
        )));

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn scales_to_100_computers_with_adaptive_grid_and_binary_frames() {
        let temp_root =
            std::env::temp_dir().join(format!("tablica_scale_{}", uuid::Uuid::new_v4()));
        let paths = ServerPaths::from_base_dir(&temp_root);
        paths.ensure_dirs().expect("dirs");
        let mut state = AppState::new(
            ServerConfig::default(),
            paths,
            "00".repeat(32),
            "NAUCZYCIEL".to_string(),
        )
        .expect("state");

        for i in 1..=100 {
            let id = format!("pc_{i:03}");
            let cid = state.allocate_conn_id();
            let (conn, _rx) = make_test_conn(&id, cid);
            state.agents.insert(id, conn);
        }

        let grid_cmds = state.enter_teacher_session();
        assert_eq!(grid_cmds.len(), 100);
        assert!(grid_cmds.iter().all(|(_, c)| matches!(
            c,
            ServerCommand::SetScreenStream {
                mode: StreamMode::Grid,
                target_width: 384,
                quality: 52,
                interval_ms: 3000
            }
        )));

        let focus_cmds = state.watch_station(Some("pc_042".to_string()));
        assert_eq!(focus_cmds.len(), 100);
        let focus_count = state
            .agents
            .values()
            .filter(|a| a.summary.stream_mode == StreamMode::Focus)
            .count();
        let off_count = state
            .agents
            .values()
            .filter(|a| a.summary.stream_mode == StreamMode::Off)
            .count();
        assert_eq!(focus_count, 1);
        assert_eq!(off_count, 99);

        let pkt = encode_teacher_binary_frame(
            "pc_042",
            1280,
            720,
            ImageFormat::Jpeg,
            true,
            &[0xFF, 0xD8, 0xFF, 0xD9],
        )
        .expect("binary frame");
        assert_eq!(pkt[0], 0x01);
        assert_eq!(pkt[1], 0x00);
        assert_eq!(u16::from_le_bytes([pkt[2], pkt[3]]), 1280);
        assert_eq!(u16::from_le_bytes([pkt[4], pkt[5]]), 720);
        assert_eq!(pkt[6], 1);
        assert_eq!(pkt[7] as usize, "pc_042".len());
        assert_eq!(&pkt[8..8 + 6], b"pc_042");
        assert_eq!(&pkt[8 + 6..], &[0xFF, 0xD8, 0xFF, 0xD9]);

        let tile_pkt = encode_teacher_binary_frame(
            "pc_042",
            1920,
            1080,
            ImageFormat::TileDelta,
            false,
            b"TDT1",
        )
        .expect("tile packet");
        assert_eq!(tile_pkt[1], 0x02);

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn viewport_culling_streams_only_visible_stations_out_of_100() {
        let temp_root = std::env::temp_dir().join(format!("tablica_cull_{}", uuid::Uuid::new_v4()));
        let paths = ServerPaths::from_base_dir(&temp_root);
        paths.ensure_dirs().expect("dirs");
        let mut state = AppState::new(
            ServerConfig::default(),
            paths,
            "00".repeat(32),
            "NAUCZYCIEL".to_string(),
        )
        .expect("state");

        for i in 1..=100 {
            let id = format!("pc_{i:03}");
            let cid = state.allocate_conn_id();
            let (conn, _rx) = make_test_conn(&id, cid);
            state.agents.insert(id, conn);
        }

        let _ = state.enter_teacher_session();
        let visible: Vec<String> = (1..=12).map(|i| format!("pc_{i:03}")).collect();
        let cull_cmds = state.set_visible_stations(visible);
        assert_eq!(cull_cmds.len(), 100);

        let grid_tier0_count = cull_cmds
            .iter()
            .filter(|(_, c)| {
                matches!(
                    c,
                    ServerCommand::SetScreenStream {
                        mode: StreamMode::Grid,
                        target_width: 640,
                        quality: 68,
                        interval_ms: 1200
                    }
                )
            })
            .count();
        let off_cmds_count = cull_cmds
            .iter()
            .filter(|(_, c)| {
                matches!(
                    c,
                    ServerCommand::SetScreenStream {
                        mode: StreamMode::Off,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(grid_tier0_count, 12);
        assert_eq!(off_cmds_count, 88);

        let state_grid_count = state
            .agents
            .values()
            .filter(|a| a.summary.stream_mode == StreamMode::Grid)
            .count();
        let state_off_count = state
            .agents
            .values()
            .filter(|a| a.summary.stream_mode == StreamMode::Off)
            .count();
        assert_eq!(state_grid_count, 12);
        assert_eq!(state_off_count, 88);

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn set_visible_stations_pauses_all_grid_streams_when_paused_sentinel_sent() {
        let temp_root =
            std::env::temp_dir().join(format!("tablica_pause_{}", uuid::Uuid::new_v4()));
        let paths = ServerPaths::from_base_dir(&temp_root);
        paths.ensure_dirs().expect("dirs");
        let mut state = AppState::new(
            ServerConfig::default(),
            paths,
            "00".repeat(32),
            "NAUCZYCIEL".to_string(),
        )
        .expect("state");

        for id in ["pc_01", "pc_02"] {
            let cid = state.allocate_conn_id();
            let (conn, _rx) = make_test_conn(id, cid);
            state.agents.insert(id.to_string(), conn);
        }

        let _ = state.enter_teacher_session();
        let pause_cmds = state.set_visible_stations(vec!["__paused__".to_string()]);
        assert_eq!(pause_cmds.len(), 2);
        assert!(pause_cmds.iter().all(|(_, c)| matches!(
            c,
            ServerCommand::SetScreenStream {
                mode: StreamMode::Off,
                ..
            }
        )));
        assert!(state
            .agents
            .values()
            .all(|a| a.summary.stream_mode == StreamMode::Off));

        let resume_cmds = state.set_visible_stations(vec!["pc_01".to_string()]);
        assert_eq!(resume_cmds.len(), 1);
        assert_eq!(
            state
                .agents
                .get("pc_01")
                .expect("pc_01")
                .summary
                .stream_mode,
            StreamMode::Grid
        );

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn leave_teacher_session_stops_voice_when_last_teacher_disconnects() {
        let temp_root =
            std::env::temp_dir().join(format!("tablica_voice_off_{}", uuid::Uuid::new_v4()));
        let paths = ServerPaths::from_base_dir(&temp_root);
        paths.ensure_dirs().expect("dirs");
        let mut state = AppState::new(
            ServerConfig::default(),
            paths,
            "00".repeat(32),
            "NAUCZYCIEL".to_string(),
        )
        .expect("state");

        let cid = state.allocate_conn_id();
        let (mut conn, _rx) = make_test_conn("pc_01", cid);
        conn.summary.voice_receiving = true;
        state.agents.insert("pc_01".to_string(), conn);
        state.voice_active = true;
        state.voice_target_ids.insert("pc_01".to_string());

        let _ = state.enter_teacher_session();
        let leave_cmds = state.leave_teacher_session();
        assert!(!state.voice_active);
        assert!(state.voice_target_ids.is_empty());
        assert!(
            !state
                .agents
                .get("pc_01")
                .expect("pc_01")
                .summary
                .voice_receiving
        );
        assert!(leave_cmds
            .iter()
            .any(|(_, c)| matches!(c, ServerCommand::SetVoiceActive { active: false })));

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn paused_preview_session_keeps_agents_off_and_disables_frame_acceptance() {
        let temp_root =
            std::env::temp_dir().join(format!("tablica_paused_ws_{}", uuid::Uuid::new_v4()));
        let paths = ServerPaths::from_base_dir(&temp_root);
        paths.ensure_dirs().expect("dirs");
        let mut state = AppState::new(
            ServerConfig::default(),
            paths,
            "00".repeat(32),
            "NAUCZYCIEL".to_string(),
        )
        .expect("state");

        let cid = state.allocate_conn_id();
        let (conn, _rx) = make_test_conn("pc_01", cid);
        state.agents.insert("pc_01".to_string(), conn);

        let initial_cmds = state.enter_teacher_session_with_preview(true);
        assert!(initial_cmds.is_empty());
        assert!(!state.accepting_frames.load(Ordering::SeqCst));
        assert_eq!(
            state
                .agents
                .get("pc_01")
                .expect("pc_01")
                .summary
                .stream_mode,
            StreamMode::Off
        );

        let watch_cmds = state.watch_station(Some("pc_01".to_string()));
        assert!(!watch_cmds.is_empty());
        assert!(state.accepting_frames.load(Ordering::SeqCst));

        let _ = state.watch_station(None);
        assert!(!state.accepting_frames.load(Ordering::SeqCst));

        let resume_cmds = state.set_visible_stations(vec!["pc_01".to_string()]);
        assert!(!resume_cmds.is_empty());
        assert!(state.accepting_frames.load(Ordering::SeqCst));

        let _ = state.leave_teacher_session();
        assert!(!state.accepting_frames.load(Ordering::SeqCst));

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn dual_channel_teacher_control_and_video_order_independent_shutdown() {
        let temp_root =
            std::env::temp_dir().join(format!("tablica_dual_ch_{}", uuid::Uuid::new_v4()));
        let paths = ServerPaths::from_base_dir(&temp_root);
        paths.ensure_dirs().expect("dirs");
        let mut state = AppState::new(
            ServerConfig::default(),
            paths,
            "00".repeat(32),
            "NAUCZYCIEL".to_string(),
        )
        .expect("state");

        for id in ["pc_01", "pc_02"] {
            let cid = state.allocate_conn_id();
            let (conn, _rx) = make_test_conn(id, cid);
            state.agents.insert(id.to_string(), conn);
        }

        // Scenariusz A: ControlOnly otwiera się pierwszy -> brak Grid do czasu podłączenia VideoOnly
        let c1 = state.enter_teacher_session_kind(TeacherSessionKind::ControlOnly, false);
        assert!(c1.is_empty());
        assert_eq!(state.active_teachers, 1);
        assert_eq!(state.active_teacher_video, 0);
        assert!(!state.accepting_frames.load(Ordering::SeqCst));

        // WatchStation wysłane przed VideoOnly zostaje zapamiętane i zastosowane po podpięciu VideoOnly
        let w1 = state.watch_station(Some("pc_01".to_string()));
        assert!(w1.iter().all(|(_, cmd)| matches!(
            cmd,
            ServerCommand::SetScreenStream {
                mode: StreamMode::Off,
                ..
            }
        )));

        let v1 = state.enter_teacher_session_kind(TeacherSessionKind::VideoOnly, false);
        assert_eq!(v1.len(), 1);
        assert!(matches!(
            v1[0].1,
            ServerCommand::SetScreenStream {
                mode: StreamMode::Focus,
                ..
            }
        ));
        assert!(state.accepting_frames.load(Ordering::SeqCst));

        // Zamknięcie ControlOnly najpierw nie wyłącza jeszcze wideo, ale wyłącza głos
        state.voice_active = true;
        state
            .agents
            .get_mut("pc_01")
            .expect("pc_01")
            .summary
            .voice_receiving = true;
        let lc1 = state.leave_teacher_session_kind(TeacherSessionKind::ControlOnly);
        assert!(!state.voice_active);
        assert!(lc1
            .iter()
            .any(|(_, c)| matches!(c, ServerCommand::SetVoiceActive { active: false })));
        assert!(state.accepting_frames.load(Ordering::SeqCst));

        // Zamknięcie VideoOnly wyłącza strumień agentów i czyści stan Watch
        let lv1 = state.leave_teacher_session_kind(TeacherSessionKind::VideoOnly);
        assert_eq!(lv1.len(), 2);
        assert!(lv1.iter().all(|(_, c)| matches!(
            c,
            ServerCommand::SetScreenStream {
                mode: StreamMode::Off,
                ..
            }
        )));
        assert!(!state.accepting_frames.load(Ordering::SeqCst));
        assert!(state.watched_station_id.is_none());

        // Scenariusz B: VideoOnly zamyka się przed ControlOnly -> strumień gaśnie natychmiast
        assert!(state
            .enter_teacher_session_kind(TeacherSessionKind::ControlOnly, false)
            .is_empty());
        let v2 = state.enter_teacher_session_kind(TeacherSessionKind::VideoOnly, false);
        assert_eq!(v2.len(), 2);
        assert!(state.accepting_frames.load(Ordering::SeqCst));

        let lv2 = state.leave_teacher_session_kind(TeacherSessionKind::VideoOnly);
        assert_eq!(lv2.len(), 2);
        assert!(!state.accepting_frames.load(Ordering::SeqCst));
        assert!(state
            .leave_teacher_session_kind(TeacherSessionKind::ControlOnly)
            .is_empty());

        let _ = std::fs::remove_dir_all(&temp_root);
    }
}
