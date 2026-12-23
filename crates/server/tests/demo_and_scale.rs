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
async fn demo_rejects_v230_as_outdated_and_streams_to_v240() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut teacher = RawWsClient::connect(addr, "/ws/teacher", Some(&cookie))
        .await
        .expect("ws teacher");
    let _ = teacher.recv_frame().await; // Snapshot

    let mut agent_old = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent old");
    let ts1 = now_epoch_ms();
    let nonce1 = "demo-old-nonce-1".to_string();
    let sig1 = compute_agent_hmac(&env.psk, "stanowisko_old", &nonce1, ts1).expect("hmac old");
    agent_old
        .send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: "stanowisko_old".to_string(),
                station_name: "Stanowisko Old".to_string(),
                hostname: "PC-OLD".to_string(),
                os_user: "uczen_old".to_string(),
                agent_version: "2.3.0".to_string(),
                nonce: nonce1,
                timestamp_ms: ts1,
                hmac_hex: sig1,
                mac_addr: String::new(),
            })
            .expect("auth old"),
        )
        .await;
    let _ = agent_old.recv_frame().await; // AuthResult
    let (_, old_init_stream) = agent_old.recv_frame().await;
    assert!(matches!(
        decode_msgpack::<ServerCommand>(&old_init_stream).expect("old init stream"),
        ServerCommand::SetScreenStream {
            mode: StreamMode::Grid,
            ..
        }
    ));

    let mut agent_new = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent new");
    let ts2 = now_epoch_ms();
    let nonce2 = "demo-new-nonce-1".to_string();
    let sig2 = compute_agent_hmac(&env.psk, "stanowisko_new", &nonce2, ts2).expect("hmac new");
    agent_new
        .send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: "stanowisko_new".to_string(),
                station_name: "Stanowisko New".to_string(),
                hostname: "PC-NEW".to_string(),
                os_user: "uczen_new".to_string(),
                agent_version: "2.4.0".to_string(),
                nonce: nonce2,
                timestamp_ms: ts2,
                hmac_hex: sig2,
                mac_addr: String::new(),
            })
            .expect("auth new"),
        )
        .await;
    let _ = agent_new.recv_frame().await; // AuthResult
    let (_, new_init_stream) = agent_new.recv_frame().await;
    assert!(matches!(
        decode_msgpack::<ServerCommand>(&new_init_stream).expect("new init stream"),
        ServerCommand::SetScreenStream {
            mode: StreamMode::Grid,
            ..
        }
    ));

    let req_demo_on = Request::builder()
        .method("POST")
        .uri("/api/demo")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"all":true,"active":true}"#))
        .expect("demo on");
    let (st_on, _, body_on) = call_router(&env.router, req_demo_on).await;
    assert_eq!(st_on, StatusCode::OK);
    let json_on: Value = serde_json::from_slice(&body_on).expect("json demo on");
    assert_eq!(json_on["sent_count"], 1);
    assert_eq!(json_on["count"], 1);
    assert_eq!(json_on["active"], true);
    let outdated = json_on["outdated_stations"]
        .as_array()
        .expect("outdated_stations array");
    assert!(outdated.iter().any(|v| v == "Stanowisko Old"));
    assert!(!outdated.iter().any(|v| v == "Stanowisko New"));

    let (_, f1) = agent_new.recv_frame().await;
    let c1: ServerCommand = decode_msgpack(&f1).expect("c1");
    assert!(matches!(
        c1,
        ServerCommand::SetScreenStream {
            mode: StreamMode::Off,
            ..
        }
    ));
    let (_, f2) = agent_new.recv_frame().await;
    let c2: ServerCommand = decode_msgpack(&f2).expect("c2");
    assert!(matches!(c2, ServerCommand::SetDemoMode { active: true }));

    let old_extra =
        tokio::time::timeout(std::time::Duration::from_millis(80), agent_old.recv_frame()).await;
    assert!(
        old_extra.is_err(),
        "Starszy agent v2.3.0 nie powinien otrzymać komend SetDemoMode/DemoFrame"
    );

    let req_demo_off = Request::builder()
        .method("POST")
        .uri("/api/demo")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["stanowisko_new"],"active":false}"#,
        ))
        .expect("demo off");
    let (st_off, _, body_off) = call_router(&env.router, req_demo_off).await;
    assert_eq!(st_off, StatusCode::OK);
    let json_off: Value = serde_json::from_slice(&body_off).expect("json demo off");
    assert_eq!(json_off["sent_count"], 1);

    let mut saw_demo_off = false;
    for _ in 0..8 {
        let (_, f) = agent_new.recv_frame().await;
        if let Ok(ServerCommand::SetDemoMode { active: false }) =
            decode_msgpack::<ServerCommand>(&f)
        {
            saw_demo_off = true;
            break;
        }
    }
    assert!(
        saw_demo_off,
        "Agent v2.4.0 powinien otrzymać SetDemoMode(false)"
    );

    agent_old.close().await;
    agent_new.close().await;
    teacher.close().await;
}

#[tokio::test]
async fn demo_pro_v250_streams_tdt1_tiles_and_handles_relay_failover() {
    use tablica_protocol::demo_codec::parse_tile_batch_header;
    use tablica_protocol::protocol::DemoRelayRole;

    let env = setup_test_env();
    let mut bgra = vec![0u8; 128 * 128 * 4];
    for y in 0..128usize {
        for x in 0..128usize {
            let off = (y * 128 + x) * 4;
            bgra[off] = ((x * 2) % 255) as u8;
            bgra[off + 1] = ((y * 2) % 255) as u8;
            bgra[off + 2] = 180;
            bgra[off + 3] = 255;
        }
    }
    env.state.write().await.demo_synthetic_source =
        Some(Arc::new(tablica_server::state::SyntheticDemoFrame {
            width: 128,
            height: 128,
            bgra,
            cursor: Some((24, 36)),
        }));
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
            let nonce = format!("nonce-{station_id}");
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

    let mut agent_old = connect_agent("demo_v23", "Stanowisko v23", "2.3.0").await;
    let mut agent_v24 = connect_agent("demo_v24", "Stanowisko v24", "2.4.0").await;
    let mut agent_pro1 = connect_agent("demo_pro1", "Stanowisko Pro1", "2.5.0").await;
    let mut agent_pro2 = connect_agent("demo_pro2", "Stanowisko Pro2", "2.5.0").await;

    let req_demo_on = Request::builder()
        .method("POST")
        .uri("/api/demo")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"all":true,"active":true}"#))
        .expect("demo on");
    let (st_on, _, body_on) = call_router(&env.router, req_demo_on).await;
    assert_eq!(st_on, StatusCode::OK);
    let json_on: Value = serde_json::from_slice(&body_on).expect("json demo on");
    assert_eq!(json_on["sent_count"], 3);
    assert_eq!(json_on["active"], true);
    let outdated = json_on["outdated_stations"]
        .as_array()
        .expect("outdated array");
    assert!(outdated.iter().any(|v| v == "Stanowisko v23"));

    // v2.3.0 nie może otrzymać komend Demo
    let old_extra =
        tokio::time::timeout(std::time::Duration::from_millis(80), agent_old.recv_frame()).await;
    assert!(old_extra.is_err());

    // v2.4.0 otrzymuje klasyczne DemoFrame (JPEG) oraz SetDemoMode(true)
    let mut v24_demo_mode = false;
    let mut v24_jpeg_frame = false;
    for _ in 0..16 {
        let Ok((_, frame)) = tokio::time::timeout(
            std::time::Duration::from_millis(900),
            agent_v24.recv_frame(),
        )
        .await
        else {
            break;
        };
        if let Ok(cmd) = decode_msgpack::<ServerCommand>(&frame) {
            match cmd {
                ServerCommand::SetDemoMode { active: true } => v24_demo_mode = true,
                ServerCommand::DemoFrame {
                    width,
                    height,
                    jpeg_bytes,
                } if width == 128 && height == 128 && !jpeg_bytes.is_empty() => {
                    v24_jpeg_frame = true;
                    break;
                }
                _ => {}
            }
        }
    }
    assert!(v24_demo_mode, "v2.4.0 powinien otrzymać SetDemoMode(true)");
    assert!(
        v24_jpeg_frame,
        "v2.4.0 powinien otrzymać klasyczną ramkę JPEG 128x128"
    );

    // v2.5.0 otrzymuje SetDemoMode(true), ConfigureDemoRelay, DemoCursor oraz paczkę kafelków TDT1
    let mut pro1_relay_cfg = false;
    let mut pro1_tdt1_keyframe = false;
    let mut pro1_cursor = false;
    for _ in 0..20 {
        let Ok((_, frame)) = tokio::time::timeout(
            std::time::Duration::from_millis(900),
            agent_pro1.recv_frame(),
        )
        .await
        else {
            break;
        };
        if let Ok(cmd) = decode_msgpack::<ServerCommand>(&frame) {
            match cmd {
                ServerCommand::ConfigureDemoRelay { role, .. } => {
                    assert!(matches!(
                        role,
                        DemoRelayRole::Root | DemoRelayRole::Leaf | DemoRelayRole::Direct
                    ));
                    pro1_relay_cfg = true;
                    if pro1_tdt1_keyframe && pro1_cursor {
                        break;
                    }
                }
                ServerCommand::DemoCursor {
                    x: 24,
                    y: 36,
                    canvas_w: 128,
                    canvas_h: 128,
                    visible: true,
                } => {
                    pro1_cursor = true;
                    if pro1_relay_cfg && pro1_tdt1_keyframe {
                        break;
                    }
                }
                ServerCommand::DemoTiles { payload } => {
                    let hdr = parse_tile_batch_header(&payload).expect("valid TDT1 batch");
                    if hdr.is_keyframe {
                        assert_eq!((hdr.canvas_w, hdr.canvas_h), (128, 128));
                        pro1_tdt1_keyframe = true;
                        if pro1_relay_cfg && pro1_cursor {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    assert!(
        pro1_relay_cfg,
        "Agent v2.5.0 powinien otrzymać ConfigureDemoRelay"
    );
    assert!(
        pro1_cursor,
        "Agent v2.5.0 powinien otrzymać pozycję kursora DemoCursor"
    );
    assert!(
        pro1_tdt1_keyframe,
        "Agent v2.5.0 powinien otrzymać ramkę kluczową TDT1 DemoTiles"
    );

    // Symulacja przejścia agent_pro2 na Relay, a następnie awaryjnego powrotu do WSS Direct
    agent_pro2
        .send_binary(
            &encode_msgpack(&AgentMessage::DemoRelayState {
                via_relay: true,
                active_peers: 0,
            })
            .expect("relay on"),
        )
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    while tokio::time::timeout(
        std::time::Duration::from_millis(25),
        agent_pro2.recv_frame(),
    )
    .await
    .is_ok()
    {}

    agent_pro2
        .send_binary(
            &encode_msgpack(&AgentMessage::DemoRelayState {
                via_relay: false,
                active_peers: 0,
            })
            .expect("relay failover"),
        )
        .await;

    let mut recovered_keyframe = false;
    for _ in 0..16 {
        let Ok((_, frame)) = tokio::time::timeout(
            std::time::Duration::from_millis(900),
            agent_pro2.recv_frame(),
        )
        .await
        else {
            break;
        };
        if let Ok(ServerCommand::DemoTiles { payload }) = decode_msgpack::<ServerCommand>(&frame) {
            if let Ok(hdr) = parse_tile_batch_header(&payload) {
                if hdr.is_keyframe {
                    recovered_keyframe = true;
                    break;
                }
            }
        }
    }
    assert!(
        recovered_keyframe,
        "Po DemoRelayState(via_relay=false) agent v2.5.0 musi dostać świeży Keyframe TDT1"
    );

    let req_demo_off = Request::builder()
        .method("POST")
        .uri("/api/demo")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"all":true,"active":false}"#))
        .expect("demo off");
    let (st_off, _, _) = call_router(&env.router, req_demo_off).await;
    assert_eq!(st_off, StatusCode::OK);

    let mut pro1_off = false;
    for _ in 0..16 {
        let Ok((_, frame)) = tokio::time::timeout(
            std::time::Duration::from_millis(600),
            agent_pro1.recv_frame(),
        )
        .await
        else {
            break;
        };
        if let Ok(ServerCommand::SetDemoMode { active: false }) =
            decode_msgpack::<ServerCommand>(&frame)
        {
            pro1_off = true;
            break;
        }
    }
    assert!(
        pro1_off,
        "Agent v2.5.0 powinien otrzymać SetDemoMode(false) po zakończeniu pokazu"
    );

    agent_old.close().await;
    agent_v24.close().await;
    agent_pro1.close().await;
    agent_pro2.close().await;
    teacher.close().await;
}

#[tokio::test]
async fn scale_30_agents_concurrent_frames_and_instant_lock_command() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut teacher = RawWsClient::connect(addr, "/ws/teacher", Some(&cookie))
        .await
        .expect("teacher ws");
    let _ = teacher.recv_frame().await; // initial snapshot

    let mut agents = Vec::with_capacity(30);
    for i in 1..=30 {
        let sid = format!("pc_{i:02}");
        let mut client = RawWsClient::connect(addr, "/ws/agent", None)
            .await
            .expect("ws agent");
        let ts = now_epoch_ms();
        let nonce = format!("scale-{sid}-{ts}");
        let sig = compute_agent_hmac(&env.psk, &sid, &nonce, ts).expect("hmac");
        client
            .send_binary(
                &encode_msgpack(&AgentMessage::Auth {
                    station_id: sid.clone(),
                    station_name: format!("Stanowisko {i:02}"),
                    hostname: format!("PC-{i:02}"),
                    os_user: format!("uczen{i:02}"),
                    agent_version: "2.10.0".to_string(),
                    nonce,
                    timestamp_ms: ts,
                    hmac_hex: sig,
                    mac_addr: String::new(),
                })
                .expect("auth msg"),
            )
            .await;
        let _ = client.recv_frame().await; // AuthResult
        let _ = client.recv_frame().await; // SetScreenStream
        agents.push(client);
    }

    // Fala klatek binarnych od 30 agentów (2 klatki z rzędu na agenta -> test coalescingu)
    let dummy_jpeg = vec![0xFFu8, 0xD8, 0xFF, 0xD9];
    for agent in &mut agents {
        for _ in 0..2 {
            agent
                .send_binary(
                    &encode_msgpack(&AgentMessage::ScreenFrame {
                        width: 480,
                        height: 270,
                        format: tablica_protocol::protocol::ImageFormat::Jpeg,
                        is_keyframe: true,
                        bytes: dummy_jpeg.clone(),
                    })
                    .expect("screen frame"),
                )
                .await;
        }
    }

    // Krytyczny rozkaz blokady ekranu dla całej klasy podczas ruchu wideo
    let req_lock = Request::builder()
        .method("POST")
        .uri("/api/lock")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"all":true,"active":true,"message":"Cisza"}"#,
        ))
        .expect("lock req");
    let (status, _, body) = call_router(&env.router, req_lock).await;
    assert_eq!(status, StatusCode::OK);
    let json: Value = serde_json::from_slice(&body).expect("lock json");
    assert_eq!(json["sent_count"], 30);

    for (idx, agent) in agents.iter_mut().enumerate() {
        let mut got_lock = false;
        for _ in 0..8 {
            if let Ok((_, frame)) =
                tokio::time::timeout(std::time::Duration::from_millis(800), agent.recv_frame())
                    .await
            {
                if let Ok(ServerCommand::SetLockScreen { active: true, .. }) =
                    decode_msgpack::<ServerCommand>(&frame)
                {
                    got_lock = true;
                    break;
                }
            }
        }
        assert!(
            got_lock,
            "Agent #{} nie otrzymał SetLockScreen(true) w teście 30 stanowisk",
            idx + 1
        );
    }

    // Nauczyciel powinien odebrać co najmniej jedną binarną klatkę z fali 30 agentów
    let mut teacher_got_binary = false;
    for _ in 0..80 {
        if let Ok((op, _)) =
            tokio::time::timeout(std::time::Duration::from_millis(300), teacher.recv_frame()).await
        {
            if op == 2 {
                teacher_got_binary = true;
                break;
            }
        } else {
            break;
        }
    }
    assert!(
        teacher_got_binary,
        "Nauczyciel nie odebrał binarnej klatki podglądu w teście 30 stanowisk"
    );

    teacher.close().await;
    for agent in agents {
        agent.close().await;
    }
}

#[tokio::test]
async fn dual_channel_25_agents_video_and_nonblocking_control() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    // 1. /ws/teacher/video bez cookie musi zwrócić 401
    let unauth_video = RawWsClient::connect(addr, "/ws/teacher/video", None).await;
    assert!(matches!(unauth_video, Err(StatusCode::UNAUTHORIZED)));

    // 2. Nauczyciel otwiera kanał sterujący ?video=separate oraz dedykowany kanał binarny wideo
    let mut teacher_ctrl = RawWsClient::connect(addr, "/ws/teacher?video=separate", Some(&cookie))
        .await
        .expect("teacher ctrl ws");
    let (snap_op, snap_bytes) = teacher_ctrl.recv_frame().await;
    assert_eq!(snap_op, 0x1);
    let snap: Value = serde_json::from_slice(&snap_bytes).expect("snapshot");
    assert_eq!(snap["type"], "snapshot");

    let mut teacher_video = RawWsClient::connect(addr, "/ws/teacher/video", Some(&cookie))
        .await
        .expect("teacher video ws");

    // 3. Równoczesne logowanie 25 agentów na /ws/agent + otwarcie /ws/agent/video
    let mut join_set = tokio::task::JoinSet::new();
    for i in 1..=25usize {
        let psk = env.psk.clone();
        join_set.spawn(async move {
            let sid = format!("pc_{i:02}");
            let mut ctrl = RawWsClient::connect(addr, "/ws/agent", None)
                .await
                .expect("agent ctrl ws");
            let ts = now_epoch_ms();
            let nonce = format!("dual25-{sid}-{ts}");
            let sig = compute_agent_hmac(&psk, &sid, &nonce, ts).expect("hmac");
            ctrl.send_binary(
                &encode_msgpack(&AgentMessage::Auth {
                    station_id: sid.clone(),
                    station_name: format!("Stanowisko {i:02}"),
                    hostname: format!("PC-{i:02}"),
                    os_user: format!("uczen{i:02}"),
                    agent_version: "4.0.0".to_string(),
                    nonce,
                    timestamp_ms: ts,
                    hmac_hex: sig,
                    mac_addr: String::new(),
                })
                .expect("encode auth"),
            )
            .await;

            let (_, auth_bytes) = ctrl.recv_frame().await;
            let auth_cmd: ServerCommand = decode_msgpack(&auth_bytes).expect("decode auth");
            let video_token = match auth_cmd {
                ServerCommand::AuthResult {
                    accepted: true,
                    assigned_id,
                    video_token: Some(tok),
                    ..
                } => {
                    assert_eq!(assigned_id, sid);
                    tok
                }
                other => panic!("Oczekiwano AuthResult z video_token dla {sid}: {other:?}"),
            };

            let mut video = RawWsClient::connect(addr, "/ws/agent/video", None)
                .await
                .expect("agent video ws");
            video
                .send_binary(
                    &encode_msgpack(&AgentMessage::VideoAuth {
                        station_id: sid.clone(),
                        video_token,
                    })
                    .expect("encode video auth"),
                )
                .await;
            let (_, v_auth_bytes) = video.recv_frame().await;
            let v_auth_cmd: ServerCommand = decode_msgpack(&v_auth_bytes).expect("decode v_auth");
            assert!(matches!(
                v_auth_cmd,
                ServerCommand::AuthResult {
                    accepted: true,
                    ref assigned_id,
                    ..
                } if assigned_id == &sid
            ));

            (i, sid, ctrl, video)
        });
    }

    let mut agents: Vec<(usize, String, RawWsClient, RawWsClient)> = Vec::with_capacity(25);
    while let Some(res) = join_set.join_next().await {
        agents.push(res.expect("agent join"));
    }
    agents.sort_by_key(|(idx, _, _, _)| *idx);
    assert_eq!(agents.len(), 25);

    // Odrzucenie niepoprawnego tokenu na /ws/agent/video
    {
        let mut bad_video = RawWsClient::connect(addr, "/ws/agent/video", None)
            .await
            .expect("bad video ws");
        bad_video
            .send_binary(
                &encode_msgpack(&AgentMessage::VideoAuth {
                    station_id: "pc_01".to_string(),
                    video_token: "invalid-token".to_string(),
                })
                .expect("bad video auth"),
            )
            .await;
        let (_, bad_resp) = bad_video.recv_frame().await;
        let bad_cmd: ServerCommand = decode_msgpack(&bad_resp).expect("bad decode");
        assert!(matches!(
            bad_cmd,
            ServerCommand::AuthResult {
                accepted: false,
                ..
            }
        ));
        bad_video.close().await;
    }

    // Każdy z 25 agentów powinien otrzymać SetScreenStream(Grid)
    for (_, sid, ctrl, _) in &mut agents {
        let mut got_grid = false;
        for _ in 0..4 {
            match tokio::time::timeout(std::time::Duration::from_millis(500), ctrl.recv_frame())
                .await
            {
                Ok((_, f)) => {
                    if let Ok(ServerCommand::SetScreenStream {
                        mode: StreamMode::Grid,
                        ..
                    }) = decode_msgpack::<ServerCommand>(&f)
                    {
                        got_grid = true;
                    }
                }
                Err(_) => break,
            }
        }
        assert!(got_grid, "{sid} nie otrzymał SetScreenStream(Grid)");
    }

    // 4. Wszystkie 25 agentów równocześnie wysyła binarne klatki 0x02 na /ws/agent/video
    let sample_jpeg = vec![0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0xFF, 0xD9];
    for (i, _, _, video) in &mut agents {
        let mut payload = sample_jpeg.clone();
        payload.push(*i as u8);
        let pkt = encode_agent_binary_frame(540, 304, ImageFormat::Jpeg, true, &payload);
        video.send_binary(&pkt).await;
    }

    // /ws/teacher/video odbiera klatki binarne 0x01 dla wszystkich 25 stanowisk
    let mut seen_video_stations = std::collections::HashSet::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while seen_video_stations.len() < 25 && tokio::time::Instant::now() < deadline {
        if let Ok((op, frame)) = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            teacher_video.recv_frame(),
        )
        .await
        {
            assert_eq!(
                op, 0x2,
                "Na /ws/teacher/video powinny płynąć wyłącznie ramki binarne"
            );
            assert_eq!(frame[0], TEACHER_VIDEO_FRAME_MAGIC);
            let dec = decode_teacher_binary_frame(&frame).expect("decode teacher 0x01 frame");
            assert_eq!(dec.width, 540);
            assert_eq!(dec.height, 304);
            assert_eq!(dec.format, ImageFormat::Jpeg);
            assert!(dec.is_keyframe);
            seen_video_stations.insert(dec.station_id.to_string());
        }
    }
    assert_eq!(
        seen_video_stations.len(),
        25,
        "Nauczyciel na /ws/teacher/video powinien odebrać klatki wszystkich 25 stanowisk: {seen_video_stations:?}"
    );

    // 5. Brak blokowania kanału sterującego podczas strumieniowania wideo:
    // Wysyłamy kolejną falę ramek wideo równolegle z SetLessonSteps, SetLockScreen i kolejką rąk
    for (i, _, _, video) in &mut agents {
        let mut payload = sample_jpeg.clone();
        payload.push((*i + 100) as u8);
        let pkt = encode_agent_binary_frame(540, 304, ImageFormat::Jpeg, true, &payload);
        video.send_binary(&pkt).await;
    }

    // 5a. SetLessonSteps
    let req_steps = Request::builder()
        .method("POST")
        .uri("/api/lesson-steps")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"active":true,"title":"Algorytmy","steps":["Otwórz edytor","Napisz kod"],"current_step":0,"all":true}"#,
        ))
        .expect("steps req");
    let (st_steps, _, body_steps) = call_router(&env.router, req_steps).await;
    assert_eq!(st_steps, StatusCode::OK);
    let steps_json: Value = serde_json::from_slice(&body_steps).expect("steps json");
    assert_eq!(steps_json["sent_count"], 25);

    // 5b. SetLockScreen
    let req_lock = Request::builder()
        .method("POST")
        .uri("/api/lock")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"all":true,"active":true,"message":"Uwaga"}"#,
        ))
        .expect("lock req");
    let (st_lock, _, body_lock) = call_router(&env.router, req_lock).await;
    assert_eq!(st_lock, StatusCode::OK);
    let lock_json: Value = serde_json::from_slice(&body_lock).expect("lock json");
    assert_eq!(lock_json["sent_count"], 25);

    for (_, sid, ctrl, _) in &mut agents {
        let mut got_steps = false;
        let mut got_lock = false;
        for _ in 0..8 {
            if got_steps && got_lock {
                break;
            }
            if let Ok((_, f)) =
                tokio::time::timeout(std::time::Duration::from_millis(500), ctrl.recv_frame()).await
            {
                if let Ok(cmd) = decode_msgpack::<ServerCommand>(&f) {
                    match cmd {
                        ServerCommand::SetLessonSteps { config } if config.title == "Algorytmy" => {
                            got_steps = true;
                        }
                        ServerCommand::SetLockScreen { active: true, .. } => {
                            got_lock = true;
                        }
                        _ => {}
                    }
                }
            } else {
                break;
            }
        }
        assert!(got_steps, "{sid} nie otrzymał SetLessonSteps");
        assert!(got_lock, "{sid} nie otrzymał SetLockScreen");
    }

    // 5c. Kolejka rąk + SetHandRaised
    for idx in [2usize, 18usize] {
        let sid = agents[idx].1.clone();
        agents[idx]
            .2
            .send_binary(
                &encode_msgpack(&AgentMessage::Telemetry {
                    session_id: 1,
                    os_user: sid,
                    helper_connected: true,
                    locked: true,
                    active_window: "IDLE".to_string(),
                    cpu_percent: 5.0,
                    ram_percent: 30.0,
                    ram_used_mb: 1024,
                    ram_total_mb: 4096,
                    content_blocked: false,
                    hand_raised: true,
                    hand_note: "Pytanie".to_string(),
                    personalization_locked: true,
                    file_lock_active: true,
                    steps_done: 1,
                    steps_total: 2,
                    steps_mask: 0b01,
                    exam_mode: false,
                    screen_blanked: false,
                })
                .expect("telemetry hand"),
            )
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }

    let mut got_q1 = false;
    let mut got_q2 = false;
    for (idx, flag) in [(2usize, &mut got_q1), (18usize, &mut got_q2)] {
        for _ in 0..6 {
            if let Ok((_, f)) = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                agents[idx].2.recv_frame(),
            )
            .await
            {
                if let Ok(ServerCommand::SetHandQueueStatus {
                    position: Some(pos),
                    total,
                }) = decode_msgpack::<ServerCommand>(&f)
                {
                    if total >= 1 && pos >= 1 {
                        *flag = true;
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }
    assert!(
        got_q1 && got_q2,
        "Kolejka rąk powinna zaktualizować pozycje"
    );

    let req_hand_off = Request::builder()
        .method("POST")
        .uri("/api/hand")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["pc_03","pc_19"],"raised":false}"#,
        ))
        .expect("hand off req");
    let (st_hand, _, _) = call_router(&env.router, req_hand_off).await;
    assert_eq!(st_hand, StatusCode::OK);

    for idx in [2usize, 18usize] {
        let mut got_hand_off = false;
        for _ in 0..6 {
            if let Ok((_, f)) = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                agents[idx].2.recv_frame(),
            )
            .await
            {
                if let Ok(ServerCommand::SetHandRaised { raised: false }) =
                    decode_msgpack::<ServerCommand>(&f)
                {
                    got_hand_off = true;
                    break;
                }
            } else {
                break;
            }
        }
        assert!(got_hand_off, "Agent powinien otrzymać SetHandRaised(false)");
    }

    // Sprawdź, że /ws/teacher?video=separate otrzymał wyłącznie ramki tekstowe JSON (zero ramek binarnych 0x01!)
    let mut saw_lesson_steps_event = false;
    for _ in 0..120 {
        match tokio::time::timeout(
            std::time::Duration::from_millis(100),
            teacher_ctrl.recv_frame(),
        )
        .await
        {
            Ok((op, payload)) => {
                assert_eq!(
                    op, 0x1,
                    "/ws/teacher?video=separate nie może wysyłać duplikatów binarnych wideo"
                );
                if let Ok(val) = serde_json::from_slice::<Value>(&payload) {
                    if val["type"] == "lesson_steps_updated" {
                        saw_lesson_steps_event = true;
                    }
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        saw_lesson_steps_event,
        "/ws/teacher?video=separate powinien odebrać lesson_steps_updated"
    );

    // 6. Kolejność zamykania: najpierw /ws/teacher?video=separate, potem /ws/teacher/video -> agenci dostają Off
    teacher_ctrl.close().await;
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    teacher_video.close().await;

    for (_, sid, ctrl, _) in &mut agents {
        let mut got_off = false;
        for _ in 0..6 {
            if let Ok((_, f)) =
                tokio::time::timeout(std::time::Duration::from_millis(500), ctrl.recv_frame()).await
            {
                if let Ok(ServerCommand::SetScreenStream {
                    mode: StreamMode::Off,
                    ..
                }) = decode_msgpack::<ServerCommand>(&f)
                {
                    got_off = true;
                    break;
                }
            } else {
                break;
            }
        }
        assert!(
            got_off,
            "{sid} powinien otrzymać StreamMode::Off po zamknięciu sesji wideo"
        );
    }

    for (_, _, ctrl, video) in agents {
        video.close().await;
        ctrl.close().await;
    }
}

#[tokio::test]
async fn dual_channel_closing_teacher_video_first_stops_agent_streams_immediately() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut teacher_ctrl = RawWsClient::connect(addr, "/ws/teacher?video=separate", Some(&cookie))
        .await
        .expect("teacher ctrl");
    let _ = teacher_ctrl.recv_frame().await;

    let teacher_video = RawWsClient::connect(addr, "/ws/teacher/video", Some(&cookie))
        .await
        .expect("teacher video");

    let mut agent = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("agent ws");
    let ts = now_epoch_ms();
    let nonce = "order-test-nonce".to_string();
    let sig = compute_agent_hmac(&env.psk, "pc_order", &nonce, ts).expect("hmac");
    agent
        .send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: "pc_order".to_string(),
                station_name: "PC Order".to_string(),
                hostname: "PC-ORDER".to_string(),
                os_user: "uczen".to_string(),
                agent_version: "4.0.0".to_string(),
                nonce,
                timestamp_ms: ts,
                hmac_hex: sig,
                mac_addr: String::new(),
            })
            .expect("auth"),
        )
        .await;
    let _ = agent.recv_frame().await; // AuthResult

    let (_, grid_bytes) = agent.recv_frame().await;
    assert!(matches!(
        decode_msgpack::<ServerCommand>(&grid_bytes).expect("grid"),
        ServerCommand::SetScreenStream {
            mode: StreamMode::Grid,
            ..
        }
    ));

    // Zamykamy /ws/teacher/video PRZED /ws/teacher?video=separate
    teacher_video.close().await;
    let (_, off_bytes) =
        tokio::time::timeout(std::time::Duration::from_secs(2), agent.recv_frame())
            .await
            .expect("agent off frame");
    assert!(matches!(
        decode_msgpack::<ServerCommand>(&off_bytes).expect("off"),
        ServerCommand::SetScreenStream {
            mode: StreamMode::Off,
            ..
        }
    ));

    teacher_ctrl.close().await;
    agent.close().await;
}
