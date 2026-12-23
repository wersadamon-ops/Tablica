use anyhow::{anyhow, Context};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
use std::sync::{Arc, Mutex as StdMutex};
use tablica_protocol::crypto::constant_time_eq;
use tablica_protocol::protocol::{
    decode_msgpack, decode_pipe_header, encode_pipe_frame, ImageFormat, InputEvent, PipeRequest,
    PipeResponse,
};
use tablica_protocol::PIPE_NAME;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::{mpsc, Notify, RwLock};
use tracing::{error, info, warn};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

/// SDDL dopuszczający SYSTEM (SY) i Administratorów (BA) z pełnym dostępem
/// oraz Authenticated Users (AU) wyłącznie z dostępem odczyt/zapis do rury IPC.
/// Właściwa autoryzacja merytoryczna odbywa się kryptograficznie przez `TABLICA_PIPE_SECRET`.
const PIPE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)";

struct SecurityDescriptorGuard(PSECURITY_DESCRIPTOR);

impl Drop for SecurityDescriptorGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: Wskaźnik został zaalokowany przez `ConvertStringSecurityDescriptorToSecurityDescriptorW`
            // i musi zostać zwolniony przy pomocy `LocalFree`.
            unsafe {
                let _ = LocalFree(HLOCAL(self.0 .0));
            }
        }
    }
}

/// Tworzy asynchroniczny serwer Named Pipe z natywnym ACL Win32 (`SECURITY_ATTRIBUTES`).
fn create_secured_pipe_server(first_instance: bool) -> anyhow::Result<NamedPipeServer> {
    let sddl_utf16: Vec<u16> = PIPE_SDDL.encode_utf16().chain(std::iter::once(0)).collect();
    let mut raw_sd = PSECURITY_DESCRIPTOR::default();

    // SAFETY: `sddl_utf16` jest zakończonym NUL ciągiem UTF-16. Zaalokowany deskryptor
    // jest zwalniany przez RAII `SecurityDescriptorGuard` na wyjściu funkcji.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_utf16.as_ptr()),
            SDDL_REVISION_1,
            &mut raw_sd,
            None,
        )
    }
    .map_err(|e| anyhow!("ConvertStringSecurityDescriptorToSecurityDescriptorW błąd: {e}"))?;

    let _guard = SecurityDescriptorGuard(raw_sd);

    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: raw_sd.0,
        bInheritHandle: false.into(),
    };

    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first_instance)
        .reject_remote_clients(true)
        .in_buffer_size(64 * 1024)
        .out_buffer_size(512 * 1024);

    // SAFETY: `&mut sa` wskazuje na ważną strukturę `SECURITY_ATTRIBUTES` z ważnym deskryptorem
    // aż do powrotu z `create_with_security_attributes_raw`, gdzie Win32 kopiuje deskryptor.
    let server = unsafe {
        opts.create_with_security_attributes_raw(
            PIPE_NAME,
            (&mut sa as *mut SECURITY_ATTRIBUTES).cast::<c_void>(),
        )
    }
    .with_context(|| format!("Nie można utworzyć Named Pipe {PIPE_NAME}"))?;

    Ok(server)
}

/// Zdarzenia z połączenia IPC z helperem.
#[derive(Debug)]
pub enum PipeEvent {
    Connected {
        session_id: u32,
        os_user: String,
        pid: u32,
    },
    Response(PipeResponse),
    Disconnected,
}

/// Jednoelementowy slot „tylko najnowsza wartość” bez kolejki i z natychmiastowym budzeniem odbiorcy.
pub struct LatestSlot<T> {
    value: StdMutex<Option<T>>,
    notify: Notify,
}

impl<T> Default for LatestSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> LatestSlot<T> {
    pub fn new() -> Self {
        Self {
            value: StdMutex::new(None),
            notify: Notify::new(),
        }
    }

    pub fn set(&self, val: T) {
        if let Ok(mut guard) = self.value.lock() {
            *guard = Some(val);
        }
        self.notify.notify_one();
    }

    pub fn take(&self) -> Option<T> {
        self.value.lock().ok().and_then(|mut guard| guard.take())
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.value.lock() {
            *guard = None;
        }
    }

    pub async fn notified(&self) {
        self.notify.notified().await;
    }
}

/// Współdzielony slot najnowszej klatki z helpera, najnowszej pozycji kursora oraz najnowszych ramek Demo.
pub type SharedLatestFrame = Arc<LatestSlot<PipeResponse>>;
pub type SharedLatestMouse = Arc<LatestSlot<(f32, f32)>>;
pub type SharedLatestDemoFrame = Arc<LatestSlot<PipeRequest>>;
pub type SharedLatestDemoCursor = Arc<LatestSlot<PipeRequest>>;

/// Współdzielony aktualny sekret do autoryzacji przychodzącego połączenia helpera.
pub type SharedPipeSecret = Arc<RwLock<String>>;

/// Uruchamia główną pętlę serwera Named Pipe `\\.\pipe\TablicaLabAgent_IPC_v1`.
#[allow(clippy::too_many_arguments)]
pub async fn run_pipe_server_loop(
    shared_secret: SharedPipeSecret,
    mut outbound_rx: mpsc::Receiver<PipeRequest>,
    mut voice_rx: mpsc::Receiver<PipeRequest>,
    event_tx: mpsc::Sender<PipeEvent>,
    latest_frame: SharedLatestFrame,
    focus_frames_tx: mpsc::Sender<PipeResponse>,
    focus_mode_active: Arc<AtomicBool>,
    latest_mouse: SharedLatestMouse,
    latest_demo_frame: SharedLatestDemoFrame,
    mut demo_tiles_rx: mpsc::Receiver<Vec<u8>>,
    latest_demo_cursor: SharedLatestDemoCursor,
    helper_last_seen_ms: Arc<AtomicU64>,
) {
    let mut is_first = true;
    loop {
        let server = match create_secured_pipe_server(is_first) {
            Ok(srv) => {
                is_first = false;
                srv
            }
            Err(err) => {
                error!(error = %err, "Błąd tworzenia instancji Named Pipe — ponowienie za 1s");
                is_first = false;
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                continue;
            }
        };

        if let Err(err) = server.connect().await {
            warn!(error = %err, "Błąd oczekiwania na klienta Named Pipe");
            continue;
        }

        // Odrzuć zaległe stare żądania przed autoryzacją nowego helpera.
        while outbound_rx.try_recv().is_ok() {}
        while voice_rx.try_recv().is_ok() {}
        while demo_tiles_rx.try_recv().is_ok() {}
        latest_mouse.clear();
        latest_frame.clear();
        latest_demo_frame.clear();
        latest_demo_cursor.clear();

        let (mut reader, mut writer) = tokio::io::split(server);

        let expected_secret = shared_secret.read().await.clone();
        match verify_helper_handshake(&mut reader, &mut writer, &expected_secret).await {
            Ok(hello_meta) => {
                helper_last_seen_ms.store(current_epoch_ms(), Ordering::Relaxed);
                info!(
                    session_id = hello_meta.0,
                    os_user = %hello_meta.1,
                    pid = hello_meta.2,
                    "Helper przeszedł autoryzację Named Pipe"
                );
                let _ = event_tx
                    .send(PipeEvent::Connected {
                        session_id: hello_meta.0,
                        os_user: hello_meta.1,
                        pid: hello_meta.2,
                    })
                    .await;
            }
            Err(reason) => {
                warn!(reason = %reason, "Odrzucono nieautoryzowanego klienta Named Pipe");
                continue;
            }
        }

        // Rozdzielamy zapis do rury (priorytet: komendy -> mysz -> kafelki Demo FIFO -> kursor Demo -> fallback DemoFrame).
        let reader_events = event_tx.clone();
        let reader_latest_frame = latest_frame.clone();
        let reader_focus_frames = focus_frames_tx.clone();
        let reader_focus_active = focus_mode_active.clone();
        let reader_last_seen = helper_last_seen_ms.clone();
        let reader_handle = tokio::spawn(async move {
            let mut read_buf = Vec::with_capacity(64 * 1024);
            loop {
                match read_pipe_response_into(&mut reader, &mut read_buf).await {
                    Ok(resp) => {
                        reader_last_seen.store(current_epoch_ms(), Ordering::Relaxed);
                        if let PipeResponse::ScreenFrame { format, .. } = &resp {
                            if *format == ImageFormat::TileDelta
                                || reader_focus_active.load(Ordering::Relaxed)
                            {
                                if reader_focus_frames.send(resp).await.is_err() {
                                    return false;
                                }
                            } else {
                                reader_latest_frame.set(resp);
                            }
                        } else if matches!(resp, PipeResponse::Telemetry { .. }) {
                            if let Err(mpsc::error::TrySendError::Closed(_)) =
                                reader_events.try_send(PipeEvent::Response(resp))
                            {
                                return false;
                            }
                        } else if reader_events.send(PipeEvent::Response(resp)).await.is_err() {
                            return false;
                        }
                    }
                    Err(err) => {
                        info!(reason = %err, "Połączenie Named Pipe z helperem zostało zakończone");
                        return true;
                    }
                }
            }
        });

        let mut reader_handle = reader_handle;
        let mut shutdown_requested = false;

        loop {
            tokio::select! {
                biased;
                maybe_req = outbound_rx.recv() => {
                    match maybe_req {
                        Some(req) => {
                            let is_shutdown = matches!(req, PipeRequest::ShutdownHelper);
                            let is_demo_off = matches!(req, PipeRequest::SetDemoMode { active: false });
                            let is_voice_off = matches!(req, PipeRequest::SetVoiceActive { active: false });
                            if is_demo_off {
                                while demo_tiles_rx.try_recv().is_ok() {}
                                latest_demo_cursor.clear();
                                latest_demo_frame.clear();
                            }
                            if is_voice_off {
                                while voice_rx.try_recv().is_ok() {}
                            }
                            if let Err(err) = write_pipe_request(&mut writer, &req).await {
                                warn!(error = %err, "Błąd zapisu do Named Pipe");
                                break;
                            }
                            if is_shutdown {
                                info!("Wysłano ShutdownHelper do helpera");
                                break;
                            }
                        }
                        None => {
                            let _ = write_pipe_request(&mut writer, &PipeRequest::ShutdownHelper).await;
                            shutdown_requested = true;
                            break;
                        }
                    }
                }
                maybe_voice = voice_rx.recv() => {
                    if let Some(voice_req) = maybe_voice {
                        if let Err(err) = write_pipe_request(&mut writer, &voice_req).await {
                            warn!(error = %err, "Błąd zapisu pakietu głosu do Named Pipe");
                            break;
                        }
                    }
                }
                _ = latest_mouse.notified() => {
                    if let Some((x_norm, y_norm)) = latest_mouse.take() {
                        let mouse_req = PipeRequest::InjectInput {
                            event: InputEvent::MouseMove { x_norm, y_norm },
                        };
                        if let Err(err) = write_pipe_request(&mut writer, &mouse_req).await {
                            warn!(error = %err, "Błąd zapisu ruchu myszy do Named Pipe");
                            break;
                        }
                    }
                }
                maybe_tiles = demo_tiles_rx.recv() => {
                    if let Some(payload) = maybe_tiles {
                        let tiles_req = PipeRequest::DemoTiles { payload };
                        if let Err(err) = write_pipe_request(&mut writer, &tiles_req).await {
                            warn!(error = %err, "Błąd zapisu kafelków Demo do Named Pipe");
                            break;
                        }
                    }
                }
                _ = latest_demo_cursor.notified() => {
                    if let Some(cursor_req) = latest_demo_cursor.take() {
                        if let Err(err) = write_pipe_request(&mut writer, &cursor_req).await {
                            warn!(error = %err, "Błąd zapisu kursora Demo do Named Pipe");
                            break;
                        }
                    }
                }
                _ = latest_demo_frame.notified() => {
                    if let Some(demo_req) = latest_demo_frame.take() {
                        if let Err(err) = write_pipe_request(&mut writer, &demo_req).await {
                            warn!(error = %err, "Błąd zapisu klatki Demo do Named Pipe");
                            break;
                        }
                    }
                }
                reader_res = &mut reader_handle => {
                    if let Ok(false) = reader_res {
                        shutdown_requested = true;
                    }
                    break;
                }
            }
        }

        reader_handle.abort();
        if shutdown_requested {
            return;
        }

        while demo_tiles_rx.try_recv().is_ok() {}
        while voice_rx.try_recv().is_ok() {}
        latest_frame.clear();
        latest_demo_frame.clear();
        latest_demo_cursor.clear();
        let _ = event_tx.send(PipeEvent::Disconnected).await;
    }
}

async fn verify_helper_handshake<R, W>(
    reader: &mut R,
    writer: &mut W,
    expected_secret: &str,
) -> Result<(u32, String, u32), String>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let hello_fut = read_pipe_response(reader);
    let first_msg = tokio::time::timeout(std::time::Duration::from_secs(5), hello_fut)
        .await
        .map_err(|_| "Timeout oczekiwania na HelperHello".to_string())?
        .map_err(|e| format!("Błąd odczytu HelperHello: {e}"))?;

    match first_msg {
        PipeResponse::HelperHello {
            pipe_secret,
            session_id,
            os_user,
            pid,
        } => {
            if expected_secret.is_empty()
                || !constant_time_eq(pipe_secret.as_bytes(), expected_secret.as_bytes())
            {
                let reject = PipeRequest::WelcomeAck {
                    accepted: false,
                    reason: "Nieprawidłowy sekret IPC".to_string(),
                };
                let _ = write_pipe_request(writer, &reject).await;
                return Err("Niepoprawny TABLICA_PIPE_SECRET w HelperHello".to_string());
            }

            let accept = PipeRequest::WelcomeAck {
                accepted: true,
                reason: "OK".to_string(),
            };
            write_pipe_request(writer, &accept)
                .await
                .map_err(|e| format!("Nie udało się wysłać WelcomeAck: {e}"))?;

            Ok((session_id, os_user, pid))
        }
        _ => {
            let reject = PipeRequest::WelcomeAck {
                accepted: false,
                reason: "Oczekiwano ramki HelperHello".to_string(),
            };
            let _ = write_pipe_request(writer, &reject).await;
            Err("Pierwsza ramka nie była HelperHello".to_string())
        }
    }
}

/// Odczytuje pojedynczą ramkę `PipeResponse` z reużywanym buforem ograniczającym alokacje pamięci.
pub async fn read_pipe_response_into<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> anyhow::Result<PipeResponse> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header).await?;
    let payload_len = decode_pipe_header(header)?;
    buf.resize(payload_len, 0);
    reader.read_exact(buf).await?;
    let msg: PipeResponse = decode_msgpack(buf)?;
    if buf.capacity() > 512 * 1024 {
        *buf = Vec::with_capacity(64 * 1024);
    }
    Ok(msg)
}

/// Odczytuje pojedynczą ramkę `PipeResponse` poprzedzoną 4-bajtowym nagłówkiem długości LE.
pub async fn read_pipe_response<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
) -> anyhow::Result<PipeResponse> {
    let mut buf = Vec::with_capacity(4096);
    read_pipe_response_into(reader, &mut buf).await
}

/// Koduje i zapisuje pojedynczą ramkę `PipeRequest` przez Named Pipe.
pub async fn write_pipe_request<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    req: &PipeRequest,
) -> anyhow::Result<()> {
    let framed = encode_pipe_frame(req)?;
    writer.write_all(&framed).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_invalid_pipe_secret_and_accepts_valid() {
        let (mut client_w, mut server_r) = tokio::io::duplex(4096);
        let (mut server_w, mut client_r) = tokio::io::duplex(4096);

        let bad_hello = PipeResponse::HelperHello {
            pipe_secret: "wrong_secret".to_string(),
            session_id: 1,
            os_user: "Uczen".to_string(),
            pid: 1234,
        };
        let frame = encode_pipe_frame(&bad_hello).expect("encode");
        client_w.write_all(&frame).await.expect("write");

        let res = verify_helper_handshake(&mut server_r, &mut server_w, "expected_secret").await;
        assert!(res.is_err());

        let mut hdr = [0u8; 4];
        client_r.read_exact(&mut hdr).await.expect("hdr");
        let len = decode_pipe_header(hdr).expect("len");
        let mut buf = vec![0u8; len];
        client_r.read_exact(&mut buf).await.expect("body");
        let ack: PipeRequest = decode_msgpack(&buf).expect("ack");
        assert!(matches!(
            ack,
            PipeRequest::WelcomeAck {
                accepted: false,
                ..
            }
        ));

        // Test akceptacji poprawnego sekretu IPC
        let (mut ok_client_w, mut ok_server_r) = tokio::io::duplex(4096);
        let (mut ok_server_w, mut ok_client_r) = tokio::io::duplex(4096);
        let good_hello = PipeResponse::HelperHello {
            pipe_secret: "expected_secret".to_string(),
            session_id: 2,
            os_user: "Uczen02".to_string(),
            pid: 5678,
        };
        let good_frame = encode_pipe_frame(&good_hello).expect("encode good");
        ok_client_w
            .write_all(&good_frame)
            .await
            .expect("write good");

        let meta = verify_helper_handshake(&mut ok_server_r, &mut ok_server_w, "expected_secret")
            .await
            .expect("accepted");
        assert_eq!(meta, (2, "Uczen02".to_string(), 5678));

        let mut ok_hdr = [0u8; 4];
        ok_client_r.read_exact(&mut ok_hdr).await.expect("ok hdr");
        let ok_len = decode_pipe_header(ok_hdr).expect("ok len");
        let mut ok_buf = vec![0u8; ok_len];
        ok_client_r.read_exact(&mut ok_buf).await.expect("ok body");
        let ok_ack: PipeRequest = decode_msgpack(&ok_buf).expect("ok ack");
        assert!(matches!(
            ok_ack,
            PipeRequest::WelcomeAck { accepted: true, .. }
        ));
    }
}
