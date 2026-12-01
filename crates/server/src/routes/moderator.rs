use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use std::sync::atomic::Ordering;
use tablica_shared::auth::{
    issue_session_token, now_epoch_ms, now_epoch_secs, verify_session_token,
};
use tablica_shared::model::{
    sanitize_chat_text, sanitize_station_id, ChatMessage, ChatSenderRole, ScreenArrow,
};
use tablica_shared::protocol::ServerCommand;
use tokio::sync::broadcast;
use tokio::time::{timeout, Duration};
use uuid::Uuid;

use super::auth::extract_cookie;
use super::{
    err_json, supports_native_student_hud, supports_v31_moderator_features, ApiErr,
    SESSION_TTL_SECS,
};
use crate::state::{dispatch_commands, SharedState, TeacherWsEvent};
use tablica_shared::MAX_WS_FRAME_BYTES;

pub(super) const MODERATOR_COOKIE_NAME: &str = "tablica_mod_session";
const MOD_SUBJECT_PREFIX: &str = "mod:";

#[derive(Clone, Debug)]
pub(super) struct ModeratorIdentity {
    pub station_id: String,
}

/// Generuje względny URL z podpisanym tokenem dostępu dla panelu Moderatora.
pub(super) fn issue_moderator_panel_url(secret: &str, station_id: &str) -> Option<String> {
    let clean_id = sanitize_station_id(station_id);
    if clean_id.is_empty() || secret.is_empty() {
        return None;
    }
    let subject = format!("{MOD_SUBJECT_PREFIX}{clean_id}");
    let token = issue_session_token(secret, &subject, SESSION_TTL_SECS, now_epoch_secs()).ok()?;
    Some(format!("/moderator?token={token}"))
}

fn verify_moderator_token_subject(secret: &str, token: &str) -> Option<String> {
    let subject = verify_session_token(secret, token, now_epoch_secs())?;
    let raw_id = subject.strip_prefix(MOD_SUBJECT_PREFIX)?;
    let clean_id = sanitize_station_id(raw_id);
    if clean_id.is_empty() {
        None
    } else {
        Some(clean_id)
    }
}

pub(super) async fn require_moderator_session(
    state: &SharedState,
    headers: &HeaderMap,
) -> Result<String, ApiErr> {
    let Some(token) = extract_cookie(headers, MODERATOR_COOKIE_NAME) else {
        return Err(err_json(StatusCode::UNAUTHORIZED, "Brak sesji moderatora"));
    };
    let guard = state.read().await;
    let Some(station_id) = verify_moderator_token_subject(&guard.config.session_secret, &token)
    else {
        return Err(err_json(
            StatusCode::UNAUTHORIZED,
            "Sesja moderatora wygasła lub jest nieprawidłowa",
        ));
    };
    if !guard.moderators.contains(&station_id) {
        return Err(err_json(
            StatusCode::UNAUTHORIZED,
            "Rola Moderatora została zakończona przez nauczyciela",
        ));
    }
    Ok(station_id)
}

pub(super) async fn require_moderator_middleware(
    State(state): State<SharedState>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    match require_moderator_session(&state, req.headers()).await {
        Ok(station_id) => {
            req.extensions_mut()
                .insert(ModeratorIdentity { station_id });
            next.run(req).await
        }
        Err(err_resp) => err_resp.into_response(),
    }
}

// ============================================================================
// ENDPOINTY NAUCZYCIELA (ADMINA): ZARZĄDZANIE MODERATORAMI, CZATEM I STRZAŁKAMI
// ============================================================================

#[derive(Deserialize)]
pub(super) struct SetModeratorReq {
    station_id: String,
    active: bool,
    #[serde(default)]
    open_now: Option<bool>,
}

pub(super) async fn post_set_moderator(
    State(state): State<SharedState>,
    Json(req): Json<SetModeratorReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let sid = sanitize_station_id(&req.station_id);
    if sid.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Nieprawidłowy identyfikator stanowiska.",
        ));
    }

    let open_now = req.open_now.unwrap_or(true);

    let (cmds, panel_url, revoked_id) = {
        let mut guard = state.write().await;
        if !guard.agents.contains_key(&sid) {
            return Err(err_json(
                StatusCode::NOT_FOUND,
                "Nie znaleziono wybranego stanowiska.",
            ));
        }

        let panel_url = if req.active {
            guard.moderators.insert(sid.clone());
            issue_moderator_panel_url(&guard.config.session_secret, &sid)
        } else {
            guard.moderators.remove(&sid);
            None
        };

        let mut outgoing = Vec::new();
        let mut updated_summary = None;
        if let Some(conn) = guard.agents.get_mut(&sid) {
            conn.summary.is_moderator = req.active;
            updated_summary = Some(conn.summary.clone());
            if conn.summary.online {
                if let Some(tx) = &conn.cmd_tx {
                    if supports_v31_moderator_features(&conn.summary.agent_version) {
                        outgoing.push((
                            tx.clone(),
                            ServerCommand::SetModeratorStatus {
                                active: req.active,
                                panel_url: panel_url.clone(),
                                open_now: req.active && open_now,
                            },
                        ));
                    } else if req.active {
                        if let Some(ref url) = panel_url {
                            outgoing.push((
                                tx.clone(),
                                ServerCommand::ShowMessage {
                                    message: format!("Otrzymałeś rolę Moderatora: {url}"),
                                    duration_secs: 15,
                                },
                            ));
                        }
                    }
                }
            }
        }

        if let Some(summary) = updated_summary {
            guard.emit_station_upsert(&summary);
        }
        guard.emit_teacher_event(&TeacherWsEvent::ModeratorStatusChanged {
            station_id: sid.clone(),
            is_moderator: req.active,
        });

        let revoked = if !req.active { Some(sid.clone()) } else { None };
        (outgoing, panel_url, revoked)
    };

    if let Some(revoked_sid) = revoked_id {
        let guard = state.read().await;
        let _ = guard.moderator_revoke_tx.send(revoked_sid);
    }

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "station_id": sid,
        "active": req.active,
        "panel_url": panel_url
    })))
}

pub(super) async fn get_chat_history(
    State(state): State<SharedState>,
    Path(station_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let sid = sanitize_station_id(&station_id);
    if sid.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Nieprawidłowe stanowisko.",
        ));
    }
    let guard = state.read().await;
    let messages = guard.chat_threads.get(&sid).cloned().unwrap_or_default();
    Ok(Json(json!({
        "ok": true,
        "station_id": sid,
        "messages": messages
    })))
}

#[derive(Deserialize)]
pub(super) struct ChatSendReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    text: String,
    #[serde(default)]
    show_toast: Option<bool>,
}

async fn send_chat_impl(
    state: &SharedState,
    req: ChatSendReq,
    sender_role: ChatSenderRole,
    sender_id: String,
    sender_name: String,
) -> Result<(usize, Vec<ChatMessage>), ApiErr> {
    let clean_text = sanitize_chat_text(&req.text);
    if clean_text.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Treść wiadomości czatu nie może być pusta.",
        ));
    }
    let show_toast = req.show_toast.unwrap_or(false);

    let (cmds, sent_msgs) = {
        let mut guard = state.write().await;
        let targets = guard.collect_target_senders(&req.station_ids, req.all);
        if targets.is_empty() {
            return Err(err_json(
                StatusCode::CONFLICT,
                "Brak wybranych stanowisk online.",
            ));
        }

        let mut outgoing = Vec::with_capacity(targets.len() * 2);
        let mut messages = Vec::with_capacity(targets.len());
        let now_ms = now_epoch_ms();

        for (id, _, tx) in targets {
            let msg = ChatMessage {
                id: Uuid::new_v4().to_string(),
                station_id: id.clone(),
                sender_role,
                sender_id: sender_id.clone(),
                sender_name: sender_name.clone(),
                text: clean_text.clone(),
                timestamp_ms: now_ms,
            };
            let agent_ver = guard
                .agents
                .get(&id)
                .map(|c| c.summary.agent_version.clone())
                .unwrap_or_default();

            guard.push_chat_message(msg.clone());

            if supports_v31_moderator_features(&agent_ver) {
                outgoing.push((
                    tx.clone(),
                    ServerCommand::DeliverChatMessage {
                        message: msg.clone(),
                    },
                ));
                if show_toast {
                    outgoing.push((
                        tx,
                        ServerCommand::ShowMessage {
                            message: format!("{sender_name}: {clean_text}"),
                            duration_secs: 10,
                        },
                    ));
                }
            } else if supports_native_student_hud(&agent_ver) {
                outgoing.push((
                    tx,
                    ServerCommand::ShowMessage {
                        message: format!("{sender_name}: {clean_text}"),
                        duration_secs: 12,
                    },
                ));
            }
            messages.push(msg);
        }
        (outgoing, messages)
    };

    let count = sent_msgs.len();
    dispatch_commands(cmds).await;
    Ok((count, sent_msgs))
}

pub(super) async fn post_teacher_chat_send(
    State(state): State<SharedState>,
    Json(req): Json<ChatSendReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let (count, messages) = send_chat_impl(
        &state,
        req,
        ChatSenderRole::Teacher,
        "teacher".to_string(),
        "Nauczyciel".to_string(),
    )
    .await?;
    Ok(Json(json!({
        "ok": true,
        "count": count,
        "messages": messages
    })))
}

#[derive(Deserialize)]
pub(super) struct ChatReadReq {
    station_id: String,
}

pub(super) async fn post_chat_mark_read(
    State(state): State<SharedState>,
    Json(req): Json<ChatReadReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let sid = sanitize_station_id(&req.station_id);
    if sid.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Nieprawidłowe stanowisko.",
        ));
    }
    let mut guard = state.write().await;
    guard.mark_chat_read(&sid);
    Ok(Json(json!({ "ok": true, "station_id": sid })))
}

#[derive(Deserialize)]
pub(super) struct ArrowReq {
    station_id: String,
    from_x: f32,
    from_y: f32,
    to_x: f32,
    to_y: f32,
    #[serde(default)]
    label: String,
    #[serde(default)]
    color: String,
    #[serde(default)]
    duration_secs: Option<u32>,
}

async fn send_arrow_impl(
    state: &SharedState,
    req: ArrowReq,
    sender_name: String,
) -> Result<ScreenArrow, ApiErr> {
    let sid = sanitize_station_id(&req.station_id);
    if sid.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Nieprawidłowe stanowisko.",
        ));
    }

    let arrow = ScreenArrow {
        id: Uuid::new_v4().to_string(),
        from_x: req.from_x,
        from_y: req.from_y,
        to_x: req.to_x,
        to_y: req.to_y,
        label: req.label,
        color: req.color,
        sender_name,
        duration_secs: req.duration_secs.unwrap_or(10),
    }
    .sanitized();

    let tx = {
        let guard = state.read().await;
        let Some(conn) = guard.agents.get(&sid) else {
            return Err(err_json(
                StatusCode::NOT_FOUND,
                "Nie znaleziono stanowiska.",
            ));
        };
        if !conn.summary.online {
            return Err(err_json(StatusCode::CONFLICT, "Stanowisko jest offline."));
        }
        conn.cmd_tx.clone()
    };

    if let Some(cmd_tx) = tx {
        dispatch_commands(vec![(
            cmd_tx,
            ServerCommand::ShowScreenArrow {
                arrow: arrow.clone(),
            },
        )])
        .await;
    }
    Ok(arrow)
}

#[derive(Deserialize)]
pub(super) struct ClearArrowsReq {
    station_id: String,
}

async fn clear_arrows_impl(state: &SharedState, station_id: &str) -> Result<String, ApiErr> {
    let sid = sanitize_station_id(station_id);
    if sid.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Nieprawidłowe stanowisko.",
        ));
    }
    let tx = {
        let guard = state.read().await;
        guard
            .agents
            .get(&sid)
            .filter(|c| c.summary.online)
            .and_then(|c| c.cmd_tx.clone())
    };
    if let Some(cmd_tx) = tx {
        dispatch_commands(vec![(cmd_tx, ServerCommand::ClearScreenArrows)]).await;
    }
    Ok(sid)
}

pub(super) async fn post_teacher_arrow(
    State(state): State<SharedState>,
    Json(req): Json<ArrowReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let arrow = send_arrow_impl(&state, req, "Nauczyciel".to_string()).await?;
    Ok(Json(json!({ "ok": true, "arrow": arrow })))
}

pub(super) async fn post_teacher_clear_arrows(
    State(state): State<SharedState>,
    Json(req): Json<ClearArrowsReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let sid = clear_arrows_impl(&state, &req.station_id).await?;
    Ok(Json(json!({ "ok": true, "station_id": sid })))
}

// ============================================================================
// ENDPOINTY MODERATORA (WYIZOLOWANA ROLA POMOCNIKA)
// ============================================================================

#[derive(Deserialize)]
pub(super) struct ModeratorAuthReq {
    token: String,
}

pub(super) async fn post_moderator_auth(
    State(state): State<SharedState>,
    Json(body): Json<ModeratorAuthReq>,
) -> Result<Response, ApiErr> {
    let (station_id, station_name) = {
        let guard = state.read().await;
        let Some(sid) =
            verify_moderator_token_subject(&guard.config.session_secret, body.token.trim())
        else {
            return Err(err_json(
                StatusCode::UNAUTHORIZED,
                "Nieprawidłowy lub wygasły token Moderatora.",
            ));
        };
        if !guard.moderators.contains(&sid) {
            return Err(err_json(
                StatusCode::UNAUTHORIZED,
                "To stanowisko nie posiada aktywnej roli Moderatora.",
            ));
        }
        let name = guard
            .agents
            .get(&sid)
            .map(|c| c.summary.name.clone())
            .unwrap_or_else(|| sid.clone());
        (sid, name)
    };

    let token = body.token.trim();
    let cookie_val = format!(
        "{MODERATOR_COOKIE_NAME}={token}; HttpOnly; Path=/; SameSite=Strict; Max-Age={SESSION_TTL_SECS}"
    );
    let mut resp = (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "station_id": station_id,
            "name": station_name
        })),
    )
        .into_response();

    if let Ok(hdr) = HeaderValue::from_str(&cookie_val) {
        resp.headers_mut().insert(header::SET_COOKIE, hdr);
    }
    Ok(resp)
}

pub(super) async fn post_moderator_logout() -> Response {
    let cookie_val =
        format!("{MODERATOR_COOKIE_NAME}=; HttpOnly; Path=/; SameSite=Strict; Max-Age=0");
    let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    if let Ok(hdr) = HeaderValue::from_str(&cookie_val) {
        resp.headers_mut().insert(header::SET_COOKIE, hdr);
    }
    resp
}

pub(super) async fn get_moderator_me(
    State(state): State<SharedState>,
    Extension(identity): Extension<ModeratorIdentity>,
) -> Json<serde_json::Value> {
    let guard = state.read().await;
    let name = guard
        .agents
        .get(&identity.station_id)
        .map(|c| c.summary.name.clone())
        .unwrap_or_else(|| identity.station_id.clone());
    Json(json!({
        "authenticated": true,
        "station_id": identity.station_id,
        "name": name
    }))
}

pub(super) async fn get_moderator_state(
    State(state): State<SharedState>,
    Extension(identity): Extension<ModeratorIdentity>,
) -> Json<serde_json::Value> {
    let guard = state.read().await;
    Json(guard.build_moderator_snapshot(&identity.station_id))
}

pub(super) async fn get_moderator_chat_history(
    State(state): State<SharedState>,
    Path(station_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    get_chat_history(State(state), Path(station_id)).await
}

pub(super) async fn post_moderator_chat_send(
    State(state): State<SharedState>,
    Extension(identity): Extension<ModeratorIdentity>,
    Json(req): Json<ChatSendReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let mod_name = {
        let guard = state.read().await;
        guard
            .agents
            .get(&identity.station_id)
            .map(|c| c.summary.name.clone())
            .unwrap_or_else(|| identity.station_id.clone())
    };
    let sender_name = format!("Moderator ({mod_name})");
    let (count, messages) = send_chat_impl(
        &state,
        req,
        ChatSenderRole::Moderator,
        identity.station_id,
        sender_name,
    )
    .await?;
    Ok(Json(json!({
        "ok": true,
        "count": count,
        "messages": messages
    })))
}

pub(super) async fn post_moderator_chat_read(
    State(state): State<SharedState>,
    Json(req): Json<ChatReadReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    post_chat_mark_read(State(state), Json(req)).await
}

#[derive(Deserialize)]
pub(super) struct ModeratorHandLowerReq {
    station_id: String,
}

pub(super) async fn post_moderator_lower_hand(
    State(state): State<SharedState>,
    Json(req): Json<ModeratorHandLowerReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let sid = sanitize_station_id(&req.station_id);
    if sid.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Nieprawidłowe stanowisko.",
        ));
    }

    let cmd = {
        let mut guard = state.write().await;
        let Some(conn) = guard.agents.get_mut(&sid) else {
            return Err(err_json(
                StatusCode::NOT_FOUND,
                "Nie znaleziono stanowiska.",
            ));
        };
        conn.summary.hand_raised = false;
        conn.summary.hand_note.clear();
        conn.summary.hand_queue_pos = None;
        conn.summary.hand_raised_at_ms = 0;
        let mut cmds = Vec::new();
        if conn.summary.online && supports_native_student_hud(&conn.summary.agent_version) {
            if let Some(tx) = conn.cmd_tx.clone() {
                cmds.push((tx, ServerCommand::SetHandRaised { raised: false }));
            }
        }
        let summary = conn.summary.clone();
        guard.emit_station_upsert(&summary);
        let (q_cmds, q_upserts) = guard.recompute_hand_queue();
        cmds.extend(q_cmds);
        for q_summary in q_upserts {
            guard.emit_station_upsert(&q_summary);
        }
        cmds
    };

    if !cmd.is_empty() {
        dispatch_commands(cmd).await;
    }
    Ok(Json(
        json!({ "ok": true, "station_id": sid, "raised": false }),
    ))
}

pub(super) async fn post_moderator_arrow(
    State(state): State<SharedState>,
    Extension(identity): Extension<ModeratorIdentity>,
    Json(req): Json<ArrowReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let mod_name = {
        let guard = state.read().await;
        guard
            .agents
            .get(&identity.station_id)
            .map(|c| c.summary.name.clone())
            .unwrap_or_else(|| identity.station_id.clone())
    };
    let arrow = send_arrow_impl(&state, req, format!("Moderator ({mod_name})")).await?;
    Ok(Json(json!({ "ok": true, "arrow": arrow })))
}

pub(super) async fn post_moderator_clear_arrows(
    State(state): State<SharedState>,
    Json(req): Json<ClearArrowsReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let sid = clear_arrows_impl(&state, &req.station_id).await?;
    Ok(Json(json!({ "ok": true, "station_id": sid })))
}

// ============================================================================
// WEBSOCKET MODERATORA (/ws/moderator)
// ============================================================================

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ModeratorWsCommand {
    WatchStation { station_id: Option<String> },
}

struct ModSessionGuard {
    state: SharedState,
    mod_session_id: u64,
    released: bool,
}

impl ModSessionGuard {
    fn new(state: SharedState, mod_session_id: u64) -> Self {
        Self {
            state,
            mod_session_id,
            released: false,
        }
    }

    async fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let cmds = {
            let mut guard = self.state.write().await;
            guard.clear_moderator_watch(self.mod_session_id)
        };
        dispatch_commands(cmds).await;
    }
}

impl Drop for ModSessionGuard {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let state = self.state.clone();
        let mod_session_id = self.mod_session_id;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let cmds = {
                    let mut guard = state.write().await;
                    guard.clear_moderator_watch(mod_session_id)
                };
                dispatch_commands(cmds).await;
            });
        }
    }
}

fn extract_station_id_from_binary_frame(pkt: &Bytes) -> Option<&str> {
    if pkt.len() <= 8 || pkt[0] != 0x01 {
        return None;
    }
    let sid_len = pkt[7] as usize;
    if 8 + sid_len > pkt.len() {
        return None;
    }
    std::str::from_utf8(&pkt[8..8 + sid_len]).ok()
}

pub(super) async fn ws_moderator_upgrade(
    ws: WebSocketUpgrade,
    State(state): State<SharedState>,
    Extension(identity): Extension<ModeratorIdentity>,
) -> Response {
    ws.max_message_size(MAX_WS_FRAME_BYTES)
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |socket| handle_moderator_socket(socket, state, identity.station_id))
}

async fn handle_moderator_socket(
    socket: WebSocket,
    state: SharedState,
    moderator_station_id: String,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();

    let (
        mod_session_id,
        snap_json,
        mut mod_rx,
        mut frame_rx,
        mut revoke_rx,
        latest_frames,
        accepting_frames,
    ) = {
        let mut guard = state.write().await;
        let sid = guard.allocate_mod_session_id();
        let snap = guard.build_moderator_snapshot(&moderator_station_id);
        let snap_json = serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_string());
        (
            sid,
            snap_json,
            guard.moderator_tx.subscribe(),
            guard.frame_tx.subscribe(),
            guard.moderator_revoke_tx.subscribe(),
            guard.latest_frames.clone(),
            guard.accepting_frames.clone(),
        )
    };

    let mut session_guard = ModSessionGuard::new(state.clone(), mod_session_id);

    if !matches!(
        timeout(
            Duration::from_secs(10),
            ws_tx.send(Message::Text(snap_json))
        )
        .await,
        Ok(Ok(()))
    ) {
        session_guard.release().await;
        return;
    }

    let mut watched_station_id: Option<String> = None;
    let mut ping_interval = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(20),
        Duration::from_secs(20),
    );
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_activity = tokio::time::Instant::now();

    loop {
        tokio::select! {
            biased;
            rev_res = revoke_rx.recv() => {
                if let Ok(revoked_sid) = rev_res {
                    if revoked_sid == moderator_station_id {
                        let _ = timeout(
                            Duration::from_secs(3),
                            ws_tx.send(Message::Text(r#"{"type":"moderator_revoked"}"#.to_string())),
                        ).await;
                        break;
                    }
                }
            }
            _ = ping_interval.tick() => {
                if last_activity.elapsed() >= Duration::from_secs(60) {
                    tracing::info!(mod_id = %moderator_station_id, "Rozłączanie nieaktywnej sesji /ws/moderator");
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
                        if let Ok(ModeratorWsCommand::WatchStation { station_id }) = serde_json::from_str(&text) {
                            let clean = station_id
                                .map(|s| sanitize_station_id(&s))
                                .filter(|s| !s.is_empty());
                            let cmds = {
                                let mut guard = state.write().await;
                                guard.set_moderator_watch(mod_session_id, clean.clone())
                            };
                            watched_station_id = clean.clone();
                            dispatch_commands(cmds).await;

                            if let Some(ref target_id) = watched_station_id {
                                let cached = {
                                    let frames_guard = latest_frames.read().await;
                                    frames_guard.get(target_id).map(|f| f.packet.clone())
                                };
                                if let Some(pkt) = cached {
                                    if !matches!(
                                        timeout(Duration::from_secs(10), ws_tx.send(Message::Binary(pkt.to_vec()))).await,
                                        Ok(Ok(()))
                                    ) {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        last_activity = tokio::time::Instant::now();
                        if !matches!(
                            timeout(Duration::from_secs(10), ws_tx.send(Message::Pong(payload))).await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_activity = tokio::time::Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(Message::Binary(_))) => {}
                }
            }
            recv_res = mod_rx.recv() => {
                match recv_res {
                    Ok(json_msg) => {
                        if !matches!(
                            timeout(Duration::from_secs(10), ws_tx.send(Message::Text(json_msg))).await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            frame_res = frame_rx.recv() => {
                match frame_res {
                    Ok(bin_pkt) => {
                        let Some(ref target_id) = watched_station_id else {
                            continue;
                        };
                        if !accepting_frames.load(Ordering::Relaxed) {
                            continue;
                        }
                        let Some(pkt_sid) = extract_station_id_from_binary_frame(&bin_pkt) else {
                            continue;
                        };
                        if pkt_sid != target_id.as_str() {
                            continue;
                        }
                        if !matches!(
                            timeout(Duration::from_secs(10), ws_tx.send(Message::Binary(bin_pkt.to_vec()))).await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(ref target_id) = watched_station_id {
                            let cached = {
                                let frames_guard = latest_frames.read().await;
                                frames_guard.get(target_id).map(|f| f.packet.clone())
                            };
                            if let Some(pkt) = cached {
                                let _ = timeout(
                                    Duration::from_secs(10),
                                    ws_tx.send(Message::Binary(pkt.to_vec())),
                                ).await;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    session_guard.release().await;
}
