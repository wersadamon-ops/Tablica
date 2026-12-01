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
use tablica_shared::auth::{compute_agent_hmac, now_epoch_ms};
use tablica_shared::crypto::sha256_hex;
use tablica_shared::protocol::{
    decode_msgpack, encode_msgpack, AgentMessage, CollectedFileEntry, ExecContext, ServerCommand,
    ShellKind, StreamMode,
};
use tablica_shared::voice_codec::{pack_voice_ws_packet, VOICE_CODEC_ULAW, VOICE_SAMPLE_RATE};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;

use tablica_server::config::load_or_init_config;
use tablica_server::discovery::NetworkInfo;
use tablica_server::routes::build_router;
use tablica_server::state::AppState;
use tablica_server::tls::load_or_init_tls;

struct TestEnv {
    base_dir: PathBuf,
    router: Router,
    state: Arc<RwLock<AppState>>,
    psk: String,
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base_dir);
    }
}

fn setup_test_env() -> TestEnv {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let base_dir = std::env::temp_dir().join(format!("tablica_srv_it_{}", uuid::Uuid::new_v4()));
    let loaded = load_or_init_config(&base_dir).expect("load_or_init_config");
    let net = NetworkInfo {
        lan_ips: vec!["127.0.0.1".to_string()],
        tailscale_ips: vec![],
        broadcast_addrs: vec![],
        unicast_probe_addrs: vec![],
    };
    let tls = load_or_init_tls(&loaded.paths, &net).expect("load_or_init_tls");
    let psk = loaded.config.psk.clone();
    let state = Arc::new(RwLock::new(
        AppState::new(
            loaded.config,
            loaded.paths,
            tls.cert_sha256,
            "TEST-HOST".to_string(),
        )
        .expect("AppState::new"),
    ));
    let router = build_router(state.clone());

    TestEnv {
        base_dir,
        router,
        state,
        psk,
    }
}

async fn call_router(
    router: &Router,
    req: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let svc = TowerToHyperService::new(router.clone());
    let resp = svc.call(req).await.expect("infallible router response");
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = to_bytes(resp.into_body(), 10 * 1024 * 1024)
        .await
        .expect("read body")
        .to_vec();
    (status, headers, body)
}

async fn login_cookie(router: &Router, password: &str) -> String {
    let payload = serde_json::json!({ "password": password }).to_string();
    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload))
        .expect("build login req");

    let (status, headers, _) = call_router(router, req).await;
    assert_eq!(status, StatusCode::OK);
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .expect("Set-Cookie header")
        .to_str()
        .expect("str");
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    set_cookie.split(';').next().expect("cookie kv").to_string()
}

async fn spawn_http_server(router: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test tcp");
    let addr = listener.local_addr().expect("local addr");

    tokio::spawn(async move {
        while let Ok((stream, peer_addr)) = listener.accept().await {
            let router = router.clone();
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let svc = service_fn(move |mut req: hyper::Request<Incoming>| {
                    let r = router.clone();
                    async move {
                        req.extensions_mut().insert(ConnectInfo(peer_addr));
                        let mapped = req.map(Body::new);
                        TowerToHyperService::new(r).call(mapped).await
                    }
                });
                let _ = Builder::new(TokioExecutor::new())
                    .serve_connection_with_upgrades(io, svc)
                    .await
                    .map_err(
                        |_: Box<dyn std::error::Error + Send + Sync>| -> Infallible {
                            unreachable!()
                        },
                    );
            });
        }
    });

    addr
}

struct RawWsClient {
    stream: TcpStream,
    buffered: Vec<u8>,
}

impl RawWsClient {
    async fn connect(
        addr: SocketAddr,
        path: &str,
        cookie: Option<&str>,
    ) -> Result<Self, StatusCode> {
        let mut stream = TcpStream::connect(addr).await.expect("tcp connect");
        let mut key_bytes = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut key_bytes);
        let ws_key = BASE64_STANDARD.encode(key_bytes);

        let mut req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n"
        );
        if let Some(c) = cookie {
            req.push_str(&format!("Cookie: {c}\r\n"));
        }
        req.push_str("\r\n");

        stream
            .write_all(req.as_bytes())
            .await
            .expect("write upgrade");

        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        let hdr_end = loop {
            let n = stream.read(&mut tmp).await.expect("read upgrade resp");
            assert!(n > 0, "EOF before HTTP response headers");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };

        let header_text = String::from_utf8_lossy(&buf[..hdr_end]);
        let status_line = header_text.lines().next().unwrap_or_default();
        if !status_line.contains("101") {
            let code = status_line
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u16>().ok())
                .and_then(|c| StatusCode::from_u16(c).ok())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            return Err(code);
        }

        let leftover = buf[hdr_end..].to_vec();
        Ok(Self {
            stream,
            buffered: leftover,
        })
    }

    async fn read_exact_bytes(&mut self, len: usize) -> Vec<u8> {
        while self.buffered.len() < len {
            let mut tmp = [0u8; 4096];
            let n = self.stream.read(&mut tmp).await.expect("read ws frame");
            assert!(n > 0, "Unexpected EOF reading WebSocket frame");
            self.buffered.extend_from_slice(&tmp[..n]);
        }
        let rest = self.buffered.split_off(len);
        std::mem::replace(&mut self.buffered, rest)
    }

    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) {
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | (opcode & 0x0F));

        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | (len as u8));
        } else if len <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }

        let mut mask = [0u8; 4];
        rand::thread_rng().fill_bytes(&mut mask);
        frame.extend_from_slice(&mask);

        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&frame).await.expect("write ws frame");
    }

    async fn send_binary(&mut self, payload: &[u8]) {
        self.send_frame(0x2, payload).await;
    }

    async fn send_text(&mut self, text: &str) {
        self.send_frame(0x1, text.as_bytes()).await;
    }

    async fn recv_frame(&mut self) -> (u8, Vec<u8>) {
        loop {
            let hdr = self.read_exact_bytes(2).await;
            let opcode = hdr[0] & 0x0F;
            let masked = (hdr[1] & 0x80) != 0;
            let mut len = (hdr[1] & 0x7F) as usize;
            if len == 126 {
                let ext = self.read_exact_bytes(2).await;
                len = u16::from_be_bytes([ext[0], ext[1]]) as usize;
            } else if len == 127 {
                let ext = self.read_exact_bytes(8).await;
                len = u64::from_be_bytes([
                    ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
                ]) as usize;
            }
            let mask_key = if masked {
                Some(self.read_exact_bytes(4).await)
            } else {
                None
            };
            let mut payload = self.read_exact_bytes(len).await;
            if let Some(mask) = mask_key {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i % 4];
                }
            }
            if opcode == 0x9 {
                self.send_frame(0xA, &payload).await;
                continue;
            }
            return (opcode, payload);
        }
    }

    async fn close(mut self) {
        self.send_frame(0x8, &[]).await;
        let _ = self.stream.shutdown().await;
    }
}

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

    // 5. Nauczyciel klika WatchStation -> agent dostaje Focus (1600px, Q=78, 66ms)
    teacher
        .send_text(r#"{"type":"watch_station","station_id":"pc_1"}"#)
        .await;
    let (_, focus_bytes) = agent.recv_frame().await;
    let focus_cmd: ServerCommand = decode_msgpack(&focus_bytes).expect("decode focus");
    assert!(matches!(
        focus_cmd,
        ServerCommand::SetScreenStream {
            mode: StreamMode::Focus,
            target_width: 1600,
            quality: 78,
            interval_ms: 66
        }
    ));

    // 5b. Agent wysyła klatkę ekranu -> nauczyciel dostaje pakiet binarny opcode 0x2 bez Base64
    let sample_jpeg = vec![0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0xFF, 0xD9];
    let frame_msg = AgentMessage::ScreenFrame {
        width: 1280,
        height: 720,
        format: tablica_shared::protocol::ImageFormat::Jpeg,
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
            ref message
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
    let extracted = tablica_shared::embedded_config::extract_embedded_config(&body)
        .expect("extract")
        .expect("embedded config");
    assert_eq!(extracted.psk, env.psk);
    assert_eq!(extracted.cert_sha256, expected_cert_sha);
    assert_eq!(extracted.server_port, 4500);
    assert!(extracted.allow_udp_discovery);
    assert_eq!(
        tablica_shared::embedded_config::strip_embedded_config(&body),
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
                exam_mode: false,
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
                exam_mode: false,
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
    use tablica_shared::demo_codec::parse_tile_batch_header;
    use tablica_shared::protocol::DemoRelayRole;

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
    assert_eq!(st_27["content_blocked"], true);
    assert_eq!(st_27["file_lock_active"], true);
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
                exam_mode: false,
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
async fn embedded_web_ui_serves_all_es_modules_with_js_mime() {
    let env = setup_test_env();
    for path in [
        "/",
        "/app.js",
        "/styles.css",
        "/js/state.js",
        "/js/utils.js",
        "/js/policies.js",
        "/js/voice_steps.js",
        "/js/ws.js",
        "/js/focus.js",
        "/js/grid.js",
        "/js/modals.js",
    ] {
        let req = Request::builder()
            .method("GET")
            .uri(path)
            .body(Body::empty())
            .expect("static req");
        let (status, headers, body) = call_router(&env.router, req).await;
        assert_eq!(status, StatusCode::OK, "Brak zasobu Web UI: {path}");
        assert!(!body.is_empty(), "Pusty zasób Web UI: {path}");
        if path.ends_with(".js") {
            let ct = headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(
                ct.contains("javascript"),
                "Nieprawidłowy Content-Type dla {path}: {ct}"
            );
        }
    }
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
                        format: tablica_shared::protocol::ImageFormat::Jpeg,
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
            ServerCommand::SetLockScreen { active: true, message } if message == "Cisza w sali"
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
            .any(|c| matches!(c, ServerCommand::SetContentBlock { active: true })),
        "Reset sali powinien przywrócić SetContentBlock(true): {pc1_reset_cmds:?}"
    );
    assert!(
        pc1_reset_cmds
            .iter()
            .any(|c| matches!(c, ServerCommand::SetFileLock { active: true })),
        "Reset sali powinien przywrócić SetFileLock(true): {pc1_reset_cmds:?}"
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
    assert!(mod_html.contains("/moderator.js"));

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
