use bytes::Bytes;
use rand::RngCore;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tablica_protocol::demo_codec::parse_tile_batch_header;
use tablica_protocol::demo_relay::{
    build_leaf_handshake, build_root_handshake, decode_relay_cursor, encode_relay_cursor,
    encode_relay_frame, verify_leaf_handshake, verify_root_handshake, MAX_RELAY_FRAME_BYTES,
    RELAY_FRAME_CURSOR, RELAY_FRAME_HEARTBEAT, RELAY_FRAME_TILES,
};
use tablica_protocol::protocol::{AgentMessage, DemoRelayRole, PipeRequest};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{debug, info, warn};

use crate::service::pipe_server::SharedLatestDemoCursor;

const MAX_RELAY_PEERS: u16 = 64;

/// Kontroler dystrybucji kafelków Demo Pro w sieci LAN (`Root` rozsyła, `Leaf` odbiera od rodzica LAN).
pub struct DemoRelayController {
    role: DemoRelayRole,
    stop_tx: Option<watch::Sender<bool>>,
    task_handle: Option<tokio::task::JoinHandle<()>>,
    root_tx: Option<broadcast::Sender<Bytes>>,
    root_keyframe_cache: Arc<RwLock<Option<Bytes>>>,
    root_latest_cursor: Arc<RwLock<Option<Bytes>>>,
    root_peer_count: Arc<AtomicU16>,
}

impl Default for DemoRelayController {
    fn default() -> Self {
        Self::new()
    }
}

impl DemoRelayController {
    pub fn new() -> Self {
        Self {
            role: DemoRelayRole::Off,
            stop_tx: None,
            task_handle: None,
            root_tx: None,
            root_keyframe_cache: Arc::new(RwLock::new(None)),
            root_latest_cursor: Arc::new(RwLock::new(None)),
            root_peer_count: Arc::new(AtomicU16::new(0)),
        }
    }

    /// Zatrzymuje aktywne połączenia przekaźnika LAN Relay i czyści pamięć podręczną klatek.
    pub fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(handle) = self.task_handle.take() {
            handle.abort();
        }
        self.role = DemoRelayRole::Off;
        self.root_tx = None;
        self.root_peer_count.store(0, Ordering::SeqCst);
        if let Ok(mut g) = self.root_keyframe_cache.write() {
            *g = None;
        }
        if let Ok(mut g) = self.root_latest_cursor.write() {
            *g = None;
        }
    }

    /// Przełącza konfigurację roli Relay Tree (`Off` / `Direct` / `Root` / `Leaf`).
    #[allow(clippy::too_many_arguments)]
    pub fn configure(
        &mut self,
        role: DemoRelayRole,
        session_token: String,
        parent_addr: String,
        listen_port: u16,
        demo_tiles_tx: &mpsc::Sender<Vec<u8>>,
        latest_demo_cursor: &SharedLatestDemoCursor,
        ws_out_tx: &mpsc::Sender<AgentMessage>,
    ) {
        self.stop();
        self.role = role;

        match role {
            DemoRelayRole::Off | DemoRelayRole::Direct => {}
            DemoRelayRole::Root => {
                if listen_port == 0 || session_token.trim().is_empty() {
                    warn!("ConfigureDemoRelay(Root) pominięte — brak portu lub tokena sesji");
                    self.role = DemoRelayRole::Direct;
                    return;
                }
                let (btx, _) = broadcast::channel::<Bytes>(48);
                let (stop_tx, stop_rx) = watch::channel(false);
                self.root_tx = Some(btx.clone());
                self.stop_tx = Some(stop_tx);

                let kf_cache = self.root_keyframe_cache.clone();
                let cur_cache = self.root_latest_cursor.clone();
                let peer_count = self.root_peer_count.clone();
                let out_tx = ws_out_tx.clone();
                let bind_addr = SocketAddr::from(([0, 0, 0, 0], listen_port));

                self.task_handle = Some(tokio::spawn(async move {
                    run_root_relay_task(
                        bind_addr,
                        session_token,
                        btx,
                        kf_cache,
                        cur_cache,
                        peer_count,
                        out_tx,
                        stop_rx,
                    )
                    .await;
                }));
            }
            DemoRelayRole::Leaf => {
                let clean_parent = parent_addr.trim().to_string();
                if clean_parent.is_empty() || session_token.trim().is_empty() {
                    warn!("ConfigureDemoRelay(Leaf) pominięte — brak adresu rodzica LAN");
                    self.role = DemoRelayRole::Direct;
                    let _ = ws_out_tx.try_send(AgentMessage::DemoRelayState {
                        via_relay: false,
                        active_peers: 0,
                    });
                    return;
                }
                let (stop_tx, stop_rx) = watch::channel(false);
                self.stop_tx = Some(stop_tx);

                let tiles_tx = demo_tiles_tx.clone();
                let cursor_slot = latest_demo_cursor.clone();
                let out_tx = ws_out_tx.clone();

                self.task_handle = Some(tokio::spawn(async move {
                    run_leaf_relay_task(
                        clean_parent,
                        session_token,
                        tiles_tx,
                        cursor_slot,
                        out_tx,
                        stop_rx,
                    )
                    .await;
                }));
            }
        }
    }

    /// Publikuje paczkę kafelków `TDT1` do podłączonych liści (tylko gdy rola to `Root`).
    pub fn publish_tiles(&self, payload: &[u8]) {
        if self.role != DemoRelayRole::Root || payload.is_empty() {
            return;
        }
        let Ok(framed) = encode_relay_frame(RELAY_FRAME_TILES, payload) else {
            return;
        };
        let bytes = Bytes::from(framed);
        if let Ok(hdr) = parse_tile_batch_header(payload) {
            if hdr.is_keyframe {
                if let Ok(mut guard) = self.root_keyframe_cache.write() {
                    *guard = Some(bytes.clone());
                }
            }
        }
        if let Some(tx) = &self.root_tx {
            let _ = tx.send(bytes);
        }
    }

    /// Publikuje aktualizację kursora do podłączonych liści (tylko gdy rola to `Root`).
    pub fn publish_cursor(&self, x: u16, y: u16, canvas_w: u16, canvas_h: u16, visible: bool) {
        if self.role != DemoRelayRole::Root {
            return;
        }
        let cursor_payload = encode_relay_cursor(x, y, canvas_w, canvas_h, visible);
        let Ok(framed) = encode_relay_frame(RELAY_FRAME_CURSOR, &cursor_payload) else {
            return;
        };
        let bytes = Bytes::from(framed);
        if let Ok(mut guard) = self.root_latest_cursor.write() {
            *guard = Some(bytes.clone());
        }
        if let Some(tx) = &self.root_tx {
            let _ = tx.send(bytes);
        }
    }
}

impl Drop for DemoRelayController {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_root_relay_task(
    bind_addr: SocketAddr,
    session_token: String,
    broadcast_tx: broadcast::Sender<Bytes>,
    keyframe_cache: Arc<RwLock<Option<Bytes>>>,
    cursor_cache: Arc<RwLock<Option<Bytes>>>,
    peer_count: Arc<AtomicU16>,
    ws_out_tx: mpsc::Sender<AgentMessage>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let listener = match TcpListener::bind(bind_addr).await {
        Ok(l) => {
            if let Ok(local) = l.local_addr() {
                info!(addr = %local, "Uruchomiono węzeł przekaźnikowy LAN Demo Relay (Root)");
            }
            l
        }
        Err(err) => {
            warn!(addr = %bind_addr, error = %err, "Nie można otworzyć gniazda Demo Relay (Root)");
            return;
        }
    };

    loop {
        if *stop_rx.borrow() {
            break;
        }
        tokio::select! {
            biased;
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, peer_addr)) => {
                        if peer_count.load(Ordering::SeqCst) >= MAX_RELAY_PEERS {
                            warn!(peer = %peer_addr, "Przekroczono limit węzłów liści Demo Relay");
                            drop(stream);
                            continue;
                        }
                        let _ = stream.set_nodelay(true);
                        let tok = session_token.clone();
                        let rx = broadcast_tx.subscribe();
                        let kf = keyframe_cache.clone();
                        let cur = cursor_cache.clone();
                        let count = peer_count.clone();
                        let ws_tx = ws_out_tx.clone();
                        let stop = stop_rx.clone();
                        tokio::spawn(async move {
                            handle_root_peer(
                                stream,
                                peer_addr,
                                tok,
                                rx,
                                kf,
                                cur,
                                count,
                                ws_tx,
                                stop,
                            )
                            .await;
                        });
                    }
                    Err(err) => {
                        debug!(error = %err, "Błąd accept() w Demo Relay Root");
                    }
                }
            }
        }
    }
    info!("Zatrzymano węzeł przekaźnikowy LAN Demo Relay (Root)");
}

#[allow(clippy::too_many_arguments)]
async fn handle_root_peer(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    session_token: String,
    mut broadcast_rx: broadcast::Receiver<Bytes>,
    keyframe_cache: Arc<RwLock<Option<Bytes>>>,
    cursor_cache: Arc<RwLock<Option<Bytes>>>,
    peer_count: Arc<AtomicU16>,
    ws_out_tx: mpsc::Sender<AgentMessage>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let mut leaf_pkt = [0u8; 52];
    match tokio::time::timeout(Duration::from_secs(3), stream.read_exact(&mut leaf_pkt)).await {
        Ok(Ok(_)) => {}
        _ => return,
    }

    let Some(nonce) = verify_leaf_handshake(&session_token, &leaf_pkt) else {
        warn!(peer = %peer_addr, "Odrzucono nieautoryzowane połączenie do Demo Relay (HMAC)");
        return;
    };

    let Ok(root_pkt) = build_root_handshake(&session_token, &nonce) else {
        return;
    };
    if tokio::time::timeout(Duration::from_secs(2), async {
        stream.write_all(&root_pkt).await?;
        stream.flush().await
    })
    .await
    .is_err()
    {
        return;
    }

    let now_peers = peer_count.fetch_add(1, Ordering::SeqCst).saturating_add(1);
    let _ = ws_out_tx.try_send(AgentMessage::DemoRelayState {
        via_relay: false,
        active_peers: now_peers,
    });
    debug!(peer = %peer_addr, active_peers = now_peers, "Podłączono liść do Demo Relay (Root)");

    // Natychmiast wyślij najnowszy keyframe + kursor zapisany na Root przed wejściem w pętlę broadcast.
    let cached_kf = keyframe_cache.read().ok().and_then(|g| g.clone());
    if let Some(kf_bytes) = cached_kf {
        if write_relay_chunk(&mut stream, &kf_bytes).await.is_err() {
            decrement_peer_count(&peer_count, &ws_out_tx);
            return;
        }
    }
    let cached_cur = cursor_cache.read().ok().and_then(|g| g.clone());
    if let Some(cur_bytes) = cached_cur {
        if write_relay_chunk(&mut stream, &cur_bytes).await.is_err() {
            decrement_peer_count(&peer_count, &ws_out_tx);
            return;
        }
    }

    let heartbeat_bytes = encode_relay_frame(RELAY_FRAME_HEARTBEAT, &[]).unwrap_or_default();
    let mut hb = tokio::time::interval(Duration::from_secs(4));
    hb.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    hb.tick().await;

    loop {
        tokio::select! {
            biased;
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            msg = broadcast_rx.recv() => {
                match msg {
                    Ok(bytes) => {
                        if write_relay_chunk(&mut stream, &bytes).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        debug!(peer = %peer_addr, skipped, "Liść Relay opóźniony — dosyłanie Keyframe");
                        let kf = keyframe_cache.read().ok().and_then(|g| g.clone());
                        if let Some(kf_bytes) = kf {
                            if write_relay_chunk(&mut stream, &kf_bytes).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = hb.tick() => {
                if !heartbeat_bytes.is_empty() && write_relay_chunk(&mut stream, &heartbeat_bytes).await.is_err() {
                    break;
                }
            }
        }
    }

    decrement_peer_count(&peer_count, &ws_out_tx);
}

fn decrement_peer_count(peer_count: &Arc<AtomicU16>, ws_out_tx: &mpsc::Sender<AgentMessage>) {
    let prev = peer_count.fetch_sub(1, Ordering::SeqCst);
    let now_peers = prev.saturating_sub(1);
    let _ = ws_out_tx.try_send(AgentMessage::DemoRelayState {
        via_relay: false,
        active_peers: now_peers,
    });
}

async fn write_relay_chunk(stream: &mut TcpStream, data: &[u8]) -> Result<(), ()> {
    match tokio::time::timeout(Duration::from_secs(3), async {
        stream.write_all(data).await?;
        stream.flush().await
    })
    .await
    {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

async fn run_leaf_relay_task(
    parent_addr: String,
    session_token: String,
    demo_tiles_tx: mpsc::Sender<Vec<u8>>,
    latest_demo_cursor: SharedLatestDemoCursor,
    ws_out_tx: mpsc::Sender<AgentMessage>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let mut connected_stream: Option<TcpStream> = None;

    // Krótka tolerancja startowa na zbindowanie gniazda TCP przez sąsiedniego Roota w LAN.
    for attempt in 0..3u8 {
        if *stop_rx.borrow() {
            return;
        }
        if attempt > 0 {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        return;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }

        let connect_res = tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    return;
                }
                continue;
            }
            res = tokio::time::timeout(Duration::from_millis(900), TcpStream::connect(&parent_addr)) => res,
        };

        if let Ok(Ok(stream)) = connect_res {
            let _ = stream.set_nodelay(true);
            connected_stream = Some(stream);
            break;
        }
    }

    let Some(mut stream) = connected_stream else {
        debug!(parent = %parent_addr, "Brak połączenia z Demo Relay Root — szybki powrót do WSS");
        let _ = ws_out_tx
            .send(AgentMessage::DemoRelayState {
                via_relay: false,
                active_peers: 0,
            })
            .await;
        return;
    };

    let mut nonce = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut nonce);
    let Ok(leaf_pkt) = build_leaf_handshake(&session_token, &nonce) else {
        let _ = ws_out_tx
            .send(AgentMessage::DemoRelayState {
                via_relay: false,
                active_peers: 0,
            })
            .await;
        return;
    };

    if tokio::time::timeout(Duration::from_secs(2), async {
        stream.write_all(&leaf_pkt).await?;
        stream.flush().await
    })
    .await
    .is_err()
    {
        let _ = ws_out_tx
            .send(AgentMessage::DemoRelayState {
                via_relay: false,
                active_peers: 0,
            })
            .await;
        return;
    }

    let mut root_pkt = [0u8; 36];
    match tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut root_pkt)).await {
        Ok(Ok(_)) if verify_root_handshake(&session_token, &nonce, &root_pkt) => {}
        _ => {
            warn!(parent = %parent_addr, "Odrzucono odpowiedź Demo Relay Root (błąd HMAC)");
            let _ = ws_out_tx
                .send(AgentMessage::DemoRelayState {
                    via_relay: false,
                    active_peers: 0,
                })
                .await;
            return;
        }
    }

    info!(parent = %parent_addr, "Połączono z węzłem LAN Demo Relay (Leaf)");
    let _ = ws_out_tx
        .send(AgentMessage::DemoRelayState {
            via_relay: true,
            active_peers: 0,
        })
        .await;

    let mut len_hdr = [0u8; 4];
    loop {
        if *stop_rx.borrow() {
            return;
        }
        let read_hdr = tokio::select! {
            biased;
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    return;
                }
                continue;
            }
            res = tokio::time::timeout(Duration::from_secs(12), stream.read_exact(&mut len_hdr)) => res,
        };
        match read_hdr {
            Ok(Ok(_)) => {}
            _ => break,
        }

        let body_len = u32::from_le_bytes(len_hdr) as usize;
        if body_len == 0 || body_len > MAX_RELAY_FRAME_BYTES {
            break;
        }
        let mut body = vec![0u8; body_len];
        let read_body = tokio::select! {
            biased;
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    return;
                }
                continue;
            }
            res = tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut body)) => res,
        };
        match read_body {
            Ok(Ok(_)) => {}
            _ => break,
        }

        let kind = body[0];
        let payload = &body[1..];
        match kind {
            RELAY_FRAME_TILES if !payload.is_empty() => {
                tokio::select! {
                    biased;
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            return;
                        }
                    }
                    send_res = demo_tiles_tx.send(payload.to_vec()) => {
                        if send_res.is_err() {
                            break;
                        }
                    }
                }
            }
            RELAY_FRAME_CURSOR => {
                if let Some((x, y, canvas_w, canvas_h, visible)) = decode_relay_cursor(payload) {
                    latest_demo_cursor.set(PipeRequest::DemoCursor {
                        x,
                        y,
                        canvas_w,
                        canvas_h,
                        visible,
                    });
                }
            }
            RELAY_FRAME_HEARTBEAT => {}
            _ => {}
        }
    }

    if !*stop_rx.borrow() {
        warn!(parent = %parent_addr, "Rozłączono połączenie Demo Relay Leaf — powrót do bezpośredniego WSS");
        let _ = ws_out_tx
            .send(AgentMessage::DemoRelayState {
                via_relay: false,
                active_peers: 0,
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::pipe_server::LatestSlot;

    #[tokio::test]
    async fn root_relays_tiles_and_cursor_to_verified_leaf_and_rejects_intruder() {
        let token = "relay_test_token_32bytes_abcdef".to_string();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let root_addr = listener.local_addr().expect("addr");
        drop(listener);

        let (root_tiles_tx, _root_tiles_rx) = mpsc::channel::<Vec<u8>>(8);
        let root_cursor_slot = Arc::new(LatestSlot::new());
        let (root_ws_tx, _root_ws_rx) = mpsc::channel::<AgentMessage>(16);

        let mut root_ctrl = DemoRelayController::new();
        root_ctrl.configure(
            DemoRelayRole::Root,
            token.clone(),
            String::new(),
            root_addr.port(),
            &root_tiles_tx,
            &root_cursor_slot,
            &root_ws_tx,
        );

        let kf_payload = tablica_protocol::demo_codec::pack_tile_batch(1, 64, 64, true, &[]);
        root_ctrl.publish_tiles(&kf_payload);
        root_ctrl.publish_cursor(120, 240, 1920, 1080, true);

        // Połącz liść z poprawnym tokenem
        let (leaf_tiles_tx, mut leaf_tiles_rx) = mpsc::channel::<Vec<u8>>(8);
        let leaf_cursor_slot = Arc::new(LatestSlot::new());
        let (leaf_ws_tx, mut leaf_ws_rx) = mpsc::channel::<AgentMessage>(16);

        let mut leaf_ctrl = DemoRelayController::new();
        leaf_ctrl.configure(
            DemoRelayRole::Leaf,
            token,
            root_addr.to_string(),
            0,
            &leaf_tiles_tx,
            &leaf_cursor_slot,
            &leaf_ws_tx,
        );

        // Powiadomienie o przełączeniu na Relay
        let ws_evt = tokio::time::timeout(Duration::from_secs(3), leaf_ws_rx.recv())
            .await
            .expect("ws evt")
            .expect("some");
        assert!(matches!(
            ws_evt,
            AgentMessage::DemoRelayState {
                via_relay: true,
                ..
            }
        ));

        // Odbiór Keyframe z cache Roota
        let got_kf = tokio::time::timeout(Duration::from_secs(3), leaf_tiles_rx.recv())
            .await
            .expect("kf")
            .expect("bytes");
        assert_eq!(got_kf, kf_payload);

        // Odbiór kursora z cache Roota
        let got_cur = leaf_cursor_slot.take().expect("cached cursor");
        assert!(matches!(
            got_cur,
            PipeRequest::DemoCursor {
                x: 120,
                y: 240,
                canvas_w: 1920,
                canvas_h: 1080,
                visible: true
            }
        ));

        // Strumień live delta z Roota
        let delta_payload = tablica_protocol::demo_codec::pack_tile_batch(2, 64, 64, false, &[]);
        root_ctrl.publish_tiles(&delta_payload);
        let got_delta = tokio::time::timeout(Duration::from_secs(3), leaf_tiles_rx.recv())
            .await
            .expect("delta")
            .expect("bytes");
        assert_eq!(got_delta, delta_payload);

        // Intruz z błędnym tokenem musi zostać odrzucony
        let bad_tiles = mpsc::channel::<Vec<u8>>(4).0;
        let bad_cursor = Arc::new(LatestSlot::new());
        let (bad_ws_tx, mut bad_ws_rx) = mpsc::channel::<AgentMessage>(4);
        let mut bad_leaf = DemoRelayController::new();
        bad_leaf.configure(
            DemoRelayRole::Leaf,
            "wrong_secret_token".to_string(),
            root_addr.to_string(),
            0,
            &bad_tiles,
            &bad_cursor,
            &bad_ws_tx,
        );
        let bad_evt = tokio::time::timeout(Duration::from_secs(3), bad_ws_rx.recv())
            .await
            .expect("bad evt")
            .expect("some");
        assert!(matches!(
            bad_evt,
            AgentMessage::DemoRelayState {
                via_relay: false,
                ..
            }
        ));

        bad_leaf.stop();
        leaf_ctrl.stop();
        root_ctrl.stop();
    }
}
