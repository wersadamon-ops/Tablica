#![allow(unused_imports)]
mod common;
use common::*;

use axum::body::{to_bytes, Body};
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use hyper::body::Incoming;
use hyper::service::{service_fn, Service as HyperService};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use rand::RngCore;
use serde_json::Value;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tablica_protocol::auth::{compute_agent_hmac, now_epoch_ms};
use tablica_protocol::crypto::sha256_hex;
use tablica_protocol::protocol::{
    decode_msgpack, encode_msgpack, AgentMessage, CollectedFileEntry, ExecContext, ImageFormat,
    ServerCommand, ShellKind, StreamMode,
};
use tablica_protocol::video_frame::{
    decode_teacher_binary_frame, encode_agent_binary_frame, TEACHER_VIDEO_FRAME_MAGIC,
};
use tablica_protocol::voice_codec::{pack_voice_ws_packet, VOICE_CODEC_ULAW, VOICE_SAMPLE_RATE};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;

use tablica_server::config::load_or_init_config;
use tablica_server::discovery::NetworkInfo;
use tablica_server::routes::build_router;
use tablica_server::state::AppState;
use tablica_server::tls::load_or_init_tls;

#[tokio::test]
async fn agent_hmac_validation_replay_protection_and_teacher_stream_lifecycle() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    // /ws/teacher bez cookie musi zostać odrzucony (401)
    let unauth_teacher = RawWsClient::connect(addr, "/ws/teacher", None).await;
    assert!(matches!(unauth_teacher, Err(StatusCode::UNAUTHORIZED)));

    // 1. Agent ze złym HMAC zostaje odrzucony
    let mut bad_agent = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent connect");
    let bad_auth = AgentMessage::Auth {
        station_id: "stanowisko_01".to_string(),
        station_name: "pc-1".to_string(),
        hostname: "PC01".to_string(),
        os_user: "uczen".to_string(),
        agent_version: "2.0.0".to_string(),
        nonce: "nonce-bad-1".to_string(),
        timestamp_ms: now_epoch_ms(),
        hmac_hex: "00".repeat(32),
        mac_addr: String::new(),
    };
    bad_agent
        .send_binary(&encode_msgpack(&bad_auth).expect("encode"))
        .await;
    let (op, data) = bad_agent.recv_frame().await;
    assert_eq!(op, 0x2);
    let resp: ServerCommand = decode_msgpack(&data).expect("decode");
    assert!(matches!(
        resp,
        ServerCommand::AuthResult {
            accepted: false,
            ..
        }
    ));
    bad_agent.close().await;

    // 2. Agent z poprawnym HMAC zostaje zaakceptowany
    let mut agent = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent connect");
    let ts = now_epoch_ms();
    let nonce = "unique-nonce-abc-123".to_string();
    let sig = compute_agent_hmac(&env.psk, "pc-1", &nonce, ts).expect("hmac");
    let ok_auth = AgentMessage::Auth {
        station_id: "pc-1".to_string(),
        station_name: "pc-1".to_string(),
        hostname: "PC01".to_string(),
        os_user: "janek".to_string(),
        agent_version: "2.0.0".to_string(),
        nonce: nonce.clone(),
        timestamp_ms: ts,
        hmac_hex: sig.clone(),
        mac_addr: String::new(),
    };
    agent
        .send_binary(&encode_msgpack(&ok_auth).expect("encode"))
        .await;

    let (op, data) = agent.recv_frame().await;
    assert_eq!(op, 0x2);
    let auth_res: ServerCommand = decode_msgpack(&data).expect("decode");
    assert!(matches!(
        auth_res,
        ServerCommand::AuthResult {
            accepted: true,
            ref assigned_id,
            ..
        } if assigned_id == "pc_1"
    ));

    // 3. Próba replay z tym samym nonce musi zostać odrzucona
    let mut replay_agent = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws replay connect");
    replay_agent
        .send_binary(&encode_msgpack(&ok_auth).expect("encode"))
        .await;
    let (_, replay_data) = replay_agent.recv_frame().await;
    let replay_res: ServerCommand = decode_msgpack(&replay_data).expect("decode");
    assert!(matches!(
        replay_res,
        ServerCommand::AuthResult {
            accepted: false,
            ..
        }
    ));
    replay_agent.close().await;

    // 4. Nauczyciel łączy się do /ws/teacher -> dostaje Snapshot, a agent (0 -> 1) dostaje Grid
    let mut teacher = RawWsClient::connect(addr, "/ws/teacher", Some(&cookie))
        .await
        .expect("ws teacher connect");
    let (t_op, t_bytes) = teacher.recv_frame().await;
    assert_eq!(t_op, 0x1);
    let snap: Value = serde_json::from_slice(&t_bytes).expect("snapshot json");
    assert_eq!(snap["type"], "snapshot");
    assert_eq!(snap["stations"][0]["id"], "pc_1");

    let (_, cmd_bytes) = agent.recv_frame().await;
    let cmd: ServerCommand = decode_msgpack(&cmd_bytes).expect("decode grid");
    assert!(matches!(
        cmd,
        ServerCommand::SetScreenStream {
            mode: StreamMode::Grid,
            target_width: 640,
            quality: 68,
            interval_ms: 1200
        }
    ));

    // 5. Nauczyciel klika WatchStation -> agent dostaje Focus (1920px, Q=86, 66ms)
    teacher
        .send_text(r#"{"type":"watch_station","station_id":"pc_1"}"#)
        .await;
    let (_, focus_bytes) = agent.recv_frame().await;
    let focus_cmd: ServerCommand = decode_msgpack(&focus_bytes).expect("decode focus");
    assert!(matches!(
        focus_cmd,
        ServerCommand::SetScreenStream {
            mode: StreamMode::Focus,
            target_width: 1920,
            quality: 86,
            interval_ms: 66
        }
    ));

    // 5b. Agent wysyła klatkę ekranu -> nauczyciel dostaje pakiet binarny opcode 0x2 bez Base64
    let sample_jpeg = vec![0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0xFF, 0xD9];
    let frame_msg = AgentMessage::ScreenFrame {
        width: 1280,
        height: 720,
        format: tablica_protocol::protocol::ImageFormat::Jpeg,
        is_keyframe: true,
        bytes: sample_jpeg.clone(),
    };
    agent
        .send_binary(&encode_msgpack(&frame_msg).expect("encode frame"))
        .await;
    let (bin_op, bin_bytes) = teacher.recv_frame().await;
    assert_eq!(bin_op, 0x2);
    assert_eq!(bin_bytes[0], 0x01);
    assert_eq!(u16::from_le_bytes([bin_bytes[2], bin_bytes[3]]), 1280);
    assert_eq!(u16::from_le_bytes([bin_bytes[4], bin_bytes[5]]), 720);
    let sid_len = bin_bytes[7] as usize;
    assert_eq!(&bin_bytes[8..8 + sid_len], b"pc_1");
    assert_eq!(&bin_bytes[8 + sid_len..], sample_jpeg.as_slice());

    // 6. Zamknięcie sesji nauczyciela (1 -> 0) -> agent dostaje StreamMode::Off
    teacher.close().await;
    let (_, off_bytes) = agent.recv_frame().await;
    let off_cmd: ServerCommand = decode_msgpack(&off_bytes).expect("decode off");
    assert!(matches!(
        off_cmd,
        ServerCommand::SetScreenStream {
            mode: StreamMode::Off,
            ..
        }
    ));

    agent.close().await;
}

#[tokio::test]
async fn v310_moderator_role_isolation_chat_and_screen_arrows() {
    let env = setup_test_env();
    let addr = spawn_http_server(env.router.clone()).await;
    let cookie = login_cookie(&env.router, "admin123").await;

    // Trasa /moderator serwuje dedykowany HTML panelu moderatora
    let req_mod_html = Request::builder()
        .method("GET")
        .uri("/moderator")
        .body(Body::empty())
        .expect("mod html req");
    let (status, _, body) = call_router(&env.router, req_mod_html).await;
    assert_eq!(status, StatusCode::OK);
    let mod_html = String::from_utf8_lossy(&body);
    assert!(mod_html.contains("Panel Moderatora"));
    assert!(mod_html.contains("moderator") && mod_html.contains(".js"));

    async fn connect_v31_agent(addr: SocketAddr, psk: &str, sid: &str, name: &str) -> RawWsClient {
        let mut client = RawWsClient::connect(addr, "/ws/agent", None)
            .await
            .expect("ws agent");
        let ts = now_epoch_ms();
        let nonce = format!("v310-{sid}-{ts}");
        let sig = compute_agent_hmac(psk, sid, &nonce, ts).expect("hmac");
        client
            .send_binary(
                &encode_msgpack(&AgentMessage::Auth {
                    station_id: sid.to_string(),
                    station_name: name.to_string(),
                    hostname: format!("PC-{sid}"),
                    os_user: "uczen".to_string(),
                    agent_version: "3.1.0".to_string(),
                    nonce,
                    timestamp_ms: ts,
                    hmac_hex: sig,
                    mac_addr: String::new(),
                })
                .expect("auth msg"),
            )
            .await;
        client
    }

    let mut pc1 = connect_v31_agent(addr, &env.psk, "pc_01", "Stanowisko 01").await;
    let _ = pc1.recv_frame().await; // AuthResult

    let mut pc2 = connect_v31_agent(addr, &env.psk, "pc_02", "Stanowisko 02").await;
    let _ = pc2.recv_frame().await; // AuthResult

    // Nauczyciel mianuje pc_01 Moderatorem
    let req_grant = Request::builder()
        .method("POST")
        .uri("/api/moderator")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_id":"pc_01","active":true,"open_now":true}"#,
        ))
        .expect("grant mod req");
    let (status, _, body) = call_router(&env.router, req_grant).await;
    assert_eq!(status, StatusCode::OK);
    let grant_json: Value = serde_json::from_slice(&body).expect("grant json");
    assert_eq!(grant_json["active"], true);
    let panel_url = grant_json["panel_url"].as_str().expect("panel_url");
    let token = panel_url
        .split("token=")
        .nth(1)
        .expect("token in panel_url")
        .to_string();

    // Agent pc_01 odbiera SetModeratorStatus { active: true, .. }
    let (_, raw_cmd) = tokio::time::timeout(std::time::Duration::from_secs(2), pc1.recv_frame())
        .await
        .expect("pc1 mod cmd");
    let mod_cmd: ServerCommand = decode_msgpack(&raw_cmd).expect("decode mod cmd");
    assert!(matches!(
        mod_cmd,
        ServerCommand::SetModeratorStatus {
            active: true,
            open_now: true,
            ..
        }
    ));

    // Logowanie moderatora tokenem -> cookie tablica_mod_session
    let req_mod_auth = Request::builder()
        .method("POST")
        .uri("/api/moderator/auth")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({ "token": token }).to_string(),
        ))
        .expect("mod auth req");
    let (status, headers, _) = call_router(&env.router, req_mod_auth).await;
    assert_eq!(status, StatusCode::OK);
    let mod_cookie = headers
        .get(header::SET_COOKIE)
        .expect("mod Set-Cookie")
        .to_str()
        .expect("str")
        .split(';')
        .next()
        .expect("cookie kv")
        .to_string();

    // Twarda izolacja uprawnień: cookie moderatora NIE ma dostępu do endpointów Admina
    for (method, uri, body_str) in [
        (
            "POST",
            "/api/shell/run",
            r#"{"station_ids":["pc_02"],"context":"system","shell":"power_shell","script":"whoami"}"#,
        ),
        (
            "POST",
            "/api/lock",
            r#"{"station_ids":["pc_02"],"active":true}"#,
        ),
        (
            "POST",
            "/api/power",
            r#"{"station_ids":["pc_02"],"action":"restart"}"#,
        ),
        ("GET", "/api/pairing", ""),
        (
            "POST",
            "/api/moderator",
            r#"{"station_id":"pc_02","active":true}"#,
        ),
    ] {
        let req_admin = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, &mod_cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body_str))
            .expect("admin forbidden req");
        let (st, _, _) = call_router(&env.router, req_admin).await;
        assert_eq!(
            st,
            StatusCode::UNAUTHORIZED,
            "Moderator nie może mieć dostępu do {method} {uri}"
        );
    }

    // Moderator pobiera własny stan i łączy się przez /ws/moderator
    let req_mod_state = Request::builder()
        .method("GET")
        .uri("/api/moderator/state")
        .header(header::COOKIE, &mod_cookie)
        .body(Body::empty())
        .expect("mod state req");
    let (status, _, body) = call_router(&env.router, req_mod_state).await;
    assert_eq!(status, StatusCode::OK);
    let mod_state_json: Value = serde_json::from_slice(&body).expect("mod state json");
    assert_eq!(mod_state_json["moderator_station_id"], "pc_01");

    let mut mod_ws = RawWsClient::connect(addr, "/ws/moderator", Some(&mod_cookie))
        .await
        .expect("ws moderator");
    let (_, snap_bytes) = mod_ws.recv_frame().await;
    let snap_json: Value = serde_json::from_slice(&snap_bytes).expect("mod snap json");
    assert_eq!(snap_json["type"], "snapshot");

    // Moderator wysyła instrukcję czatu + powiadomienie do pc_02
    let req_mod_chat = Request::builder()
        .method("POST")
        .uri("/api/moderator/chat/send")
        .header(header::COOKIE, &mod_cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["pc_02"],"text":"Otwórz proszę plik zadanie.py","show_toast":true}"#,
        ))
        .expect("mod chat send");
    let (status, _, _) = call_router(&env.router, req_mod_chat).await;
    assert_eq!(status, StatusCode::OK);

    let mut got_chat = false;
    let mut got_toast = false;
    for _ in 0..4 {
        match tokio::time::timeout(std::time::Duration::from_millis(500), pc2.recv_frame()).await {
            Ok((_, frame)) => {
                if let Ok(cmd) = decode_msgpack::<ServerCommand>(&frame) {
                    match cmd {
                        ServerCommand::DeliverChatMessage { message } => {
                            assert_eq!(message.text, "Otwórz proszę plik zadanie.py");
                            got_chat = true;
                        }
                        ServerCommand::ShowMessage { message, .. } => {
                            assert!(message.contains("Otwórz proszę plik zadanie.py"));
                            got_toast = true;
                        }
                        _ => {}
                    }
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        got_chat && got_toast,
        "pc_02 powinien odebrać DeliverChatMessage i ShowMessage"
    );

    // Uczeń pc_02 odpowiada w czacie -> moderator widzi wiadomość na /ws/moderator
    pc2.send_binary(
        &encode_msgpack(&AgentMessage::StudentChatMessage {
            text: "Nie widzę przycisku Zapisz".to_string(),
        })
        .expect("student chat"),
    )
    .await;

    let mut mod_saw_reply = false;
    for _ in 0..6 {
        match tokio::time::timeout(std::time::Duration::from_millis(500), mod_ws.recv_frame()).await
        {
            Ok((_, frame)) => {
                if let Ok(val) = serde_json::from_slice::<Value>(&frame) {
                    if val["type"] == "chat_message"
                        && val["message"]["text"] == "Nie widzę przycisku Zapisz"
                    {
                        mod_saw_reply = true;
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        mod_saw_reply,
        "Panel Moderatora powinien odebrać odpowiedź ucznia"
    );

    // Moderator wskazuje strzałką na ekranie pc_02, a potem czyści strzałki
    let req_arrow = Request::builder()
        .method("POST")
        .uri("/api/moderator/pointer/arrow")
        .header(header::COOKIE, &mod_cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r##"{"station_id":"pc_02","from_x":0.2,"from_y":0.2,"to_x":0.8,"to_y":0.4,"label":"Kliknij tutaj","color":"#2563eb"}"##,
        ))
        .expect("mod arrow req");
    let (status, _, _) = call_router(&env.router, req_arrow).await;
    assert_eq!(status, StatusCode::OK);

    let (_, arrow_raw) = tokio::time::timeout(std::time::Duration::from_secs(2), pc2.recv_frame())
        .await
        .expect("pc2 arrow frame");
    let arrow_cmd: ServerCommand = decode_msgpack(&arrow_raw).expect("decode arrow");
    assert!(matches!(
        arrow_cmd,
        ServerCommand::ShowScreenArrow { ref arrow }
            if arrow.label == "Kliknij tutaj" && arrow.color == "#2563eb"
    ));

    let req_clear = Request::builder()
        .method("POST")
        .uri("/api/moderator/pointer/clear")
        .header(header::COOKIE, &mod_cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"station_id":"pc_02"}"#))
        .expect("mod clear req");
    let (status, _, _) = call_router(&env.router, req_clear).await;
    assert_eq!(status, StatusCode::OK);

    let (_, clear_raw) = tokio::time::timeout(std::time::Duration::from_secs(2), pc2.recv_frame())
        .await
        .expect("pc2 clear frame");
    let clear_cmd: ServerCommand = decode_msgpack(&clear_raw).expect("decode clear");
    assert!(matches!(clear_cmd, ServerCommand::ClearScreenArrows));

    // Nauczyciel odbiera rolę Moderatora -> natychmiastowy revoke na WS i 401 na REST
    let req_revoke = Request::builder()
        .method("POST")
        .uri("/api/moderator")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"station_id":"pc_01","active":false}"#))
        .expect("revoke mod req");
    let (status, _, _) = call_router(&env.router, req_revoke).await;
    assert_eq!(status, StatusCode::OK);

    let mut saw_revoked_ws = false;
    for _ in 0..4 {
        match tokio::time::timeout(std::time::Duration::from_millis(500), mod_ws.recv_frame()).await
        {
            Ok((_, frame)) => {
                if let Ok(val) = serde_json::from_slice::<Value>(&frame) {
                    if val["type"] == "moderator_revoked" {
                        saw_revoked_ws = true;
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        saw_revoked_ws,
        "/ws/moderator powinien otrzymać moderator_revoked"
    );

    let req_after_revoke = Request::builder()
        .method("GET")
        .uri("/api/moderator/state")
        .header(header::COOKIE, &mod_cookie)
        .body(Body::empty())
        .expect("mod state after revoke");
    let (status, _, _) = call_router(&env.router, req_after_revoke).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    mod_ws.close().await;
    pc1.close().await;
    pc2.close().await;
}

#[tokio::test]
async fn wizualne_pogotowie_routes_and_help_queue() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;

    // 1. Trasa /uczen serwuje HTML Wizualnego Pogotowia
    let req_uczen = Request::builder()
        .method("GET")
        .uri("/uczen")
        .body(Body::empty())
        .expect("uczen req");
    let (status, _, body) = call_router(&env.router, req_uczen).await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("Wizualne Pogotowie"));

    // 2. Nauczyciel zmienia filtr programu na Paint
    let req_prog = Request::builder()
        .method("POST")
        .uri("/api/first-aid/program")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"active_program":"paint"}"#))
        .expect("prog req");
    let (status, _, _) = call_router(&env.router, req_prog).await;
    assert_eq!(status, StatusCode::OK);

    // 3. Publiczny /api/first-aid/state zwraca aktywny filtr programu
    let req_state = Request::builder()
        .method("GET")
        .uri("/api/first-aid/state")
        .body(Body::empty())
        .expect("state req");
    let (status, _, body) = call_router(&env.router, req_state).await;
    assert_eq!(status, StatusCode::OK);
    let state_json: Value = serde_json::from_slice(&body).expect("state json");
    assert_eq!(state_json["active_program"], "paint");
    assert_eq!(state_json["assistant_available"], true);

    // 4. Pobieranie AsystentUcznia.exe dla nauczyciela
    let req_dl = Request::builder()
        .method("GET")
        .uri("/api/first-aid/download-assistant")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("dl req");
    let (status, headers, body) = call_router(&env.router, req_dl).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.starts_with(b"MZ"));
    assert_eq!(
        headers
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"AsystentUcznia.exe\"")
    );

    // 5. Zgłoszenie problemu z panelu ucznia trafia do kolejki pomocy
    let req_help = Request::builder()
        .method("POST")
        .uri("/api/first-aid/help")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_name":"Stanowisko 07","symptom_id":"zapisz_plik","symptom_label":"Zapisz plik","program":"paint"}"#,
        ))
        .expect("help req");
    let (status, _, body) = call_router(&env.router, req_help).await;
    assert_eq!(status, StatusCode::OK);
    let help_json: Value = serde_json::from_slice(&body).expect("help json");
    assert_eq!(help_json["ok"], true);
    assert_eq!(help_json["queue_pos"], 1);
    assert!(help_json["note"]
        .as_str()
        .unwrap_or("")
        .contains("Zapisz plik"));
}

#[tokio::test]
async fn v410_timer_poll_templates_checkin_submit_and_zip() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    // 1. Szablony lekcji: 3 domyślne + tworzenie i usuwanie własnego szablonu
    let req_state = Request::builder()
        .method("GET")
        .uri("/api/state")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("state req");
    let (st_code, _, st_body) = call_router(&env.router, req_state).await;
    assert_eq!(st_code, StatusCode::OK);
    let st_json: Value = serde_json::from_slice(&st_body).expect("state json");
    assert_eq!(
        st_json["lesson_templates"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0),
        3
    );

    let req_tpl_list = Request::builder()
        .method("GET")
        .uri("/api/lesson-templates")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("tpl list");
    let (tpl_st, _, tpl_body) = call_router(&env.router, req_tpl_list).await;
    assert_eq!(tpl_st, StatusCode::OK);
    let tpl_json: Value = serde_json::from_slice(&tpl_body).expect("tpl list json");
    assert_eq!(tpl_json["templates"].as_array().map(|a| a.len()), Some(3));

    let req_tpl_create = Request::builder()
        .method("POST")
        .uri("/api/lesson-templates")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"name":"Szablon Testowy","title":"Zadanie testowe","steps":["Krok 1","Krok 2"],"quick_urls":["https://example.org"],"timer_mins":10}"#,
        ))
        .expect("tpl create");
    let (cr_st, _, cr_body) = call_router(&env.router, req_tpl_create).await;
    assert_eq!(cr_st, StatusCode::OK);
    let cr_json: Value = serde_json::from_slice(&cr_body).expect("tpl create json");
    let created_id = cr_json["template"]["id"]
        .as_str()
        .expect("created template id")
        .to_string();
    assert_eq!(cr_json["templates"].as_array().map(|a| a.len()), Some(4));

    let req_tpl_del = Request::builder()
        .method("DELETE")
        .uri(format!("/api/lesson-templates/{created_id}"))
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("tpl del");
    let (del_st, _, del_body) = call_router(&env.router, req_tpl_del).await;
    assert_eq!(del_st, StatusCode::OK);
    let del_json: Value = serde_json::from_slice(&del_body).expect("tpl del json");
    assert_eq!(del_json["templates"].as_array().map(|a| a.len()), Some(3));

    // 2. Podłączenie agenta 4.1.0 oraz legacy agenta 4.0.1
    async fn connect_agent(addr: SocketAddr, psk: &str, sid: &str, version: &str) -> RawWsClient {
        let mut ws = RawWsClient::connect(addr, "/ws/agent", None)
            .await
            .expect("agent ws");
        let ts = now_epoch_ms();
        let nonce = format!("v410-{sid}-{ts}");
        let sig = compute_agent_hmac(psk, sid, &nonce, ts).expect("hmac");
        ws.send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: sid.to_string(),
                station_name: sid.to_string(),
                hostname: sid.to_uppercase(),
                os_user: "uczen".to_string(),
                agent_version: version.to_string(),
                nonce,
                timestamp_ms: ts,
                hmac_hex: sig,
                mac_addr: String::new(),
            })
            .expect("auth encode"),
        )
        .await;
        let (_, frame) = ws.recv_frame().await;
        let cmd: ServerCommand = decode_msgpack(&frame).expect("auth decode");
        assert!(matches!(
            cmd,
            ServerCommand::AuthResult { accepted: true, .. }
        ));
        ws
    }

    async fn drain_until<F>(ws: &mut RawWsClient, mut pred: F) -> Vec<ServerCommand>
    where
        F: FnMut(&ServerCommand) -> bool,
    {
        let mut collected = Vec::new();
        for _ in 0..10 {
            match tokio::time::timeout(std::time::Duration::from_millis(350), ws.recv_frame()).await
            {
                Ok((_, f)) => {
                    if let Ok(cmd) = decode_msgpack::<ServerCommand>(&f) {
                        let matched = pred(&cmd);
                        collected.push(cmd);
                        if matched {
                            return collected;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        collected
    }

    let mut pc_new = connect_agent(addr, &env.psk, "pc_v410", "4.1.0").await;
    let mut pc_old = connect_agent(addr, &env.psk, "pc_legacy", "4.0.1").await;

    // 3. Telemetria steps_mask = 0b101
    pc_new
        .send_binary(
            &encode_msgpack(&AgentMessage::Telemetry {
                session_id: 1,
                os_user: "uczen".to_string(),
                helper_connected: true,
                locked: false,
                active_window: "Edytor".to_string(),
                cpu_percent: 12.0,
                ram_percent: 40.0,
                ram_used_mb: 2048,
                ram_total_mb: 8192,
                content_blocked: false,
                hand_raised: false,
                hand_note: String::new(),
                personalization_locked: false,
                file_lock_active: false,
                steps_done: 2,
                steps_total: 3,
                steps_mask: 0b101,
                exam_mode: false,
                screen_blanked: false,
            })
            .expect("telemetry"),
        )
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    let req_st_after_mask = Request::builder()
        .method("GET")
        .uri("/api/state")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("state mask");
    let (_, _, mask_body) = call_router(&env.router, req_st_after_mask).await;
    let mask_json: Value = serde_json::from_slice(&mask_body).expect("mask json");
    let pc_new_json = mask_json["stations"]
        .as_array()
        .and_then(|arr| arr.iter().find(|s| s["id"] == "pc_v410"))
        .expect("pc_v410 in state");
    assert_eq!(pc_new_json["steps_mask"], 0b101);
    assert_eq!(pc_new_json["steps_done"], 2);
    assert_eq!(pc_new_json["steps_total"], 3);

    // 4. Minutnik: start -> pause -> resume -> add_seconds -> stop (+ izolacja legacy)
    for (body_str, expected_active, expected_paused) in [
        (
            r#"{"action":"start","duration_secs":300,"label":"Kartkówka"}"#,
            true,
            false,
        ),
        (r#"{"action":"pause"}"#, true, true),
        (r#"{"action":"resume"}"#, true, false),
        (r#"{"action":"add_seconds","delta_secs":60}"#, true, false),
        (r#"{"action":"stop"}"#, false, false),
    ] {
        let req = Request::builder()
            .method("POST")
            .uri("/api/timer")
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body_str))
            .expect("timer req");
        let (st, _, resp_body) = call_router(&env.router, req).await;
        assert_eq!(st, StatusCode::OK, "timer action failed: {body_str}");
        let j: Value = serde_json::from_slice(&resp_body).expect("timer json");
        assert_eq!(j["timer"]["active"], expected_active);
        assert_eq!(j["timer"]["paused"], expected_paused);
        if expected_active && !expected_paused && body_str.contains("start") {
            let outdated = j["outdated_stations"].as_array().expect("outdated array");
            assert!(outdated.iter().any(|v| v == "pc_legacy"));
        }

        let cmds = drain_until(&mut pc_new, |c| {
            matches!(
                c,
                ServerCommand::SetLessonTimer { active, paused, .. }
                if *active == expected_active && *paused == expected_paused
            )
        })
        .await;
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                ServerCommand::SetLessonTimer { active, paused, .. }
                if *active == expected_active && *paused == expected_paused
            )),
            "pc_v410 nie otrzymał SetLessonTimer dla {body_str}"
        );
    }

    let legacy_cmds = drain_until(&mut pc_old, |c| {
        matches!(c, ServerCommand::SetLessonTimer { .. })
    })
    .await;
    assert!(
        !legacy_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetLessonTimer { .. })),
        "Agent legacy 4.0.1 nie powinien otrzymać SetLessonTimer"
    );

    // 5. Szybka ankieta (Termometr) + głos ucznia
    let req_poll = Request::builder()
        .method("POST")
        .uri("/api/poll/start")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"preset":"thermometer"}"#))
        .expect("poll start");
    let (p_st, _, p_body) = call_router(&env.router, req_poll).await;
    assert_eq!(p_st, StatusCode::OK);
    let p_json: Value = serde_json::from_slice(&p_body).expect("poll start json");
    let poll_id = p_json["poll"]["id"].as_str().expect("poll id").to_string();
    let opt_id = p_json["poll"]["options"][0]["id"]
        .as_str()
        .expect("opt id")
        .to_string();

    let poll_cmds = drain_until(&mut pc_new, |c| matches!(c, ServerCommand::SetPoll { .. })).await;
    assert!(poll_cmds
        .iter()
        .any(|c| matches!(c, ServerCommand::SetPoll { poll } if poll.active)));

    pc_new
        .send_binary(
            &encode_msgpack(&AgentMessage::StudentPollVote {
                poll_id: poll_id.clone(),
                option_id: opt_id.clone(),
            })
            .expect("poll vote"),
        )
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    let req_state_poll = Request::builder()
        .method("GET")
        .uri("/api/state")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("state poll");
    let (_, _, sp_body) = call_router(&env.router, req_state_poll).await;
    let sp_json: Value = serde_json::from_slice(&sp_body).expect("sp json");
    assert_eq!(sp_json["active_poll"]["responses"]["pc_v410"], opt_id);

    let req_poll_stop = Request::builder()
        .method("POST")
        .uri("/api/poll/stop")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"clear":true}"#))
        .expect("poll stop");
    let (ps_st, _, _) = call_router(&env.router, req_poll_stop).await;
    assert_eq!(ps_st, StatusCode::OK);

    // 6. Meldunek ucznia (Check-in)
    let req_checkin = Request::builder()
        .method("POST")
        .uri("/api/checkin/request")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["pc_v410","pc_legacy"],"prompt":"Podaj imię"}"#,
        ))
        .expect("checkin req");
    let (ck_st, _, ck_body) = call_router(&env.router, req_checkin).await;
    assert_eq!(ck_st, StatusCode::OK);
    let ck_json: Value = serde_json::from_slice(&ck_body).expect("ck json");
    assert_eq!(ck_json["sent_count"], 1);
    assert!(ck_json["outdated_stations"]
        .as_array()
        .map(|a| a.iter().any(|v| v == "pc_legacy"))
        .unwrap_or(false));

    let ck_cmds = drain_until(&mut pc_new, |c| {
        matches!(c, ServerCommand::RequestStudentCheckin { .. })
    })
    .await;
    assert!(ck_cmds
        .iter()
        .any(|c| matches!(c, ServerCommand::RequestStudentCheckin { .. })));

    pc_new
        .send_binary(
            &encode_msgpack(&AgentMessage::StudentCheckin {
                student_name: "Jan Kowalski".to_string(),
            })
            .expect("checkin reply"),
        )
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    // 7. Oddawanie pracy przez ucznia + ZIP + podgląd inline XSS-safe
    for (fname, fbytes) in [
        ("zadanie.txt", b"Wynik zadania: 42".as_slice()),
        ("notatka.html", b"<script>alert(1)</script>".as_slice()),
    ] {
        pc_new
            .send_binary(
                &encode_msgpack(&AgentMessage::StudentWorkSubmit {
                    file_name: fname.to_string(),
                    bytes: fbytes.to_vec(),
                })
                .expect("submit work"),
            )
            .await;

        let ack_cmds = drain_until(&mut pc_new, |c| {
            matches!(c, ServerCommand::ShowMessage { message, .. } if message.contains("Odebrano") || message.contains("Praca"))
        })
        .await;
        assert!(
            ack_cmds.iter().any(|c| matches!(
                c,
                ServerCommand::ShowMessage { message, .. }
                    if message.contains("Odebrano") || message.contains("Praca")
            )),
            "Brak potwierdzenia ShowMessage dla {fname}: {ack_cmds:?}"
        );
    }

    let req_state_submit = Request::builder()
        .method("GET")
        .uri("/api/state")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("state submit");
    let (_, _, sub_body) = call_router(&env.router, req_state_submit).await;
    let sub_json: Value = serde_json::from_slice(&sub_body).expect("submit json");
    let pc_after_submit = sub_json["stations"]
        .as_array()
        .and_then(|arr| arr.iter().find(|s| s["id"] == "pc_v410"))
        .expect("pc_v410 submit");
    assert_eq!(pc_after_submit["student_name"], "Jan Kowalski");
    assert_eq!(pc_after_submit["work_submitted_count"], 2);

    let batch_name = sub_json["collected_batches"][0]["batch"]
        .as_str()
        .expect("batch name")
        .to_string();
    assert!(batch_name.starts_with("Oddane_"));

    // Pobierz paczkę ZIP
    let req_zip = Request::builder()
        .method("GET")
        .uri(format!("/api/collected/{batch_name}/zip"))
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("zip req");
    let (zip_st, zip_headers, zip_body) = call_router(&env.router, req_zip).await;
    assert_eq!(zip_st, StatusCode::OK);
    assert_eq!(
        zip_headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/zip")
    );
    assert!(zip_body.starts_with(b"PK\x03\x04"));
    let zip_lossy = String::from_utf8_lossy(&zip_body);
    assert!(zip_lossy.contains("Jan_Kowalski") || zip_lossy.contains("zadanie.txt"));
    assert!(zip_lossy.contains("notatka.html"));

    // Znajdź dokładną nazwę zapisanego pliku .html i sprawdź ?inline=1 (XSS protection)
    let html_file = sub_json["collected_batches"][0]["files"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .filter_map(|f| f["file_name"].as_str())
                .find(|name| name.ends_with(".html"))
        })
        .expect("html file in batch")
        .to_string();

    let req_inline = Request::builder()
        .method("GET")
        .uri(format!("/api/collected/{batch_name}/{html_file}?inline=1"))
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("inline req");
    let (in_st, in_headers, in_body) = call_router(&env.router, req_inline).await;
    assert_eq!(in_st, StatusCode::OK);
    assert_eq!(
        in_headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(
        in_headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(&in_body[..], b"<script>alert(1)</script>");

    // 8. Reset sali czyści sesję ucznia i wysyła ClearStudentSession tylko do >= 4.1.0
    let req_reset = Request::builder()
        .method("POST")
        .uri("/api/reset-room")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("reset room");
    let (rst_st, _, _) = call_router(&env.router, req_reset).await;
    assert_eq!(rst_st, StatusCode::OK);

    let rst_new_cmds = drain_until(&mut pc_new, |c| {
        matches!(c, ServerCommand::ClearStudentSession)
    })
    .await;
    assert!(rst_new_cmds
        .iter()
        .any(|c| matches!(c, ServerCommand::ClearStudentSession)));

    let rst_old_cmds = drain_until(&mut pc_old, |c| {
        matches!(c, ServerCommand::ClearStudentSession)
    })
    .await;
    assert!(!rst_old_cmds
        .iter()
        .any(|c| matches!(c, ServerCommand::ClearStudentSession)));

    let req_state_final = Request::builder()
        .method("GET")
        .uri("/api/state")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("state final");
    let (_, _, final_body) = call_router(&env.router, req_state_final).await;
    let final_json: Value = serde_json::from_slice(&final_body).expect("final json");
    let pc_final = final_json["stations"]
        .as_array()
        .and_then(|arr| arr.iter().find(|s| s["id"] == "pc_v410"))
        .expect("pc_v410 final");
    assert_eq!(pc_final["student_name"], "");
    assert_eq!(pc_final["work_submitted_count"], 0);
    assert_eq!(pc_final["steps_mask"], 0);

    pc_new.close().await;
    pc_old.close().await;
}
