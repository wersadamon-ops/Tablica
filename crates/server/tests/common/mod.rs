#![allow(dead_code, unused_imports)]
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

pub struct TestEnv {
    pub base_dir: PathBuf,
    pub router: Router,
    pub state: Arc<RwLock<AppState>>,
    pub psk: String,
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base_dir);
    }
}

pub fn setup_test_env() -> TestEnv {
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

pub async fn call_router(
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

pub async fn login_cookie(router: &Router, password: &str) -> String {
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

pub async fn spawn_http_server(router: Router) -> SocketAddr {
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

pub struct RawWsClient {
    stream: TcpStream,
    buffered: Vec<u8>,
}

impl RawWsClient {
    pub async fn connect(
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

    pub async fn send_frame(&mut self, opcode: u8, payload: &[u8]) {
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

    pub async fn send_binary(&mut self, payload: &[u8]) {
        self.send_frame(0x2, payload).await;
    }

    pub async fn send_text(&mut self, text: &str) {
        self.send_frame(0x1, text.as_bytes()).await;
    }

    pub async fn recv_frame(&mut self) -> (u8, Vec<u8>) {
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

    pub async fn close(mut self) {
        self.send_frame(0x8, &[]).await;
        let _ = self.stream.shutdown().await;
    }
}
