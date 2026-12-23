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
async fn content_block_endpoint_toggles_native_command_and_updates_telemetry() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut teacher = RawWsClient::connect(addr, "/ws/teacher", Some(&cookie))
        .await
        .expect("ws teacher");
    let _ = teacher.recv_frame().await; // Snapshot

    // Agent v2.2.0 obsługujący natywną komendę SetContentBlock
    let mut agent_new = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent new");
    let ts1 = now_epoch_ms();
    let n1 = "cb-nonce-new".to_string();
    let sig1 = compute_agent_hmac(&env.psk, "stanowisko_20", &n1, ts1).expect("hmac1");
    agent_new
        .send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: "stanowisko_20".to_string(),
                station_name: "Stanowisko 20".to_string(),
                hostname: "PC-20".to_string(),
                os_user: "uczen20".to_string(),
                agent_version: "2.2.0".to_string(),
                nonce: n1,
                timestamp_ms: ts1,
                hmac_hex: sig1,
                mac_addr: String::new(),
            })
            .expect("auth1"),
        )
        .await;
    let _ = agent_new.recv_frame().await; // AuthResult
    let _ = agent_new.recv_frame().await; // SetScreenStream

    // Starszy agent v2.1.0 nie obsługuje natywnego SetContentBlock -> trafia do outdated_stations
    let mut agent_old = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent old");
    let ts2 = now_epoch_ms();
    let n2 = "cb-nonce-old".to_string();
    let sig2 = compute_agent_hmac(&env.psk, "stanowisko_21", &n2, ts2).expect("hmac2");
    agent_old
        .send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: "stanowisko_21".to_string(),
                station_name: "Stanowisko 21".to_string(),
                hostname: "PC-21".to_string(),
                os_user: "uczen21".to_string(),
                agent_version: "2.1.0".to_string(),
                nonce: n2,
                timestamp_ms: ts2,
                hmac_hex: sig2,
                mac_addr: String::new(),
            })
            .expect("auth2"),
        )
        .await;
    let _ = agent_old.recv_frame().await; // AuthResult
    let _ = agent_old.recv_frame().await; // SetScreenStream

    // Włączenie blokady dla obu
    let req_on = Request::builder()
        .method("POST")
        .uri("/api/content-block")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"active":true}"#))
        .expect("req on");
    let (st_on, _, body_on) = call_router(&env.router, req_on).await;
    assert_eq!(st_on, StatusCode::OK);
    let json_on: Value = serde_json::from_slice(&body_on).expect("json on");
    assert_eq!(json_on["sent_count"], 1);
    assert_eq!(json_on["active"], true);
    let outdated = json_on["outdated_stations"]
        .as_array()
        .expect("outdated array");
    assert_eq!(outdated.len(), 1);
    assert_eq!(outdated[0], "Stanowisko 21");

    let (_, frame_on) = agent_new.recv_frame().await;
    let cmd_on: ServerCommand = decode_msgpack(&frame_on).expect("cmd on");
    assert!(matches!(
        cmd_on,
        ServerCommand::SetContentBlock { active: true }
    ));

    // Agent wysyła telemetrię potwierdzającą content_blocked=true
    agent_new
        .send_binary(
            &encode_msgpack(&AgentMessage::Telemetry {
                session_id: 2,
                os_user: "uczen20".to_string(),
                helper_connected: true,
                locked: false,
                active_window: "Chrome".to_string(),
                cpu_percent: 4.5,
                ram_percent: 40.0,
                ram_used_mb: 2048,
                ram_total_mb: 8192,
                content_blocked: true,
                hand_raised: false,
                hand_note: String::new(),
                personalization_locked: true,
                file_lock_active: true,
                steps_done: 0,
                steps_total: 0,
                steps_mask: 0,
                exam_mode: false,
                screen_blanked: false,
            })
            .expect("telemetry"),
        )
        .await;

    let mut saw_blocked_true = false;
    for _ in 0..10 {
        let (_, ev_bytes) = teacher.recv_frame().await;
        let ev: Value = serde_json::from_slice(&ev_bytes).expect("ev");
        if ev["type"] == "station_upsert"
            && ev["station"]["id"] == "stanowisko_20"
            && ev["station"]["content_blocked"] == true
        {
            saw_blocked_true = true;
            break;
        }
    }
    assert!(
        saw_blocked_true,
        "Nauczyciel powinien otrzymać stan content_blocked=true"
    );

    // Odblokowanie jednym kliknięciem
    let req_off = Request::builder()
        .method("POST")
        .uri("/api/content-block")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["stanowisko_20"],"active":false}"#,
        ))
        .expect("req off");
    let (st_off, _, body_off) = call_router(&env.router, req_off).await;
    assert_eq!(st_off, StatusCode::OK);
    let json_off: Value = serde_json::from_slice(&body_off).expect("json off");
    assert_eq!(json_off["sent_count"], 1);
    assert_eq!(json_off["active"], false);

    let (_, frame_off) = agent_new.recv_frame().await;
    let cmd_off: ServerCommand = decode_msgpack(&frame_off).expect("cmd off");
    assert!(matches!(
        cmd_off,
        ServerCommand::SetContentBlock { active: false }
    ));

    agent_new.close().await;
    agent_old.close().await;
    teacher.close().await;
}

#[tokio::test]
async fn exam_mode_endpoint_updates_state_and_dispatches_commands() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut teacher = RawWsClient::connect(addr, "/ws/teacher", Some(&cookie))
        .await
        .expect("ws teacher");
    let _ = teacher.recv_frame().await;

    let mut agent = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent");
    let ts = now_epoch_ms();
    let nonce = "exam-nonce-1".to_string();
    let sig = compute_agent_hmac(&env.psk, "stanowisko_30", &nonce, ts).expect("hmac");
    agent
        .send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: "stanowisko_30".to_string(),
                station_name: "Stanowisko 30".to_string(),
                hostname: "PC-30".to_string(),
                os_user: "uczen30".to_string(),
                agent_version: "2.5.0".to_string(),
                nonce,
                timestamp_ms: ts,
                hmac_hex: sig,
                mac_addr: String::new(),
            })
            .expect("auth"),
        )
        .await;
    let _ = agent.recv_frame().await; // AuthResult
    let _ = agent.recv_frame().await; // SetScreenStream

    // Włączenie trybu sprawdzianu
    let req_on = Request::builder()
        .method("POST")
        .uri("/api/exam-mode")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"active":true}"#))
        .expect("req exam on");
    let (st_on, _, body_on) = call_router(&env.router, req_on).await;
    assert_eq!(st_on, StatusCode::OK);
    let json_on: Value = serde_json::from_slice(&body_on).expect("json exam on");
    assert_eq!(json_on["sent_count"], 1);
    assert_eq!(json_on["active"], true);

    {
        let guard = env.state.read().await;
        let summary = &guard
            .agents
            .get("stanowisko_30")
            .expect("station exists")
            .summary;
        assert!(summary.exam_mode);
        assert!(summary.content_blocked);
    }

    // Sprawdź wysłane komendy do agenta (SetContentBlock + RunShell SYSTEM + RunShell USER)
    let (_, f1) = agent.recv_frame().await;
    let c1: ServerCommand = decode_msgpack(&f1).expect("c1");
    assert!(matches!(
        c1,
        ServerCommand::SetContentBlock { active: true }
    ));
    let (_, f2) = agent.recv_frame().await;
    let c2: ServerCommand = decode_msgpack(&f2).expect("c2");
    assert!(matches!(
        c2,
        ServerCommand::RunShell {
            context: ExecContext::System,
            ..
        }
    ));
    let (_, f3) = agent.recv_frame().await;
    let c3: ServerCommand = decode_msgpack(&f3).expect("c3");
    assert!(matches!(
        c3,
        ServerCommand::RunShell {
            context: ExecContext::User,
            ..
        }
    ));

    // Wyłączenie trybu sprawdzianu
    let req_off = Request::builder()
        .method("POST")
        .uri("/api/exam-mode")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["stanowisko_30"],"active":false}"#,
        ))
        .expect("req exam off");
    let (st_off, _, body_off) = call_router(&env.router, req_off).await;
    assert_eq!(st_off, StatusCode::OK);
    let json_off: Value = serde_json::from_slice(&body_off).expect("json exam off");
    assert_eq!(json_off["sent_count"], 1);
    assert_eq!(json_off["active"], false);

    {
        let guard = env.state.read().await;
        let summary = &guard
            .agents
            .get("stanowisko_30")
            .expect("station exists")
            .summary;
        assert!(!summary.exam_mode);
        assert!(!summary.content_blocked);
    }

    agent.close().await;
    teacher.close().await;
}

#[tokio::test]
async fn hand_message_and_launch_endpoints_dispatch_native_commands_and_update_state() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut teacher = RawWsClient::connect(addr, "/ws/teacher", Some(&cookie))
        .await
        .expect("ws teacher");
    let _ = teacher.recv_frame().await;

    let mut agent = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent");
    let ts = now_epoch_ms();
    let nonce = "hand-nonce-1".to_string();
    let sig = compute_agent_hmac(&env.psk, "stanowisko_31", &nonce, ts).expect("hmac");
    agent
        .send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: "stanowisko_31".to_string(),
                station_name: "Stanowisko 31".to_string(),
                hostname: "PC-31".to_string(),
                os_user: "uczen31".to_string(),
                agent_version: "2.5.0".to_string(),
                nonce,
                timestamp_ms: ts,
                hmac_hex: sig,
                mac_addr: String::new(),
            })
            .expect("auth"),
        )
        .await;
    let _ = agent.recv_frame().await; // AuthResult
    let _ = agent.recv_frame().await; // SetScreenStream

    // 1. Uczeń podnosi rękę w telemetrii
    agent
        .send_binary(
            &encode_msgpack(&AgentMessage::Telemetry {
                session_id: 1,
                os_user: "uczen31".to_string(),
                helper_connected: true,
                locked: false,
                active_window: "Python IDLE".to_string(),
                cpu_percent: 3.0,
                ram_percent: 25.0,
                ram_used_mb: 1024,
                ram_total_mb: 4096,
                content_blocked: false,
                hand_raised: true,
                hand_note: String::new(),
                personalization_locked: true,
                file_lock_active: true,
                steps_done: 0,
                steps_total: 0,
                steps_mask: 0,
                exam_mode: false,
                screen_blanked: false,
            })
            .expect("telemetry hand"),
        )
        .await;

    let mut saw_hand_raised = false;
    for _ in 0..10 {
        let (_, ev_bytes) = teacher.recv_frame().await;
        let ev: Value = serde_json::from_slice(&ev_bytes).expect("ev");
        if ev["type"] == "station_upsert"
            && ev["station"]["id"] == "stanowisko_31"
            && ev["station"]["hand_raised"] == true
        {
            saw_hand_raised = true;
            break;
        }
    }
    assert!(
        saw_hand_raised,
        "Nauczyciel powinien otrzymać stan hand_raised=true"
    );

    // 2. Nauczyciel wysyła dyskretną wiadomość z automatycznym opuszczeniem ręki
    let req_msg = Request::builder()
        .method("POST")
        .uri("/api/message")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["stanowisko_31"],"message":"Zaraz podejdę i pomogę","duration_secs":12,"clear_hand":true}"#,
        ))
        .expect("req msg");
    let (st_msg, _, body_msg) = call_router(&env.router, req_msg).await;
    assert_eq!(st_msg, StatusCode::OK);
    let json_msg: Value = serde_json::from_slice(&body_msg).expect("json msg");
    assert_eq!(json_msg["sent_count"], 1);

    let mut got_show_msg = false;
    let mut got_hand_lower = false;
    for _ in 0..6 {
        let (_, f_cmd) = agent.recv_frame().await;
        let cmd: ServerCommand = decode_msgpack(&f_cmd).expect("cmd");
        match cmd {
            ServerCommand::ShowMessage {
                ref message,
                duration_secs: 12,
            } if message == "Zaraz podejdę i pomogę" => {
                got_show_msg = true;
            }
            ServerCommand::SetHandRaised { raised: false } => {
                got_hand_lower = true;
            }
            ServerCommand::SetHandQueueStatus { .. } => {}
            other => panic!("Nieoczekiwana komenda w /api/message: {other:?}"),
        }
        if got_show_msg && got_hand_lower {
            break;
        }
    }
    assert!(got_show_msg, "Oczekiwano ServerCommand::ShowMessage");
    assert!(
        got_hand_lower,
        "Oczekiwano ServerCommand::SetHandRaised(false)"
    );

    {
        let guard = env.state.read().await;
        let summary = &guard
            .agents
            .get("stanowisko_31")
            .expect("station exists")
            .summary;
        assert!(!summary.hand_raised);
    }

    // 3. Nauczyciel otwiera link na stanowisku przez natywny endpoint /api/launch
    let req_launch = Request::builder()
        .method("POST")
        .uri("/api/launch")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["stanowisko_31"],"kind":"url","target":"https://scratch.mit.edu"}"#,
        ))
        .expect("req launch");
    let (st_launch, _, body_launch) = call_router(&env.router, req_launch).await;
    assert_eq!(st_launch, StatusCode::OK);
    let json_launch: Value = serde_json::from_slice(&body_launch).expect("json launch");
    assert_eq!(json_launch["sent_count"], 1);

    let (_, f_launch) = agent.recv_frame().await;
    let c_launch: ServerCommand = decode_msgpack(&f_launch).expect("c_launch");
    assert!(matches!(
        c_launch,
        ServerCommand::LaunchTarget {
            ref kind,
            ref target,
        } if kind == "url" && target == "https://scratch.mit.edu"
    ));

    agent.close().await;
    teacher.close().await;
}

#[tokio::test]
async fn wol_and_demo_endpoints_persist_mac_and_dispatch_commands() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut agent = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent");
    let ts = now_epoch_ms();
    let nonce = "wol-demo-nonce-1".to_string();
    let sig = compute_agent_hmac(&env.psk, "stanowisko_40", &nonce, ts).expect("hmac");
    agent
        .send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: "stanowisko_40".to_string(),
                station_name: "Stanowisko 40".to_string(),
                hostname: "PC-40".to_string(),
                os_user: "uczen40".to_string(),
                agent_version: "2.4.0".to_string(),
                nonce,
                timestamp_ms: ts,
                hmac_hex: sig,
                mac_addr: "aa:bb:cc:dd:ee:40".to_string(),
            })
            .expect("auth"),
        )
        .await;
    let _ = agent.recv_frame().await; // AuthResult
    let _ = agent.recv_frame().await; // SetScreenStream

    // 1. Włącz pokaz ekranu nauczyciela (Demo)
    let req_demo_on = Request::builder()
        .method("POST")
        .uri("/api/demo")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["stanowisko_40"],"active":true}"#,
        ))
        .expect("demo on");
    let (st_on, _, body_on) = call_router(&env.router, req_demo_on).await;
    assert_eq!(st_on, StatusCode::OK);
    let json_on: Value = serde_json::from_slice(&body_on).expect("json demo on");
    assert_eq!(json_on["sent_count"], 1);
    assert_eq!(json_on["active"], true);

    {
        let guard = env.state.read().await;
        let summary = &guard.agents.get("stanowisko_40").expect("st40").summary;
        assert!(summary.demo_mode);
        assert_eq!(summary.mac_addr, "AA:BB:CC:DD:EE:40");
    }

    let (_, f1) = agent.recv_frame().await;
    let c1: ServerCommand = decode_msgpack(&f1).expect("c1");
    assert!(matches!(
        c1,
        ServerCommand::SetScreenStream {
            mode: StreamMode::Off,
            ..
        }
    ));
    let (_, f2) = agent.recv_frame().await;
    let c2: ServerCommand = decode_msgpack(&f2).expect("c2");
    assert!(matches!(c2, ServerCommand::SetDemoMode { active: true }));

    // 2. Zakończ pokaz ekranu nauczyciela
    let req_demo_off = Request::builder()
        .method("POST")
        .uri("/api/demo")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["stanowisko_40"],"active":false}"#,
        ))
        .expect("demo off");
    let (st_off, _, body_off) = call_router(&env.router, req_demo_off).await;
    assert_eq!(st_off, StatusCode::OK);
    let json_off: Value = serde_json::from_slice(&body_off).expect("json demo off");
    assert_eq!(json_off["sent_count"], 1);
    assert_eq!(json_off["active"], false);

    // Odbierz komendy z kanału (SetDemoMode false oraz przywrócenie strumienia; po drodze mogła pojawić się klatka DemoFrame)
    let mut saw_demo_off = false;
    for _ in 0..8 {
        let (_, f) = agent.recv_frame().await;
        if let Ok(ServerCommand::SetDemoMode { active: false }) =
            decode_msgpack::<ServerCommand>(&f)
        {
            saw_demo_off = true;
            break;
        }
    }
    assert!(saw_demo_off, "Agent powinien otrzymać SetDemoMode(false)");

    // 3. Wyłącz agenta i przetestuj Wake-on-LAN z zapamiętanym adresem MAC
    agent.close().await;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    let req_wol = Request::builder()
        .method("POST")
        .uri("/api/wol")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"station_ids":["stanowisko_40"]}"#))
        .expect("wol req");
    let (st_wol, _, body_wol) = call_router(&env.router, req_wol).await;
    assert_eq!(st_wol, StatusCode::OK);
    let json_wol: Value = serde_json::from_slice(&body_wol).expect("json wol");
    assert_eq!(json_wol["sent_count"], 1);
}

#[tokio::test]
async fn v260_classroom_policy_lesson_steps_and_voice_fanout() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut teacher = RawWsClient::connect(addr, "/ws/teacher", Some(&cookie))
        .await
        .expect("ws teacher");
    let _ = teacher.recv_frame().await; // Snapshot

    let connect_agent = |station_id: &'static str, name: &'static str, ver: &'static str| {
        let psk = env.psk.clone();
        async move {
            let mut client = RawWsClient::connect(addr, "/ws/agent", None)
                .await
                .expect("ws agent");
            let ts = now_epoch_ms();
            let nonce = format!("nonce-{station_id}-{ts}");
            let sig = compute_agent_hmac(&psk, station_id, &nonce, ts).expect("hmac");
            client
                .send_binary(
                    &encode_msgpack(&AgentMessage::Auth {
                        station_id: station_id.to_string(),
                        station_name: name.to_string(),
                        hostname: name.to_uppercase(),
                        os_user: "uczen".to_string(),
                        agent_version: ver.to_string(),
                        nonce,
                        timestamp_ms: ts,
                        hmac_hex: sig,
                        mac_addr: String::new(),
                    })
                    .expect("auth msg"),
                )
                .await;
            let _ = client.recv_frame().await; // AuthResult
            let _ = client.recv_frame().await; // Initial SetScreenStream
            client
        }
    };

    let mut legacy_agent = connect_agent("legacy_25", "Stanowisko v25", "2.5.0").await;
    let mut agent_26 = connect_agent("agent_26", "Stanowisko v26", "2.6.0").await;

    // 1. Polityka personalizacji (odblokowanie przez admina): v2.6 -> SetPersonalizationPolicy, v2.5 -> RunShell
    let req_policy = Request::builder()
        .method("POST")
        .uri("/api/personalization-policy")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"all":true,"locked":false}"#))
        .expect("policy req");
    let (st_pol, _, body_pol) = call_router(&env.router, req_policy).await;
    assert_eq!(st_pol, StatusCode::OK);
    let json_pol: Value = serde_json::from_slice(&body_pol).expect("json pol");
    assert_eq!(json_pol["locked"], false);
    assert_eq!(json_pol["sent_count"], 2);

    let mut got_native_policy = false;
    for _ in 0..8 {
        if let Ok((_, frame)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), agent_26.recv_frame()).await
        {
            if let Ok(ServerCommand::SetPersonalizationPolicy { locked: false }) =
                decode_msgpack::<ServerCommand>(&frame)
            {
                got_native_policy = true;
                break;
            }
        }
    }
    assert!(
        got_native_policy,
        "Agent v2.6.0 musi otrzymać SetPersonalizationPolicy(false)"
    );

    let mut got_legacy_shell = false;
    for _ in 0..8 {
        if let Ok((_, frame)) = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            legacy_agent.recv_frame(),
        )
        .await
        {
            if let Ok(ServerCommand::RunShell { .. }) = decode_msgpack::<ServerCommand>(&frame) {
                got_legacy_shell = true;
                break;
            }
        }
    }
    assert!(
        got_legacy_shell,
        "Starszy agent v2.5.0 powinien otrzymać fallback RunShell dla polityki personalizacji"
    );

    // 2. Instrukcja krok po kroku + automatyczne dostarczenie nowo połączonemu agentowi v2.6.0
    let req_steps = Request::builder()
        .method("POST")
        .uri("/api/lesson-steps")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"active":true,"title":"Lekcja Python","steps":["Utworz plik main.py","Uruchom kod"],"current_step":0,"all":true}"#,
        ))
        .expect("steps req");
    let (st_steps, _, body_steps) = call_router(&env.router, req_steps).await;
    assert_eq!(st_steps, StatusCode::OK);
    let json_steps: Value = serde_json::from_slice(&body_steps).expect("json steps");
    assert_eq!(json_steps["lesson_steps"]["active"], true);
    assert_eq!(json_steps["sent_count"], 1);

    let mut got_steps = false;
    for _ in 0..8 {
        if let Ok((_, frame)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), agent_26.recv_frame()).await
        {
            if let Ok(ServerCommand::SetLessonSteps { config }) =
                decode_msgpack::<ServerCommand>(&frame)
            {
                if config.active && config.title == "Lekcja Python" && config.steps.len() == 2 {
                    got_steps = true;
                    break;
                }
            }
        }
    }
    assert!(
        got_steps,
        "Agent v2.6.0 musi otrzymać SetLessonSteps po publikacji"
    );

    let mut late_26 = connect_agent("late_26", "Pozny v26", "2.6.0").await;
    let (_, late_steps_frame) =
        tokio::time::timeout(std::time::Duration::from_millis(700), late_26.recv_frame())
            .await
            .expect("late agent initial steps");
    assert!(matches!(
        decode_msgpack::<ServerCommand>(&late_steps_frame),
        Ok(ServerCommand::SetLessonSteps { config }) if config.active && config.steps.len() == 2
    ));

    // 3. Transmisja głosu (Mic -> Serwer -> docelowy agent_26)
    let req_voice_on = Request::builder()
        .method("POST")
        .uri("/api/voice")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"station_ids":["agent_26"],"active":true}"#))
        .expect("voice on req");
    let (st_v_on, _, json_v_raw) = call_router(&env.router, req_voice_on).await;
    assert_eq!(st_v_on, StatusCode::OK);
    let json_v: Value = serde_json::from_slice(&json_v_raw).expect("json voice");
    assert_eq!(json_v["active"], true);
    assert_eq!(json_v["sent_count"], 1);

    let mut got_voice_active = false;
    for _ in 0..8 {
        if let Ok((_, frame)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), agent_26.recv_frame()).await
        {
            if let Ok(ServerCommand::SetVoiceActive { active: true }) =
                decode_msgpack::<ServerCommand>(&frame)
            {
                got_voice_active = true;
                break;
            }
        }
    }
    assert!(
        got_voice_active,
        "Wybrany agent powinien otrzymać SetVoiceActive(true)"
    );

    let pkt = pack_voice_ws_packet(
        VOICE_CODEC_ULAW,
        7,
        VOICE_SAMPLE_RATE,
        &[0xAA, 0xBB, 0xCC, 0xDD],
    )
    .expect("pack voice");
    teacher.send_binary(&pkt).await;

    let mut got_voice_audio = false;
    for _ in 0..8 {
        if let Ok((_, frame)) =
            tokio::time::timeout(std::time::Duration::from_millis(700), agent_26.recv_frame()).await
        {
            if let Ok(ServerCommand::VoiceAudio {
                seq: 7,
                sample_rate: 16_000,
                ulaw_bytes,
            }) = decode_msgpack::<ServerCommand>(&frame)
            {
                assert_eq!(ulaw_bytes, vec![0xAA, 0xBB, 0xCC, 0xDD]);
                got_voice_audio = true;
                break;
            }
        }
    }
    assert!(
        got_voice_audio,
        "Docelowy agent v2.6.0 musi otrzymać pakiet VoiceAudio 0x03 od nauczyciela"
    );

    // Agent niebędący celem audio nie może dostawać VoiceAudio
    let extra_late =
        tokio::time::timeout(std::time::Duration::from_millis(80), late_26.recv_frame()).await;
    assert!(extra_late.is_err());

    // Zamknięcie gniazda nauczyciela musi wyłączyć głos na agencie
    teacher.close().await;
    let mut got_voice_off = false;
    for _ in 0..8 {
        if let Ok((_, frame)) =
            tokio::time::timeout(std::time::Duration::from_millis(700), agent_26.recv_frame()).await
        {
            if let Ok(ServerCommand::SetVoiceActive { active: false }) =
                decode_msgpack::<ServerCommand>(&frame)
            {
                got_voice_off = true;
                break;
            }
        }
    }
    assert!(
        got_voice_off,
        "Rozłączenie sesji nauczyciela musi wysłać SetVoiceActive(false)"
    );

    legacy_agent.close().await;
    agent_26.close().await;
    late_26.close().await;
}

#[tokio::test]
async fn v270_file_lock_endpoint_and_fallback_for_legacy_agents() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut teacher = RawWsClient::connect(addr, "/ws/teacher", Some(&cookie))
        .await
        .expect("ws teacher");
    let _ = teacher.recv_frame().await; // Snapshot

    let connect_agent = |station_id: &'static str, name: &'static str, ver: &'static str| {
        let psk = env.psk.clone();
        async move {
            let mut client = RawWsClient::connect(addr, "/ws/agent", None)
                .await
                .expect("ws agent");
            let ts = now_epoch_ms();
            let nonce = format!("nonce-{station_id}-{ts}");
            let sig = compute_agent_hmac(&psk, station_id, &nonce, ts).expect("hmac");
            client
                .send_binary(
                    &encode_msgpack(&AgentMessage::Auth {
                        station_id: station_id.to_string(),
                        station_name: name.to_string(),
                        hostname: name.to_uppercase(),
                        os_user: "uczen".to_string(),
                        agent_version: ver.to_string(),
                        nonce,
                        timestamp_ms: ts,
                        hmac_hex: sig,
                        mac_addr: String::new(),
                    })
                    .expect("auth msg"),
                )
                .await;
            let _ = client.recv_frame().await; // AuthResult
            let _ = client.recv_frame().await; // Initial SetScreenStream
            client
        }
    };

    let mut legacy_26 = connect_agent("legacy_26", "Stanowisko v26", "2.6.0").await;
    let mut agent_27 = connect_agent("agent_27", "Stanowisko v27", "2.7.0").await;

    // 1. Sprawdzenie domyślnego stanu lockdownu dla v2.7.0 oraz zgodności wstecznej dla v2.6.0
    let req_state = Request::builder()
        .method("GET")
        .uri("/api/state")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("state req");
    let (st_state, _, body_state) = call_router(&env.router, req_state).await;
    assert_eq!(st_state, StatusCode::OK);
    let json_state: Value = serde_json::from_slice(&body_state).expect("json state");
    let stations = json_state["stations"].as_array().expect("stations array");
    let st_27 = stations
        .iter()
        .find(|s| s["id"] == "agent_27")
        .expect("agent_27 present");
    let st_26 = stations
        .iter()
        .find(|s| s["id"] == "legacy_26")
        .expect("legacy_26 present");
    assert_eq!(st_27["content_blocked"], false);
    assert_eq!(st_27["file_lock_active"], false);
    assert_eq!(st_27["personalization_locked"], true);
    assert_eq!(st_26["content_blocked"], false);
    assert_eq!(st_26["file_lock_active"], false);

    // 2. Odblokowanie plików: v2.7.0 -> SetFileLock(false), v2.6.0 -> RunShell z icacls /remove:d
    let req_unlock = Request::builder()
        .method("POST")
        .uri("/api/file-lock")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"all":true,"active":false}"#))
        .expect("unlock file lock req");
    let (st_unlock, _, body_unlock) = call_router(&env.router, req_unlock).await;
    assert_eq!(st_unlock, StatusCode::OK);
    let json_unlock: Value = serde_json::from_slice(&body_unlock).expect("json unlock");
    assert_eq!(json_unlock["ok"], true);
    assert_eq!(json_unlock["active"], false);
    assert_eq!(json_unlock["sent_count"], 2);

    let mut got_native_unlock = false;
    for _ in 0..8 {
        if let Ok((_, frame)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), agent_27.recv_frame()).await
        {
            if let Ok(ServerCommand::SetFileLock { active: false }) =
                decode_msgpack::<ServerCommand>(&frame)
            {
                got_native_unlock = true;
                break;
            }
        }
    }
    assert!(
        got_native_unlock,
        "Agent v2.7.0 musi otrzymać ServerCommand::SetFileLock(false)"
    );

    let mut got_legacy_unlock = false;
    for _ in 0..8 {
        if let Ok((_, frame)) = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            legacy_26.recv_frame(),
        )
        .await
        {
            if let Ok(ServerCommand::RunShell {
                context: ExecContext::System,
                shell: ShellKind::PowerShell,
                script,
                ..
            }) = decode_msgpack::<ServerCommand>(&frame)
            {
                if script.contains("icacls.exe") && script.contains("/remove:d") {
                    got_legacy_unlock = true;
                    break;
                }
            }
        }
    }
    assert!(
        got_legacy_unlock,
        "Agent < 2.7.0 musi otrzymać fallback RunShell z icacls /remove:d"
    );

    // 3. Telemetria v2.7.0 aktualizuje file_lock_active u nauczyciela
    agent_27
        .send_binary(
            &encode_msgpack(&AgentMessage::Telemetry {
                session_id: 1,
                os_user: "uczen".to_string(),
                helper_connected: true,
                locked: false,
                active_window: "Explorer".to_string(),
                cpu_percent: 3.0,
                ram_percent: 30.0,
                ram_used_mb: 1024,
                ram_total_mb: 4096,
                content_blocked: true,
                hand_raised: false,
                hand_note: String::new(),
                personalization_locked: true,
                file_lock_active: false,
                steps_done: 2,
                steps_total: 4,
                steps_mask: 0b0011,
                exam_mode: false,
                screen_blanked: false,
            })
            .expect("telemetry v27"),
        )
        .await;

    let mut saw_file_lock_false = false;
    for _ in 0..12 {
        let (_, ev_bytes) = teacher.recv_frame().await;
        let ev: Value = serde_json::from_slice(&ev_bytes).expect("ev");
        if ev["type"] == "station_upsert"
            && ev["station"]["id"] == "agent_27"
            && ev["station"]["file_lock_active"] == false
            && ev["station"]["content_blocked"] == true
            && ev["station"]["steps_done"] == 2
            && ev["station"]["steps_total"] == 4
        {
            saw_file_lock_false = true;
            break;
        }
    }
    assert!(
        saw_file_lock_false,
        "Telemetria v2.7.0 powinna zaktualizować file_lock_active=false w zdarzeniu nauczyciela"
    );

    // 4. Ponowne włączenie blokady plików dla wybranej stacji v2.7.0
    let req_lock = Request::builder()
        .method("POST")
        .uri("/api/file-lock")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"station_ids":["agent_27"],"active":true}"#))
        .expect("lock file lock req");
    let (st_lock, _, body_lock) = call_router(&env.router, req_lock).await;
    assert_eq!(st_lock, StatusCode::OK);
    let json_lock: Value = serde_json::from_slice(&body_lock).expect("json lock");
    assert_eq!(json_lock["active"], true);
    assert_eq!(json_lock["sent_count"], 1);

    let mut got_native_lock = false;
    for _ in 0..8 {
        if let Ok((_, frame)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), agent_27.recv_frame()).await
        {
            if let Ok(ServerCommand::SetFileLock { active: true }) =
                decode_msgpack::<ServerCommand>(&frame)
            {
                got_native_lock = true;
                break;
            }
        }
    }
    assert!(
        got_native_lock,
        "Agent v2.7.0 musi otrzymać ServerCommand::SetFileLock(true)"
    );

    teacher.close().await;
    legacy_26.close().await;
    agent_27.close().await;
}

#[tokio::test]
async fn v300_classroom_modes_audio_mute_reset_and_reconnect_sync() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut teacher = RawWsClient::connect(addr, "/ws/teacher", Some(&cookie))
        .await
        .expect("teacher ws");
    let _ = teacher.recv_frame().await; // initial snapshot

    async fn connect_v30_agent(addr: SocketAddr, psk: &str, sid: &str, name: &str) -> RawWsClient {
        let mut client = RawWsClient::connect(addr, "/ws/agent", None)
            .await
            .expect("ws agent");
        let ts = now_epoch_ms();
        let nonce = format!("v300-{sid}-{ts}");
        let sig = compute_agent_hmac(psk, sid, &nonce, ts).expect("hmac");
        client
            .send_binary(
                &encode_msgpack(&AgentMessage::Auth {
                    station_id: sid.to_string(),
                    station_name: name.to_string(),
                    hostname: format!("PC-{sid}"),
                    os_user: "uczen".to_string(),
                    agent_version: "3.0.0".to_string(),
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

    let mut pc1 = connect_v30_agent(addr, &env.psk, "pc_01", "Stanowisko 01").await;
    let _ = pc1.recv_frame().await; // AuthResult
    let _ = pc1.recv_frame().await; // SetScreenStream

    // Sprawdź domyślny stan classroom_mode == "work"
    let req_state = Request::builder()
        .method("GET")
        .uri("/api/state")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("state req");
    let (status, _, body) = call_router(&env.router, req_state).await;
    assert_eq!(status, StatusCode::OK);
    let state_json: Value = serde_json::from_slice(&body).expect("state json");
    assert_eq!(state_json["classroom_mode"], "work");

    // Tryb Uwaga (attention)
    let req_att = Request::builder()
        .method("POST")
        .uri("/api/classroom-mode")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"mode":"attention","message":"Cisza w sali"}"#,
        ))
        .expect("att req");
    let (status, _, body) = call_router(&env.router, req_att).await;
    assert_eq!(status, StatusCode::OK);
    let att_json: Value = serde_json::from_slice(&body).expect("att json");
    assert_eq!(att_json["mode"], "attention");
    assert_eq!(att_json["sent_count"], 1);

    let mut pc1_cmds = Vec::new();
    for _ in 0..6 {
        match tokio::time::timeout(std::time::Duration::from_millis(250), pc1.recv_frame()).await {
            Ok((_, frame)) => {
                if let Ok(cmd) = decode_msgpack::<ServerCommand>(&frame) {
                    pc1_cmds.push(cmd);
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        pc1_cmds.iter().any(|c| matches!(
            c,
            ServerCommand::SetLockScreen {
                active: true,
                message,
                ..
            } if message == "Cisza w sali"
        )),
        "Oczekiwano SetLockScreen(true, Cisza w sali), otrzymano: {pc1_cmds:?}"
    );
    assert!(
        pc1_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetAudioMute { muted: true })),
        "Oczekiwano SetAudioMute(true), otrzymano: {pc1_cmds:?}"
    );

    let mut got_ws_attention = false;
    for _ in 0..10 {
        match tokio::time::timeout(std::time::Duration::from_millis(250), teacher.recv_frame())
            .await
        {
            Ok((1, frame)) => {
                if let Ok(v) = serde_json::from_slice::<Value>(&frame) {
                    if v["type"] == "classroom_mode_updated" && v["mode"] == "attention" {
                        got_ws_attention = true;
                        break;
                    }
                }
            }
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    assert!(
        got_ws_attention,
        "Nauczyciel powinien otrzymać classroom_mode_updated=attention"
    );

    // Tryb Sprawdzian (exam)
    let req_exam = Request::builder()
        .method("POST")
        .uri("/api/classroom-mode")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"mode":"exam"}"#))
        .expect("exam req");
    let (status, _, _) = call_router(&env.router, req_exam).await;
    assert_eq!(status, StatusCode::OK);

    let mut pc1_exam_cmds = Vec::new();
    for _ in 0..6 {
        match tokio::time::timeout(std::time::Duration::from_millis(250), pc1.recv_frame()).await {
            Ok((_, frame)) => {
                if let Ok(cmd) = decode_msgpack::<ServerCommand>(&frame) {
                    pc1_exam_cmds.push(cmd);
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        pc1_exam_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetLockScreen { active: false, .. })),
        "Oczekiwano odblokowania ekranu przy wejściu w exam: {pc1_exam_cmds:?}"
    );
    assert!(
        pc1_exam_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetExamMode { active: true })),
        "Oczekiwano SetExamMode(true): {pc1_exam_cmds:?}"
    );
    assert!(
        pc1_exam_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetAudioMute { muted: true })),
        "Oczekiwano SetAudioMute(true) w trybie exam: {pc1_exam_cmds:?}"
    );

    // Reconnect / dołączenie drugiego agenta pc_02 w trakcie aktywnego trybu Exam
    let mut pc2 = connect_v30_agent(addr, &env.psk, "pc_02", "Stanowisko 02").await;
    let mut pc2_init_cmds = Vec::new();
    for _ in 0..8 {
        match tokio::time::timeout(std::time::Duration::from_millis(250), pc2.recv_frame()).await {
            Ok((_, frame)) => {
                if let Ok(cmd) = decode_msgpack::<ServerCommand>(&frame) {
                    pc2_init_cmds.push(cmd);
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        pc2_init_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetExamMode { active: true })),
        "Nowo połączony agent pc_02 powinien odziedziczyć SetExamMode(true): {pc2_init_cmds:?}"
    );
    assert!(
        pc2_init_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetAudioMute { muted: true })),
        "Nowo połączony agent pc_02 powinien odziedziczyć SetAudioMute(true): {pc2_init_cmds:?}"
    );

    // Selektory /api/audio-mute dla pc_01
    let req_unmute = Request::builder()
        .method("POST")
        .uri("/api/audio-mute")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"station_ids":["pc_01"],"muted":false}"#))
        .expect("mute req");
    let (status, _, body) = call_router(&env.router, req_unmute).await;
    assert_eq!(status, StatusCode::OK);
    let mute_json: Value = serde_json::from_slice(&body).expect("mute json");
    assert_eq!(mute_json["sent_count"], 1);

    let mut got_unmute = false;
    for _ in 0..5 {
        match tokio::time::timeout(std::time::Duration::from_millis(250), pc1.recv_frame()).await {
            Ok((_, frame)) => {
                if let Ok(ServerCommand::SetAudioMute { muted: false }) =
                    decode_msgpack::<ServerCommand>(&frame)
                {
                    got_unmute = true;
                    break;
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        got_unmute,
        "pc_01 powinno odebrać SetAudioMute(false) po /api/audio-mute"
    );

    // Atomowy /api/reset-room
    let req_reset = Request::builder()
        .method("POST")
        .uri("/api/reset-room")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"close_browsers":false}"#))
        .expect("reset req");
    let (status, _, body) = call_router(&env.router, req_reset).await;
    assert_eq!(status, StatusCode::OK);
    let reset_json: Value = serde_json::from_slice(&body).expect("reset json");
    assert_eq!(reset_json["mode"], "work");
    assert_eq!(reset_json["lesson_steps"]["active"], false);
    assert_eq!(reset_json["sent_count"], 2);

    let mut pc1_reset_cmds = Vec::new();
    for _ in 0..10 {
        match tokio::time::timeout(std::time::Duration::from_millis(250), pc1.recv_frame()).await {
            Ok((_, frame)) => {
                if let Ok(cmd) = decode_msgpack::<ServerCommand>(&frame) {
                    pc1_reset_cmds.push(cmd);
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        pc1_reset_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetExamMode { active: false })),
        "Reset sali powinien wysłać SetExamMode(false): {pc1_reset_cmds:?}"
    );
    assert!(
        pc1_reset_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetContentBlock { active: false })),
        "Reset sali powinien ustawić SetContentBlock(false): {pc1_reset_cmds:?}"
    );
    assert!(
        pc1_reset_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetFileLock { active: false })),
        "Reset sali powinien ustawić SetFileLock(false): {pc1_reset_cmds:?}"
    );
    assert!(
        pc1_reset_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetPersonalizationPolicy { locked: true })),
        "Reset sali powinien przywrócić SetPersonalizationPolicy(true): {pc1_reset_cmds:?}"
    );
    assert!(
        pc1_reset_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetAudioMute { muted: false })),
        "Reset sali powinien wysłać SetAudioMute(false): {pc1_reset_cmds:?}"
    );

    teacher.close().await;
    pc1.close().await;
    pc2.close().await;
}
