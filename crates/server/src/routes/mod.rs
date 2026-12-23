use axum::body::{to_bytes, Body};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, FromRequest, Multipart, Path, Query, Request, State,
};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use tablica_protocol::auth::{
    generate_random_hex, issue_session_token, now_epoch_ms, now_epoch_secs, verify_agent_hmac,
    verify_secret, verify_session_token,
};
use tablica_protocol::crypto::{constant_time_eq, sha256_hex};
use tablica_protocol::demo_relay::plan_demo_relay_tree;
use tablica_protocol::embedded_config::append_embedded_config;
use tablica_protocol::model::{
    default_macros, normalize_station_name, sanitize_file_name, sanitize_single_segment,
    sanitize_station_id, AgentConfig, ClassroomLayout, ClassroomMode, LessonStepsConfig,
    MacroPreset, StationSummary,
};
use tablica_protocol::protocol::{
    decode_msgpack, encode_msgpack, AgentMessage, DemoRelayRole, ExecContext, FileDestination,
    ImageFormat, InputEvent, PowerKind, ServerCommand, ShellKind, StreamMode, UpdateStage,
};
use tablica_protocol::voice_codec::{parse_voice_ws_packet, VOICE_PACKET_MAGIC};
use tablica_protocol::{
    DEFAULT_DEMO_RELAY_PORT, MAX_SEND_FILE_BYTES, MAX_UPLOAD_BYTES, MAX_WS_FRAME_BYTES,
};
use tokio::sync::{broadcast, mpsc, watch, RwLock};
use tokio::time::{interval, timeout, Duration};
use tower_http::limit::RequestBodyLimitLayer;
use uuid::Uuid;

use crate::config::{ota_component_filename, EMBEDDED_AGENT_BYTES};
use crate::demo_capture::{TeacherScreenCapturer, TeacherTileCapturer};
use crate::discovery::{detect_network_info, is_tailscale_ipv4, parse_mac_bytes, send_wol_packets};
use crate::state::{
    dispatch_commands, encode_teacher_binary_frame, AgentConn, PendingOta, SharedState,
    StoredFrame, TeacherWsEvent,
};

mod assets;
mod auth;
mod classroom_tools;
mod demo;
mod files;
mod first_aid;
mod moderator;
mod ota;
mod policies;
mod stations;
mod ws_agent;
mod ws_teacher;

use assets::static_handler;
use auth::{
    auth_login, auth_logout, auth_me, get_pairing, get_pairing_download_agent, get_state,
    require_teacher_middleware,
};
use classroom_tools::{
    delete_lesson_template, get_lesson_templates, post_checkin_request, post_checkin_set,
    post_lesson_template, post_poll_start, post_poll_stop, post_timer,
};
use demo::post_demo;
use files::{get_collected_batch_zip, get_collected_file, post_files_collect, post_files_send};
use first_aid::{
    get_first_aid_download_assistant, get_first_aid_state, post_first_aid_help,
    post_first_aid_program,
};
use moderator::{
    get_chat_history, get_moderator_chat_history, get_moderator_me, get_moderator_state,
    post_chat_mark_read, post_moderator_arrow, post_moderator_auth, post_moderator_chat_read,
    post_moderator_chat_send, post_moderator_clear_arrows, post_moderator_logout,
    post_moderator_lower_hand, post_set_moderator, post_teacher_arrow, post_teacher_chat_send,
    post_teacher_clear_arrows, require_moderator_middleware, ws_moderator_upgrade,
};
pub use ota::build_legacy_v200_ota_rescue_script;
use ota::{get_ota_download, post_ota_trigger};
use policies::{
    post_audio_mute, post_classroom_mode, post_content_block, post_exam_mode, post_file_lock,
    post_lesson_steps, post_lock, post_personalization_policy, post_reset_room, post_voice,
};
use stations::{
    delete_macro, get_macros, post_hand, post_launch, post_layout, post_macro, post_message,
    post_power, post_shell_run, post_wol,
};
use ws_agent::{ws_agent_upgrade, ws_agent_video_upgrade};
use ws_teacher::{ws_teacher_upgrade, ws_teacher_video_upgrade};

const SESSION_COOKIE_NAME: &str = "tablica_session";
const SESSION_TTL_SECS: i64 = 43_200;
const AGENT_AUTH_MAX_SKEW_MS: i64 = 120_000;
const AGENT_AUTH_TIMEOUT_SECS: u64 = 15;

type ApiErr = (StatusCode, Json<serde_json::Value>);

fn err_json(status: StatusCode, msg: impl Into<String>) -> ApiErr {
    (
        status,
        Json(json!({
            "ok": false,
            "error": msg.into()
        })),
    )
}

/// Buduje kompletny router HTTP/REST/WebSocket dla serwera Tablica RMM.
pub fn build_router(state: SharedState) -> Router {
    let protected = Router::new()
        .route("/api/state", get(get_state))
        .route("/api/pairing", get(get_pairing))
        .route(
            "/api/pairing/download-agent",
            get(get_pairing_download_agent),
        )
        .route("/api/layout", post(post_layout))
        .route("/api/macros", get(get_macros).post(post_macro))
        .route("/api/macros/:id", delete(delete_macro))
        .route("/api/shell/run", post(post_shell_run))
        .route("/api/lock", post(post_lock))
        .route("/api/content-block", post(post_content_block))
        .route("/api/exam-block", post(post_exam_mode))
        .route("/api/exam-mode", post(post_exam_mode))
        .route("/api/classroom-mode", post(post_classroom_mode))
        .route("/api/audio-mute", post(post_audio_mute))
        .route("/api/reset-room", post(post_reset_room))
        .route(
            "/api/personalization-policy",
            post(post_personalization_policy),
        )
        .route("/api/file-lock", post(post_file_lock))
        .route("/api/lesson-steps", post(post_lesson_steps))
        .route("/api/voice", post(post_voice))
        .route("/api/hand", post(post_hand))
        .route("/api/message", post(post_message))
        .route("/api/launch", post(post_launch))
        .route("/api/wol", post(post_wol))
        .route("/api/demo", post(post_demo))
        .route("/api/power", post(post_power))
        .route(
            "/api/files/send",
            post(post_files_send).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route("/api/files/collect", post(post_files_collect))
        .route("/api/collected/:batch/zip", get(get_collected_batch_zip))
        .route("/api/collected/:batch/:file", get(get_collected_file))
        .route("/api/timer", post(post_timer))
        .route("/api/poll/start", post(post_poll_start))
        .route("/api/poll/stop", post(post_poll_stop))
        .route(
            "/api/lesson-templates",
            get(get_lesson_templates).post(post_lesson_template),
        )
        .route("/api/lesson-templates/:id", delete(delete_lesson_template))
        .route("/api/checkin/request", post(post_checkin_request))
        .route("/api/checkin/set", post(post_checkin_set))
        .route("/api/ota/trigger", post(post_ota_trigger))
        .route("/api/self-update/status", get(ota::get_self_update_status))
        .route("/api/self-update/apply", post(ota::post_self_update_apply))
        .route("/api/moderator", post(post_set_moderator))
        .route("/api/chat/:station_id", get(get_chat_history))
        .route("/api/chat/send", post(post_teacher_chat_send))
        .route("/api/chat/read", post(post_chat_mark_read))
        .route("/api/pointer/arrow", post(post_teacher_arrow))
        .route("/api/pointer/clear", post(post_teacher_clear_arrows))
        .route("/api/first-aid/program", post(post_first_aid_program))
        .route(
            "/api/first-aid/download-assistant",
            get(get_first_aid_download_assistant),
        )
        .route("/ws/teacher", get(ws_teacher_upgrade))
        .route("/ws/teacher/video", get(ws_teacher_video_upgrade))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_teacher_middleware,
        ));

    let moderator_protected = Router::new()
        .route("/api/moderator/me", get(get_moderator_me))
        .route("/api/moderator/state", get(get_moderator_state))
        .route(
            "/api/moderator/chat/:station_id",
            get(get_moderator_chat_history),
        )
        .route("/api/moderator/chat/send", post(post_moderator_chat_send))
        .route("/api/moderator/chat/read", post(post_moderator_chat_read))
        .route("/api/moderator/hand", post(post_moderator_lower_hand))
        .route("/api/moderator/pointer/arrow", post(post_moderator_arrow))
        .route(
            "/api/moderator/pointer/clear",
            post(post_moderator_clear_arrows),
        )
        .route("/ws/moderator", get(ws_moderator_upgrade))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_moderator_middleware,
        ));

    Router::new()
        .route("/api/auth/me", get(auth_me))
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/logout", post(auth_logout))
        .route("/api/moderator/auth", post(post_moderator_auth))
        .route("/api/moderator/logout", post(post_moderator_logout))
        .route("/api/ota/download/:component", get(get_ota_download))
        .route("/api/first-aid/state", get(get_first_aid_state))
        .route("/api/first-aid/help", post(post_first_aid_help))
        .route("/ws/agent", get(ws_agent_upgrade))
        .route("/ws/agent/video", get(ws_agent_video_upgrade))
        .merge(protected)
        .merge(moderator_protected)
        .fallback(static_handler)
        .layer(RequestBodyLimitLayer::new(MAX_UPLOAD_BYTES))
        .with_state(state)
}

fn parse_version_major_minor(version: &str) -> (u32, u32) {
    let clean = version.trim().trim_start_matches(['v', 'V']);
    let mut parts = clean.split('.');
    let major: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor)
}

fn supports_native_content_block(version: &str) -> bool {
    parse_version_major_minor(version) >= (2, 2)
}

fn supports_native_student_hud(version: &str) -> bool {
    parse_version_major_minor(version) >= (2, 4)
}

fn supports_native_demo(version: &str) -> bool {
    parse_version_major_minor(version) >= (2, 4)
}

fn supports_demo_pro(version: &str) -> bool {
    parse_version_major_minor(version) >= (2, 5)
}

fn supports_v26_classroom_features(version: &str) -> bool {
    parse_version_major_minor(version) >= (2, 6)
}

fn supports_v27_system_lockdown(version: &str) -> bool {
    parse_version_major_minor(version) >= (2, 7)
}

fn supports_v30_cockpit(version: &str) -> bool {
    parse_version_major_minor(version) >= (3, 0)
}

pub(super) fn supports_v31_moderator_features(version: &str) -> bool {
    parse_version_major_minor(version) >= (3, 1)
}

pub(super) fn supports_v41_features(version: &str) -> bool {
    parse_version_major_minor(version) >= (4, 1)
}

#[cfg(test)]
mod tests {
    use super::policies::{build_exam_mode_system_script, build_legacy_file_lock_script};
    use super::stations::is_private_lan_ipv4;
    use super::*;

    #[test]
    fn builds_and_validates_legacy_v200_ota_rescue_script() {
        assert!(build_legacy_v200_ota_rescue_script("too-short").is_none());
        assert!(build_legacy_v200_ota_rescue_script(&"z".repeat(64)).is_none());

        let sha = "a1b2c3d4".repeat(8);
        let script = build_legacy_v200_ota_rescue_script(&sha).expect("valid rescue script");
        assert!(script.is_ascii());
        assert!(script.contains(&sha));
        assert!(script.contains("TablicaLabAgent"));
        assert!(script.contains("schtasks.exe"));
        assert!(script.contains("ota-swap.cmd"));

        // Weryfikacja składni PowerShell AST + brak błędów w skrypcie ratunkowym i wewnętrznym swapie
        let b64_check = {
            let wrapped = format!(
                "$s = @'\n{script}\n'@; $err=$null; $tok=$null; [void][System.Management.Automation.Language.Parser]::ParseInput($s, [ref]$tok, [ref]$err); if ($err.Count -gt 0) {{ $err | Out-String | Write-Error; exit 1 }}; Write-Output 'AST_OK'"
            );
            let mut utf16 = Vec::with_capacity(wrapped.len() * 2);
            for u in wrapped.encode_utf16() {
                utf16.extend_from_slice(&u.to_le_bytes());
            }
            BASE64_STANDARD.encode(&utf16)
        };
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-EncodedCommand",
                &b64_check,
            ])
            .output()
            .expect("spawn ps ast check");
        assert!(
            out.status.success(),
            "PowerShell AST check failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("AST_OK"));
    }

    #[test]
    fn validates_theme_and_personalization_macro_scripts_ast() {
        let macros = tablica_protocol::model::default_macros();
        for id in ["enforce_light_navy_theme", "unlock_personalization"] {
            let macro_def = macros.iter().find(|m| m.id == id).expect("macro exists");
            let wrapped = format!(
                "$s = @'\n{}\n'@; $err=$null; $tok=$null; [void][System.Management.Automation.Language.Parser]::ParseInput($s, [ref]$tok, [ref]$err); if ($err.Count -gt 0) {{ $err | Out-String | Write-Error; exit 1 }}; Write-Output 'AST_OK'",
                macro_def.script
            );
            let mut utf16 = Vec::with_capacity(wrapped.len() * 2);
            for u in wrapped.encode_utf16() {
                utf16.extend_from_slice(&u.to_le_bytes());
            }
            let b64_check = BASE64_STANDARD.encode(&utf16);
            let out = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-EncodedCommand",
                    &b64_check,
                ])
                .output()
                .expect("spawn ps ast check");
            assert!(
                out.status.success(),
                "PowerShell AST check failed for {id}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(String::from_utf8_lossy(&out.stdout).contains("AST_OK"));
        }
    }

    #[test]
    fn detects_demo_pro_versions_and_private_lan_ipv4() {
        assert!(!supports_native_demo("2.3.0"));
        assert!(supports_native_demo("2.4.0"));
        assert!(supports_native_demo("2.5.0"));
        assert!(!supports_demo_pro("2.4.9"));
        assert!(supports_demo_pro("2.5.0"));
        assert!(supports_demo_pro("2.5.1"));
        assert!(!supports_v26_classroom_features("2.5.9"));
        assert!(supports_v26_classroom_features("2.6.0"));
        assert!(!supports_v27_system_lockdown("2.6.0"));
        assert!(supports_v27_system_lockdown("2.7.0"));

        assert!(is_private_lan_ipv4("192.168.1.42"));
        assert!(is_private_lan_ipv4("10.10.0.5"));
        assert!(is_private_lan_ipv4("172.16.4.12"));
        assert!(!is_private_lan_ipv4("100.64.0.8"));
        assert!(!is_private_lan_ipv4("8.8.8.8"));
    }

    #[test]
    fn validates_legacy_file_lock_and_exam_mode_powershell_ast() {
        let scripts = [
            build_legacy_file_lock_script(true),
            build_legacy_file_lock_script(false),
            build_exam_mode_system_script(true),
            build_exam_mode_system_script(false),
        ];
        for script in scripts {
            let wrapped = format!(
                "$s = @'\n{script}\n'@; $err=$null; $tok=$null; [void][System.Management.Automation.Language.Parser]::ParseInput($s, [ref]$tok, [ref]$err); if ($err.Count -gt 0) {{ $err | Out-String | Write-Error; exit 1 }}; Write-Output 'AST_OK'"
            );
            let mut utf16 = Vec::with_capacity(wrapped.len() * 2);
            for u in wrapped.encode_utf16() {
                utf16.extend_from_slice(&u.to_le_bytes());
            }
            let b64_check = BASE64_STANDARD.encode(&utf16);
            let out = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-EncodedCommand",
                    &b64_check,
                ])
                .output()
                .expect("spawn ps ast check");
            assert!(
                out.status.success(),
                "PowerShell AST check failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(String::from_utf8_lossy(&out.stdout).contains("AST_OK"));
        }
    }
}
