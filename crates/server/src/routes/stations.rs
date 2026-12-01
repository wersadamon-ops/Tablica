use super::*;

pub(super) async fn post_layout(
    State(state): State<SharedState>,
    Json(layout): Json<ClassroomLayout>,
) -> Result<Json<ClassroomLayout>, ApiErr> {
    let mut guard = state.write().await;
    let validated = guard
        .apply_and_save_layout(layout)
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(validated))
}

pub(super) async fn get_macros(
    State(state): State<SharedState>,
) -> Result<Json<Vec<MacroPreset>>, ApiErr> {
    let guard = state.read().await;
    Ok(Json(guard.macros.clone()))
}

#[derive(Deserialize)]
pub(super) struct UpsertMacroReq {
    id: Option<String>,
    name: String,
    icon: Option<String>,
    category: Option<String>,
    description: Option<String>,
    context: ExecContext,
    shell: ShellKind,
    script: String,
}

pub(super) async fn post_macro(
    State(state): State<SharedState>,
    Json(req): Json<UpsertMacroReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    if req.name.trim().is_empty() || req.script.trim().is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Nazwa makra oraz treść skryptu są wymagane",
        ));
    }

    let mut guard = state.write().await;
    let target_id = req
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("custom_{}", Uuid::new_v4().simple()));

    let updated = if let Some(existing) = guard.macros.iter_mut().find(|m| m.id == target_id) {
        existing.name = req.name.trim().to_string();
        if let Some(icon) = req.icon {
            existing.icon = icon;
        }
        if let Some(cat) = req.category {
            existing.category = cat;
        }
        if let Some(desc) = req.description {
            existing.description = desc;
        }
        existing.context = req.context;
        existing.shell = req.shell;
        existing.script = req.script;
        existing.clone()
    } else {
        let preset = MacroPreset {
            id: target_id,
            name: req.name.trim().to_string(),
            icon: req.icon.unwrap_or_else(|| "⚡".to_string()),
            category: req.category.unwrap_or_else(|| "Własne".to_string()),
            description: req.description.unwrap_or_default(),
            context: req.context,
            shell: req.shell,
            script: req.script,
            builtin: false,
        };
        guard.macros.push(preset.clone());
        preset
    };

    guard
        .save_macros()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(json!({
        "ok": true,
        "macro": updated,
        "macros": guard.macros
    })))
}

pub(super) async fn delete_macro(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let mut guard = state.write().await;
    let before = guard.macros.len();
    guard.macros.retain(|m| m.id != id);
    if guard.macros.len() == before {
        return Err(err_json(StatusCode::NOT_FOUND, "Nie znaleziono makra"));
    }
    guard
        .save_macros()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(json!({
        "ok": true,
        "macros": guard.macros
    })))
}

// ============================================================================
// COMMAND DISPATCH: SHELL, LOCK, POWER
// ============================================================================

#[derive(Deserialize)]
pub(super) struct RunShellReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    context: ExecContext,
    shell: ShellKind,
    script: String,
    timeout_secs: Option<u64>,
}

pub(super) async fn post_shell_run(
    State(state): State<SharedState>,
    Json(req): Json<RunShellReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    if req.script.trim().is_empty() {
        return Err(err_json(StatusCode::BAD_REQUEST, "Pusty skrypt polecenia"));
    }

    let targets = {
        let guard = state.read().await;
        guard.collect_target_senders(&req.station_ids, req.all)
    };

    let timeout_secs = req.timeout_secs.unwrap_or(30).clamp(1, 600);
    let mut dispatched = Vec::with_capacity(targets.len());
    let mut outgoing = Vec::with_capacity(targets.len());

    for (station_id, _, tx) in targets {
        let request_id = Uuid::new_v4().to_string();
        dispatched.push(json!({
            "station_id": station_id,
            "request_id": request_id
        }));
        outgoing.push((
            tx,
            ServerCommand::RunShell {
                request_id,
                context: req.context,
                shell: req.shell,
                script: req.script.clone(),
                timeout_secs,
            },
        ));
    }

    dispatch_commands(outgoing).await;
    Ok(Json(json!({
        "ok": true,
        "count": dispatched.len(),
        "sent_count": dispatched.len(),
        "dispatched": dispatched
    })))
}

pub(super) fn is_private_lan_ipv4(ip: &str) -> bool {
    let Ok(v4) = ip.trim().parse::<Ipv4Addr>() else {
        return false;
    };
    !is_tailscale_ipv4(v4) && v4.is_private()
}

pub(super) fn escape_ps_single_quote(input: &str) -> String {
    input.replace('\'', "''")
}

#[derive(Deserialize)]
pub(super) struct HandReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    raised: bool,
}

pub(super) async fn post_hand(
    State(state): State<SharedState>,
    Json(req): Json<HandReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let (cmds, count) = {
        let mut guard = state.write().await;
        let select_all = req.all || req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);

        let mut outgoing = Vec::with_capacity(targets.len());
        let mut upserts = Vec::new();
        let mut affected = 0usize;

        for (id, _, tx) in targets {
            if let Some(conn) = guard.agents.get_mut(&id) {
                affected += 1;
                conn.summary.hand_raised = req.raised;
                if req.raised {
                    if conn.summary.hand_raised_at_ms == 0 {
                        conn.summary.hand_raised_at_ms = now_epoch_ms();
                    }
                } else {
                    conn.summary.hand_note.clear();
                    conn.summary.hand_queue_pos = None;
                    conn.summary.hand_raised_at_ms = 0;
                }
                if supports_native_student_hud(&conn.summary.agent_version) {
                    outgoing.push((tx, ServerCommand::SetHandRaised { raised: req.raised }));
                }
                upserts.push(conn.summary.clone());
            }
        }

        let (q_cmds, q_upserts) = guard.recompute_hand_queue();
        outgoing.extend(q_cmds);
        for summary in upserts {
            if let Some(conn) = guard.agents.get(&summary.id) {
                guard.emit_station_upsert(&conn.summary.clone());
            } else {
                guard.emit_station_upsert(&summary);
            }
        }
        for q_summary in q_upserts {
            guard.emit_station_upsert(&q_summary);
        }

        (outgoing, affected)
    };

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "raised": req.raised,
        "count": count,
        "sent_count": count
    })))
}

#[derive(Deserialize)]
pub(super) struct MessageReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    message: String,
    #[serde(default)]
    duration_secs: Option<u32>,
    #[serde(default)]
    clear_hand: Option<bool>,
}

pub(super) async fn post_message(
    State(state): State<SharedState>,
    Json(req): Json<MessageReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let clean_msg: String = req
        .message
        .trim()
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(280)
        .collect();
    if clean_msg.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Treść wiadomości dla ucznia nie może być pusta.",
        ));
    }

    let duration_secs = req.duration_secs.unwrap_or(10).clamp(3, 120);
    let clear_hand = req.clear_hand.unwrap_or(true);

    let (cmds, count) = {
        let mut guard = state.write().await;
        let select_all = req.all || req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);

        let mut outgoing = Vec::with_capacity(targets.len() * 2);
        let mut upserts = Vec::new();
        let mut affected = 0usize;

        for (id, _, tx) in targets {
            if let Some(conn) = guard.agents.get_mut(&id) {
                affected += 1;
                let native = supports_native_student_hud(&conn.summary.agent_version);
                if native {
                    outgoing.push((
                        tx.clone(),
                        ServerCommand::ShowMessage {
                            message: clean_msg.clone(),
                            duration_secs,
                        },
                    ));
                } else {
                    let escaped = escape_ps_single_quote(&clean_msg);
                    let fallback_script = format!(
                        "$wsh = New-Object -ComObject WScript.Shell; $null = $wsh.Popup('{escaped}', {duration_secs}, 'Wiadomosc od nauczyciela', 64)"
                    );
                    outgoing.push((
                        tx.clone(),
                        ServerCommand::RunShell {
                            request_id: Uuid::new_v4().to_string(),
                            context: ExecContext::User,
                            shell: ShellKind::PowerShell,
                            script: fallback_script,
                            timeout_secs: u64::from(duration_secs) + 5,
                        },
                    ));
                }

                if clear_hand && conn.summary.hand_raised {
                    conn.summary.hand_raised = false;
                    conn.summary.hand_note.clear();
                    conn.summary.hand_queue_pos = None;
                    conn.summary.hand_raised_at_ms = 0;
                    if native {
                        outgoing.push((tx, ServerCommand::SetHandRaised { raised: false }));
                    }
                    upserts.push(conn.summary.clone());
                }
            }
        }

        let (q_cmds, q_upserts) = guard.recompute_hand_queue();
        outgoing.extend(q_cmds);
        for summary in upserts {
            if let Some(conn) = guard.agents.get(&summary.id) {
                guard.emit_station_upsert(&conn.summary.clone());
            } else {
                guard.emit_station_upsert(&summary);
            }
        }
        for q_summary in q_upserts {
            guard.emit_station_upsert(&q_summary);
        }

        (outgoing, affected)
    };

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "count": count,
        "sent_count": count,
        "duration_secs": duration_secs
    })))
}

#[derive(Deserialize)]
pub(super) struct LaunchReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    kind: String,
    target: String,
}

pub(super) async fn post_launch(
    State(state): State<SharedState>,
    Json(req): Json<LaunchReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let target = req.target.trim().to_string();
    if target.is_empty() || target.chars().any(|c| c.is_control()) {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Adres URL lub ścieżka programu jest nieprawidłowa.",
        ));
    }
    let is_url = req.kind.trim().eq_ignore_ascii_case("url");
    if is_url {
        let lower = target.to_ascii_lowercase();
        if (lower.contains("://")
            && !lower.starts_with("http://")
            && !lower.starts_with("https://"))
            || lower.starts_with("javascript:")
            || lower.starts_with("file:")
        {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                "Dozwolone są wyłącznie adresy http:// oraz https://.",
            ));
        }
    }
    let normalized_kind = if is_url { "url" } else { "app" }.to_string();

    let (cmds, count) = {
        let guard = state.read().await;
        let select_all = req.all || req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);

        let mut outgoing = Vec::with_capacity(targets.len());
        let mut affected = 0usize;

        for (id, _, tx) in targets {
            if let Some(conn) = guard.agents.get(&id) {
                affected += 1;
                if supports_native_student_hud(&conn.summary.agent_version) {
                    outgoing.push((
                        tx,
                        ServerCommand::LaunchTarget {
                            kind: normalized_kind.clone(),
                            target: target.clone(),
                        },
                    ));
                } else {
                    let ps_target = if is_url
                        && !target.to_ascii_lowercase().starts_with("http://")
                        && !target.to_ascii_lowercase().starts_with("https://")
                    {
                        format!("https://{target}")
                    } else {
                        target.clone()
                    };
                    let script = format!("Start-Process '{}'", escape_ps_single_quote(&ps_target));
                    outgoing.push((
                        tx,
                        ServerCommand::RunShell {
                            request_id: Uuid::new_v4().to_string(),
                            context: ExecContext::User,
                            shell: ShellKind::PowerShell,
                            script,
                            timeout_secs: 20,
                        },
                    ));
                }
            }
        }

        (outgoing, affected)
    };

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "kind": normalized_kind,
        "target": target,
        "count": count,
        "sent_count": count
    })))
}

#[derive(Deserialize)]
pub(super) struct WolReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
}

pub(super) async fn post_wol(
    State(state): State<SharedState>,
    Json(req): Json<WolReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let select_all = req.all
        || req.station_ids.is_empty()
        || req
            .station_ids
            .iter()
            .any(|s| s.trim().eq_ignore_ascii_case("all"));

    let candidates: Vec<(String, String, Option<[u8; 6]>)> = {
        let guard = state.read().await;
        let mut out = Vec::new();
        for (id, conn) in &guard.agents {
            let matches = select_all
                || req
                    .station_ids
                    .iter()
                    .any(|raw| raw == id || sanitize_station_id(raw) == *id);
            if matches {
                out.push((
                    conn.summary.name.clone(),
                    conn.summary.ip.clone(),
                    parse_mac_bytes(&conn.summary.mac_addr),
                ));
            }
        }
        out
    };

    let mut woken_stations = Vec::new();
    let mut missing_mac_stations = Vec::new();
    let mut wake_jobs = Vec::new();
    for (name, ip, mac_opt) in candidates {
        if let Some(mac) = mac_opt {
            woken_stations.push(name);
            wake_jobs.push((mac, ip));
        } else {
            missing_mac_stations.push(name);
        }
    }

    let sent_count = if wake_jobs.is_empty() {
        0
    } else {
        tokio::task::spawn_blocking(move || {
            let net = detect_network_info();
            let mut woken = 0usize;
            for (mac, ip) in wake_jobs {
                if send_wol_packets(&mac, Some(&ip), &net.broadcast_addrs).is_ok() {
                    woken += 1;
                }
            }
            woken
        })
        .await
        .unwrap_or(0)
    };

    Ok(Json(json!({
        "ok": true,
        "sent_count": sent_count,
        "woken_stations": woken_stations,
        "missing_mac_stations": missing_mac_stations
    })))
}

#[derive(Deserialize)]

pub(super) struct PowerReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    action: PowerKind,
    delay_secs: Option<u32>,
}

pub(super) async fn post_power(
    State(state): State<SharedState>,
    Json(req): Json<PowerReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let targets = {
        let guard = state.read().await;
        guard.collect_target_senders(&req.station_ids, req.all)
    };

    let delay_secs = req.delay_secs.unwrap_or(5).min(3600);
    let outgoing: Vec<_> = targets
        .into_iter()
        .map(|(_, _, tx)| {
            (
                tx,
                ServerCommand::PowerAction {
                    action: req.action,
                    delay_secs,
                },
            )
        })
        .collect();

    let count = outgoing.len();
    dispatch_commands(outgoing).await;
    Ok(Json(json!({
        "ok": true,
        "count": count,
        "sent_count": count
    })))
}
