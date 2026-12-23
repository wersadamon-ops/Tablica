use super::*;
use crate::state::TeacherSessionKind;
use std::sync::atomic::Ordering;
use tablica_protocol::video_frame::{
    extract_station_id_from_teacher_frame, TEACHER_VIDEO_FRAME_MAGIC,
};
use tablica_protocol::ws_events::TeacherWsCommand;

#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct TeacherWsQuery {
    #[serde(default)]
    preview: Option<String>,
    #[serde(default)]
    video: Option<String>,
}

pub(super) struct TeacherSessionGuard {
    state: SharedState,
    kind: TeacherSessionKind,
    released: bool,
}

impl TeacherSessionGuard {
    fn new(state: SharedState, kind: TeacherSessionKind) -> Self {
        Self {
            state,
            kind,
            released: false,
        }
    }

    pub(super) async fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let (off_cmds, latest_frames, should_clear) = {
            let mut guard = self.state.write().await;
            let cmds = guard.leave_teacher_session_kind(self.kind);
            let clear = !guard.accepting_frames.load(Ordering::SeqCst);
            (cmds, guard.latest_frames.clone(), clear)
        };
        if should_clear {
            let mut frames = latest_frames.write().await;
            frames.clear();
            frames.shrink_to_fit();
        }
        dispatch_commands(off_cmds).await;
    }
}

impl Drop for TeacherSessionGuard {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let state = self.state.clone();
        let kind = self.kind;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let (off_cmds, latest_frames, should_clear) = {
                    let mut guard = state.write().await;
                    let cmds = guard.leave_teacher_session_kind(kind);
                    let clear = !guard.accepting_frames.load(Ordering::SeqCst);
                    (cmds, guard.latest_frames.clone(), clear)
                };
                if should_clear {
                    let mut frames = latest_frames.write().await;
                    frames.clear();
                    frames.shrink_to_fit();
                }
                dispatch_commands(off_cmds).await;
            });
        }
    }
}

fn parse_preview_paused(preview: Option<&str>) -> bool {
    preview.is_some_and(|v| {
        v.eq_ignore_ascii_case("off") || v == "0" || v.eq_ignore_ascii_case("false")
    })
}

fn parse_video_separate(video: Option<&str>) -> bool {
    video.is_some_and(|v| {
        v.eq_ignore_ascii_case("separate") || v == "1" || v.eq_ignore_ascii_case("true")
    })
}

pub(super) async fn ws_teacher_upgrade(
    ws: WebSocketUpgrade,
    Query(query): Query<TeacherWsQuery>,
    State(state): State<SharedState>,
) -> Response {
    let start_paused = parse_preview_paused(query.preview.as_deref());
    let video_separate = parse_video_separate(query.video.as_deref());
    ws.max_message_size(MAX_WS_FRAME_BYTES)
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |socket| {
            handle_teacher_socket(socket, state, start_paused, video_separate)
        })
}

pub(super) async fn ws_teacher_video_upgrade(
    ws: WebSocketUpgrade,
    Query(query): Query<TeacherWsQuery>,
    State(state): State<SharedState>,
) -> Response {
    let start_paused = parse_preview_paused(query.preview.as_deref());
    ws.max_message_size(MAX_WS_FRAME_BYTES)
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |socket| handle_teacher_video_socket(socket, state, start_paused))
}

async fn recv_optional_frame(
    frame_rx: &mut Option<broadcast::Receiver<Bytes>>,
) -> Result<Bytes, broadcast::error::RecvError> {
    match frame_rx.as_mut() {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

pub(super) async fn handle_teacher_socket(
    socket: WebSocket,
    state: SharedState,
    start_paused: bool,
    video_separate: bool,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let session_kind = if video_separate {
        TeacherSessionKind::ControlOnly
    } else {
        TeacherSessionKind::Combined
    };
    let mut session_guard = TeacherSessionGuard::new(state.clone(), session_kind);

    let (
        grid_cmds,
        snapshot_json,
        mut broadcast_rx,
        mut frame_rx,
        input_routes,
        latest_frames,
        accepting_frames,
        online_ids,
    ) = {
        let mut guard = state.write().await;
        let cmds = guard.enter_teacher_session_kind(session_kind, start_paused);
        let snap = guard.build_snapshot();
        let snap_json = serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_string());
        let rx = guard.teacher_tx.subscribe();
        let frame_rx = if video_separate {
            None
        } else {
            Some(guard.frame_tx.subscribe())
        };
        let input_routes = guard.input_routes.clone();
        let latest_frames = guard.latest_frames.clone();
        let accepting_frames = guard.accepting_frames.clone();
        let online_ids: Vec<String> = guard
            .agents
            .iter()
            .filter(|(_, c)| c.summary.online)
            .map(|(id, _)| id.clone())
            .collect();
        (
            cmds,
            snap_json,
            rx,
            frame_rx,
            input_routes,
            latest_frames,
            accepting_frames,
            online_ids,
        )
    };

    dispatch_commands(grid_cmds).await;

    if !matches!(
        timeout(
            Duration::from_secs(10),
            ws_tx.send(Message::Text(snapshot_json))
        )
        .await,
        Ok(Ok(()))
    ) {
        session_guard.release().await;
        return;
    }

    if !video_separate && !start_paused && accepting_frames.load(Ordering::SeqCst) {
        let cached_packets: Vec<Bytes> = {
            let frames_guard = latest_frames.read().await;
            online_ids
                .iter()
                .filter_map(|id| frames_guard.get(id).map(|f| f.packet.clone()))
                .collect()
        };
        for pkt in cached_packets {
            if !matches!(
                timeout(
                    Duration::from_secs(10),
                    ws_tx.send(Message::Binary(pkt.to_vec()))
                )
                .await,
                Ok(Ok(()))
            ) {
                session_guard.release().await;
                return;
            }
        }
    }

    let mut ping_interval = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(20),
        Duration::from_secs(20),
    );
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_activity = tokio::time::Instant::now();

    loop {
        tokio::select! {
            biased;
            _ = ping_interval.tick() => {
                if last_activity.elapsed() >= Duration::from_secs(60) {
                    tracing::info!("Rozłączanie nieaktywnej sesji /ws/teacher (watchdog 60 s)");
                    break;
                }
                if !matches!(
                    timeout(Duration::from_secs(10), ws_tx.send(Message::Ping(Vec::new()))).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
            maybe_ws = ws_rx.next() => {
                match maybe_ws {
                    Some(Ok(Message::Text(text))) => {
                        last_activity = tokio::time::Instant::now();
                        match serde_json::from_str::<TeacherWsCommand>(&text) {
                            Ok(TeacherWsCommand::WatchStation { station_id }) => {
                                let cmds = {
                                    let mut guard = state.write().await;
                                    guard.watch_station(station_id)
                                };
                                if !accepting_frames.load(Ordering::SeqCst) {
                                    let mut frames = latest_frames.write().await;
                                    frames.clear();
                                    frames.shrink_to_fit();
                                }
                                dispatch_commands(cmds).await;
                            }
                            Ok(TeacherWsCommand::SetVisibleStations { station_ids }) => {
                                let cmds = {
                                    let mut guard = state.write().await;
                                    guard.set_visible_stations(station_ids)
                                };
                                if !accepting_frames.load(Ordering::SeqCst) {
                                    let mut frames = latest_frames.write().await;
                                    frames.clear();
                                    frames.shrink_to_fit();
                                }
                                dispatch_commands(cmds).await;
                            }
                            Ok(TeacherWsCommand::InjectInput { station_id, event }) => {
                                let target_tx = {
                                    let norm = sanitize_station_id(&station_id);
                                    let routes = input_routes.read().await;
                                    routes
                                        .get(&station_id)
                                        .or_else(|| routes.get(&norm))
                                        .cloned()
                                };
                                if let Some(tx) = target_tx {
                                    let is_move = matches!(event, InputEvent::MouseMove { .. });
                                    let cmd = ServerCommand::InjectInput { event };
                                    if is_move {
                                        let _ = tx.try_send(cmd);
                                    } else {
                                        let _ = timeout(Duration::from_millis(100), tx.send(cmd)).await;
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::debug!(error = %err, "Nieznana komenda JSON z /ws/teacher");
                            }
                        }
                    }
                    Some(Ok(Message::Binary(bin))) => {
                        last_activity = tokio::time::Instant::now();
                        if bin.first().copied() == Some(VOICE_PACKET_MAGIC) {
                            if let Some(pkt) = parse_voice_ws_packet(&bin) {
                                if let Ok(encoded) = encode_msgpack(&ServerCommand::VoiceAudio {
                                    seq: pkt.seq,
                                    sample_rate: pkt.sample_rate,
                                    ulaw_bytes: pkt.payload.to_vec(),
                                }) {
                                    let raw = Bytes::from(encoded);
                                    let guard = state.read().await;
                                    if guard.voice_active {
                                        for conn in guard.agents.values() {
                                            if conn.summary.online && conn.summary.voice_receiving {
                                                if let Some(tx) = &conn.voice_raw_tx {
                                                    let _ = tx.try_send(raw.clone());
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        last_activity = tokio::time::Instant::now();
                        if !matches!(
                            timeout(Duration::from_secs(10), ws_tx.send(Message::Pong(payload)))
                                .await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_activity = tokio::time::Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                }
            }
            recv_res = broadcast_rx.recv() => {
                match recv_res {
                    Ok(json_msg) => {
                        if !matches!(
                            timeout(Duration::from_secs(10), ws_tx.send(Message::Text(json_msg)))
                                .await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "Opóźniony klient /ws/teacher pominął stare zdarzenia");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            frame_res = recv_optional_frame(&mut frame_rx) => {
                match frame_res {
                    Ok(bin_pkt) => {
                        if !accepting_frames.load(Ordering::SeqCst) {
                            continue;
                        }
                        let Some(ref mut rx) = frame_rx else {
                            continue;
                        };
                        let batch = coalesce_frame_batch(bin_pkt, rx);
                        let mut send_failed = false;
                        for pkt in batch {
                            if !matches!(
                                timeout(Duration::from_secs(10), ws_tx.send(Message::Binary(pkt.to_vec())))
                                    .await,
                                Ok(Ok(()))
                            ) {
                                send_failed = true;
                                break;
                            }
                        }
                        if send_failed {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        if !accepting_frames.load(Ordering::SeqCst) {
                            continue;
                        }
                        tracing::warn!(skipped, "Opóźniony klient /ws/teacher — dosłanie najświeższych klatek");
                        let refreshed: Vec<Bytes> = {
                            let frames_guard = latest_frames.read().await;
                            frames_guard.values().map(|f| f.packet.clone()).collect()
                        };
                        let mut send_failed = false;
                        for pkt in refreshed {
                            if !matches!(
                                timeout(Duration::from_secs(10), ws_tx.send(Message::Binary(pkt.to_vec())))
                                    .await,
                                Ok(Ok(()))
                            ) {
                                send_failed = true;
                                break;
                            }
                        }
                        if send_failed {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    session_guard.release().await;
}

/// Dedykowany binarny kanał wideo nauczyciela (`/ws/teacher/video`), wysyłający wyłącznie ramki `0x01`.
pub(super) async fn handle_teacher_video_socket(
    socket: WebSocket,
    state: SharedState,
    start_paused: bool,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut session_guard = TeacherSessionGuard::new(state.clone(), TeacherSessionKind::VideoOnly);

    let (grid_cmds, mut frame_rx, latest_frames, accepting_frames, online_ids) = {
        let mut guard = state.write().await;
        let cmds = guard.enter_teacher_session_kind(TeacherSessionKind::VideoOnly, start_paused);
        let frame_rx = guard.frame_tx.subscribe();
        let latest_frames = guard.latest_frames.clone();
        let accepting_frames = guard.accepting_frames.clone();
        let online_ids: Vec<String> = guard
            .agents
            .iter()
            .filter(|(_, c)| c.summary.online)
            .map(|(id, _)| id.clone())
            .collect();
        (cmds, frame_rx, latest_frames, accepting_frames, online_ids)
    };

    dispatch_commands(grid_cmds).await;

    if !start_paused && accepting_frames.load(Ordering::SeqCst) {
        let cached_packets: Vec<Bytes> = {
            let frames_guard = latest_frames.read().await;
            online_ids
                .iter()
                .filter_map(|id| frames_guard.get(id).map(|f| f.packet.clone()))
                .collect()
        };
        for pkt in cached_packets {
            if !matches!(
                timeout(
                    Duration::from_secs(10),
                    ws_tx.send(Message::Binary(pkt.to_vec()))
                )
                .await,
                Ok(Ok(()))
            ) {
                session_guard.release().await;
                return;
            }
        }
    }

    let mut ping_interval = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(20),
        Duration::from_secs(20),
    );
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_activity = tokio::time::Instant::now();

    loop {
        tokio::select! {
            biased;
            _ = ping_interval.tick() => {
                if last_activity.elapsed() >= Duration::from_secs(60) {
                    tracing::info!("Rozłączanie nieaktywnej sesji /ws/teacher/video (watchdog 60 s)");
                    break;
                }
                if !matches!(
                    timeout(Duration::from_secs(10), ws_tx.send(Message::Ping(Vec::new()))).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
            maybe_ws = ws_rx.next() => {
                match maybe_ws {
                    Some(Ok(Message::Ping(payload))) => {
                        last_activity = tokio::time::Instant::now();
                        if !matches!(
                            timeout(Duration::from_secs(10), ws_tx.send(Message::Pong(payload)))
                                .await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_)))
                    | Some(Ok(Message::Text(_)))
                    | Some(Ok(Message::Binary(_))) => {
                        last_activity = tokio::time::Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                }
            }
            frame_res = frame_rx.recv() => {
                match frame_res {
                    Ok(bin_pkt) => {
                        if !accepting_frames.load(Ordering::SeqCst) {
                            continue;
                        }
                        let batch = coalesce_frame_batch(bin_pkt, &mut frame_rx);
                        let mut send_failed = false;
                        for pkt in batch {
                            if !matches!(
                                timeout(Duration::from_secs(10), ws_tx.send(Message::Binary(pkt.to_vec())))
                                    .await,
                                Ok(Ok(()))
                            ) {
                                send_failed = true;
                                break;
                            }
                        }
                        if send_failed {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        if !accepting_frames.load(Ordering::SeqCst) {
                            continue;
                        }
                        tracing::warn!(skipped, "Opóźniony klient /ws/teacher/video — dosłanie najświeższych klatek");
                        let refreshed: Vec<Bytes> = {
                            let frames_guard = latest_frames.read().await;
                            frames_guard.values().map(|f| f.packet.clone()).collect()
                        };
                        let mut send_failed = false;
                        for pkt in refreshed {
                            if !matches!(
                                timeout(Duration::from_secs(10), ws_tx.send(Message::Binary(pkt.to_vec())))
                                    .await,
                                Ok(Ok(()))
                            ) {
                                send_failed = true;
                                break;
                            }
                        }
                        if send_failed {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    session_guard.release().await;
}

/// Łączy zalegające w kolejce klatki siatki (`format != 2`), zostawiając najnowszą na stanowisko.
fn coalesce_frame_batch(first_pkt: Bytes, frame_rx: &mut broadcast::Receiver<Bytes>) -> Vec<Bytes> {
    let mut batch: Vec<Bytes> = Vec::with_capacity(32);
    let mut grid_slot_by_sid: HashMap<String, usize> = HashMap::new();

    let mut push_pkt = |pkt: Bytes| {
        if pkt.len() > 8 && pkt[0] == TEACHER_VIDEO_FRAME_MAGIC && pkt[1] != 2 {
            if let Some(sid) = extract_station_id_from_teacher_frame(&pkt) {
                if let Some(&idx) = grid_slot_by_sid.get(sid) {
                    batch[idx] = pkt;
                    return;
                }
                let idx = batch.len();
                grid_slot_by_sid.insert(sid.to_string(), idx);
                batch.push(pkt);
                return;
            }
        }
        batch.push(pkt);
    };

    push_pkt(first_pkt);
    for _ in 0..128 {
        match frame_rx.try_recv() {
            Ok(next_pkt) => push_pkt(next_pkt),
            Err(_) => break,
        }
    }
    batch
}

// ============================================================================
// STATIC EMBEDDED WEB UI
// ============================================================================
