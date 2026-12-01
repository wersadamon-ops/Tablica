use super::stations::is_private_lan_ipv4;
use super::*;

#[derive(Deserialize)]
pub(super) struct DemoReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    active: bool,
}

pub(super) async fn post_demo(
    State(state): State<SharedState>,
    Json(req): Json<DemoReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let payload = apply_demo_internal(state, req.station_ids, req.all, req.active).await?;
    Ok(Json(payload))
}

pub(super) async fn apply_demo_internal(
    state: SharedState,
    station_ids: Vec<String>,
    all: bool,
    active: bool,
) -> Result<serde_json::Value, ApiErr> {
    if !active {
        let (cmds, count) = {
            let mut guard = state.write().await;
            if let Some(stop_tx) = guard.demo_stop_tx.take() {
                let _ = stop_tx.send(true);
            }
            let select_all = all
                || station_ids.is_empty()
                || station_ids
                    .iter()
                    .any(|s| s.trim().eq_ignore_ascii_case("all"));
            let mut target_ids = Vec::new();
            for (id, conn) in &guard.agents {
                if !conn.summary.demo_mode {
                    continue;
                }
                let matches = select_all
                    || station_ids
                        .iter()
                        .any(|raw| raw == id || sanitize_station_id(raw) == *id);
                if matches {
                    target_ids.push(id.clone());
                }
            }

            for id in &target_ids {
                guard.demo_target_ids.remove(id);
                if let Some(conn) = guard.agents.get_mut(id) {
                    conn.summary.demo_mode = false;
                    conn.demo_via_relay = false;
                    conn.demo_needs_keyframe = false;
                    conn.demo_relay_role = DemoRelayRole::Off;
                }
            }
            guard.demo_active = guard.agents.values().any(|c| c.summary.demo_mode);
            if !guard.demo_active {
                guard.demo_latest_keyframe_ws = None;
                guard.demo_session_token.clear();
            }

            let mut outgoing = Vec::with_capacity(target_ids.len() * 3);
            let mut upserts = Vec::new();
            for id in &target_ids {
                let restored_cmd = guard.desired_stream_command(id);
                let restored_mode = match restored_cmd {
                    ServerCommand::SetScreenStream { mode, .. } => mode,
                    _ => StreamMode::Off,
                };
                if let Some(conn) = guard.agents.get_mut(id) {
                    conn.summary.stream_mode = restored_mode;
                    if let Some(tx) = &conn.cmd_tx {
                        if supports_demo_pro(&conn.summary.agent_version) {
                            outgoing.push((
                                tx.clone(),
                                ServerCommand::ConfigureDemoRelay {
                                    role: DemoRelayRole::Off,
                                    session_token: String::new(),
                                    parent_addr: String::new(),
                                    listen_port: 0,
                                },
                            ));
                        }
                        if supports_native_demo(&conn.summary.agent_version) {
                            outgoing
                                .push((tx.clone(), ServerCommand::SetDemoMode { active: false }));
                        }
                        outgoing.push((tx.clone(), restored_cmd));
                    }
                    upserts.push(conn.summary.clone());
                }
            }

            let affected = upserts.len();
            for s in upserts {
                guard.emit_teacher_event(&TeacherWsEvent::StationUpsert { station: s });
            }
            (outgoing, affected)
        };

        dispatch_commands(cmds).await;
        tracing::info!(
            active = false,
            count,
            "Zakończono Pokaz Ekranu Nauczyciela (Demo)"
        );
        return Ok(json!({
            "ok": true,
            "active": false,
            "count": count,
            "sent_count": count
        }));
    }

    let (
        cmds,
        count,
        demo_pro_count,
        relay_roots,
        relay_leaves,
        relay_direct,
        outdated_stations,
        stop_rx,
    ) = {
        let mut guard = state.write().await;
        if let Some(prev_stop) = guard.demo_stop_tx.take() {
            let _ = prev_stop.send(true);
        }

        let select_all = all || station_ids.is_empty();
        let targets = guard.collect_target_senders(&station_ids, select_all);

        let mut outgoing = Vec::with_capacity(targets.len() * 3);
        let mut upserts = Vec::new();
        let mut outdated_stations = Vec::new();
        let mut new_targets = HashSet::new();

        let prev_ids: Vec<String> = guard
            .agents
            .iter()
            .filter(|(_, c)| c.summary.demo_mode)
            .map(|(id, _)| id.clone())
            .collect();
        for old_id in prev_ids {
            if !targets.iter().any(|(tid, _, _)| tid == &old_id) {
                guard.demo_target_ids.remove(&old_id);
                let restored_cmd = guard.desired_stream_command(&old_id);
                let restored_mode = match restored_cmd {
                    ServerCommand::SetScreenStream { mode, .. } => mode,
                    _ => StreamMode::Off,
                };
                if let Some(conn) = guard.agents.get_mut(&old_id) {
                    conn.summary.demo_mode = false;
                    conn.demo_via_relay = false;
                    conn.demo_needs_keyframe = false;
                    conn.demo_relay_role = DemoRelayRole::Off;
                    conn.summary.stream_mode = restored_mode;
                    if let Some(tx) = &conn.cmd_tx {
                        if supports_demo_pro(&conn.summary.agent_version) {
                            outgoing.push((
                                tx.clone(),
                                ServerCommand::ConfigureDemoRelay {
                                    role: DemoRelayRole::Off,
                                    session_token: String::new(),
                                    parent_addr: String::new(),
                                    listen_port: 0,
                                },
                            ));
                        }
                        if supports_native_demo(&conn.summary.agent_version) {
                            outgoing
                                .push((tx.clone(), ServerCommand::SetDemoMode { active: false }));
                        }
                        outgoing.push((tx.clone(), restored_cmd));
                    }
                    upserts.push(conn.summary.clone());
                }
            }
        }

        let mut v25_candidates: Vec<(String, String, bool)> = Vec::new();
        let mut v24_targets: Vec<(String, mpsc::Sender<ServerCommand>)> = Vec::new();

        for (id, peer_ip, tx) in targets {
            if let Some(conn) = guard.agents.get(&id) {
                if supports_demo_pro(&conn.summary.agent_version) {
                    v25_candidates.push((id, peer_ip.clone(), is_private_lan_ipv4(&peer_ip)));
                } else if supports_native_demo(&conn.summary.agent_version) {
                    v24_targets.push((id, tx));
                } else {
                    outdated_stations.push(conn.summary.name.clone());
                }
            }
        }

        let session_token = generate_random_hex(32);
        guard.demo_session_token = session_token.clone();
        guard.demo_latest_keyframe_ws = None;

        let relay_plan = plan_demo_relay_tree(&v25_candidates, DEFAULT_DEMO_RELAY_PORT);
        let mut relay_roots = 0usize;
        let mut relay_leaves = 0usize;
        let mut relay_direct = 0usize;

        for assign in &relay_plan {
            match assign.role {
                DemoRelayRole::Root => relay_roots += 1,
                DemoRelayRole::Leaf => relay_leaves += 1,
                DemoRelayRole::Direct | DemoRelayRole::Off => relay_direct += 1,
            }
            if let Some(conn) = guard.agents.get_mut(&assign.station_id) {
                conn.summary.demo_mode = true;
                conn.summary.stream_mode = StreamMode::Off;
                conn.demo_via_relay = false;
                conn.demo_needs_keyframe = true;
                conn.demo_relay_role = assign.role;
                new_targets.insert(assign.station_id.clone());
                if let Some(tx) = conn.cmd_tx.clone() {
                    outgoing.push((tx.clone(), crate::state::stream_off_command()));
                    outgoing.push((tx.clone(), ServerCommand::SetDemoMode { active: true }));
                    outgoing.push((
                        tx,
                        ServerCommand::ConfigureDemoRelay {
                            role: assign.role,
                            session_token: session_token.clone(),
                            parent_addr: assign.parent_addr.clone(),
                            listen_port: assign.listen_port,
                        },
                    ));
                }
                upserts.push(conn.summary.clone());
            }
        }

        for (id, tx) in v24_targets {
            if let Some(conn) = guard.agents.get_mut(&id) {
                conn.summary.demo_mode = true;
                conn.summary.stream_mode = StreamMode::Off;
                conn.demo_via_relay = false;
                conn.demo_needs_keyframe = false;
                conn.demo_relay_role = DemoRelayRole::Off;
                new_targets.insert(id);
                outgoing.push((tx.clone(), crate::state::stream_off_command()));
                outgoing.push((tx, ServerCommand::SetDemoMode { active: true }));
                upserts.push(conn.summary.clone());
            }
        }

        let demo_pro_count = relay_plan.len();
        let sent = new_targets.len();
        guard.demo_target_ids = new_targets;
        guard.demo_active = sent > 0;
        let stop_rx = if sent > 0 {
            let (stop_tx, stop_rx) = watch::channel(false);
            guard.demo_stop_tx = Some(stop_tx);
            Some(stop_rx)
        } else {
            None
        };

        for s in upserts {
            guard.emit_teacher_event(&TeacherWsEvent::StationUpsert { station: s });
        }

        (
            outgoing,
            sent,
            demo_pro_count,
            relay_roots,
            relay_leaves,
            relay_direct,
            outdated_stations,
            stop_rx,
        )
    };

    dispatch_commands(cmds).await;
    tracing::info!(
        active = true,
        sent_count = count,
        demo_pro_count,
        relay_roots,
        relay_leaves,
        relay_direct,
        outdated = ?outdated_stations,
        "Rozpoczęto Pokaz Ekranu Nauczyciela (Demo Pro)"
    );
    if let Some(stop_rx) = stop_rx {
        spawn_teacher_demo_loop(state, stop_rx);
    }

    Ok(json!({
        "ok": true,
        "active": true,
        "count": count,
        "sent_count": count,
        "demo_pro_count": demo_pro_count,
        "relay_roots": relay_roots,
        "relay_leaves": relay_leaves,
        "relay_direct": relay_direct,
        "outdated_stations": outdated_stations
    }))
}

pub(super) struct V25LoopTarget {
    id: String,
    raw_tx: Option<mpsc::Sender<Bytes>>,
    cursor_tx: Option<watch::Sender<Option<Bytes>>>,
    via_relay: bool,
    needs_keyframe: bool,
}

pub(super) fn spawn_teacher_demo_loop(state: SharedState, mut stop_rx: watch::Receiver<bool>) {
    tokio::spawn(async move {
        let mut tile_cap = Some(TeacherTileCapturer::new());
        let mut legacy_cap = Some(TeacherScreenCapturer::new());
        let mut tick = interval(Duration::from_millis(50));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let mut tick_idx: u64 = 0;
        let mut v24_frame_idx: u64 = 0;
        let mut logged_first_tdt1 = false;
        let mut logged_first_v24 = false;
        let mut err_count: u64 = 0;
        let mut has_uncheckpointed_delta = false;
        let mut cached_kf: Option<Bytes> = None;
        let mut last_cursor_bytes: Option<Bytes> = None;

        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                _ = tick.tick() => {
                    if *stop_rx.borrow() {
                        break;
                    }

                    let (v25_targets, v24_senders, has_state_kf, synthetic_source) = {
                        let guard = state.read().await;
                        if !guard.demo_active || guard.demo_target_ids.is_empty() {
                            (Vec::new(), Vec::new(), false, None)
                        } else {
                            let mut v25 = Vec::new();
                            let mut v24 = Vec::new();
                            for id in &guard.demo_target_ids {
                                if let Some(conn) = guard.agents.get(id) {
                                    if !conn.summary.online {
                                        continue;
                                    }
                                    if supports_demo_pro(&conn.summary.agent_version) {
                                        v25.push(V25LoopTarget {
                                            id: id.clone(),
                                            raw_tx: conn.demo_raw_tx.clone(),
                                            cursor_tx: conn.demo_cursor_tx.clone(),
                                            via_relay: conn.demo_via_relay,
                                            needs_keyframe: conn.demo_needs_keyframe,
                                        });
                                    } else if let Some(tx) = &conn.demo_raw_tx {
                                        v24.push(tx.clone());
                                    }
                                }
                            }
                            (
                                v25,
                                v24,
                                guard.demo_latest_keyframe_ws.is_some(),
                                guard.demo_synthetic_source.clone(),
                            )
                        }
                    };

                    if v25_targets.is_empty() && v24_senders.is_empty() {
                        break;
                    }

                    if !v25_targets.is_empty() {
                        let any_direct_needs_kf =
                            v25_targets.iter().any(|t| !t.via_relay && t.needs_keyframe);
                        let force_initial_kf = cached_kf.is_none() || !has_state_kf;
                        let need_fresh_kf_cache = (any_direct_needs_kf
                            || tick_idx.is_multiple_of(60))
                            && (has_uncheckpointed_delta || cached_kf.is_none());

                        let Some(mut cap) = tile_cap.take() else {
                            break;
                        };
                        let synthetic_for_v25 = synthetic_source.clone();
                        let (cap_back, step_res, extra_kf) =
                            match tokio::task::spawn_blocking(move || {
                                let step = if let Some(ref src) = synthetic_for_v25 {
                                    let cursor = src.cursor.map(|(cx, cy)| {
                                        (
                                            u16::try_from(cx.clamp(0, u16::MAX as i32)).unwrap_or(0),
                                            u16::try_from(cy.clamp(0, u16::MAX as i32)).unwrap_or(0),
                                            true,
                                        )
                                    });
                                    cap.step_from_bgra(
                                        &src.bgra,
                                        src.width,
                                        src.height,
                                        2560,
                                        cursor,
                                        force_initial_kf,
                                    )
                                } else {
                                    cap.capture_step(2560, force_initial_kf)
                                };
                                let rebuilt = match &step {
                                    Ok(s) if !s.is_keyframe && need_fresh_kf_cache => {
                                        cap.build_full_keyframe().ok().flatten()
                                    }
                                    _ => None,
                                };
                                (cap, step, rebuilt)
                            })
                            .await
                            {
                                Ok(triple) => triple,
                                Err(_) => break,
                            };
                        tile_cap = Some(cap_back);

                        match step_res {
                            Ok(step) => {
                                let mut cursor_bytes: Option<Bytes> = None;
                                if let Some((x, y, cw, ch, vis)) = step.cursor_update {
                                    if let Ok(encoded) = encode_msgpack(&ServerCommand::DemoCursor {
                                        x,
                                        y,
                                        canvas_w: cw,
                                        canvas_h: ch,
                                        visible: vis,
                                    }) {
                                        let b = Bytes::from(encoded);
                                        last_cursor_bytes = Some(b.clone());
                                        cursor_bytes = Some(b);
                                    }
                                }

                                let mut delta_bytes: Option<Bytes> = None;
                                let mut current_batch_len = 0usize;
                                if let Some(payload) = step.batch_payload {
                                    current_batch_len = payload.len();
                                    let cmd = ServerCommand::DemoTiles { payload };
                                    if let Ok(encoded) = encode_msgpack(&cmd) {
                                        let b = Bytes::from(encoded);
                                        if step.is_keyframe {
                                            cached_kf = Some(b.clone());
                                            has_uncheckpointed_delta = false;
                                            let mut guard = state.write().await;
                                            guard.demo_latest_keyframe_ws = Some(b);
                                        } else {
                                            has_uncheckpointed_delta = true;
                                            delta_bytes = Some(b);
                                        }
                                    }
                                }

                                if let Some(kf_payload) = extra_kf {
                                    if let Ok(encoded) =
                                        encode_msgpack(&ServerCommand::DemoTiles { payload: kf_payload })
                                    {
                                        let b = Bytes::from(encoded);
                                        cached_kf = Some(b.clone());
                                        has_uncheckpointed_delta = false;
                                        let mut guard = state.write().await;
                                        guard.demo_latest_keyframe_ws = Some(b);
                                    }
                                }

                                if !logged_first_tdt1 && current_batch_len > 0 {
                                    logged_first_tdt1 = true;
                                    tracing::info!(
                                        width = step.canvas_w,
                                        height = step.canvas_h,
                                        bytes = current_batch_len,
                                        solid_tiles = step.stats.solid_tiles,
                                        lossless_tiles = step.stats.lossless_tiles,
                                        jpeg_tiles = step.stats.jpeg_tiles,
                                        targets = v25_targets.len(),
                                        "Demo Pro (TDT1): wysłano pierwszą klatkę kafelkową"
                                    );
                                }

                                let mut cleared_kf_ids = Vec::new();
                                let mut lagged_ids = Vec::new();

                                for target in &v25_targets {
                                    if target.via_relay {
                                        continue;
                                    }
                                    if let Some(ref cur_tx) = target.cursor_tx {
                                        if let Some(ref cb) = cursor_bytes {
                                            let _ = cur_tx.send(Some(cb.clone()));
                                        } else if target.needs_keyframe {
                                            if let Some(ref lcb) = last_cursor_bytes {
                                                let _ = cur_tx.send(Some(lcb.clone()));
                                            }
                                        }
                                    }
                                    if let Some(ref raw_tx) = target.raw_tx {
                                        if step.is_keyframe || target.needs_keyframe {
                                            if let Some(ref kf) = cached_kf {
                                                if raw_tx.try_send(kf.clone()).is_ok() {
                                                    cleared_kf_ids.push(target.id.clone());
                                                } else {
                                                    lagged_ids.push(target.id.clone());
                                                }
                                            }
                                        } else if let Some(ref db) = delta_bytes {
                                            if raw_tx.try_send(db.clone()).is_err() {
                                                lagged_ids.push(target.id.clone());
                                            }
                                        }
                                    }
                                }

                                if !cleared_kf_ids.is_empty() || !lagged_ids.is_empty() {
                                    let mut guard = state.write().await;
                                    for id in cleared_kf_ids {
                                        if let Some(conn) = guard.agents.get_mut(&id) {
                                            conn.demo_needs_keyframe = false;
                                        }
                                    }
                                    for id in lagged_ids {
                                        if let Some(conn) = guard.agents.get_mut(&id) {
                                            conn.demo_needs_keyframe = true;
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                err_count = err_count.saturating_add(1);
                                if err_count == 1 || err_count.is_multiple_of(50) {
                                    tracing::warn!(
                                        error = %err,
                                        err_count,
                                        "Błąd przechwytywania TDT1 ekranu nauczyciela dla Demo Pro"
                                    );
                                }
                            }
                        }
                    }

                    // Ścieżka zgodności dla starszych agentów v2.4.0 (~150 ms)
                    if !v24_senders.is_empty() && tick_idx.is_multiple_of(3) {
                        let Some(mut cap) = legacy_cap.take() else {
                            break;
                        };
                        let force = v24_frame_idx.is_multiple_of(15);
                        v24_frame_idx = v24_frame_idx.wrapping_add(1);
                        let synthetic_for_v24 = synthetic_source.clone();
                        let (cap_back, capture_res) =
                            match tokio::task::spawn_blocking(move || {
                                let res = if let Some(ref src) = synthetic_for_v24 {
                                    cap.capture_jpeg_from_bgra(
                                        &src.bgra,
                                        src.width,
                                        src.height,
                                        src.cursor,
                                        1920,
                                        88,
                                        force,
                                    )
                                } else {
                                    cap.capture_jpeg(1920, 88, force)
                                };
                                (cap, res)
                            })
                            .await
                            {
                                Ok(pair) => pair,
                                Err(_) => break,
                            };
                        legacy_cap = Some(cap_back);

                        match capture_res {
                            Ok(Some(frame)) => {
                                let frame_w = frame.width;
                                let frame_h = frame.height;
                                let frame_len = frame.jpeg_bytes.len();
                                let targets_count = v24_senders.len();
                                let cmd = ServerCommand::DemoFrame {
                                    width: frame_w,
                                    height: frame_h,
                                    jpeg_bytes: frame.jpeg_bytes,
                                };
                                if let Ok(encoded) = encode_msgpack(&cmd) {
                                    let shared = Bytes::from(encoded);
                                    for tx in v24_senders {
                                        let _ = tx.try_send(shared.clone());
                                    }
                                }
                                if !logged_first_v24 {
                                    logged_first_v24 = true;
                                    tracing::info!(
                                        width = frame_w,
                                        height = frame_h,
                                        bytes = frame_len,
                                        targets = targets_count,
                                        "Demo v2.4: wysłano pierwszą klatkę ekranu nauczyciela"
                                    );
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                err_count = err_count.saturating_add(1);
                                if err_count == 1 || err_count.is_multiple_of(25) {
                                    tracing::warn!(
                                        error = %err,
                                        err_count,
                                        "Błąd przechwytywania JPEG v2.4 dla Demo"
                                    );
                                }
                            }
                        }
                    }

                    tick_idx = tick_idx.wrapping_add(1);
                }
            }
        }
        tracing::info!("Zatrzymano pętlę przechwytywania ekranu nauczyciela (Demo Pro)");
    });
}
