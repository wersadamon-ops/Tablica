use anyhow::{anyhow, Context};
use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme,
};
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use tablica_shared::auth::{compute_agent_hmac, generate_random_hex, now_epoch_ms};
use tablica_shared::crypto::{constant_time_eq, sha256_hex};
use tablica_shared::model::{
    sanitize_file_name, sanitize_single_segment, DiscoveryBeacon, LessonStepsConfig,
};
use tablica_shared::protocol::{
    decode_msgpack, encode_msgpack, AgentMessage, ExecContext, FileDestination, InputEvent,
    PipeRequest, PipeResponse, ServerCommand, StreamMode,
};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async_tls_with_config, Connector};
use tracing::{debug, error, info, warn};

use crate::config::LoadedConfig;
use crate::content_blocker::{
    apply_content_block, apply_exam_mode, is_content_block_active, is_exam_mode_active,
};
use crate::demo_relay::DemoRelayController;
use crate::file_lock_policy::{apply_file_lock_policy, is_file_lock_active};
use crate::personalization_policy::{
    apply_system_personalization_policy, is_personalization_locked,
};
use crate::pipe_server::{
    PipeEvent, SharedLatestDemoCursor, SharedLatestDemoFrame, SharedLatestFrame, SharedLatestMouse,
};
use crate::shell_exec::run_system_shell;
use crate::updater::perform_ota_update;
use crate::win32_session::execute_power_action;

#[derive(Debug)]
struct TablicaCertVerifier {
    pinned_sha256: Arc<RwLock<Option<String>>>,
    webpki: Arc<WebPkiServerVerifier>,
}

impl TablicaCertVerifier {
    fn new(pinned_sha256: Arc<RwLock<Option<String>>>) -> anyhow::Result<Self> {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let webpki = WebPkiServerVerifier::builder(Arc::new(root_store))
            .build()
            .context("Nie udało się utworzyć WebPkiServerVerifier")?;
        Ok(Self {
            pinned_sha256,
            webpki,
        })
    }

    fn matches_pinned(&self, cert: &CertificateDer<'_>) -> bool {
        let guard = match self.pinned_sha256.read() {
            Ok(g) => g,
            Err(_) => return false,
        };
        let Some(expected) = guard.as_deref() else {
            return false;
        };
        let clean = expected.trim().to_ascii_lowercase();
        if clean.len() != 64 {
            return false;
        }
        let actual = sha256_hex(cert.as_ref());
        constant_time_eq(actual.as_bytes(), clean.as_bytes())
    }
}

impl ServerCertVerifier for TablicaCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        if self.matches_pinned(end_entity) {
            return Ok(ServerCertVerified::assertion());
        }
        self.webpki
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.webpki.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.webpki.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.webpki.supported_verify_schemes()
    }
}

/// Zdarzenie stanu helpera raportowane do serwera w telemetrii.
#[derive(Debug, Default, Clone)]
pub struct HelperSessionSnapshot {
    pub session_id: u32,
    pub os_user: String,
    pub helper_pid: u32,
    pub helper_connected: bool,
}

/// Główna pętla połączenia WebSocket TLS z wykrywaniem UDP, uwierzytelnianiem PSK
/// i wykładniczym opóźnieniem ponawiania (1s..5s).
#[allow(clippy::too_many_arguments)]
pub async fn run_ws_client_loop(
    cfg: LoadedConfig,
    pipe_tx: mpsc::Sender<PipeRequest>,
    voice_pipe_tx: mpsc::Sender<PipeRequest>,
    mut pipe_events_rx: mpsc::Receiver<PipeEvent>,
    latest_frame: SharedLatestFrame,
    mut focus_frames_rx: mpsc::Receiver<PipeResponse>,
    focus_mode_active: Arc<AtomicBool>,
    latest_mouse: SharedLatestMouse,
    latest_demo_frame: SharedLatestDemoFrame,
    demo_tiles_tx: mpsc::Sender<Vec<u8>>,
    latest_demo_cursor: SharedLatestDemoCursor,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    let initial_pin = {
        let s = cfg.inner.cert_sha256.trim().to_ascii_lowercase();
        if s.len() == 64 {
            Some(s)
        } else {
            None
        }
    };
    let pinned_sha256 = Arc::new(RwLock::new(initial_pin));

    let verifier = match TablicaCertVerifier::new(pinned_sha256.clone()) {
        Ok(v) => Arc::new(v),
        Err(err) => {
            error!(error = %err, "Krytyczny błąd inicjalizacji TLS ServerCertVerifier");
            return;
        }
    };

    let tls_config = Arc::new(
        ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth(),
    );

    let mut helper_state = HelperSessionSnapshot::default();
    let mut backoff_secs = 1u64;
    let mut last_working_url: Option<String> = None;
    let mut last_lock_state: Option<(bool, String)> = None;
    let mut last_stream_state: Option<(StreamMode, u32, u8, u64)> = None;
    let mut last_demo_state = false;
    let mut last_lesson_steps: Option<LessonStepsConfig> = None;
    let mut last_voice_active = false;
    let mut last_audio_muted: Option<bool> = None;
    let mut last_moderator_status: Option<(bool, Option<String>)> = None;
    let primary_mac = tokio::task::spawn_blocking(detect_primary_mac_addr)
        .await
        .unwrap_or_default();

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        // Opróżnij zaległe zdarzenia z rury gdy jesteśmy offline, zachowując aktualny stan helpera.
        while let Ok(evt) = pipe_events_rx.try_recv() {
            apply_pipe_event_to_snapshot(&evt, &mut helper_state);
        }

        let mut discovered_beacon: Option<DiscoveryBeacon> = None;
        let mut candidates = cfg.candidate_ws_urls(None);

        if candidates.is_empty() && cfg.inner.allow_udp_discovery {
            discovered_beacon = discover_teacher_via_udp(&cfg).await;
            candidates = cfg.candidate_ws_urls(discovered_beacon.as_ref());
        }
        prioritize_last_url(&mut candidates, last_working_url.as_deref());

        let mut connected_ok = false;

        if candidates.is_empty() && cfg.inner.allow_udp_discovery {
            debug!("Oczekiwanie na odkrycie serwera przez UDP Discovery...");
        } else {
            if let Some(ref beacon) = discovered_beacon {
                update_pin_from_beacon(&cfg, &pinned_sha256, beacon);
            }

            for url in &candidates {
                if *shutdown_rx.borrow() {
                    return;
                }
                let session_res = run_single_ws_session(
                    &cfg,
                    url,
                    &primary_mac,
                    tls_config.clone(),
                    &pipe_tx,
                    &voice_pipe_tx,
                    &mut pipe_events_rx,
                    &latest_frame,
                    &mut focus_frames_rx,
                    &focus_mode_active,
                    &latest_mouse,
                    &latest_demo_frame,
                    &demo_tiles_tx,
                    &latest_demo_cursor,
                    &mut helper_state,
                    &mut last_lock_state,
                    &mut last_stream_state,
                    &mut last_demo_state,
                    &mut last_lesson_steps,
                    &mut last_voice_active,
                    &mut last_audio_muted,
                    &mut last_moderator_status,
                    &mut last_working_url,
                    &mut shutdown_rx,
                )
                .await;

                // Po zamknięciu lub zerwaniu sesji ZAWSZE wyłącz strumieniowanie ekranu, głos i tryb Demo,
                // aby proces helpera nie obciążał CPU/GPU ucznia gdy serwer nie działa.
                focus_mode_active.store(false, Ordering::Release);
                let _ = pipe_tx
                    .send(PipeRequest::SetScreenStream {
                        mode: StreamMode::Off,
                        target_width: 320,
                        quality: 42,
                        interval_ms: 3500,
                    })
                    .await;
                if last_voice_active {
                    last_voice_active = false;
                    let _ = pipe_tx
                        .send(PipeRequest::SetVoiceActive { active: false })
                        .await;
                }
                if last_demo_state {
                    last_demo_state = false;
                    let _ = pipe_tx
                        .send(PipeRequest::SetDemoMode { active: false })
                        .await;
                }
                last_stream_state = None;
                latest_frame.clear();
                while focus_frames_rx.try_recv().is_ok() {}
                latest_mouse.clear();
                latest_demo_frame.clear();
                latest_demo_cursor.clear();

                match session_res {
                    Ok(()) => {
                        connected_ok = true;
                        backoff_secs = 1;
                        break;
                    }
                    Err(err) => {
                        warn!(url = %url, error = %err, "Połączenie WebSocket nieudane/przerwane");
                    }
                }
            }

            // Jeśli żaden ze statycznych adresów nie zadziałał, a UDP discovery jest włączone,
            // wykonaj awaryjną próbę odkrycia serwera w sieci LAN.
            if !connected_ok && cfg.inner.allow_udp_discovery && discovered_beacon.is_none() {
                if let Some(beacon) = discover_teacher_via_udp(&cfg).await {
                    update_pin_from_beacon(&cfg, &pinned_sha256, &beacon);
                    let mut udp_urls = cfg.candidate_ws_urls(Some(&beacon));
                    prioritize_last_url(&mut udp_urls, last_working_url.as_deref());
                    for url in &udp_urls {
                        if *shutdown_rx.borrow() {
                            return;
                        }
                        let session_res = run_single_ws_session(
                            &cfg,
                            url,
                            &primary_mac,
                            tls_config.clone(),
                            &pipe_tx,
                            &voice_pipe_tx,
                            &mut pipe_events_rx,
                            &latest_frame,
                            &mut focus_frames_rx,
                            &focus_mode_active,
                            &latest_mouse,
                            &latest_demo_frame,
                            &demo_tiles_tx,
                            &latest_demo_cursor,
                            &mut helper_state,
                            &mut last_lock_state,
                            &mut last_stream_state,
                            &mut last_demo_state,
                            &mut last_lesson_steps,
                            &mut last_voice_active,
                            &mut last_audio_muted,
                            &mut last_moderator_status,
                            &mut last_working_url,
                            &mut shutdown_rx,
                        )
                        .await;

                        focus_mode_active.store(false, Ordering::Release);
                        let _ = pipe_tx
                            .send(PipeRequest::SetScreenStream {
                                mode: StreamMode::Off,
                                target_width: 320,
                                quality: 42,
                                interval_ms: 3500,
                            })
                            .await;
                        if last_voice_active {
                            last_voice_active = false;
                            let _ = pipe_tx
                                .send(PipeRequest::SetVoiceActive { active: false })
                                .await;
                        }
                        if last_demo_state {
                            last_demo_state = false;
                            let _ = pipe_tx
                                .send(PipeRequest::SetDemoMode { active: false })
                                .await;
                        }
                        last_stream_state = None;
                        latest_frame.clear();
                        while focus_frames_rx.try_recv().is_ok() {}
                        latest_mouse.clear();
                        latest_demo_frame.clear();
                        latest_demo_cursor.clear();

                        if session_res.is_ok() {
                            backoff_secs = 1;
                            break;
                        }
                    }
                }
            }
        }

        if *shutdown_rx.borrow() {
            break;
        }

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(backoff_secs);
        info!(
            delay_secs = backoff_secs,
            "Ponowna próba połączenia z serwerem..."
        );
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(deadline - now) => break,
                maybe_evt = pipe_events_rx.recv() => {
                    if let Some(evt) = maybe_evt {
                        let helper_logged_in = matches!(evt, PipeEvent::Connected { .. });
                        apply_pipe_event_to_snapshot(&evt, &mut helper_state);
                        if helper_logged_in {
                            let _ = pipe_tx
                                .send(PipeRequest::SetContentBlock {
                                    active: is_content_block_active(),
                                })
                                .await;
                            let _ = pipe_tx
                                .send(PipeRequest::SetPersonalizationPolicy {
                                    locked: is_personalization_locked(),
                                })
                                .await;
                            let _ = pipe_tx
                                .send(PipeRequest::SetFileLock {
                                    active: is_file_lock_active(),
                                })
                                .await;
                            backoff_secs = 1;
                            break;
                        }
                    }
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        return;
                    }
                }
            }
        }
        backoff_secs = match backoff_secs {
            1 => 2,
            2 => 3,
            _ => 5,
        };
    }
}

fn prioritize_last_url(urls: &mut Vec<String>, last_url: Option<&str>) {
    if let Some(preferred) = last_url {
        if let Some(pos) = urls.iter().position(|u| u == preferred) {
            if pos > 0 {
                let chosen = urls.remove(pos);
                urls.insert(0, chosen);
            }
        }
    }
}

fn update_pin_from_beacon(
    cfg: &LoadedConfig,
    pinned_sha256: &Arc<RwLock<Option<String>>>,
    beacon: &DiscoveryBeacon,
) {
    if cfg.inner.cert_sha256.trim().is_empty() && beacon.cert_sha256.trim().len() == 64 {
        if let Ok(mut guard) = pinned_sha256.write() {
            *guard = Some(beacon.cert_sha256.trim().to_ascii_lowercase());
        }
    }
}

fn apply_pipe_event_to_snapshot(evt: &PipeEvent, snapshot: &mut HelperSessionSnapshot) {
    match evt {
        PipeEvent::Connected {
            session_id,
            os_user,
            pid,
        } => {
            snapshot.session_id = *session_id;
            snapshot.os_user = os_user.clone();
            snapshot.helper_pid = *pid;
            snapshot.helper_connected = true;
        }
        PipeEvent::Disconnected => {
            snapshot.helper_connected = false;
            snapshot.helper_pid = 0;
        }
        PipeEvent::Response(PipeResponse::Telemetry { os_user, .. }) => {
            if !os_user.is_empty() {
                snapshot.os_user = os_user.clone();
            }
        }
        PipeEvent::Response(_) => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_single_ws_session(
    cfg: &LoadedConfig,
    url: &str,
    primary_mac: &str,
    tls_config: Arc<ClientConfig>,
    pipe_tx: &mpsc::Sender<PipeRequest>,
    voice_pipe_tx: &mpsc::Sender<PipeRequest>,
    pipe_events_rx: &mut mpsc::Receiver<PipeEvent>,
    latest_frame: &SharedLatestFrame,
    focus_frames_rx: &mut mpsc::Receiver<PipeResponse>,
    focus_mode_active: &Arc<AtomicBool>,
    latest_mouse: &SharedLatestMouse,
    latest_demo_frame: &SharedLatestDemoFrame,
    demo_tiles_tx: &mpsc::Sender<Vec<u8>>,
    latest_demo_cursor: &SharedLatestDemoCursor,
    helper_state: &mut HelperSessionSnapshot,
    last_lock_state: &mut Option<(bool, String)>,
    last_stream_state: &mut Option<(StreamMode, u32, u8, u64)>,
    last_demo_state: &mut bool,
    last_lesson_steps: &mut Option<LessonStepsConfig>,
    last_voice_active: &mut bool,
    last_audio_muted: &mut Option<bool>,
    last_moderator_status: &mut Option<(bool, Option<String>)>,
    last_working_url: &mut Option<String>,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let req = url
        .into_client_request()
        .with_context(|| format!("Nieprawidłowy URL WebSocket: {url}"))?;

    let connector = Connector::Rustls(tls_config.clone());
    let connect_fut = connect_async_tls_with_config(req, None, true, Some(connector));
    let (ws_stream, _) = tokio::time::timeout(std::time::Duration::from_millis(2500), connect_fut)
        .await
        .map_err(|_| anyhow!("Timeout połączenia TCP/TLS do {url}"))??;

    info!(url = %url, "Nawiązano połączenie WebSocket TLS z serwerem");
    let (mut ws_sink, mut ws_source) = ws_stream.split();

    let nonce = generate_random_hex(16);
    let timestamp_ms = now_epoch_ms();
    let hmac_hex = compute_agent_hmac(&cfg.inner.psk, &cfg.station_id, &nonce, timestamp_ms)
        .context("Błąd wyliczania HMAC-SHA256")?;

    let auth_msg = AgentMessage::Auth {
        station_id: cfg.station_id.clone(),
        station_name: cfg.station_name.clone(),
        hostname: cfg.hostname.clone(),
        os_user: helper_state.os_user.clone(),
        agent_version: env!("CARGO_PKG_VERSION").to_string(),
        nonce,
        timestamp_ms,
        hmac_hex,
        mac_addr: primary_mac.to_string(),
    };
    let auth_bytes = encode_msgpack(&auth_msg)?;
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        ws_sink.send(Message::Binary(auth_bytes)),
    )
    .await
    .map_err(|_| anyhow!("Timeout wysyłki Auth"))??;

    // Oczekuj na AuthResult.
    let auth_resp = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while let Some(frame_res) = ws_source.next().await {
            let frame = frame_res?;
            if let Message::Binary(data) = frame {
                let cmd: ServerCommand = decode_msgpack(&data)?;
                return Ok::<ServerCommand, anyhow::Error>(cmd);
            }
        }
        Err(anyhow!("Serwer zamknął połączenie przed AuthResult"))
    })
    .await
    .map_err(|_| anyhow!("Timeout oczekiwania na AuthResult"))??;

    match auth_resp {
        ServerCommand::AuthResult {
            accepted,
            reason,
            assigned_id,
        } => {
            if !accepted {
                return Err(anyhow!("Serwer odrzucił autoryzację: {reason}"));
            }
            *last_working_url = Some(url.to_string());
            info!(assigned_id = %assigned_id, "Uwierzytelniono stanowisko na serwerze");
        }
        other => {
            return Err(anyhow!(
                "Oczekiwano ServerCommand::AuthResult, otrzymano: {other:?}"
            ));
        }
    }

    // Jeśli blokada ekranu była aktywna przed zerwaniem sesji, odtwórz ją helperowi.
    if let Some((true, ref msg)) = last_lock_state {
        let _ = pipe_tx
            .send(PipeRequest::SetLockScreen {
                active: true,
                message: msg.clone(),
                unlock_pin_hash: cfg.inner.unlock_pin_hash.clone(),
            })
            .await;
    }

    // Zsynchronizuj aktywny stan blokady YouTube i gier z helperem natychmiast po uwierzytelnieniu.
    let _ = pipe_tx
        .send(PipeRequest::SetContentBlock {
            active: is_content_block_active(),
        })
        .await;

    latest_frame.clear();
    while focus_frames_rx.try_recv().is_ok() {}
    latest_mouse.clear();
    latest_demo_frame.clear();
    latest_demo_cursor.clear();
    let mut relay_ctrl = DemoRelayController::new();
    let mut focus_rx_open = true;

    const WS_KEEPALIVE_INTERVAL_SECS: u64 = 15;
    const WS_IDLE_TIMEOUT_SECS: u64 = 45;
    const WS_WRITE_TIMEOUT_SECS: u64 = 10;

    let (out_tx, mut out_rx) = mpsc::channel::<AgentMessage>(128);
    let (media_tx, mut media_rx) = mpsc::channel::<AgentMessage>(8);
    let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(10));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut keepalive =
        tokio::time::interval(std::time::Duration::from_secs(WS_KEEPALIVE_INTERVAL_SECS));
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut last_server_rx = tokio::time::Instant::now();

    loop {
        tokio::select! {
            biased;
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(2),
                        ws_sink.send(Message::Close(None)),
                    ).await;
                    return Ok(());
                }
            }
            maybe_ws = ws_source.next() => {
                match maybe_ws {
                    Some(Ok(Message::Binary(data))) => {
                        last_server_rx = tokio::time::Instant::now();
                        match decode_msgpack::<ServerCommand>(&data) {
                            Ok(cmd) => {
                                handle_server_command(
                                    cfg,
                                    url,
                                    &tls_config,
                                    cmd,
                                    pipe_tx,
                                    voice_pipe_tx,
                                    &out_tx,
                                    latest_frame,
                                    focus_frames_rx,
                                    focus_mode_active,
                                    latest_mouse,
                                    latest_demo_frame,
                                    demo_tiles_tx,
                                    latest_demo_cursor,
                                    &mut relay_ctrl,
                                    helper_state,
                                    last_lock_state,
                                    last_stream_state,
                                    last_demo_state,
                                    last_lesson_steps,
                                    last_voice_active,
                                    last_audio_muted,
                                    last_moderator_status,
                                )
                                .await;
                            }
                            Err(err) => {
                                warn!(error = %err, "Nieprawidłowa komenda MessagePack z serwera");
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        last_server_rx = tokio::time::Instant::now();
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                            ws_sink.send(Message::Pong(payload)),
                        )
                        .await
                        {
                            Ok(Ok(())) => {}
                            _ => {
                                return Err(anyhow!("Błąd lub timeout odpowiedzi Pong WebSocket"));
                            }
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_server_rx = tokio::time::Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        return Err(anyhow!("Serwer zamknął połączenie WebSocket"));
                    }
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        return Err(anyhow!("Błąd odczytu WebSocket: {err}"));
                    }
                }
            }
            maybe_out = out_rx.recv() => {
                if let Some(msg) = maybe_out {
                    match encode_msgpack(&msg) {
                        Ok(bytes) => {
                            match tokio::time::timeout(
                                std::time::Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                                ws_sink.send(Message::Binary(bytes)),
                            )
                            .await
                            {
                                Ok(Ok(())) => {}
                                Ok(Err(err)) => {
                                    return Err(anyhow!("Błąd wysyłki WebSocket: {err}"));
                                }
                                Err(_) => {
                                    return Err(anyhow!("Timeout wysyłki ramki WebSocket"));
                                }
                            }
                        }
                        Err(err) => {
                            warn!(error = %err, "Pominięto ramkę przekraczającą limit rozmiaru");
                        }
                    }
                }
            }
            maybe_pipe = pipe_events_rx.recv() => {
                if let Some(evt) = maybe_pipe {
                    apply_pipe_event_to_snapshot(&evt, helper_state);
                    match evt {
                        PipeEvent::Connected { pid, session_id, .. } => {
                            info!(pid, session_id, "Helper połączony z pętlą WebSocket");
                            let _ = pipe_tx
                                .send(PipeRequest::SetContentBlock {
                                    active: is_content_block_active(),
                                })
                                .await;
                            if *last_demo_state {
                                let _ = pipe_tx
                                    .send(PipeRequest::SetDemoMode { active: true })
                                    .await;
                            }
                            if let Some(ref steps_cfg) = last_lesson_steps {
                                let _ = pipe_tx
                                    .send(PipeRequest::SetLessonSteps {
                                        config: steps_cfg.clone(),
                                    })
                                    .await;
                            }
                            if *last_voice_active {
                                let _ = pipe_tx
                                    .send(PipeRequest::SetVoiceActive { active: true })
                                    .await;
                            }
                            if let Some(muted) = *last_audio_muted {
                                let _ = pipe_tx
                                    .send(PipeRequest::SetAudioMute { muted })
                                    .await;
                            }
                            if let Some((active, ref panel_url)) = *last_moderator_status {
                                let _ = pipe_tx
                                    .send(PipeRequest::SetModeratorStatus {
                                        active,
                                        panel_url: panel_url.clone(),
                                        open_now: false,
                                    })
                                    .await;
                            }
                            if is_personalization_locked() {
                                let _ = pipe_tx
                                    .send(PipeRequest::SetPersonalizationPolicy { locked: true })
                                    .await;
                            }
                            if is_file_lock_active() {
                                let _ = pipe_tx
                                    .send(PipeRequest::SetFileLock { active: true })
                                    .await;
                            }
                            if let Some((true, ref lock_msg)) = last_lock_state {
                                let _ = pipe_tx.send(PipeRequest::SetLockScreen {
                                    active: true,
                                    message: lock_msg.clone(),
                                    unlock_pin_hash: cfg.inner.unlock_pin_hash.clone(),
                                }).await;
                            }
                            if let Some((mode, target_width, quality, interval_ms)) = *last_stream_state {
                                if mode != StreamMode::Off {
                                    let _ = pipe_tx.send(PipeRequest::SetScreenStream {
                                        mode,
                                        target_width,
                                        quality,
                                        interval_ms,
                                    }).await;
                                }
                            }
                        }
                        PipeEvent::Response(resp) => {
                            forward_pipe_response(resp, helper_state, &out_tx, &media_tx);
                        }
                        PipeEvent::Disconnected => {}
                    }
                }
            }
            maybe_media = media_rx.recv() => {
                if let Some(msg) = maybe_media {
                    match encode_msgpack(&msg) {
                        Ok(bytes) => {
                            match tokio::time::timeout(
                                std::time::Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                                ws_sink.send(Message::Binary(bytes)),
                            )
                            .await
                            {
                                Ok(Ok(())) => {}
                                Ok(Err(err)) => {
                                    return Err(anyhow!("Błąd wysyłki klatki WebSocket: {err}"));
                                }
                                Err(_) => {
                                    return Err(anyhow!("Timeout wysyłki klatki WebSocket"));
                                }
                            }
                        }
                        Err(err) => {
                            warn!(error = %err, "Pominięto klatkę przekraczającą limit rozmiaru");
                        }
                    }
                }
            }
            maybe_focus = focus_frames_rx.recv(), if focus_rx_open => {
                match maybe_focus {
                    Some(PipeResponse::ScreenFrame {
                        width,
                        height,
                        format,
                        is_keyframe,
                        bytes,
                    }) => {
                        if matches!(*last_stream_state, Some((StreamMode::Focus, ..))) {
                            let msg = AgentMessage::ScreenFrame {
                                width,
                                height,
                                format,
                                is_keyframe,
                                bytes,
                            };
                            match encode_msgpack(&msg) {
                                Ok(encoded) => {
                                    match tokio::time::timeout(
                                        std::time::Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                                        ws_sink.send(Message::Binary(encoded)),
                                    )
                                    .await
                                    {
                                        Ok(Ok(())) => {}
                                        Ok(Err(err)) => {
                                            return Err(anyhow!("Błąd wysyłki klatki TDT1 WebSocket: {err}"));
                                        }
                                        Err(_) => {
                                            return Err(anyhow!("Timeout wysyłki klatki TDT1 WebSocket"));
                                        }
                                    }
                                }
                                Err(err) => {
                                    warn!(error = %err, "Pominięto klatkę TDT1 przekraczającą limit rozmiaru");
                                }
                            }
                        }
                    }
                    Some(_) => {}
                    None => {
                        focus_rx_open = false;
                    }
                }
            }
            _ = latest_frame.notified() => {
                if let Some(PipeResponse::ScreenFrame {
                    width,
                    height,
                    format,
                    is_keyframe,
                    bytes,
                }) = latest_frame.take()
                {
                    let msg = AgentMessage::ScreenFrame {
                        width,
                        height,
                        format,
                        is_keyframe,
                        bytes,
                    };
                    match encode_msgpack(&msg) {
                        Ok(encoded) => {
                            match tokio::time::timeout(
                                std::time::Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                                ws_sink.send(Message::Binary(encoded)),
                            )
                            .await
                            {
                                Ok(Ok(())) => {}
                                Ok(Err(err)) => {
                                    return Err(anyhow!("Błąd wysyłki klatki ekranu WebSocket: {err}"));
                                }
                                Err(_) => {
                                    return Err(anyhow!("Timeout wysyłki klatki ekranu WebSocket"));
                                }
                            }
                        }
                        Err(err) => {
                            warn!(error = %err, "Pominięto klatkę przekraczającą limit rozmiaru");
                        }
                    }
                }
            }
            _ = keepalive.tick() => {
                if last_server_rx.elapsed() >= std::time::Duration::from_secs(WS_IDLE_TIMEOUT_SECS) {
                    return Err(anyhow!(
                        "Przekroczono limit bezczynności połączenia WebSocket ({WS_IDLE_TIMEOUT_SECS}s)"
                    ));
                }
                match tokio::time::timeout(
                    std::time::Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                    ws_sink.send(Message::Ping(b"tablica-ka".to_vec())),
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        return Err(anyhow!("Błąd wysyłki Ping WebSocket: {err}"));
                    }
                    Err(_) => {
                        return Err(anyhow!("Timeout wysyłki Ping WebSocket (martwe gniazdo)"));
                    }
                }
            }
            _ = heartbeat.tick() => {
                // Jeśli helper nie wysłał jeszcze własnej telemetrii lub jest offline, wyślij status bazowy.
                if !helper_state.helper_connected {
                    let msg = AgentMessage::Telemetry {
                        session_id: helper_state.session_id,
                        os_user: helper_state.os_user.clone(),
                        helper_connected: false,
                        locked: false,
                        active_window: String::new(),
                        cpu_percent: 0.0,
                        ram_percent: 0.0,
                        ram_used_mb: 0,
                        ram_total_mb: 0,
                        content_blocked: is_content_block_active(),
                        hand_raised: false,
                        hand_note: String::new(),
                        personalization_locked: is_personalization_locked(),
                        file_lock_active: is_file_lock_active(),
                        steps_done: 0,
                        steps_total: 0,
                        exam_mode: is_exam_mode_active(),
                    };
                    if let Ok(encoded) = encode_msgpack(&msg) {
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                            ws_sink.send(Message::Binary(encoded)),
                        )
                        .await
                        {
                            Ok(Ok(())) => {}
                            _ => return Err(anyhow!("Błąd lub timeout wysyłki telemetrii offline")),
                        }
                    }
                }
            }
        }
    }
}

fn forward_pipe_response(
    resp: PipeResponse,
    helper_state: &HelperSessionSnapshot,
    out_tx: &mpsc::Sender<AgentMessage>,
    media_tx: &mpsc::Sender<AgentMessage>,
) {
    match resp {
        PipeResponse::HelperHello { .. } => {}
        PipeResponse::Telemetry {
            os_user,
            locked,
            active_window,
            cpu_percent,
            ram_percent,
            ram_used_mb,
            ram_total_mb,
            hand_raised,
            hand_note,
            personalization_locked,
            file_lock_active,
            steps_done,
            steps_total,
        } => {
            let _ = out_tx.try_send(AgentMessage::Telemetry {
                session_id: helper_state.session_id,
                os_user,
                helper_connected: true,
                locked,
                active_window,
                cpu_percent,
                ram_percent,
                ram_used_mb,
                ram_total_mb,
                content_blocked: is_content_block_active(),
                hand_raised,
                hand_note,
                personalization_locked,
                file_lock_active,
                steps_done,
                steps_total,
                exam_mode: is_exam_mode_active(),
            });
        }
        PipeResponse::ScreenFrame {
            width,
            height,
            format,
            is_keyframe,
            bytes,
        } => {
            // Osobny kanał media_tx z try_send, by klatki wideo nigdy nie blokowały
            // priorytetowego kanału sterującego out_tx.
            let _ = media_tx.try_send(AgentMessage::ScreenFrame {
                width,
                height,
                format,
                is_keyframe,
                bytes,
            });
        }
        PipeResponse::ShellOutput {
            request_id,
            stream,
            chunk,
            finished,
            exit_code,
        } => {
            let tx = out_tx.clone();
            tokio::spawn(async move {
                let _ = tx
                    .send(AgentMessage::ShellOutput {
                        request_id,
                        stream,
                        chunk,
                        finished,
                        exit_code,
                    })
                    .await;
            });
        }
        PipeResponse::FileTransferStatus {
            request_id,
            ok,
            saved_path,
            error,
        } => {
            let tx = out_tx.clone();
            tokio::spawn(async move {
                let _ = tx
                    .send(AgentMessage::FileTransferStatus {
                        request_id,
                        ok,
                        saved_path,
                        error,
                    })
                    .await;
            });
        }
        PipeResponse::CollectedFiles {
            request_id,
            batch_folder,
            files,
            error,
        } => {
            let tx = out_tx.clone();
            tokio::spawn(async move {
                let _ = tx
                    .send(AgentMessage::CollectedFiles {
                        request_id,
                        batch_folder,
                        files,
                        error,
                    })
                    .await;
            });
        }
        PipeResponse::StudentChatMessage { text } => {
            let tx = out_tx.clone();
            tokio::spawn(async move {
                let _ = tx.send(AgentMessage::StudentChatMessage { text }).await;
            });
        }
    }
}

fn resolve_server_panel_url(ws_url: &str, panel_url: Option<String>) -> Option<String> {
    let raw = panel_url?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return Some(trimmed.to_string());
    }
    let rel = if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    };
    let (scheme, rest) = if let Some(r) = ws_url.strip_prefix("wss://") {
        ("https://", r)
    } else {
        ("http://", ws_url.strip_prefix("ws://")?)
    };
    let host_port = rest.split('/').next().unwrap_or(rest);
    Some(format!("{scheme}{host_port}{rel}"))
}

#[allow(clippy::too_many_arguments)]
async fn handle_server_command(
    cfg: &LoadedConfig,
    ws_url: &str,
    tls_config: &Arc<ClientConfig>,
    cmd: ServerCommand,
    pipe_tx: &mpsc::Sender<PipeRequest>,
    voice_pipe_tx: &mpsc::Sender<PipeRequest>,
    out_tx: &mpsc::Sender<AgentMessage>,
    latest_frame: &SharedLatestFrame,
    focus_frames_rx: &mut mpsc::Receiver<PipeResponse>,
    focus_mode_active: &Arc<AtomicBool>,
    latest_mouse: &SharedLatestMouse,
    latest_demo_frame: &SharedLatestDemoFrame,
    demo_tiles_tx: &mpsc::Sender<Vec<u8>>,
    latest_demo_cursor: &SharedLatestDemoCursor,
    relay_ctrl: &mut DemoRelayController,
    helper_state: &HelperSessionSnapshot,
    last_lock_state: &mut Option<(bool, String)>,
    last_stream_state: &mut Option<(StreamMode, u32, u8, u64)>,
    last_demo_state: &mut bool,
    last_lesson_steps: &mut Option<LessonStepsConfig>,
    last_voice_active: &mut bool,
    last_audio_muted: &mut Option<bool>,
    last_moderator_status: &mut Option<(bool, Option<String>)>,
) {
    match cmd {
        ServerCommand::AuthResult { .. } => {}
        ServerCommand::RunShell {
            request_id,
            context,
            shell,
            script,
            timeout_secs,
        } => match context {
            ExecContext::System => {
                let tx = out_tx.clone();
                tokio::spawn(async move {
                    run_system_shell(request_id, shell, script, timeout_secs, tx).await;
                });
            }
            ExecContext::User => {
                if !helper_state.helper_connected {
                    let _ = out_tx
                        .send(AgentMessage::ShellOutput {
                            request_id,
                            stream: tablica_shared::protocol::OutputStream::Stderr,
                            chunk: "Brak aktywnej sesji zalogowanego ucznia (helper offline)\n"
                                .to_string(),
                            finished: true,
                            exit_code: Some(-1),
                        })
                        .await;
                } else {
                    let _ = pipe_tx
                        .send(PipeRequest::RunUserShell {
                            request_id,
                            shell,
                            script,
                            timeout_secs,
                        })
                        .await;
                }
            }
        },
        ServerCommand::SetScreenStream {
            mode,
            target_width,
            quality,
            interval_ms,
        } => {
            *last_stream_state = Some((mode, target_width, quality, interval_ms));
            focus_mode_active.store(mode == StreamMode::Focus, Ordering::Release);
            if mode != StreamMode::Focus {
                while focus_frames_rx.try_recv().is_ok() {}
            }
            if mode == StreamMode::Off {
                latest_frame.clear();
            }
            let _ = pipe_tx
                .send(PipeRequest::SetScreenStream {
                    mode,
                    target_width,
                    quality,
                    interval_ms,
                })
                .await;
        }
        ServerCommand::InjectInput { event } => match event {
            InputEvent::MouseMove { x_norm, y_norm } => {
                latest_mouse.set((x_norm, y_norm));
            }
            other => {
                latest_mouse.clear();
                let _ = pipe_tx.try_send(PipeRequest::InjectInput { event: other });
            }
        },
        ServerCommand::SendFile {
            request_id,
            destination,
            file_name,
            bytes,
            open_after,
        } => {
            if !helper_state.helper_connected {
                let _ = out_tx
                    .send(AgentMessage::FileTransferStatus {
                        request_id,
                        ok: false,
                        saved_path: String::new(),
                        error: Some("Brak aktywnej sesji ucznia (helper offline)".to_string()),
                    })
                    .await;
            } else if is_file_lock_active() {
                let os_user_snapshot = helper_state.os_user.clone();
                let pipe_tx_c = pipe_tx.clone();
                let out_tx_c = out_tx.clone();
                tokio::spawn(async move {
                    let save_res = tokio::task::spawn_blocking(move || {
                        save_file_as_system_to_user_desktop(
                            &os_user_snapshot,
                            &destination,
                            &file_name,
                            &bytes,
                        )
                    })
                    .await;
                    match save_res {
                        Ok(Ok(saved_path)) => {
                            let saved_str = saved_path.to_string_lossy().into_owned();
                            if open_after {
                                let _ = pipe_tx_c
                                    .send(PipeRequest::LaunchUserTarget {
                                        kind: "app".to_string(),
                                        target: saved_str.clone(),
                                    })
                                    .await;
                            }
                            let _ = out_tx_c
                                .send(AgentMessage::FileTransferStatus {
                                    request_id,
                                    ok: true,
                                    saved_path: saved_str,
                                    error: None,
                                })
                                .await;
                        }
                        Ok(Err(err)) => {
                            let _ = out_tx_c
                                .send(AgentMessage::FileTransferStatus {
                                    request_id,
                                    ok: false,
                                    saved_path: String::new(),
                                    error: Some(err.to_string()),
                                })
                                .await;
                        }
                        Err(err) => {
                            let _ = out_tx_c
                                .send(AgentMessage::FileTransferStatus {
                                    request_id,
                                    ok: false,
                                    saved_path: String::new(),
                                    error: Some(format!("Błąd zapisu SYSTEM: {err}")),
                                })
                                .await;
                        }
                    }
                });
            } else {
                let _ = pipe_tx
                    .send(PipeRequest::SaveUserFile {
                        request_id,
                        destination,
                        file_name,
                        bytes,
                        open_after,
                    })
                    .await;
            }
        }
        ServerCommand::CollectFiles {
            request_id,
            batch_folder,
            source_subpath,
        } => {
            if !helper_state.helper_connected {
                let _ = out_tx
                    .send(AgentMessage::CollectedFiles {
                        request_id,
                        batch_folder,
                        files: Vec::new(),
                        error: Some("Brak aktywnej sesji ucznia (helper offline)".to_string()),
                    })
                    .await;
            } else {
                let _ = pipe_tx
                    .send(PipeRequest::CollectUserFiles {
                        request_id,
                        batch_folder,
                        source_subpath,
                    })
                    .await;
            }
        }
        ServerCommand::SetLockScreen { active, message } => {
            *last_lock_state = Some((active, message.clone()));
            let _ = pipe_tx
                .send(PipeRequest::SetLockScreen {
                    active,
                    message,
                    unlock_pin_hash: cfg.inner.unlock_pin_hash.clone(),
                })
                .await;
        }
        ServerCommand::SetContentBlock { active } => {
            let _ = pipe_tx.send(PipeRequest::SetContentBlock { active }).await;
            let tx = out_tx.clone();
            let helper_connected = helper_state.helper_connected;
            let session_id = helper_state.session_id;
            let os_user = helper_state.os_user.clone();
            tokio::spawn(async move {
                let summary =
                    tokio::task::spawn_blocking(move || apply_content_block(active)).await;
                let final_blocked = match summary {
                    Ok(s) => s.active,
                    Err(_) => is_content_block_active(),
                };
                if !helper_connected {
                    let _ = tx
                        .send(AgentMessage::Telemetry {
                            session_id,
                            os_user,
                            helper_connected: false,
                            locked: false,
                            active_window: String::new(),
                            cpu_percent: 0.0,
                            ram_percent: 0.0,
                            ram_used_mb: 0,
                            ram_total_mb: 0,
                            content_blocked: final_blocked,
                            hand_raised: false,
                            hand_note: String::new(),
                            personalization_locked: is_personalization_locked(),
                            file_lock_active: is_file_lock_active(),
                            steps_done: 0,
                            steps_total: 0,
                            exam_mode: is_exam_mode_active(),
                        })
                        .await;
                }
            });
        }
        ServerCommand::SetExamMode { active } => {
            *last_audio_muted = Some(active);
            let _ = pipe_tx.send(PipeRequest::SetExamMode { active }).await;
            let _ = pipe_tx
                .send(PipeRequest::SetAudioMute { muted: active })
                .await;
            let tx = out_tx.clone();
            let helper_connected = helper_state.helper_connected;
            let session_id = helper_state.session_id;
            let os_user = helper_state.os_user.clone();
            tokio::spawn(async move {
                let summary = tokio::task::spawn_blocking(move || apply_exam_mode(active)).await;
                let final_blocked = match summary {
                    Ok(s) => s.active,
                    Err(_) => is_content_block_active(),
                };
                if !helper_connected {
                    let _ = tx
                        .send(AgentMessage::Telemetry {
                            session_id,
                            os_user,
                            helper_connected: false,
                            locked: false,
                            active_window: String::new(),
                            cpu_percent: 0.0,
                            ram_percent: 0.0,
                            ram_used_mb: 0,
                            ram_total_mb: 0,
                            content_blocked: final_blocked,
                            hand_raised: false,
                            hand_note: String::new(),
                            personalization_locked: is_personalization_locked(),
                            file_lock_active: is_file_lock_active(),
                            steps_done: 0,
                            steps_total: 0,
                            exam_mode: is_exam_mode_active(),
                        })
                        .await;
                }
            });
        }
        ServerCommand::SetAudioMute { muted } => {
            *last_audio_muted = Some(muted);
            let _ = pipe_tx.send(PipeRequest::SetAudioMute { muted }).await;
        }
        ServerCommand::SetHandRaised { raised } => {
            let _ = pipe_tx.send(PipeRequest::SetHandRaised { raised }).await;
        }
        ServerCommand::SetHandQueueStatus { position, total } => {
            let _ = pipe_tx
                .send(PipeRequest::SetHandQueueStatus { position, total })
                .await;
        }
        ServerCommand::ShowMessage {
            message,
            duration_secs,
        } => {
            let _ = pipe_tx
                .send(PipeRequest::ShowMessage {
                    message,
                    duration_secs,
                })
                .await;
        }
        ServerCommand::LaunchTarget { kind, target } => {
            let _ = pipe_tx
                .send(PipeRequest::LaunchUserTarget { kind, target })
                .await;
        }
        ServerCommand::SetDemoMode { active } => {
            *last_demo_state = active;
            if !active {
                latest_demo_frame.clear();
                latest_demo_cursor.clear();
                relay_ctrl.stop();
            }
            let _ = pipe_tx.send(PipeRequest::SetDemoMode { active }).await;
        }
        ServerCommand::DemoFrame {
            width,
            height,
            jpeg_bytes,
        } => {
            if *last_demo_state {
                latest_demo_frame.set(PipeRequest::DemoFrame {
                    width,
                    height,
                    jpeg_bytes,
                });
            }
        }
        ServerCommand::DemoTiles { payload } => {
            if *last_demo_state && !payload.is_empty() {
                relay_ctrl.publish_tiles(&payload);
                if let Err(err) = demo_tiles_tx.try_send(payload) {
                    tracing::debug!(error = %err, "Pominięto paczkę TDT1 — pełna kolejka do helpera");
                }
            }
        }
        ServerCommand::DemoCursor {
            x,
            y,
            canvas_w,
            canvas_h,
            visible,
        } => {
            if *last_demo_state {
                relay_ctrl.publish_cursor(x, y, canvas_w, canvas_h, visible);
                latest_demo_cursor.set(PipeRequest::DemoCursor {
                    x,
                    y,
                    canvas_w,
                    canvas_h,
                    visible,
                });
            }
        }
        ServerCommand::ConfigureDemoRelay {
            role,
            session_token,
            parent_addr,
            listen_port,
        } => {
            if *last_demo_state {
                relay_ctrl.configure(
                    role,
                    session_token,
                    parent_addr,
                    listen_port,
                    demo_tiles_tx,
                    latest_demo_cursor,
                    out_tx,
                );
            } else {
                relay_ctrl.stop();
            }
        }
        ServerCommand::TriggerUpdate {
            version,
            service_url,
            service_sha256,
            helper_url,
            helper_sha256,
        } => {
            let cfg_clone = cfg.clone();
            let tls_clone = (**tls_config).clone();
            let tx = out_tx.clone();
            tokio::spawn(async move {
                perform_ota_update(
                    cfg_clone,
                    tls_clone,
                    version,
                    service_url,
                    service_sha256,
                    helper_url,
                    helper_sha256,
                    tx,
                )
                .await;
            });
        }
        ServerCommand::PowerAction { action, delay_secs } => {
            tokio::task::spawn_blocking(move || {
                if let Err(err) = execute_power_action(action, delay_secs) {
                    error!(error = %err, "Błąd wykonania PowerAction");
                }
            });
        }
        ServerCommand::SetPersonalizationPolicy { locked } => {
            let p_tx = pipe_tx.clone();
            let o_tx = out_tx.clone();
            let helper_connected = helper_state.helper_connected;
            let session_id = helper_state.session_id;
            let os_user = helper_state.os_user.clone();
            tokio::spawn(async move {
                let final_locked = tokio::task::spawn_blocking(move || {
                    apply_system_personalization_policy(locked)
                })
                .await
                .unwrap_or(locked);
                let _ = p_tx
                    .send(PipeRequest::SetPersonalizationPolicy {
                        locked: final_locked,
                    })
                    .await;
                if !helper_connected {
                    let _ = o_tx
                        .send(AgentMessage::Telemetry {
                            session_id,
                            os_user,
                            helper_connected: false,
                            locked: false,
                            active_window: String::new(),
                            cpu_percent: 0.0,
                            ram_percent: 0.0,
                            ram_used_mb: 0,
                            ram_total_mb: 0,
                            content_blocked: is_content_block_active(),
                            hand_raised: false,
                            hand_note: String::new(),
                            personalization_locked: final_locked,
                            file_lock_active: is_file_lock_active(),
                            steps_done: 0,
                            steps_total: 0,
                            exam_mode: is_exam_mode_active(),
                        })
                        .await;
                }
            });
        }
        ServerCommand::SetFileLock { active } => {
            let p_tx = pipe_tx.clone();
            let o_tx = out_tx.clone();
            let helper_connected = helper_state.helper_connected;
            let session_id = helper_state.session_id;
            let os_user = helper_state.os_user.clone();
            tokio::spawn(async move {
                let final_active =
                    tokio::task::spawn_blocking(move || apply_file_lock_policy(active))
                        .await
                        .unwrap_or(active);
                let _ = p_tx
                    .send(PipeRequest::SetFileLock {
                        active: final_active,
                    })
                    .await;
                if !helper_connected {
                    let _ = o_tx
                        .send(AgentMessage::Telemetry {
                            session_id,
                            os_user,
                            helper_connected: false,
                            locked: false,
                            active_window: String::new(),
                            cpu_percent: 0.0,
                            ram_percent: 0.0,
                            ram_used_mb: 0,
                            ram_total_mb: 0,
                            content_blocked: is_content_block_active(),
                            hand_raised: false,
                            hand_note: String::new(),
                            personalization_locked: is_personalization_locked(),
                            file_lock_active: final_active,
                            steps_done: 0,
                            steps_total: 0,
                            exam_mode: is_exam_mode_active(),
                        })
                        .await;
                }
            });
        }
        ServerCommand::SetLessonSteps { config } => {
            let clean = config.sanitized();
            *last_lesson_steps = Some(clean.clone());
            let _ = pipe_tx
                .send(PipeRequest::SetLessonSteps { config: clean })
                .await;
        }
        ServerCommand::SetVoiceActive { active } => {
            *last_voice_active = active;
            let _ = pipe_tx.send(PipeRequest::SetVoiceActive { active }).await;
        }
        ServerCommand::VoiceAudio {
            seq,
            sample_rate,
            ulaw_bytes,
        } => {
            if *last_voice_active {
                let _ = voice_pipe_tx.try_send(PipeRequest::VoiceAudio {
                    seq,
                    sample_rate,
                    ulaw_bytes,
                });
            }
        }
        ServerCommand::SetModeratorStatus {
            active,
            panel_url,
            open_now,
        } => {
            let resolved = if active {
                resolve_server_panel_url(ws_url, panel_url)
            } else {
                None
            };
            *last_moderator_status = Some((active, resolved.clone()));
            let _ = pipe_tx
                .send(PipeRequest::SetModeratorStatus {
                    active,
                    panel_url: resolved,
                    open_now,
                })
                .await;
        }
        ServerCommand::DeliverChatMessage { message } => {
            let _ = pipe_tx
                .send(PipeRequest::DeliverChatMessage { message })
                .await;
        }
        ServerCommand::ShowScreenArrow { arrow } => {
            let _ = pipe_tx.send(PipeRequest::ShowScreenArrow { arrow }).await;
        }
        ServerCommand::ClearScreenArrows => {
            let _ = pipe_tx.send(PipeRequest::ClearScreenArrows).await;
        }
        ServerCommand::Ping { seq } => {
            let _ = out_tx.send(AgentMessage::Pong { seq }).await;
        }
    }
}

fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (octets[1] & 0b1100_0000) == 64
}

fn is_valid_netmask(ip: Ipv4Addr) -> bool {
    let mask = u32::from(ip);
    if mask == 0 || ip.octets()[0] < 128 {
        return false;
    }
    let inv = !mask;
    (inv & inv.wrapping_add(1)) == 0
}

fn is_usable_host_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_link_local()
        && !ip.is_multicast()
        && !ip.is_broadcast()
}

fn extract_ipv4_after_colon(line: &str) -> Option<Ipv4Addr> {
    let (_, rhs) = line.split_once(':')?;
    let first_token = rhs.split_whitespace().next()?;
    let clean_token = first_token.split('(').next()?.trim();
    clean_token.parse::<Ipv4Addr>().ok()
}

fn parse_ipconfig_ipv4_pairs(raw: &str) -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut pairs = Vec::new();
    let mut pending_ip: Option<Ipv4Addr> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            pending_ip = None;
            continue;
        }
        let Some(ip) = extract_ipv4_after_colon(line) else {
            if !trimmed.starts_with(' ') && trimmed.ends_with(':') {
                pending_ip = None;
            }
            continue;
        };

        if is_valid_netmask(ip) {
            if let Some(host_ip) = pending_ip.take() {
                pairs.push((host_ip, ip));
            }
        } else if is_usable_host_ipv4(ip) {
            pending_ip = Some(ip);
        } else {
            pending_ip = None;
        }
    }

    pairs
}

/// Wyznacza cele pakietów `TABLICA_STUDENT_HELLO`: globalny broadcast, broadcasty podsieci
/// oraz pozostałe hosty małych podsieci (`/30`..`/26`, np. hotspot `/28`) blokujących broadcast.
pub fn collect_udp_discovery_targets_from_pairs(pairs: &[(Ipv4Addr, Ipv4Addr)]) -> Vec<Ipv4Addr> {
    let mut targets = HashSet::new();
    targets.insert(Ipv4Addr::BROADCAST);

    for &(ip, mask) in pairs {
        if !is_usable_host_ipv4(ip) || is_tailscale_ipv4(ip) || !is_valid_netmask(mask) {
            continue;
        }
        let mask_u32 = u32::from(mask);
        if mask_u32 == u32::MAX {
            continue;
        }
        let ip_u32 = u32::from(ip);
        let host_mask = !mask_u32;
        let network = ip_u32 & mask_u32;
        let broadcast = network | host_mask;
        targets.insert(Ipv4Addr::from(broadcast));

        if (3..=63).contains(&host_mask) {
            for addr in (network + 1)..broadcast {
                if addr != ip_u32 {
                    targets.insert(Ipv4Addr::from(addr));
                }
            }
        }
    }

    let mut out: Vec<Ipv4Addr> = targets.into_iter().collect();
    out.sort();
    out
}

fn detect_udp_discovery_targets() -> Vec<Ipv4Addr> {
    #[allow(unused_mut)]
    let mut pairs = Vec::new();
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;
        if let Ok(out) = std::process::Command::new("ipconfig")
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            pairs.extend(parse_ipconfig_ipv4_pairs(&text));
        }
    }
    collect_udp_discovery_targets_from_pairs(&pairs)
}

/// Wykrywa serwer nauczyciela w sieci LAN poprzez UDP Broadcast `TABLICA_STUDENT_HELLO`
/// oraz nasłuch rozgłoszeń `DiscoveryBeacon` na porcie `cfg.inner.udp_port`.
pub async fn discover_teacher_via_udp(cfg: &LoadedConfig) -> Option<DiscoveryBeacon> {
    let udp_port = cfg.inner.udp_port;
    let hello_payload = serde_json::json!({
        "type": "TABLICA_STUDENT_HELLO",
        "station_id": cfg.station_id,
        "station_name": cfg.station_name,
        "hostname": cfg.hostname,
        "version": tablica_shared::PROTOCOL_VERSION,
    })
    .to_string();

    let hello_targets = tokio::task::spawn_blocking(detect_udp_discovery_targets)
        .await
        .unwrap_or_else(|_| vec![Ipv4Addr::BROADCAST]);

    // Krok 1: Wyślij zapytanie na broadcast oraz hosty małych podsieci i poczekaj na odpowiedź.
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await {
        let _ = sock.set_broadcast(true);
        for target_ip in hello_targets {
            let target: SocketAddr = SocketAddr::from((target_ip, udp_port));
            let _ = sock.send_to(hello_payload.as_bytes(), target).await;
        }

        let mut buf = vec![0u8; 8192];
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1500);
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            match tokio::time::timeout(deadline - now, sock.recv_from(&mut buf)).await {
                Ok(Ok((len, addr))) => {
                    if let Some(beacon) = parse_beacon(&buf[..len], addr) {
                        info!(host = %beacon.teacher_host, ips = ?beacon.teacher_ips, "Wykryto serwer przez UDP Hello");
                        return Some(beacon);
                    }
                }
                _ => break,
            }
        }
    }

    // Krok 2: Spróbuj odebrać cykliczny beacon rozgłoszeniowy bezpośrednio na porcie `udp_port`.
    if let Ok(sock) = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], udp_port))).await {
        let mut buf = vec![0u8; 8192];
        if let Ok(Ok((len, addr))) = tokio::time::timeout(
            std::time::Duration::from_millis(3500),
            sock.recv_from(&mut buf),
        )
        .await
        {
            if let Some(beacon) = parse_beacon(&buf[..len], addr) {
                info!(host = %beacon.teacher_host, ips = ?beacon.teacher_ips, "Odebrano cykliczny beacon UDP");
                return Some(beacon);
            }
        }
    }

    None
}

fn parse_beacon(bytes: &[u8], sender: SocketAddr) -> Option<DiscoveryBeacon> {
    let mut beacon: DiscoveryBeacon = serde_json::from_slice(bytes).ok()?;
    if !beacon.magic.contains("TABLICA") {
        return None;
    }
    let sender_ip = sender.ip().to_string();
    if !beacon.teacher_ips.contains(&sender_ip) {
        beacon.teacher_ips.insert(0, sender_ip);
    }
    if beacon.teacher_ips.is_empty() {
        return None;
    }
    Some(beacon)
}

/// Wykrywa pierwszy niezerowy adres MAC karty sieciowej w formacie `AA:BB:CC:DD:EE:FF`.
pub fn detect_primary_mac_addr() -> String {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

    if let Ok(out) = std::process::Command::new("getmac.exe")
        .args(["/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .output()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        if let Some(mac) = parse_mac_from_text(&stdout) {
            return mac;
        }
    }

    if let Ok(out) = std::process::Command::new("ipconfig.exe")
        .args(["/all"])
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .output()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        if let Some(mac) = parse_mac_from_text(&stdout) {
            return mac;
        }
    }

    String::new()
}

fn resolve_active_user_desktop_from_system(os_user: &str) -> PathBuf {
    let raw_user = os_user.rsplit('\\').next().unwrap_or(os_user).trim();
    if !raw_user.is_empty() && !raw_user.contains("..") && !raw_user.contains(['/', ':']) {
        let user_dir = Path::new(r"C:\Users").join(raw_user);
        for candidate_rel in ["Desktop", "Pulpit", r"OneDrive\Desktop", r"OneDrive\Pulpit"] {
            let candidate = user_dir.join(candidate_rel);
            if candidate.is_dir() {
                return candidate;
            }
        }
        if user_dir.is_dir() {
            return user_dir.join("Desktop");
        }
    }
    PathBuf::from(r"C:\Users\Public\Desktop")
}

fn save_file_as_system_to_user_desktop(
    os_user: &str,
    destination: &FileDestination,
    file_name: &str,
    bytes: &[u8],
) -> anyhow::Result<PathBuf> {
    let safe_name = sanitize_file_name(file_name, "plik_od_nauczyciela.bin");
    let desktop = resolve_active_user_desktop_from_system(os_user);
    let target = match destination {
        FileDestination::Desktop => desktop.join(safe_name),
        FileDestination::Custom(raw_dir) => {
            let trimmed = raw_dir.trim();
            if trimmed.is_empty() {
                desktop.join(safe_name)
            } else if trimmed.contains("..") {
                return Err(anyhow!("Niedozwolona sekwencja '..' w ścieżce docelowej"));
            } else {
                let p = Path::new(trimmed);
                if p.is_absolute() {
                    p.join(safe_name)
                } else {
                    let mut path = desktop;
                    for raw_seg in trimmed.split(['/', '\\']) {
                        let s = raw_seg.trim();
                        if s.is_empty() {
                            continue;
                        }
                        let clean = sanitize_single_segment(s)
                            .ok_or_else(|| anyhow!("Nieprawidłowy segment ścieżki: {s}"))?;
                        path.push(clean);
                    }
                    path.join(safe_name)
                }
            }
        }
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Nie można utworzyć katalogu {}", parent.display()))?;
    }
    std::fs::write(&target, bytes)
        .with_context(|| format!("Nie można zapisać pliku {}", target.display()))?;
    Ok(target)
}

/// Wyodrębnia pierwszy poprawny, niezerowy i nie-broadcastowy adres MAC z tekstu `getmac` lub `ipconfig /all`.
pub fn parse_mac_from_text(text: &str) -> Option<String> {
    for raw_line in text.lines() {
        for raw_token in raw_line.split(['"', ',', ';', ' ', '\t']) {
            let trimmed = raw_token.trim();
            if trimmed.len() != 17 {
                continue;
            }
            let sep = trimmed.as_bytes()[2];
            if sep != b'-' && sep != b':' {
                continue;
            }
            let parts: Vec<&str> = trimmed.split(sep as char).collect();
            if parts.len() != 6
                || !parts
                    .iter()
                    .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
            {
                continue;
            }
            let upper = parts
                .iter()
                .map(|p| p.to_ascii_uppercase())
                .collect::<Vec<_>>()
                .join(":");
            if upper == "00:00:00:00:00:00" || upper == "FF:FF:FF:FF:FF:FF" {
                continue;
            }
            return Some(upper);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mac_from_getmac_csv_and_ipconfig() {
        let csv = "\"B4-2E-99-AA-11-22\",\"\\Device\\Tcpip_{1234}\"\n";
        assert_eq!(
            parse_mac_from_text(csv),
            Some("B4:2E:99:AA:11:22".to_string())
        );

        let ipcfg = "   Adres fizyczny. . . . . . . . . : 00-00-00-00-00-00\n   Physical Address. . . . . . . . . : a8:5e:45:10:20:30\n";
        assert_eq!(
            parse_mac_from_text(ipcfg),
            Some("A8:5E:45:10:20:30".to_string())
        );
        assert_eq!(parse_mac_from_text("no mac here"), None);
    }

    #[test]
    fn parses_valid_discovery_beacon_and_adds_sender_ip() {
        let beacon = DiscoveryBeacon {
            magic: "TABLICA_TEACHER_BEACON".to_string(),
            version: 1,
            teacher_host: "NAUCZYCIEL".to_string(),
            teacher_ips: vec!["10.115.200.186".to_string()],
            tls_port: 4500,
            udp_port: 45454,
            cert_sha256: "a".repeat(64),
            timestamp_ms: 123456,
        };
        let bytes = serde_json::to_vec(&beacon).expect("json");
        let parsed =
            parse_beacon(&bytes, "10.115.200.10:45454".parse().expect("addr")).expect("parsed");
        assert_eq!(parsed.teacher_ips[0], "10.115.200.10");
        assert_eq!(parsed.teacher_ips[1], "10.115.200.186");
    }

    #[test]
    fn collects_udp_discovery_targets_for_slash28_and_slash24() {
        let slash28 = collect_udp_discovery_targets_from_pairs(&[(
            Ipv4Addr::new(172, 20, 10, 3),
            Ipv4Addr::new(255, 255, 255, 240),
        )]);
        assert!(slash28.contains(&Ipv4Addr::BROADCAST));
        assert!(slash28.contains(&Ipv4Addr::new(172, 20, 10, 15)));
        assert!(slash28.contains(&Ipv4Addr::new(172, 20, 10, 14)));
        assert!(!slash28.contains(&Ipv4Addr::new(172, 20, 10, 3)));
        assert_eq!(slash28.len(), 15);

        let slash24 = collect_udp_discovery_targets_from_pairs(&[(
            Ipv4Addr::new(10, 60, 64, 231),
            Ipv4Addr::new(255, 255, 255, 0),
        )]);
        assert_eq!(
            slash24,
            vec![Ipv4Addr::new(10, 60, 64, 255), Ipv4Addr::BROADCAST]
        );
    }
}
