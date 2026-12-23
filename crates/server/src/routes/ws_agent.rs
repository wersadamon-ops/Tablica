use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use tablica_protocol::video_frame::{decode_agent_binary_frame, AGENT_VIDEO_FRAME_MAGIC};

pub(super) async fn ws_agent_upgrade(
    ws: WebSocketUpgrade,
    State(state): State<SharedState>,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Response {
    let peer_ip = connect_info
        .map(|ci| ci.0.ip().to_string())
        .unwrap_or_else(|| "0.0.0.0".to_string());

    ws.max_message_size(MAX_WS_FRAME_BYTES)
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |socket| handle_agent_socket(socket, state, peer_ip))
}

pub(super) async fn ws_agent_video_upgrade(
    ws: WebSocketUpgrade,
    State(state): State<SharedState>,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Response {
    let peer_ip = connect_info
        .map(|ci| ci.0.ip().to_string())
        .unwrap_or_else(|| "0.0.0.0".to_string());

    ws.max_message_size(MAX_WS_FRAME_BYTES)
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |socket| handle_agent_video_socket(socket, state, peer_ip))
}

pub(super) async fn send_agent_command_ws(
    ws_tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    cmd: &ServerCommand,
) -> bool {
    match encode_msgpack(cmd) {
        Ok(bytes) => matches!(
            timeout(Duration::from_secs(10), ws_tx.send(Message::Binary(bytes))).await,
            Ok(Ok(()))
        ),
        Err(err) => {
            tracing::error!(error = %err, "Błąd serializacji ServerCommand do MessagePack");
            false
        }
    }
}

pub(super) async fn send_raw_msgpack_ws(
    ws_tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    raw_bytes: &Bytes,
) -> bool {
    matches!(
        timeout(
            Duration::from_secs(10),
            ws_tx.send(Message::Binary(raw_bytes.to_vec())),
        )
        .await,
        Ok(Ok(()))
    )
}

pub(super) async fn handle_agent_socket(socket: WebSocket, state: SharedState, peer_ip: String) {
    let (mut ws_tx, mut ws_rx) = socket.split();

    let first_msg = timeout(Duration::from_secs(AGENT_AUTH_TIMEOUT_SECS), ws_rx.next()).await;
    let auth_bytes = match first_msg {
        Ok(Some(Ok(Message::Binary(data)))) => data,
        _ => {
            let _ = send_agent_command_ws(
                &mut ws_tx,
                &ServerCommand::AuthResult {
                    accepted: false,
                    reason: "Oczekiwano ramki binarnej Auth".to_string(),
                    assigned_id: String::new(),
                    video_token: None,
                },
            )
            .await;
            return;
        }
    };

    let auth_msg = match decode_msgpack::<AgentMessage>(&auth_bytes) {
        Ok(AgentMessage::Auth {
            station_id,
            station_name,
            hostname,
            os_user,
            agent_version,
            nonce,
            timestamp_ms,
            hmac_hex,
            mac_addr,
        }) => (
            station_id,
            station_name,
            hostname,
            os_user,
            agent_version,
            nonce,
            timestamp_ms,
            hmac_hex,
            mac_addr,
        ),
        _ => {
            let _ = send_agent_command_ws(
                &mut ws_tx,
                &ServerCommand::AuthResult {
                    accepted: false,
                    reason: "Pierwszy komunikat musi być AgentMessage::Auth".to_string(),
                    assigned_id: String::new(),
                    video_token: None,
                },
            )
            .await;
            return;
        }
    };

    let (
        raw_station_id,
        raw_station_name,
        hostname,
        os_user,
        agent_version,
        nonce,
        timestamp_ms,
        hmac_hex,
        raw_mac_addr,
    ) = auth_msg;

    let assigned_id = {
        let base = if raw_station_id.trim().is_empty() {
            if raw_station_name.trim().is_empty() {
                hostname.as_str()
            } else {
                raw_station_name.as_str()
            }
        } else {
            raw_station_id.as_str()
        };
        sanitize_station_id(base)
    };

    let (cmd_tx, mut cmd_rx) = mpsc::channel::<ServerCommand>(64);
    let (input_tx, mut input_rx) = mpsc::channel::<ServerCommand>(32);
    let (demo_raw_tx, mut demo_raw_rx) = mpsc::channel::<Bytes>(24);
    let (demo_cursor_tx, mut demo_cursor_rx) = watch::channel::<Option<Bytes>>(None);
    let (voice_raw_tx, mut voice_raw_rx) = mpsc::channel::<Bytes>(8);

    let (
        auth_ok,
        reason,
        conn_id,
        video_token,
        initial_stream_cmd,
        initial_steps_cmd,
        initial_mode_cmds,
        rebalance_cmds,
        maybe_frame_tx,
        maybe_latest_frames,
        maybe_accepting_frames,
    ) = {
        let mut guard = state.write().await;
        let now_ms = now_epoch_ms();
        let hmac_valid = verify_agent_hmac(
            &guard.config.psk,
            &raw_station_id,
            &nonce,
            timestamp_ms,
            now_ms,
            AGENT_AUTH_MAX_SKEW_MS,
            &hmac_hex,
        );

        if !hmac_valid {
            (
                false,
                "Nieprawidłowy podpis HMAC lub zbyt duży dryf czasu".to_string(),
                0,
                None,
                None,
                None,
                Vec::new(),
                Vec::new(),
                None,
                None,
                None,
            )
        } else if !guard.check_and_record_nonce(&assigned_id, &nonce, timestamp_ms) {
            (
                false,
                "Powtórzony lub nieprawidłowy nonce (replay)".to_string(),
                0,
                None,
                None,
                None,
                Vec::new(),
                Vec::new(),
                None,
                None,
                None,
            )
        } else {
            let conn_id = guard.allocate_conn_id();
            let video_token = generate_random_hex(32);
            let (conn_shutdown_tx, _conn_shutdown_rx) = watch::channel(false);
            if let Some(prev_conn) = guard.agents.get(&assigned_id) {
                if let Some(ref prev_tx) = prev_conn.conn_shutdown_tx {
                    let _ = prev_tx.send(true);
                }
            }
            let fallback_idx = (guard.agents.len() as u32) + 1;
            let display_name = normalize_station_name(&raw_station_name, fallback_idx);
            let desk_slot = guard.layout.placements.get(&assigned_id).cloned();
            let prev_mac = guard
                .agents
                .get(&assigned_id)
                .map(|c| c.summary.mac_addr.clone())
                .unwrap_or_default();
            let prev_unread = guard
                .agents
                .get(&assigned_id)
                .map(|c| c.summary.unread_chat_count)
                .unwrap_or(0);
            let prev_student_name = guard
                .agents
                .get(&assigned_id)
                .map(|c| c.summary.student_name.clone())
                .unwrap_or_default();
            let prev_submitted_count = guard
                .agents
                .get(&assigned_id)
                .map(|c| c.summary.work_submitted_count)
                .unwrap_or(0);
            let is_moderator = guard.moderators.contains(&assigned_id);
            let cleaned_mac = raw_mac_addr.trim().to_ascii_uppercase();
            let final_mac = if !cleaned_mac.is_empty() && parse_mac_bytes(&cleaned_mac).is_some() {
                cleaned_mac
            } else {
                prev_mac
            };

            guard.demo_target_ids.remove(&assigned_id);
            let is_v30 = supports_v30_cockpit(&agent_version);
            let current_mode = guard.classroom_mode;
            let lock_msg = guard.classroom_lock_message.clone();

            let summary = StationSummary {
                id: assigned_id.clone(),
                name: display_name,
                hostname: hostname.clone(),
                os_user: os_user.clone(),
                ip: peer_ip.clone(),
                online: true,
                session_id: 0,
                helper_connected: false,
                locked: current_mode == ClassroomMode::Attention,
                lock_message: if current_mode == ClassroomMode::Attention {
                    lock_msg.clone()
                } else {
                    String::new()
                },
                active_window: String::new(),
                cpu_percent: 0.0,
                ram_percent: 0.0,
                ram_used_mb: 0,
                ram_total_mb: 0,
                content_blocked: current_mode == ClassroomMode::Exam,
                exam_mode: current_mode == ClassroomMode::Exam,
                hand_raised: false,
                hand_note: String::new(),
                hand_queue_pos: None,
                hand_raised_at_ms: 0,
                demo_mode: false,
                personalization_locked: true,
                file_lock_active: false,
                steps_done: 0,
                steps_total: 0,
                steps_mask: 0,
                voice_receiving: false,
                is_moderator,
                unread_chat_count: prev_unread,
                student_name: prev_student_name,
                work_submitted_count: prev_submitted_count,
                screen_blanked: false,
                mac_addr: final_mac,
                agent_version: agent_version.clone(),
                stream_mode: StreamMode::Off,
                last_seen_ms: now_ms,
                desk_slot,
            };

            guard.agents.insert(
                assigned_id.clone(),
                AgentConn {
                    conn_id,
                    video_token: Some(video_token.clone()),
                    conn_shutdown_tx: Some(conn_shutdown_tx),
                    summary,
                    cmd_tx: Some(cmd_tx.clone()),
                    input_tx: Some(input_tx.clone()),
                    demo_raw_tx: Some(demo_raw_tx),
                    demo_cursor_tx: Some(demo_cursor_tx),
                    demo_via_relay: false,
                    demo_needs_keyframe: false,
                    demo_relay_role: tablica_protocol::protocol::DemoRelayRole::Off,
                    voice_raw_tx: Some(voice_raw_tx),
                    peer_ip: peer_ip.clone(),
                },
            );
            guard.record_known_station();

            let initial_cmd = guard.desired_stream_command(&assigned_id);
            let stream_mode = match initial_cmd {
                ServerCommand::SetScreenStream { mode, .. } => mode,
                _ => StreamMode::Off,
            };

            let updated_summary = if let Some(conn) = guard.agents.get_mut(&assigned_id) {
                conn.summary.stream_mode = stream_mode;
                Some(conn.summary.clone())
            } else {
                None
            };

            // Stała kolejność blokad: state -> input_routes -> latest_frames
            guard
                .input_routes
                .write()
                .await
                .insert(assigned_id.clone(), input_tx.clone());

            if let Some(summary) = updated_summary {
                guard.emit_station_upsert(&summary);
            }

            if let Some(pending) = guard.ota_pending.get(&assigned_id).cloned() {
                if pending.conn_id != conn_id {
                    guard.ota_pending.remove(&assigned_id);
                    if agent_version.trim() == pending.target_version {
                        guard.emit_teacher_event(&TeacherWsEvent::UpdateStatus {
                            station_id: assigned_id.clone(),
                            version: agent_version.clone(),
                            stage: UpdateStage::Completed,
                            message: format!(
                                "Zaktualizowano pomyślnie do v{agent_version} i połączono ponownie."
                            ),
                        });
                    } else {
                        guard.emit_teacher_event(&TeacherWsEvent::UpdateStatus {
                            station_id: assigned_id.clone(),
                            version: pending.target_version,
                            stage: UpdateStage::Failed,
                            message: format!(
                                "Agent połączył się ponownie ze starszą wersją v{agent_version}. Sprawdź C:\\ProgramData\\TablicaLabAgent\\logs\\ota-swap.log"
                            ),
                        });
                    }
                }
            }

            if super::ota::should_auto_ota_agent(&agent_version, env!("CARGO_PKG_VERSION")) {
                tokio::spawn(super::ota::maybe_auto_ota_station(
                    state.clone(),
                    assigned_id.clone(),
                    agent_version.clone(),
                ));
            }

            let rebalance_cmds = guard.maybe_rebalance_grid_streams(Some(&assigned_id));
            let send_stream =
                if guard.active_teacher_video > 0 || guard.is_watched_by_moderator(&assigned_id) {
                    Some(initial_cmd)
                } else {
                    None
                };
            let initial_steps_cmd = if supports_v26_classroom_features(&agent_version)
                && guard.lesson_steps.active
                && !guard.lesson_steps.steps.is_empty()
            {
                Some(ServerCommand::SetLessonSteps {
                    config: guard.lesson_steps.clone(),
                })
            } else {
                None
            };
            let mut initial_mode_cmds = Vec::new();
            if is_moderator && supports_v31_moderator_features(&agent_version) {
                if let Some(panel_url) = super::moderator::issue_moderator_panel_url(
                    &guard.config.session_secret,
                    &assigned_id,
                ) {
                    initial_mode_cmds.push(ServerCommand::SetModeratorStatus {
                        active: true,
                        panel_url: Some(panel_url),
                        open_now: false,
                    });
                }
            }
            match current_mode {
                ClassroomMode::Attention => {
                    initial_mode_cmds.push(ServerCommand::SetLockScreen {
                        active: true,
                        message: lock_msg,
                        soft_pause: true,
                        grace_secs: 0,
                    });
                    if is_v30 {
                        initial_mode_cmds.push(ServerCommand::SetAudioMute { muted: true });
                    }
                }
                ClassroomMode::Exam => {
                    if is_v30 {
                        initial_mode_cmds.push(ServerCommand::SetExamMode { active: true });
                        initial_mode_cmds.push(ServerCommand::SetAudioMute { muted: true });
                    } else {
                        if supports_native_content_block(&agent_version) {
                            initial_mode_cmds.push(ServerCommand::SetContentBlock { active: true });
                        }
                        initial_mode_cmds.push(ServerCommand::RunShell {
                            request_id: Uuid::new_v4().to_string(),
                            context: ExecContext::System,
                            shell: ShellKind::PowerShell,
                            script: super::policies::build_exam_mode_system_script(true),
                            timeout_secs: 25,
                        });
                    }
                }
                ClassroomMode::Work | ClassroomMode::Demo => {}
            }
            if supports_v41_features(&agent_version) {
                let timer_snap = guard.current_timer_snapshot();
                if timer_snap.active {
                    initial_mode_cmds.push(ServerCommand::SetLessonTimer {
                        active: true,
                        label: timer_snap.label,
                        remaining_secs: timer_snap.remaining_secs,
                        paused: timer_snap.paused,
                        duration_secs: timer_snap.duration_secs,
                    });
                }
                if let Some(ref poll) = guard.active_poll {
                    if poll.active && !poll.responses.contains_key(&assigned_id) {
                        initial_mode_cmds.push(ServerCommand::SetPoll {
                            poll: poll.to_prompt(),
                        });
                    }
                }
            }
            (
                true,
                "OK".to_string(),
                conn_id,
                Some(video_token),
                send_stream,
                initial_steps_cmd,
                initial_mode_cmds,
                rebalance_cmds,
                Some(guard.frame_tx.clone()),
                Some(guard.latest_frames.clone()),
                Some(guard.accepting_frames.clone()),
            )
        }
    };

    if !auth_ok {
        tracing::warn!(station_id = %raw_station_id, %peer_ip, %reason, "Odrzucono uwierzytelnienie agenta");
        let _ = send_agent_command_ws(
            &mut ws_tx,
            &ServerCommand::AuthResult {
                accepted: false,
                reason,
                assigned_id: String::new(),
                video_token: None,
            },
        )
        .await;
        return;
    }

    if !rebalance_cmds.is_empty() {
        dispatch_commands(rebalance_cmds).await;
    }

    let Some(frame_tx) = maybe_frame_tx else {
        cleanup_agent_conn(&state, &assigned_id, conn_id).await;
        return;
    };
    let Some(latest_frames) = maybe_latest_frames else {
        cleanup_agent_conn(&state, &assigned_id, conn_id).await;
        return;
    };
    let Some(accepting_frames) = maybe_accepting_frames else {
        cleanup_agent_conn(&state, &assigned_id, conn_id).await;
        return;
    };

    tracing::info!(
        station_id = %assigned_id,
        %peer_ip,
        agent_version = %agent_version,
        "Agent połączony i uwierzytelniony"
    );

    if !send_agent_command_ws(
        &mut ws_tx,
        &ServerCommand::AuthResult {
            accepted: true,
            reason,
            assigned_id: assigned_id.clone(),
            video_token,
        },
    )
    .await
    {
        cleanup_agent_conn(&state, &assigned_id, conn_id).await;
        return;
    }

    if let Some(stream_cmd) = initial_stream_cmd {
        if !send_agent_command_ws(&mut ws_tx, &stream_cmd).await {
            cleanup_agent_conn(&state, &assigned_id, conn_id).await;
            return;
        }
    }

    if let Some(steps_cmd) = initial_steps_cmd {
        if !send_agent_command_ws(&mut ws_tx, &steps_cmd).await {
            cleanup_agent_conn(&state, &assigned_id, conn_id).await;
            return;
        }
    }

    for mode_cmd in initial_mode_cmds {
        if !send_agent_command_ws(&mut ws_tx, &mode_cmd).await {
            cleanup_agent_conn(&state, &assigned_id, conn_id).await;
            return;
        }
    }

    let mut ping_ticker = interval(Duration::from_secs(25));
    ping_ticker.tick().await;
    let mut ping_seq: u64 = 1;
    let mut last_agent_rx = tokio::time::Instant::now();
    const AGENT_IDLE_TIMEOUT_SECS: u64 = 75;

    loop {
        tokio::select! {
            biased;
            maybe_input = input_rx.recv() => {
                let Some(cmd) = maybe_input else {
                    break;
                };
                if !send_agent_command_ws(&mut ws_tx, &cmd).await {
                    break;
                }
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                if !send_agent_command_ws(&mut ws_tx, &cmd).await {
                    break;
                }
            }
            changed_res = demo_cursor_rx.changed() => {
                if changed_res.is_ok() {
                    let maybe_cursor = demo_cursor_rx.borrow_and_update().clone();
                    if let Some(raw_bytes) = maybe_cursor {
                        if !send_raw_msgpack_ws(&mut ws_tx, &raw_bytes).await {
                            break;
                        }
                    }
                }
            }
            maybe_demo = demo_raw_rx.recv() => {
                let Some(raw_bytes) = maybe_demo else {
                    break;
                };
                if !send_raw_msgpack_ws(&mut ws_tx, &raw_bytes).await {
                    break;
                }
            }
            maybe_voice = voice_raw_rx.recv() => {
                let Some(raw_bytes) = maybe_voice else {
                    break;
                };
                if !send_raw_msgpack_ws(&mut ws_tx, &raw_bytes).await {
                    break;
                }
            }
            maybe_ws = ws_rx.next() => {
                match maybe_ws {
                    Some(Ok(Message::Binary(bytes))) => {
                        last_agent_rx = tokio::time::Instant::now();
                        match decode_msgpack::<AgentMessage>(&bytes) {
                            Ok(msg) => {
                                handle_agent_message(
                                    &state,
                                    &latest_frames,
                                    &frame_tx,
                                    &accepting_frames,
                                    &assigned_id,
                                    msg,
                                )
                                .await;
                            }
                            Err(err) => {
                                tracing::warn!(station_id = %assigned_id, error = %err, "Błąd dekodowania ramki agenta");
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        last_agent_rx = tokio::time::Instant::now();
                        if !matches!(
                            timeout(Duration::from_secs(10), ws_tx.send(Message::Pong(payload)))
                                .await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_agent_rx = tokio::time::Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(err)) => {
                        tracing::debug!(station_id = %assigned_id, error = %err, "Rozłączono gniazdo agenta");
                        break;
                    }
                    _ => {}
                }
            }
            _ = ping_ticker.tick() => {
                if last_agent_rx.elapsed() >= Duration::from_secs(AGENT_IDLE_TIMEOUT_SECS) {
                    tracing::warn!(station_id = %assigned_id, "Przekroczono limit bezczynności WebSocket agenta (75s)");
                    break;
                }
                let cmd = ServerCommand::Ping { seq: ping_seq };
                ping_seq = ping_seq.wrapping_add(1);
                if !send_agent_command_ws(&mut ws_tx, &cmd).await {
                    break;
                }
            }
        }
    }

    cleanup_agent_conn(&state, &assigned_id, conn_id).await;
    tracing::info!(station_id = %assigned_id, "Agent rozłączony");
}

pub(super) async fn cleanup_agent_conn(state: &SharedState, station_id: &str, conn_id: u64) {
    let rebalance_cmds = {
        let mut guard = state.write().await;
        let mut went_offline = false;
        let mut updated_summary = None;

        if let Some(conn) = guard.agents.get_mut(station_id) {
            if conn.conn_id == conn_id {
                conn.summary.online = false;
                conn.summary.helper_connected = false;
                conn.summary.screen_blanked = false;
                conn.summary.hand_raised = false;
                conn.summary.hand_note.clear();
                conn.summary.hand_queue_pos = None;
                conn.summary.hand_raised_at_ms = 0;
                conn.summary.demo_mode = false;
                conn.summary.voice_receiving = false;
                conn.summary.stream_mode = StreamMode::Off;
                conn.cmd_tx = None;
                conn.input_tx = None;
                conn.video_token = None;
                if let Some(shutdown_tx) = conn.conn_shutdown_tx.take() {
                    let _ = shutdown_tx.send(true);
                }
                conn.demo_raw_tx = None;
                conn.demo_cursor_tx = None;
                conn.demo_via_relay = false;
                conn.demo_needs_keyframe = false;
                conn.demo_relay_role = tablica_protocol::protocol::DemoRelayRole::Off;
                conn.voice_raw_tx = None;
                went_offline = true;
                updated_summary = Some(conn.summary.clone());
            }
        }
        if went_offline {
            guard.demo_target_ids.remove(station_id);
            guard.voice_target_ids.remove(station_id);
            guard.voice_active = guard.agents.values().any(|c| c.summary.voice_receiving);
            if guard.demo_active && guard.demo_target_ids.is_empty() {
                guard.demo_active = false;
                guard.demo_latest_keyframe_ws = None;
                guard.demo_session_token.clear();
                if let Some(stop_tx) = guard.demo_stop_tx.take() {
                    let _ = stop_tx.send(true);
                }
            }
        }

        if went_offline {
            // Stała kolejność blokad: state -> input_routes -> latest_frames
            guard.input_routes.write().await.remove(station_id);
            guard.latest_frames.write().await.remove(station_id);
            guard.emit_teacher_event(&TeacherWsEvent::StationOffline {
                station_id: station_id.to_string(),
            });
            guard.emit_moderator_event(&serde_json::json!({
                "type": "station_offline",
                "station_id": station_id,
            }));
            if let Some(summary) = updated_summary {
                guard.emit_station_upsert(&summary);
            }
            let (queue_cmds, queue_upserts) = guard.recompute_hand_queue();
            for q_summary in queue_upserts {
                guard.emit_station_upsert(&q_summary);
            }
            let mut cmds = guard.maybe_rebalance_grid_streams(None);
            cmds.extend(queue_cmds);
            cmds
        } else {
            Vec::new()
        }
    };

    if !rebalance_cmds.is_empty() {
        dispatch_commands(rebalance_cmds).await;
    }
}

pub(super) async fn handle_agent_message(
    state: &SharedState,
    latest_frames: &Arc<RwLock<HashMap<String, StoredFrame>>>,
    frame_tx: &broadcast::Sender<Bytes>,
    accepting_frames: &Arc<AtomicBool>,
    station_id: &str,
    msg: AgentMessage,
) {
    match msg {
        AgentMessage::Telemetry {
            session_id,
            os_user,
            helper_connected,
            locked,
            active_window,
            cpu_percent,
            ram_percent,
            ram_used_mb,
            ram_total_mb,
            content_blocked,
            hand_raised,
            hand_note,
            personalization_locked,
            file_lock_active,
            steps_done,
            steps_total,
            steps_mask,
            exam_mode,
            screen_blanked,
        } => {
            let clean_hand_note: String = hand_note
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(180)
                .collect();
            let mut queue_cmds = Vec::new();
            let mut snapshot = None;
            {
                let mut guard = state.write().await;
                let mut hand_changed = false;
                if let Some(conn) = guard.agents.get_mut(station_id) {
                    conn.summary.session_id = session_id;
                    conn.summary.os_user = os_user;
                    conn.summary.helper_connected = helper_connected;
                    conn.summary.screen_blanked = helper_connected && screen_blanked;
                    conn.summary.locked = locked;
                    conn.summary.active_window = active_window;
                    conn.summary.cpu_percent = cpu_percent;
                    conn.summary.ram_percent = ram_percent;
                    conn.summary.ram_used_mb = ram_used_mb;
                    conn.summary.ram_total_mb = ram_total_mb;
                    conn.summary.content_blocked = content_blocked;
                    if supports_v30_cockpit(&conn.summary.agent_version) {
                        conn.summary.exam_mode = content_blocked && exam_mode;
                    } else if !content_blocked {
                        conn.summary.exam_mode = false;
                    }
                    let next_raised = helper_connected && hand_raised;
                    let prev_raised = conn.summary.hand_raised;
                    if next_raised != prev_raised {
                        hand_changed = true;
                    }
                    conn.summary.hand_raised = next_raised;
                    if next_raised {
                        if !prev_raised || conn.summary.hand_raised_at_ms == 0 {
                            conn.summary.hand_raised_at_ms = now_epoch_ms();
                        }
                        conn.summary.hand_note = clean_hand_note;
                    } else {
                        conn.summary.hand_note.clear();
                        conn.summary.hand_queue_pos = None;
                        conn.summary.hand_raised_at_ms = 0;
                    }
                    if supports_v26_classroom_features(&conn.summary.agent_version) {
                        conn.summary.personalization_locked = personalization_locked;
                    }
                    if supports_v27_system_lockdown(&conn.summary.agent_version) {
                        conn.summary.file_lock_active = file_lock_active;
                    }
                    if helper_connected {
                        conn.summary.steps_done = steps_done;
                        conn.summary.steps_total = steps_total;
                        conn.summary.steps_mask = steps_mask;
                    } else {
                        conn.summary.steps_done = 0;
                        conn.summary.steps_total = 0;
                        conn.summary.steps_mask = 0;
                    }
                    conn.summary.last_seen_ms = now_epoch_ms();
                    snapshot = Some(conn.summary.clone());
                }
                if hand_changed {
                    let (q_cmds, q_upserts) = guard.recompute_hand_queue();
                    queue_cmds = q_cmds;
                    // Odśwież snapshot po przeliczeniu pozycji kolejki, jeśli był obecny
                    if let Some(conn) = guard.agents.get(station_id) {
                        snapshot = Some(conn.summary.clone());
                    }
                    for q_summary in q_upserts {
                        if q_summary.id != station_id {
                            guard.emit_station_upsert(&q_summary);
                        }
                    }
                }
                if let Some(summary) = snapshot {
                    guard.emit_station_upsert(&summary);
                }
            }
            if !queue_cmds.is_empty() {
                dispatch_commands(queue_cmds).await;
            }
        }
        AgentMessage::ScreenFrame {
            width,
            height,
            format,
            is_keyframe,
            bytes,
        } => {
            let sink = VideoFrameSink {
                latest_frames,
                frame_tx,
                accepting_frames,
            };
            process_incoming_video_frame(
                &sink,
                IncomingVideoFrame {
                    station_id,
                    width,
                    height,
                    format,
                    is_keyframe,
                    bytes: &bytes,
                },
            )
            .await;
        }
        AgentMessage::ShellOutput {
            request_id,
            stream,
            chunk,
            finished,
            exit_code,
        } => {
            if request_id.starts_with("ota_rescue_") {
                if !chunk.trim().is_empty() {
                    tracing::debug!(
                        station_id = %station_id,
                        request_id = %request_id,
                        stream = ?stream,
                        output = %chunk.trim(),
                        "Wyjście awaryjnej podmiany OTA v2.0.0"
                    );
                }
                if finished && exit_code != Some(0) {
                    let mut guard = state.write().await;
                    let version = guard
                        .ota_pending
                        .remove(station_id)
                        .map(|p| p.target_version)
                        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
                    let code_str = exit_code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "?".to_string());
                    guard.emit_teacher_event(&TeacherWsEvent::UpdateStatus {
                        station_id: station_id.to_string(),
                        version,
                        stage: UpdateStage::Failed,
                        message: format!(
                            "Awaryjna podmiana OTA nie powiodła się (kod wyjścia {code_str})."
                        ),
                    });
                }
                return;
            }
            let guard = state.read().await;
            guard.emit_teacher_event(&TeacherWsEvent::ShellOutput {
                station_id: station_id.to_string(),
                request_id,
                stream,
                chunk,
                finished,
                exit_code,
            });
        }
        AgentMessage::FileTransferStatus {
            request_id,
            ok,
            saved_path,
            error,
        } => {
            let guard = state.read().await;
            guard.emit_teacher_event(&TeacherWsEvent::FileTransferStatus {
                station_id: station_id.to_string(),
                request_id,
                ok,
                saved_path,
                error,
            });
        }
        AgentMessage::CollectedFiles {
            request_id,
            batch_folder,
            files,
            error,
        } => {
            let (collected_dir, station_name, student_name) = {
                let guard = state.read().await;
                let (name, student) = guard
                    .agents
                    .get(station_id)
                    .map(|c| (c.summary.name.clone(), c.summary.student_name.clone()))
                    .unwrap_or_else(|| (station_id.to_string(), String::new()));
                (guard.paths.collected_dir.clone(), name, student)
            };

            let save_res = files::save_collected_batch_files_with_student(
                &collected_dir,
                &batch_folder,
                &station_name,
                &student_name,
                files,
            )
            .await;

            let mut guard = state.write().await;
            guard.refresh_collected_batches();

            match save_res {
                Ok((safe_batch, saved_files)) => {
                    guard.emit_teacher_event(&TeacherWsEvent::CollectedFiles {
                        station_id: station_id.to_string(),
                        request_id,
                        batch_folder: safe_batch,
                        saved_files,
                        error,
                    });
                }
                Err(save_err) => {
                    tracing::error!(station_id = %station_id, error = %save_err, "Błąd zapisu zebranych plików");
                    guard.emit_teacher_event(&TeacherWsEvent::CollectedFiles {
                        station_id: station_id.to_string(),
                        request_id,
                        batch_folder,
                        saved_files: Vec::new(),
                        error: Some(save_err.to_string()),
                    });
                }
            }
        }
        AgentMessage::UpdateStatus {
            version,
            stage,
            message,
        } => {
            let rescue_task = {
                let mut guard = state.write().await;
                guard.emit_teacher_event(&TeacherWsEvent::UpdateStatus {
                    station_id: station_id.to_string(),
                    version: version.clone(),
                    stage,
                    message,
                });

                if stage == UpdateStage::Failed {
                    guard.ota_pending.remove(station_id);
                    None
                } else if stage == UpdateStage::Restarting {
                    let active_conn_id = guard.agents.get(station_id).map(|c| c.conn_id);
                    if let (Some(curr_conn_id), Some(pending)) =
                        (active_conn_id, guard.ota_pending.get_mut(station_id))
                    {
                        if pending.conn_id == curr_conn_id
                            && !pending.rescue_dispatched
                            && !pending.expected_sha256.is_empty()
                        {
                            pending.rescue_dispatched = true;
                            let delay_ms = if pending.is_legacy_v200 { 2500 } else { 8000 };
                            Some((
                                curr_conn_id,
                                pending.target_version.clone(),
                                pending.expected_sha256.clone(),
                                delay_ms,
                            ))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            if let Some((old_conn_id, target_version, expected_sha256, delay_ms)) = rescue_task {
                let state_clone = state.clone();
                let sid = station_id.to_string();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    let maybe_cmd_tx = {
                        let guard = state_clone.read().await;
                        let pending_ok = guard
                            .ota_pending
                            .get(&sid)
                            .map(|p| p.conn_id == old_conn_id)
                            .unwrap_or(false);
                        if !pending_ok {
                            None
                        } else {
                            guard.agents.get(&sid).and_then(|conn| {
                                if conn.summary.online && conn.conn_id == old_conn_id {
                                    conn.cmd_tx.clone()
                                } else {
                                    None
                                }
                            })
                        }
                    };

                    let Some(cmd_tx) = maybe_cmd_tx else {
                        return;
                    };
                    let Some(script) = build_legacy_v200_ota_rescue_script(&expected_sha256) else {
                        return;
                    };

                    let cmd = ServerCommand::RunShell {
                        request_id: format!("ota_rescue_{}", Uuid::new_v4()),
                        context: ExecContext::System,
                        shell: ShellKind::PowerShell,
                        script,
                        timeout_secs: 30,
                    };
                    if cmd_tx.send(cmd).await.is_ok() {
                        tracing::info!(
                            station_id = %sid,
                            target_version = %target_version,
                            "Wysłano automatyczną awaryjną podmianę OTA przez Harmonogram Zadań (SYSTEM)"
                        );
                        let guard = state_clone.read().await;
                        guard.emit_teacher_event(&TeacherWsEvent::UpdateStatus {
                            station_id: sid,
                            version: target_version,
                            stage: UpdateStage::Restarting,
                            message: "Agent nie zrestartował się automatycznie — uruchamianie niezawodnej podmiany przez Harmonogram Zadań (SYSTEM)...".to_string(),
                        });
                    }
                });
            }
        }
        AgentMessage::DemoRelayState {
            via_relay,
            active_peers,
        } => {
            let immediate_kf = {
                let mut guard = state.write().await;
                let mut resend_kf = None;
                let demo_active = guard.demo_active;
                let latest_kf = guard.demo_latest_keyframe_ws.clone();
                if let Some(conn) = guard.agents.get_mut(station_id) {
                    conn.summary.last_seen_ms = now_epoch_ms();
                    let was_via_relay = conn.demo_via_relay;
                    conn.demo_via_relay = via_relay;
                    tracing::debug!(
                        station_id = %station_id,
                        via_relay,
                        active_peers,
                        "Raport stanu Demo Relay LAN"
                    );
                    if !via_relay
                        && demo_active
                        && conn.summary.demo_mode
                        && (was_via_relay
                            || conn.demo_relay_role
                                == tablica_protocol::protocol::DemoRelayRole::Leaf)
                    {
                        conn.demo_needs_keyframe = true;
                        conn.demo_relay_role = tablica_protocol::protocol::DemoRelayRole::Direct;
                        if let (Some(tx), Some(kf)) = (conn.demo_raw_tx.as_ref(), latest_kf) {
                            resend_kf = Some((tx.clone(), kf));
                        }
                    }
                }
                resend_kf
            };
            if let Some((tx, kf)) = immediate_kf {
                let _ = tx.try_send(kf);
            }
        }
        AgentMessage::StudentChatMessage { text } => {
            let clean = tablica_protocol::model::sanitize_chat_text(&text);
            if clean.is_empty() {
                return;
            }
            let mut guard = state.write().await;
            let sender_name = guard
                .agents
                .get(station_id)
                .map(|c| c.summary.name.clone())
                .unwrap_or_else(|| station_id.to_string());
            let msg = tablica_protocol::model::ChatMessage {
                id: Uuid::new_v4().to_string(),
                station_id: station_id.to_string(),
                sender_role: tablica_protocol::model::ChatSenderRole::Student,
                sender_id: station_id.to_string(),
                sender_name,
                text: clean,
                timestamp_ms: now_epoch_ms(),
            };
            guard.push_chat_message(msg);
        }
        AgentMessage::StudentPollVote { poll_id, option_id } => {
            let mut guard = state.write().await;
            let updated_poll = if let Some(ref mut poll) = guard.active_poll {
                if poll.active
                    && poll.id == poll_id
                    && poll.options.iter().any(|o| o.id == option_id)
                {
                    poll.responses.insert(station_id.to_string(), option_id);
                    Some(poll.clone())
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(poll) = updated_poll {
                guard.emit_teacher_event(&TeacherWsEvent::PollUpdated { poll: Some(poll) });
            }
        }
        AgentMessage::StudentCheckin { student_name } => {
            let clean = tablica_protocol::model::sanitize_student_name(&student_name);
            let mut guard = state.write().await;
            if let Some(conn) = guard.agents.get_mut(station_id) {
                conn.summary.student_name = clean;
                conn.summary.last_seen_ms = now_epoch_ms();
                let summary = conn.summary.clone();
                guard.emit_station_upsert(&summary);
            }
        }
        AgentMessage::StudentWorkSubmit { file_name, bytes } => {
            if bytes.is_empty() || bytes.len() > tablica_protocol::MAX_STUDENT_SUBMIT_BYTES {
                tracing::warn!(
                    station_id = %station_id,
                    len = bytes.len(),
                    "Odrzucono samodzielne oddanie pracy o nieprawidłowym rozmiarze"
                );
                return;
            }
            let clean_name = sanitize_file_name(&file_name, "praca.bin");
            let batch_folder = format!("Oddane_{}", chrono::Local::now().format("%Y-%m-%d"));
            let (collected_dir, station_name, student_name) = {
                let guard = state.read().await;
                let (name, student) = guard
                    .agents
                    .get(station_id)
                    .map(|c| (c.summary.name.clone(), c.summary.student_name.clone()))
                    .unwrap_or_else(|| (station_id.to_string(), String::new()));
                (guard.paths.collected_dir.clone(), name, student)
            };

            let entry = tablica_protocol::protocol::CollectedFileEntry {
                relative_path: clean_name.clone(),
                bytes,
            };
            let save_res = files::save_collected_batch_files_with_student(
                &collected_dir,
                &batch_folder,
                &station_name,
                &student_name,
                vec![entry],
            )
            .await;

            let maybe_ack = {
                let mut guard = state.write().await;
                guard.refresh_collected_batches();
                match save_res {
                    Ok((safe_batch, saved_files)) => {
                        let cmd_tx = if let Some(conn) = guard.agents.get_mut(station_id) {
                            conn.summary.work_submitted_count =
                                conn.summary.work_submitted_count.saturating_add(1);
                            conn.summary.last_seen_ms = now_epoch_ms();
                            let summary = conn.summary.clone();
                            let tx = conn.cmd_tx.clone();
                            guard.emit_station_upsert(&summary);
                            tx
                        } else {
                            None
                        };
                        guard.emit_teacher_event(&TeacherWsEvent::CollectedFiles {
                            station_id: station_id.to_string(),
                            request_id: format!("submit_{}", Uuid::new_v4()),
                            batch_folder: safe_batch,
                            saved_files,
                            error: None,
                        });
                        cmd_tx.map(|tx| {
                            (
                                tx,
                                ServerCommand::ShowMessage {
                                    message: format!(
                                        "Praca \"{}\" została oddana nauczycielowi!",
                                        clean_name
                                    ),
                                    duration_secs: 6,
                                },
                            )
                        })
                    }
                    Err(err) => {
                        tracing::error!(station_id = %station_id, error = %err, "Błąd zapisu oddanej pracy ucznia");
                        None
                    }
                }
            };
            if let Some((tx, cmd)) = maybe_ack {
                dispatch_commands(vec![(tx, cmd)]).await;
            }
        }
        AgentMessage::Pong { .. } => {
            let mut guard = state.write().await;
            if let Some(conn) = guard.agents.get_mut(station_id) {
                conn.summary.last_seen_ms = now_epoch_ms();
            }
        }
        AgentMessage::Auth { .. } | AgentMessage::VideoAuth { .. } => {
            tracing::warn!(station_id = %station_id, "Zignorowano komunikat autoryzacji na aktywnym gnieździe");
        }
    }
}

struct VideoFrameSink<'a> {
    latest_frames: &'a Arc<RwLock<HashMap<String, StoredFrame>>>,
    frame_tx: &'a broadcast::Sender<Bytes>,
    accepting_frames: &'a Arc<AtomicBool>,
}

struct IncomingVideoFrame<'a> {
    station_id: &'a str,
    width: u32,
    height: u32,
    format: ImageFormat,
    is_keyframe: bool,
    bytes: &'a [u8],
}

async fn process_incoming_video_frame(sink: &VideoFrameSink<'_>, frame: IncomingVideoFrame<'_>) {
    if !sink.accepting_frames.load(Ordering::Relaxed) || sink.frame_tx.receiver_count() == 0 {
        return;
    }
    if let Some(packet) = encode_teacher_binary_frame(
        frame.station_id,
        frame.width,
        frame.height,
        frame.format,
        frame.is_keyframe,
        frame.bytes,
    ) {
        if frame.format != ImageFormat::TileDelta {
            let stored = StoredFrame {
                width: frame.width,
                height: frame.height,
                format: frame.format,
                is_keyframe: frame.is_keyframe,
                packet: packet.clone(),
                timestamp_ms: now_epoch_ms(),
            };
            sink.latest_frames
                .write()
                .await
                .insert(frame.station_id.to_string(), stored);
        }
        let _ = sink.frame_tx.send(packet);
    }
}

pub(super) async fn handle_agent_video_socket(
    socket: WebSocket,
    state: SharedState,
    peer_ip: String,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();

    let first_msg = timeout(Duration::from_secs(AGENT_AUTH_TIMEOUT_SECS), ws_rx.next()).await;
    let auth_bytes = match first_msg {
        Ok(Some(Ok(Message::Binary(data)))) => data,
        _ => {
            let _ = send_agent_command_ws(
                &mut ws_tx,
                &ServerCommand::AuthResult {
                    accepted: false,
                    reason: "Oczekiwano ramki binarnej VideoAuth".to_string(),
                    assigned_id: String::new(),
                    video_token: None,
                },
            )
            .await;
            return;
        }
    };

    let (raw_station_id, raw_video_token) = match decode_msgpack::<AgentMessage>(&auth_bytes) {
        Ok(AgentMessage::VideoAuth {
            station_id,
            video_token,
        }) => (station_id, video_token),
        _ => {
            let _ = send_agent_command_ws(
                &mut ws_tx,
                &ServerCommand::AuthResult {
                    accepted: false,
                    reason: "Pierwszy komunikat musi być AgentMessage::VideoAuth".to_string(),
                    assigned_id: String::new(),
                    video_token: None,
                },
            )
            .await;
            return;
        }
    };

    let clean_sid = sanitize_station_id(&raw_station_id);
    let clean_tok = raw_video_token.trim();

    let verified = if clean_sid.is_empty() || clean_tok.is_empty() {
        None
    } else {
        let guard = state.read().await;
        guard.agents.get(&clean_sid).and_then(|conn| {
            let token_ok = conn.summary.online
                && conn.video_token.as_deref().is_some_and(|expected| {
                    constant_time_eq(expected.as_bytes(), clean_tok.as_bytes())
                });
            if !token_ok {
                return None;
            }
            let shutdown_rx = conn.conn_shutdown_tx.as_ref().map(|tx| tx.subscribe())?;
            Some((
                conn.conn_id,
                shutdown_rx,
                guard.frame_tx.clone(),
                guard.latest_frames.clone(),
                guard.accepting_frames.clone(),
            ))
        })
    };

    let Some((conn_id, mut conn_shutdown_rx, frame_tx, latest_frames, accepting_frames)) = verified
    else {
        tracing::warn!(
            station_id = %raw_station_id,
            %peer_ip,
            "Odrzucono autoryzację kanału wideo /ws/agent/video"
        );
        let _ = send_agent_command_ws(
            &mut ws_tx,
            &ServerCommand::AuthResult {
                accepted: false,
                reason: "Nieprawidłowy lub wygasły video_token".to_string(),
                assigned_id: String::new(),
                video_token: None,
            },
        )
        .await;
        return;
    };

    if !send_agent_command_ws(
        &mut ws_tx,
        &ServerCommand::AuthResult {
            accepted: true,
            reason: "OK".to_string(),
            assigned_id: clean_sid.clone(),
            video_token: None,
        },
    )
    .await
    {
        return;
    }

    tracing::debug!(
        station_id = %clean_sid,
        conn_id,
        %peer_ip,
        "Kanał wideo /ws/agent/video połączony"
    );

    let mut ping_ticker = interval(Duration::from_secs(25));
    ping_ticker.tick().await;
    let mut last_rx = tokio::time::Instant::now();
    const VIDEO_IDLE_TIMEOUT_SECS: u64 = 75;

    loop {
        tokio::select! {
            biased;
            shutdown_res = conn_shutdown_rx.changed() => {
                if shutdown_res.is_err() || *conn_shutdown_rx.borrow() {
                    break;
                }
            }
            maybe_ws = ws_rx.next() => {
                match maybe_ws {
                    Some(Ok(Message::Binary(bytes))) => {
                        last_rx = tokio::time::Instant::now();
                        if bytes.first().copied() == Some(AGENT_VIDEO_FRAME_MAGIC) {
                            if !accepting_frames.load(Ordering::Relaxed)
                                || frame_tx.receiver_count() == 0
                            {
                                continue;
                            }
                            if let Some(frame) = decode_agent_binary_frame(&bytes) {
                                let sink = VideoFrameSink {
                                    latest_frames: &latest_frames,
                                    frame_tx: &frame_tx,
                                    accepting_frames: &accepting_frames,
                                };
                                process_incoming_video_frame(
                                    &sink,
                                    IncomingVideoFrame {
                                        station_id: &clean_sid,
                                        width: frame.width,
                                        height: frame.height,
                                        format: frame.format,
                                        is_keyframe: frame.is_keyframe,
                                        bytes: frame.payload,
                                    },
                                )
                                .await;
                            } else {
                                tracing::warn!(
                                    station_id = %clean_sid,
                                    len = bytes.len(),
                                    "Nieprawidłowa binarna ramka wideo 0x02 na /ws/agent/video"
                                );
                            }
                        } else {
                            tracing::debug!(
                                station_id = %clean_sid,
                                magic = ?bytes.first(),
                                "Zignorowano nieobsługiwaną ramkę binarną na /ws/agent/video"
                            );
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        last_rx = tokio::time::Instant::now();
                        if !matches!(
                            timeout(Duration::from_secs(10), ws_tx.send(Message::Pong(payload)))
                                .await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_rx = tokio::time::Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(err)) => {
                        tracing::debug!(station_id = %clean_sid, error = %err, "Rozłączono kanał wideo agenta");
                        break;
                    }
                    _ => {}
                }
            }
            _ = ping_ticker.tick() => {
                if last_rx.elapsed() >= Duration::from_secs(VIDEO_IDLE_TIMEOUT_SECS) {
                    tracing::warn!(station_id = %clean_sid, "Przekroczono limit bezczynności /ws/agent/video (75s)");
                    break;
                }
                if !matches!(
                    timeout(Duration::from_secs(10), ws_tx.send(Message::Ping(Vec::new()))).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        }
    }

    tracing::debug!(station_id = %clean_sid, conn_id, "Kanał wideo /ws/agent/video rozłączony");
}
