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
async fn rest_auth_cookie_and_unauthorized_rejection() {
    let env = setup_test_env();

    // Nieautoryzowane żądania REST muszą zwrócić 401 Unauthorized
    for (method, path) in [
        ("GET", "/api/auth/me"),
        ("GET", "/api/state"),
        ("GET", "/api/pairing"),
        ("GET", "/api/macros"),
        ("POST", "/api/lock"),
        ("POST", "/api/ota/trigger"),
    ] {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .expect("req");
        let (status, _, _) = call_router(&env.router, req).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "Endpoint {path} powinien wymagać sesji"
        );
    }

    // Błędne hasło -> 401
    let bad_login = Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"password":"zle_haslo"}"#))
        .expect("req");
    let (bad_status, _, _) = call_router(&env.router, bad_login).await;
    assert_eq!(bad_status, StatusCode::UNAUTHORIZED);

    // Poprawne logowanie -> cookie tablica_session -> dostęp do /api/auth/me i /api/pairing
    let cookie = login_cookie(&env.router, "admin123").await;
    assert!(cookie.starts_with("tablica_session="));

    let me_req = Request::builder()
        .method("GET")
        .uri("/api/auth/me")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("req");
    let (me_status, _, me_body) = call_router(&env.router, me_req).await;
    assert_eq!(me_status, StatusCode::OK);
    let me_json: Value = serde_json::from_slice(&me_body).expect("json");
    assert_eq!(me_json["authenticated"], true);

    let pair_req = Request::builder()
        .method("GET")
        .uri("/api/pairing")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("req");
    let (pair_status, _, pair_body) = call_router(&env.router, pair_req).await;
    assert_eq!(pair_status, StatusCode::OK);
    let pair_json: Value = serde_json::from_slice(&pair_body).expect("json");
    assert_eq!(pair_json["psk"], env.psk);
    assert!(pair_json["install_command_lan"]
        .as_str()
        .expect("cmd")
        .contains(&env.psk));
}

#[tokio::test]
async fn collected_files_save_and_path_traversal_blocking() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut agent = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent connect");
    let ts = now_epoch_ms();
    let nonce = "collect-nonce-1".to_string();
    let sig = compute_agent_hmac(&env.psk, "stanowisko_05", &nonce, ts).expect("hmac");
    let auth = AgentMessage::Auth {
        station_id: "stanowisko_05".to_string(),
        station_name: "Stanowisko 05".to_string(),
        hostname: "PC05".to_string(),
        os_user: "ala".to_string(),
        agent_version: "2.0.0".to_string(),
        nonce,
        timestamp_ms: ts,
        hmac_hex: sig,
        mac_addr: String::new(),
    };
    agent
        .send_binary(&encode_msgpack(&auth).expect("encode"))
        .await;
    let _ = agent.recv_frame().await;

    // Agent przesyła zebrane prace (jedną normalną i jedną z próbą Path Traversal)
    let collected_msg = AgentMessage::CollectedFiles {
        request_id: "req-col-1".to_string(),
        batch_folder: "Lekcja_Python".to_string(),
        files: vec![
            CollectedFileEntry {
                relative_path: "zadanie1.py".to_string(),
                bytes: b"print('ok')".to_vec(),
            },
            CollectedFileEntry {
                relative_path: "..\\..\\..\\Windows\\evil.txt".to_string(),
                bytes: b"safe-cleaned".to_vec(),
            },
        ],
        error: None,
    };
    agent
        .send_binary(&encode_msgpack(&collected_msg).expect("encode"))
        .await;

    // Poczekaj chwilę na przetworzenie obu plików po stronie serwera i weryfikację w stanie
    let sanitized_evil = env
        .base_dir
        .join("data")
        .join("collected_works")
        .join("Lekcja_Python")
        .join("stanowisko_05__evil.txt");
    let mut saved_ok = false;
    for _ in 0..40 {
        let candidate = env
            .base_dir
            .join("data")
            .join("collected_works")
            .join("Lekcja_Python")
            .join("stanowisko_05__zadanie1.py");
        if candidate.is_file() && sanitized_evil.is_file() {
            saved_ok = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        saved_ok,
        "Oba zebrane pliki powinny zostać zapisane w bezpiecznym folderze partii"
    );

    // Pobranie poprawnego pliku przez REST API
    let get_ok = Request::builder()
        .method("GET")
        .uri("/api/collected/Lekcja_Python/stanowisko_05__zadanie1.py")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("req");
    let (status, _, body) = call_router(&env.router, get_ok).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"print('ok')");

    // Próby Path Traversal na /api/collected/ muszą zostać bezwzględnie odrzucone
    for malicious_uri in [
        "/api/collected/..%2F..%2Fdata/server.toml",
        "/api/collected/Lekcja_Python/..%2F..%2Fserver.toml",
        "/api/collected/..%5Cdata/server.toml",
        "/api/collected/Lekcja_Python/foo..bar",
    ] {
        let bad_req = Request::builder()
            .method("GET")
            .uri(malicious_uri)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .expect("req");
        let (bad_status, _, _) = call_router(&env.router, bad_req).await;
        assert!(
            bad_status == StatusCode::BAD_REQUEST || bad_status == StatusCode::FORBIDDEN,
            "Ścieżka {malicious_uri} powinna zostać odrzucona (otrzymała {bad_status})"
        );
    }

    agent.close().await;
}

#[tokio::test]
async fn ota_download_requires_valid_psk_header() {
    let env = setup_test_env();
    let dist_dir = {
        let guard = env.state.read().await;
        guard.paths.dist_dir.clone()
    };
    let svc_bin = dist_dir.join("tablica-agent-service.exe");
    let payload = b"MZ_FAKE_BINARY_FOR_OTA_TEST";
    std::fs::write(&svc_bin, payload).expect("write fake ota bin");
    let expected_hash = sha256_hex(payload);

    // Brak nagłówka X-Tablica-Psk -> 401
    let no_psk = Request::builder()
        .method("GET")
        .uri("/api/ota/download/service")
        .body(Body::empty())
        .expect("req");
    let (s1, _, _) = call_router(&env.router, no_psk).await;
    assert_eq!(s1, StatusCode::UNAUTHORIZED);

    // Zły PSK -> 401
    let wrong_psk = Request::builder()
        .method("GET")
        .uri("/api/ota/download/service")
        .header("X-Tablica-Psk", "wrong-psk")
        .body(Body::empty())
        .expect("req");
    let (s2, _, _) = call_router(&env.router, wrong_psk).await;
    assert_eq!(s2, StatusCode::UNAUTHORIZED);

    // Poprawny PSK -> 200 + binary + X-Tablica-Sha256
    let ok_psk = Request::builder()
        .method("GET")
        .uri("/api/ota/download/service")
        .header("X-Tablica-Psk", &env.psk)
        .body(Body::empty())
        .expect("req");
    let (s3, hdrs, body) = call_router(&env.router, ok_psk).await;
    assert_eq!(s3, StatusCode::OK);
    assert_eq!(body, payload);
    assert_eq!(
        hdrs.get("x-tablica-sha256").and_then(|v| v.to_str().ok()),
        Some(expected_hash.as_str())
    );
}

#[tokio::test]
async fn rest_commands_macros_layout_files_ota_and_embedded_ui() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    // 1. Statyczny panel WWW z rust-embed
    let index_req = Request::builder()
        .method("GET")
        .uri("/")
        .body(Body::empty())
        .expect("req");
    let (idx_status, idx_hdrs, idx_body) = call_router(&env.router, index_req).await;
    assert_eq!(idx_status, StatusCode::OK);
    assert!(idx_hdrs
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("text/html"));
    assert!(String::from_utf8_lossy(&idx_body).contains("<html"));

    // 2. Podłączenie agenta
    let mut agent = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent connect");
    let ts = now_epoch_ms();
    let nonce = "cmd-nonce-1".to_string();
    let sig = compute_agent_hmac(&env.psk, "stanowisko_07", &nonce, ts).expect("hmac");
    let auth = AgentMessage::Auth {
        station_id: "stanowisko_07".to_string(),
        station_name: "pc-7".to_string(),
        hostname: "PC07".to_string(),
        os_user: "piotr".to_string(),
        agent_version: "2.0.0".to_string(),
        nonce,
        timestamp_ms: ts,
        hmac_hex: sig,
        mac_addr: String::new(),
    };
    agent
        .send_binary(&encode_msgpack(&auth).expect("encode"))
        .await;
    let _ = agent.recv_frame().await;

    // 3. Layout
    let layout_req = Request::builder()
        .method("POST")
        .uri("/api/layout")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"rows":4,"cols":5,"placements":{"stanowisko_07":{"row":1,"col":2}}}"#,
        ))
        .expect("req");
    let (l_status, _, l_body) = call_router(&env.router, layout_req).await;
    assert_eq!(l_status, StatusCode::OK);
    let l_json: Value = serde_json::from_slice(&l_body).expect("json");
    assert_eq!(l_json["placements"]["stanowisko_07"]["row"], 1);

    // 4. Makra (utworzenie + usunięcie)
    let create_macro = Request::builder()
        .method("POST")
        .uri("/api/macros")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"id":"test_macro","name":"Test PS","context":"user","shell":"power_shell","script":"Write-Output 1"}"#,
        ))
        .expect("req");
    let (m_status, _, _) = call_router(&env.router, create_macro).await;
    assert_eq!(m_status, StatusCode::OK);

    let del_macro = Request::builder()
        .method("DELETE")
        .uri("/api/macros/test_macro")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("req");
    let (d_status, _, _) = call_router(&env.router, del_macro).await;
    assert_eq!(d_status, StatusCode::OK);

    // 5. Lock + RunShell -> agent dostaje odpowiednie komendy MessagePack
    let lock_req = Request::builder()
        .method("POST")
        .uri("/api/lock")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["stanowisko_07"],"active":true,"message":"Uwaga"}"#,
        ))
        .expect("req");
    let (lk_status, _, _) = call_router(&env.router, lock_req).await;
    assert_eq!(lk_status, StatusCode::OK);
    let (_, lock_bytes) = agent.recv_frame().await;
    let lock_cmd: ServerCommand = decode_msgpack(&lock_bytes).expect("decode lock");
    assert!(matches!(
        lock_cmd,
        ServerCommand::SetLockScreen {
            active: true,
            ref message,
            ..
        } if message == "Uwaga"
    ));

    // 6. Multipart upload /api/files/send
    let boundary = "----TablicaBoundaryTest123";
    let multipart_body = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"station_ids\"\r\n\r\n\
         stanowisko_07\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"destination\"\r\n\r\n\
         desktop\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"file\"; filename=\"../kartkowka.txt\"\r\n\
         Content-Type: text/plain\r\n\r\n\
         Zadanie A\r\n\
         --{boundary}--\r\n"
    );
    let upload_req = Request::builder()
        .method("POST")
        .uri("/api/files/send")
        .header(header::COOKIE, &cookie)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(multipart_body))
        .expect("req");
    let (up_status, _, up_body) = call_router(&env.router, upload_req).await;
    assert_eq!(up_status, StatusCode::OK);
    let up_json: Value = serde_json::from_slice(&up_body).expect("json");
    assert_eq!(up_json["file_name"], "kartkowka.txt");

    let (_, file_bytes) = agent.recv_frame().await;
    let file_cmd: ServerCommand = decode_msgpack(&file_bytes).expect("decode sendfile");
    assert!(matches!(
        file_cmd,
        ServerCommand::SendFile {
            ref file_name,
            ref bytes,
            ..
        } if file_name == "kartkowka.txt" && bytes == b"Zadanie A"
    ));

    // 7. OTA trigger
    let dist_dir = {
        let guard = env.state.read().await;
        guard.paths.dist_dir.clone()
    };
    let svc_bytes = b"SERVICE_BIN_V2";
    let hlp_bytes = b"HELPER_BIN_V2";
    std::fs::write(dist_dir.join("tablica-agent-service.exe"), svc_bytes).expect("svc");
    std::fs::write(dist_dir.join("tablica-agent-helper.exe"), hlp_bytes).expect("hlp");

    let ota_req = Request::builder()
        .method("POST")
        .uri("/api/ota/trigger")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"version":"2.0.1"}"#))
        .expect("req");
    let (ota_status, _, ota_body) = call_router(&env.router, ota_req).await;
    assert_eq!(ota_status, StatusCode::OK);
    let ota_json: Value = serde_json::from_slice(&ota_body).expect("json");
    assert_eq!(ota_json["service_sha256"], sha256_hex(svc_bytes));
    assert_eq!(ota_json["helper_sha256"], sha256_hex(hlp_bytes));

    let (_, ota_bytes) = agent.recv_frame().await;
    let ota_cmd: ServerCommand = decode_msgpack(&ota_bytes).expect("decode ota");
    assert!(matches!(
        ota_cmd,
        ServerCommand::TriggerUpdate {
            ref version,
            ref service_sha256,
            ref helper_sha256,
            ..
        } if version == "2.0.1"
            && service_sha256 == &sha256_hex(svc_bytes)
            && helper_sha256 == &sha256_hex(hlp_bytes)
    ));

    agent.close().await;
}

#[tokio::test]
async fn pairing_download_agent_embeds_valid_config_trailer() {
    let env = setup_test_env();
    let cookie = login_cookie(&env.router, "admin123").await;

    let dist_dir = {
        let guard = env.state.read().await;
        guard.paths.dist_dir.clone()
    };
    let fake_pe = b"MZ\x90\x00TablicaUczen-fake-pe-image-123456";
    std::fs::write(dist_dir.join("TablicaUczen.exe"), fake_pe)
        .expect("write fake TablicaUczen.exe");

    let dl_req = Request::builder()
        .method("GET")
        .uri("/api/pairing/download-agent?mode=both")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("dl req");
    let (status, hdrs, body) = call_router(&env.router, dl_req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        hdrs.get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"TablicaUczen-Instalator.exe\"")
    );

    let expected_cert_sha = {
        let guard = env.state.read().await;
        guard.cert_sha256.clone()
    };
    let extracted = tablica_protocol::embedded_config::extract_embedded_config(&body)
        .expect("extract")
        .expect("embedded config");
    assert_eq!(extracted.psk, env.psk);
    assert_eq!(extracted.cert_sha256, expected_cert_sha);
    assert_eq!(extracted.server_port, 4500);
    assert!(extracted.allow_udp_discovery);
    assert_eq!(
        tablica_protocol::embedded_config::strip_embedded_config(&body),
        fake_pe
    );
}

#[tokio::test]
async fn single_agent_ota_and_unauthorized_download_agent_rejected() {
    let env = setup_test_env();

    // 1. Brak autoryzacji na /api/pairing/download-agent -> 401
    let unauth_req = Request::builder()
        .method("GET")
        .uri("/api/pairing/download-agent?mode=both")
        .body(Body::empty())
        .expect("unauth req");
    let (unauth_status, _, _) = call_router(&env.router, unauth_req).await;
    assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);

    // 2. Jednoplikowy OTA (tylko TablicaUczen.exe w dist/, brak plików legacy)
    let dist_dir = {
        let guard = env.state.read().await;
        guard.paths.dist_dir.clone()
    };
    let single_bytes = b"MZ\x90\x00TablicaUczen_SINGLE_OTA_V2";
    std::fs::write(dist_dir.join("TablicaUczen.exe"), single_bytes).expect("write single exe");

    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut agent = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent");
    let ts = now_epoch_ms();
    let nonce = "single-ota-nonce-1".to_string();
    let sig = compute_agent_hmac(&env.psk, "stanowisko_09", &nonce, ts).expect("hmac");
    let auth = AgentMessage::Auth {
        station_id: "stanowisko_09".to_string(),
        station_name: "Stanowisko 09".to_string(),
        hostname: "PC-09".to_string(),
        os_user: "uczen09".to_string(),
        agent_version: "2.0.0".to_string(),
        nonce,
        timestamp_ms: ts,
        hmac_hex: sig,
        mac_addr: String::new(),
    };
    agent
        .send_binary(&encode_msgpack(&auth).expect("encode auth"))
        .await;
    let _ = agent.recv_frame().await;

    let trigger_req = Request::builder()
        .method("POST")
        .uri("/api/ota/trigger")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"version":"2.1.0"}"#))
        .expect("trigger req");
    let (trig_status, _, trig_body) = call_router(&env.router, trigger_req).await;
    assert_eq!(trig_status, StatusCode::OK);
    let trig_json: Value = serde_json::from_slice(&trig_body).expect("json");
    assert_eq!(trig_json["mode"], "single");
    assert_eq!(trig_json["service_sha256"], sha256_hex(single_bytes));
    assert_eq!(trig_json["helper_sha256"], "");

    let (_, frame_bytes) = agent.recv_frame().await;
    let cmd: ServerCommand = decode_msgpack(&frame_bytes).expect("decode ota");
    assert!(matches!(
        cmd,
        ServerCommand::TriggerUpdate {
            ref version,
            ref service_url,
            ref service_sha256,
            ref helper_url,
            ref helper_sha256,
        } if version == "2.1.0"
            && service_url.ends_with("/api/ota/download/agent")
            && service_sha256 == &sha256_hex(single_bytes)
            && helper_url.is_empty()
            && helper_sha256.is_empty()
    ));

    // 3. Pobranie /api/ota/download/agent z X-Tablica-Psk
    let dl_ota_req = Request::builder()
        .method("GET")
        .uri("/api/ota/download/agent")
        .header("X-Tablica-Psk", &env.psk)
        .body(Body::empty())
        .expect("dl ota");
    let (dl_status, dl_hdrs, dl_body) = call_router(&env.router, dl_ota_req).await;
    assert_eq!(dl_status, StatusCode::OK);
    assert_eq!(dl_body.as_slice(), single_bytes);
    assert_eq!(
        dl_hdrs
            .get("x-tablica-sha256")
            .and_then(|v| v.to_str().ok()),
        Some(sha256_hex(single_bytes).as_str())
    );

    agent.close().await;
}

#[tokio::test]
async fn ota_completion_emits_completed_event_when_upgraded_agent_reconnects() {
    let env = setup_test_env();
    let dist_dir = {
        let guard = env.state.read().await;
        guard.paths.dist_dir.clone()
    };
    let v210_bytes = b"MZ\x90\x00TablicaUczen_SINGLE_OTA_V210";
    std::fs::write(dist_dir.join("TablicaUczen.exe"), v210_bytes).expect("write v210 exe");

    let cookie = login_cookie(&env.router, "admin123").await;
    let addr = spawn_http_server(env.router.clone()).await;

    let mut teacher = RawWsClient::connect(addr, "/ws/teacher", Some(&cookie))
        .await
        .expect("ws teacher");
    let (_, snap_bytes) = teacher.recv_frame().await;
    let snap: Value = serde_json::from_slice(&snap_bytes).expect("snap json");
    assert_eq!(snap["type"], "snapshot");

    // 1. Połączenie agenta w wersji 2.0.0
    let mut agent_old = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent old");
    let ts1 = now_epoch_ms();
    let nonce1 = "ota-complete-nonce-1".to_string();
    let sig1 = compute_agent_hmac(&env.psk, "stanowisko_10", &nonce1, ts1).expect("hmac1");
    agent_old
        .send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: "stanowisko_10".to_string(),
                station_name: "Stanowisko 10".to_string(),
                hostname: "PC-10".to_string(),
                os_user: "uczen10".to_string(),
                agent_version: "2.0.0".to_string(),
                nonce: nonce1,
                timestamp_ms: ts1,
                hmac_hex: sig1,
                mac_addr: String::new(),
            })
            .expect("auth1"),
        )
        .await;
    let _ = agent_old.recv_frame().await; // AuthResult
    let _ = agent_old.recv_frame().await; // SetScreenStream

    // 2. Wyzwolenie OTA do v2.1.0
    let trig_req = Request::builder()
        .method("POST")
        .uri("/api/ota/trigger")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"station_ids":["stanowisko_10"],"version":"2.1.0"}"#,
        ))
        .expect("trig req");
    let (trig_status, _, _) = call_router(&env.router, trig_req).await;
    assert_eq!(trig_status, StatusCode::OK);
    let _ = agent_old.recv_frame().await; // TriggerUpdate

    // 3. Agent rozłącza się (restart po podmianie) i wraca z wersją 2.1.0
    agent_old.close().await;

    let mut agent_new = RawWsClient::connect(addr, "/ws/agent", None)
        .await
        .expect("ws agent new");
    let ts2 = now_epoch_ms();
    let nonce2 = "ota-complete-nonce-2".to_string();
    let sig2 = compute_agent_hmac(&env.psk, "stanowisko_10", &nonce2, ts2).expect("hmac2");
    agent_new
        .send_binary(
            &encode_msgpack(&AgentMessage::Auth {
                station_id: "stanowisko_10".to_string(),
                station_name: "Stanowisko 10".to_string(),
                hostname: "PC-10".to_string(),
                os_user: "uczen10".to_string(),
                agent_version: "2.1.0".to_string(),
                nonce: nonce2,
                timestamp_ms: ts2,
                hmac_hex: sig2,
                mac_addr: String::new(),
            })
            .expect("auth2"),
        )
        .await;
    let _ = agent_new.recv_frame().await; // AuthResult

    let mut got_completed = false;
    for _ in 0..10 {
        let (_, ev_bytes) = teacher.recv_frame().await;
        let ev: Value = serde_json::from_slice(&ev_bytes).expect("ev json");
        if ev["type"] == "update_status"
            && ev["station_id"] == "stanowisko_10"
            && ev["stage"] == "completed"
        {
            assert_eq!(ev["version"], "2.1.0");
            got_completed = true;
            break;
        }
    }
    assert!(
        got_completed,
        "Nauczyciel powinien otrzymać zdarzenie UpdateStage::Completed po powrocie agenta v2.1.0"
    );

    agent_new.close().await;
    teacher.close().await;
}

#[tokio::test]
async fn embedded_web_ui_serves_all_es_modules_with_js_mime() {
    let env = setup_test_env();

    fn extract_asset_paths(html: &str) -> Vec<String> {
        let mut paths = Vec::new();
        for (idx, _) in html.match_indices("/assets/") {
            let tail = &html[idx..];
            let end = tail.find(['"', '\'', ' ', '>']).unwrap_or(tail.len());
            let candidate = tail[..end].to_string();
            if !paths.contains(&candidate) {
                paths.push(candidate);
            }
        }
        paths
    }

    let mut checked_assets = 0usize;
    for html_path in ["/", "/moderator"] {
        let req = Request::builder()
            .method("GET")
            .uri(html_path)
            .body(Body::empty())
            .expect("html req");
        let (status, headers, body) = call_router(&env.router, req).await;
        assert_eq!(status, StatusCode::OK, "Brak strony Web UI: {html_path}");
        assert!(!body.is_empty(), "Pusta strona Web UI: {html_path}");
        let ct = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            ct.contains("text/html"),
            "Nieprawidłowy Content-Type dla {html_path}: {ct}"
        );
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store, no-cache, must-revalidate"),
            "HTML {html_path} musi mieć Cache-Control: no-store"
        );

        let html = String::from_utf8_lossy(&body);
        let assets = extract_asset_paths(&html);
        assert!(
            assets.iter().any(|p| p.ends_with(".js")),
            "Strona {html_path} powinna odwoływać się do paczki JS w /assets/"
        );

        for asset_path in assets {
            let asset_req = Request::builder()
                .method("GET")
                .uri(&asset_path)
                .body(Body::empty())
                .expect("asset req");
            let (a_status, a_headers, a_body) = call_router(&env.router, asset_req).await;
            assert_eq!(a_status, StatusCode::OK, "Brak zasobu Web UI: {asset_path}");
            assert!(!a_body.is_empty(), "Pusty zasób Web UI: {asset_path}");
            assert_eq!(
                a_headers
                    .get(header::CACHE_CONTROL)
                    .and_then(|v| v.to_str().ok()),
                Some("public, max-age=31536000, immutable"),
                "Hashowany zasób {asset_path} powinien mieć immutable Cache-Control"
            );
            let a_ct = a_headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if asset_path.ends_with(".js") {
                assert!(
                    a_ct.contains("javascript"),
                    "Nieprawidłowy Content-Type dla {asset_path}: {a_ct}"
                );
            } else if asset_path.ends_with(".css") {
                assert!(
                    a_ct.contains("text/css"),
                    "Nieprawidłowy Content-Type dla {asset_path}: {a_ct}"
                );
            }
            checked_assets += 1;
        }
    }
    assert!(checked_assets >= 2);

    let icon_req = Request::builder()
        .method("GET")
        .uri("/icon.svg")
        .body(Body::empty())
        .expect("icon req");
    let (icon_status, icon_headers, icon_body) = call_router(&env.router, icon_req).await;
    assert_eq!(icon_status, StatusCode::OK);
    assert!(!icon_body.is_empty());
    assert!(icon_headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("svg"));
}
