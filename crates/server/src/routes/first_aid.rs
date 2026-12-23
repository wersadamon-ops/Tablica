use super::*;
use tablica_protocol::ws_events::FirstAidProgram;

#[derive(Deserialize)]
pub(super) struct SetFirstAidProgramReq {
    active_program: FirstAidProgram,
}

#[derive(Deserialize)]
pub(super) struct FirstAidHelpReq {
    #[serde(default)]
    station_name: String,
    #[serde(default)]
    symptom_id: String,
    symptom_label: String,
    #[serde(default)]
    program: String,
}

/// Publiczny stan modułu „Wizualne Pogotowie” dla panelu ucznia i nauczyciela.
pub(super) async fn get_first_aid_state(
    State(state): State<SharedState>,
) -> Json<serde_json::Value> {
    let guard = state.read().await;
    Json(json!({
        "ok": true,
        "active_program": guard.first_aid_program,
        "assistant_available": guard.paths.has_student_assistant_binary(),
    }))
}

/// Zmienia aktywny filtr programu w module „Wizualne Pogotowie” (wyłącznie nauczyciel).
pub(super) async fn post_first_aid_program(
    State(state): State<SharedState>,
    Json(req): Json<SetFirstAidProgramReq>,
) -> Json<serde_json::Value> {
    let mut guard = state.write().await;
    guard.first_aid_program = req.active_program;
    guard.emit_teacher_event(&TeacherWsEvent::FirstAidStateUpdated {
        active_program: req.active_program,
    });
    Json(json!({
        "ok": true,
        "active_program": req.active_program,
    }))
}

/// Pobiera gotową binarkę `AsystentUcznia.exe` (osadzoną lub z katalogu dystrybucyjnego).
pub(super) async fn get_first_aid_download_assistant(
    State(state): State<SharedState>,
) -> Result<Response, ApiErr> {
    let paths = {
        let guard = state.read().await;
        guard.paths.clone()
    };
    let Some(bytes) = paths.load_student_assistant_bytes() else {
        return Err(err_json(
            StatusCode::NOT_FOUND,
            "Plik AsystentUcznia.exe nie jest dostępny w tej kompilacji serwera.",
        ));
    };

    let mut resp = (StatusCode::OK, bytes).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.microsoft.portable-executable"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"AsystentUcznia.exe\""),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

/// Zgłoszenie problemu z „Wizualnego Pogotowia” ucznia do kolejki podniesionych rąk nauczyciela.
pub(super) async fn post_first_aid_help(
    State(state): State<SharedState>,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Json(req): Json<FirstAidHelpReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let clean_label: String = req
        .symptom_label
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    if clean_label.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Opis problemu nie może być pusty.",
        ));
    }
    let clean_program: String = req
        .program
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(24)
        .collect();
    let clean_symptom_id: String = req
        .symptom_id
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect();
    let peer_ip = connect_info
        .map(|ci| ci.0.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let clean_req_name: String = req
        .station_name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect();

    let note = if clean_program.is_empty() || clean_program.eq_ignore_ascii_case("all") {
        format!("Pogotowie: {clean_label}")
    } else {
        format!("Pogotowie ({clean_program}): {clean_label}")
    };

    let (station_id, station_name, queue_pos, queue_cmds) = {
        let mut guard = state.write().await;

        let matched_id = if !clean_req_name.is_empty() {
            let norm_req = sanitize_station_id(&clean_req_name);
            guard
                .agents
                .iter()
                .find(|(id, c)| {
                    *id == &norm_req
                        || c.summary.name.eq_ignore_ascii_case(&clean_req_name)
                        || c.summary.hostname.eq_ignore_ascii_case(&clean_req_name)
                })
                .map(|(id, _)| id.clone())
        } else {
            None
        }
        .or_else(|| {
            guard
                .agents
                .iter()
                .filter(|(_, c)| c.summary.ip == peer_ip)
                .max_by_key(|(_, c)| (c.summary.online, c.summary.last_seen_ms))
                .map(|(id, _)| id.clone())
        });

        let target_id = if let Some(existing_id) = matched_id {
            if let Some(conn) = guard.agents.get_mut(&existing_id) {
                conn.summary.online = true;
                conn.summary.hand_raised = true;
                conn.summary.hand_note = note.clone();
                if conn.summary.hand_raised_at_ms == 0 {
                    conn.summary.hand_raised_at_ms = now_epoch_ms();
                }
                conn.summary.last_seen_ms = now_epoch_ms();
            }
            existing_id
        } else {
            let fallback_label = if clean_req_name.is_empty() {
                format!("Uczeń ({peer_ip})")
            } else {
                clean_req_name.clone()
            };
            let new_id = sanitize_station_id(&format!("pogotowie_{peer_ip}_{fallback_label}"));
            let conn_id = guard.allocate_conn_id();
            let desk_slot = guard.layout.placements.get(&new_id).cloned();
            let now_ms = now_epoch_ms();
            let summary = StationSummary {
                id: new_id.clone(),
                name: fallback_label,
                hostname: peer_ip.clone(),
                os_user: "uczeń (przeglądarka)".to_string(),
                ip: peer_ip.clone(),
                online: true,
                session_id: 0,
                helper_connected: true,
                locked: false,
                lock_message: String::new(),
                active_window: "Wizualne Pogotowie".to_string(),
                cpu_percent: 0.0,
                ram_percent: 0.0,
                ram_used_mb: 0,
                ram_total_mb: 0,
                content_blocked: false,
                exam_mode: false,
                hand_raised: true,
                hand_note: note.clone(),
                hand_queue_pos: None,
                hand_raised_at_ms: now_ms,
                demo_mode: false,
                personalization_locked: false,
                file_lock_active: false,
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
                agent_version: "first-aid".to_string(),
                stream_mode: StreamMode::Off,
                last_seen_ms: now_ms,
                desk_slot,
            };
            guard.agents.insert(
                new_id.clone(),
                AgentConn {
                    conn_id,
                    summary,
                    cmd_tx: None,
                    input_tx: None,
                    demo_raw_tx: None,
                    demo_cursor_tx: None,
                    demo_via_relay: false,
                    demo_needs_keyframe: false,
                    demo_relay_role: DemoRelayRole::Off,
                    voice_raw_tx: None,
                    peer_ip: peer_ip.clone(),
                    conn_shutdown_tx: None,
                    video_token: None,
                },
            );
            new_id
        };

        let (q_cmds, q_upserts) = guard.recompute_hand_queue();
        for q_summary in q_upserts {
            guard.emit_station_upsert(&q_summary);
        }
        if let Some(conn) = guard.agents.get(&target_id) {
            guard.emit_station_upsert(&conn.summary);
            (
                target_id,
                conn.summary.name.clone(),
                conn.summary.hand_queue_pos,
                q_cmds,
            )
        } else {
            (target_id.clone(), target_id, None, q_cmds)
        }
    };

    if !queue_cmds.is_empty() {
        dispatch_commands(queue_cmds).await;
    }

    Ok(Json(json!({
        "ok": true,
        "station_id": station_id,
        "station_name": station_name,
        "symptom_id": clean_symptom_id,
        "note": note,
        "queue_pos": queue_pos,
    })))
}
