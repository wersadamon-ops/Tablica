use super::*;

pub(super) async fn require_teacher_middleware(
    State(state): State<SharedState>,
    req: Request<Body>,
    next: axum::middleware::Next,
) -> Response {
    match require_teacher_session(&state, req.headers()).await {
        Ok(_) => next.run(req).await,
        Err(err_resp) => err_resp.into_response(),
    }
}

pub(super) fn extract_cookie(headers: &HeaderMap, target_name: &str) -> Option<String> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            if k.trim() == target_name {
                let token = v.trim();
                if !token.is_empty() {
                    return Some(token.to_string());
                }
            }
        }
    }
    None
}

pub(super) async fn require_teacher_session(
    state: &SharedState,
    headers: &HeaderMap,
) -> Result<String, ApiErr> {
    let Some(token) = extract_cookie(headers, SESSION_COOKIE_NAME) else {
        return Err(err_json(StatusCode::UNAUTHORIZED, "Brak sesji logowania"));
    };
    let secret = {
        let guard = state.read().await;
        guard.config.session_secret.clone()
    };
    verify_session_token(&secret, &token, now_epoch_secs()).ok_or_else(|| {
        err_json(
            StatusCode::UNAUTHORIZED,
            "Sesja wygasła lub jest nieprawidłowa",
        )
    })
}

// ============================================================================
// AUTH ENDPOINTS
// ============================================================================

#[derive(Deserialize)]
pub(super) struct LoginReq {
    password: String,
}

pub(super) async fn auth_me(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    match require_teacher_session(&state, &headers).await {
        Ok(user) => (
            StatusCode::OK,
            Json(json!({
                "authenticated": true,
                "user": user
            })),
        )
            .into_response(),
        Err(_) => (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "authenticated": false
            })),
        )
            .into_response(),
    }
}

pub(super) async fn auth_login(
    State(state): State<SharedState>,
    Json(body): Json<LoginReq>,
) -> Result<Response, ApiErr> {
    let (password_hash, session_secret) = {
        let guard = state.read().await;
        (
            guard.config.admin_password_hash.clone(),
            guard.config.session_secret.clone(),
        )
    };

    if !verify_secret(&body.password, &password_hash) {
        return Err(err_json(StatusCode::UNAUTHORIZED, "Nieprawidłowe hasło"));
    }

    let token = issue_session_token(
        &session_secret,
        "teacher",
        SESSION_TTL_SECS,
        now_epoch_secs(),
    )
    .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let cookie_val = format!(
        "{SESSION_COOKIE_NAME}={token}; HttpOnly; Path=/; SameSite=Strict; Max-Age={SESSION_TTL_SECS}"
    );

    let mut resp = (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "user": "teacher"
        })),
    )
        .into_response();

    if let Ok(hdr) = HeaderValue::from_str(&cookie_val) {
        resp.headers_mut().insert(header::SET_COOKIE, hdr);
    }
    Ok(resp)
}

pub(super) async fn auth_logout() -> Response {
    let cookie_val =
        format!("{SESSION_COOKIE_NAME}=; HttpOnly; Path=/; SameSite=Strict; Max-Age=0");
    let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    if let Ok(hdr) = HeaderValue::from_str(&cookie_val) {
        resp.headers_mut().insert(header::SET_COOKIE, hdr);
    }
    resp
}

// ============================================================================
// STATE, PAIRING, LAYOUT & MACROS
// ============================================================================

pub(super) async fn get_state(
    State(state): State<SharedState>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let guard = state.read().await;
    Ok(Json(json!({
        "stations": guard.sorted_stations(),
        "layout": guard.layout,
        "macros": guard.macros,
        "quick_apps": guard.quick_apps,
        "collected_batches": guard.collected_batches,
        "watched_station_id": guard.watched_station_id,
        "lesson_steps": guard.lesson_steps,
        "lesson_timer": guard.current_timer_snapshot(),
        "active_poll": guard.active_poll,
        "lesson_templates": guard.lesson_templates,
        "voice_active": guard.voice_active,
        "classroom_mode": guard.classroom_mode,
        "active_teachers": guard.active_teachers,
        "server_version": env!("CARGO_PKG_VERSION"),
        "frames": serde_json::Map::new(),
    })))
}

#[derive(Serialize)]
pub(super) struct PairingResponse {
    psk: String,
    cert_sha256: String,
    tls_port: u16,
    local_ui_port: u16,
    udp_port: u16,
    teacher_host: String,
    lan_ips: Vec<String>,
    tailscale_ips: Vec<String>,
    install_command_lan: String,
    install_command_tailscale: String,
    agent_download_available: bool,
    download_agent_url: String,
}

pub(super) async fn get_pairing(
    State(state): State<SharedState>,
) -> Result<Json<PairingResponse>, ApiErr> {
    let net_info = tokio::task::spawn_blocking(detect_network_info)
        .await
        .unwrap_or_default();

    let guard = state.read().await;
    let psk = guard.config.psk.clone();
    let cert_sha256 = guard.cert_sha256.clone();
    let tls_port = guard.config.tls_port;
    let local_ui_port = guard.config.local_ui_port;
    let udp_port = guard.config.udp_port;
    let teacher_host = guard.teacher_host.clone();
    let agent_download_available = guard.paths.has_student_agent_binary();
    drop(guard);

    let lan_target = net_info
        .lan_ips
        .first()
        .cloned()
        .unwrap_or_else(|| "<IP_NAUCZYCIELA_LAN>".to_string());
    let ts_target = net_info
        .tailscale_ips
        .first()
        .cloned()
        .unwrap_or_else(|| "<IP_TAILSCALE_100_x>".to_string());

    let install_command_lan = format!(
        "TablicaUczen.exe --install --server \"{lan_target}\" --port {tls_port} --psk \"{psk}\" --cert \"{cert_sha256}\""
    );
    let install_command_tailscale = format!(
        "TablicaUczen.exe --install --server \"{ts_target}\" --port {tls_port} --psk \"{psk}\" --cert \"{cert_sha256}\""
    );

    Ok(Json(PairingResponse {
        psk,
        cert_sha256,
        tls_port,
        local_ui_port,
        udp_port,
        teacher_host,
        lan_ips: net_info.lan_ips,
        tailscale_ips: net_info.tailscale_ips,
        install_command_lan,
        install_command_tailscale,
        agent_download_available,
        download_agent_url: "/api/pairing/download-agent".to_string(),
    }))
}

#[derive(Default, Deserialize)]
pub(super) struct DownloadAgentQuery {
    mode: Option<String>,
}

pub(super) async fn get_pairing_download_agent(
    State(state): State<SharedState>,
    Query(query): Query<DownloadAgentQuery>,
) -> Result<Response, ApiErr> {
    let net_info = tokio::task::spawn_blocking(detect_network_info)
        .await
        .unwrap_or_default();

    let (paths, psk, cert_sha256, tls_port, udp_port) = {
        let guard = state.read().await;
        (
            guard.paths.clone(),
            guard.config.psk.clone(),
            guard.cert_sha256.clone(),
            guard.config.tls_port,
            guard.config.udp_port,
        )
    };

    let mode = query
        .mode
        .as_deref()
        .map(str::trim)
        .unwrap_or("both")
        .to_ascii_lowercase();

    let mut server_addrs = Vec::new();
    match mode.as_str() {
        "lan" => {
            server_addrs.extend(net_info.lan_ips);
        }
        "tailscale" => {
            server_addrs.extend(net_info.tailscale_ips);
        }
        _ => {
            for ip in net_info.lan_ips.into_iter().chain(net_info.tailscale_ips) {
                if !server_addrs.contains(&ip) {
                    server_addrs.push(ip);
                }
            }
        }
    }

    let allow_udp_discovery = mode != "tailscale";
    let agent_cfg = AgentConfig {
        station_name: String::new(),
        server_addrs,
        server_port: tls_port,
        udp_port,
        psk,
        cert_sha256,
        unlock_pin_hash: String::new(),
        allow_udp_discovery,
    };

    let base_bytes = tokio::task::spawn_blocking(move || paths.load_student_agent_bytes())
        .await
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| {
            err_json(
                StatusCode::NOT_FOUND,
                "Brak pliku bazowego TablicaUczen.exe w dist/ lub w zasobach serwera",
            )
        })?;

    let bundled = append_embedded_config(&base_bytes, &agent_cfg)
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mut resp = (StatusCode::OK, bundled).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"TablicaUczen-Instalator.exe\""),
    );
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}
