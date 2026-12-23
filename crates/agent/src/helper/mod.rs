mod content_guard;
mod dxgi_capture;
mod input_control;
mod lock_overlay;
mod screen_pointer;
mod student_chat;
mod student_checkin;
mod student_guide;
mod student_hud;
mod student_poll;
mod student_sidebar;
mod student_submit;
mod ui_locator;
pub mod ui_theme;
mod user_ops;
mod voice_player;

use anyhow::{anyhow, Context};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use std::time::{Duration, Instant};
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
use tablica_protocol::protocol::{
    decode_msgpack, decode_pipe_header, encode_pipe_frame, ImageFormat, PipeRequest, PipeResponse,
    StreamMode,
};
use tablica_protocol::PIPE_NAME;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::sync::{mpsc, watch, Notify};
use tracing::{error, info, warn};
use tracing_subscriber::prelude::*;
use windows::Win32::Foundation::ERROR_PIPE_BUSY;

use crate::helper::content_guard::ContentGuard;
use crate::helper::dxgi_capture::ScreenCapturer;
use crate::helper::input_control::inject_input;
use crate::helper::lock_overlay::LockOverlayController;
use crate::helper::screen_pointer::ScreenPointerController;
use crate::helper::student_chat::StudentChatController;
use crate::helper::student_checkin::StudentCheckinController;
use crate::helper::student_guide::StudentGuideController;
use crate::helper::student_hud::StudentHudController;
use crate::helper::student_poll::StudentPollController;
use crate::helper::student_submit::StudentSubmitController;
use crate::helper::user_ops::{
    collect_user_files, get_foreground_window_title, launch_user_target, run_user_shell,
    save_user_file,
};
use crate::helper::voice_player::VoicePlayerController;

#[derive(Debug, Clone)]
struct StreamConfig {
    mode: StreamMode,
    target_width: u32,
    quality: u8,
    interval_ms: u64,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            mode: StreamMode::Off,
            target_width: 480,
            quality: 65,
            interval_ms: 1200,
        }
    }
}

fn resolve_helper_log_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local).join("TablicaLabAgent").join("logs");
        if std::fs::create_dir_all(&p).is_ok() {
            return p;
        }
    }
    let tmp = std::env::temp_dir().join("TablicaLabAgentHelperLogs");
    let _ = std::fs::create_dir_all(&tmp);
    tmp
}

fn init_logging() -> tracing_appender::non_blocking::WorkerGuard {
    let dir = resolve_helper_log_dir();
    tablica_protocol::cleanup_old_logs(&dir, 14);
    let appender = tracing_appender::rolling::daily(&dir, "agent-helper.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(appender);
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(non_blocking)
        .with_ansi(false);
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(layer)
        .try_init();
    guard
}

struct StreamControl {
    state: StdMutex<(StreamConfig, u64)>,
    cv: Condvar,
    shutdown: AtomicBool,
    streaming_active: AtomicBool,
}

impl StreamControl {
    fn new() -> Self {
        Self {
            state: StdMutex::new((StreamConfig::default(), 0)),
            cv: Condvar::new(),
            shutdown: AtomicBool::new(false),
            streaming_active: AtomicBool::new(false),
        }
    }

    fn update(&self, cfg: StreamConfig) {
        self.streaming_active
            .store(cfg.mode != StreamMode::Off, Ordering::SeqCst);
        if let Ok(mut guard) = self.state.lock() {
            guard.0 = cfg;
            guard.1 = guard.1.wrapping_add(1);
        }
        self.cv.notify_one();
    }

    fn is_streaming(&self) -> bool {
        self.streaming_active.load(Ordering::SeqCst)
    }

    fn current_gen(&self) -> u64 {
        match self.state.lock() {
            Ok(g) => g.1,
            Err(poisoned) => poisoned.into_inner().1,
        }
    }

    fn wait_for_change_or_timeout(&self, expected_gen: u64, timeout: Duration) {
        let mut guard = match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let deadline = Instant::now() + timeout;
        while guard.1 == expected_gen && !self.shutdown.load(Ordering::SeqCst) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (next_guard, res) = match self.cv.wait_timeout(guard, deadline - now) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard = next_guard;
            if res.timed_out() {
                break;
            }
        }
    }

    fn request_shutdown(&self) {
        let guard = match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        self.shutdown.store(true, Ordering::SeqCst);
        drop(guard);
        self.cv.notify_all();
    }
}

struct LatestFrameSlot {
    frame: StdMutex<Option<PipeResponse>>,
    notify: Notify,
}

impl LatestFrameSlot {
    fn new() -> Self {
        Self {
            frame: StdMutex::new(None),
            notify: Notify::new(),
        }
    }

    fn set(&self, resp: PipeResponse) {
        if let Ok(mut guard) = self.frame.lock() {
            *guard = Some(resp);
        }
        self.notify.notify_one();
    }

    fn take(&self) -> Option<PipeResponse> {
        self.frame.lock().ok().and_then(|mut guard| guard.take())
    }

    fn clear(&self) {
        if let Ok(mut guard) = self.frame.lock() {
            *guard = None;
        }
    }
}

fn enable_high_dpi_awareness() {
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 == ((DPI_AWARENESS_CONTEXT)-4)
    const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
    const USER32_UTF16: [u16; 11] = [
        b'u' as u16,
        b's' as u16,
        b'e' as u16,
        b'r' as u16,
        b'3' as u16,
        b'2' as u16,
        b'.' as u16,
        b'd' as u16,
        b'l' as u16,
        b'l' as u16,
        0,
    ];

    // SAFETY: `user32.dll` jest już załadowana w procesie desktopowym; dynamicznie pobieramy
    // `SetProcessDpiAwarenessContext` (Win10 1703+), aby zrzut GDI obejmował pełne piksele fizyczne
    // przy skalowaniu 125%/150%/200%, z fallbackiem do klasycznego `SetProcessDPIAware()`.
    unsafe {
        if let Ok(user32) = GetModuleHandleW(PCWSTR(USER32_UTF16.as_ptr())) {
            if let Some(proc_ptr) = GetProcAddress(
                user32,
                PCSTR(c"SetProcessDpiAwarenessContext".as_ptr().cast()),
            ) {
                let set_ctx: unsafe extern "system" fn(isize) -> i32 =
                    std::mem::transmute(proc_ptr);
                if set_ctx(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0 {
                    return;
                }
            }
        }
        let _ = windows::Win32::UI::WindowsAndMessaging::SetProcessDPIAware();
    }
}

/// Główny punkt wejścia procesu pomocniczego w aktywnej sesji pulpitu ucznia (`--helper`).
pub fn run_helper_main() -> i32 {
    enable_high_dpi_awareness();
    let _log_guard = init_logging();
    info!(
        version = env!("CARGO_PKG_VERSION"),
        "Uruchomiono proces pomocniczy sesji ucznia (--helper)"
    );

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(4)
        .thread_stack_size(1024 * 1024)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            error!(error = %err, "Nie udało się utworzyć runtime Tokio dla helpera");
            return 1;
        }
    };

    if let Err(err) = rt.block_on(run_helper()) {
        error!(error = %err, "Helper zakończył działanie z błędem");
        return 1;
    }
    0
}

async fn run_helper() -> anyhow::Result<()> {
    let pipe_secret = std::env::var("TABLICA_PIPE_SECRET")
        .context("Brak zmiennej środowiskowej TABLICA_PIPE_SECRET")?;
    // Usuń sekret ze środowiska bieżącego procesu zaraz po odczycie,
    // aby nie wyciekał do procesów potomnych uruchamianych w sesji ucznia.
    std::env::remove_var("TABLICA_PIPE_SECRET");
    let session_id: u32 = std::env::var("TABLICA_SESSION_ID")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let os_user = resolve_current_os_user();

    let client = connect_pipe_with_retry().await?;
    let (mut reader, mut writer) = tokio::io::split(client);

    let hello = PipeResponse::HelperHello {
        pipe_secret,
        session_id,
        os_user: os_user.clone(),
        pid: std::process::id(),
    };
    write_pipe_response(&mut writer, &hello).await?;

    let ack = tokio::time::timeout(Duration::from_secs(5), read_pipe_request(&mut reader))
        .await
        .map_err(|_| anyhow!("Timeout oczekiwania na WelcomeAck"))??;

    match ack {
        PipeRequest::WelcomeAck { accepted: true, .. } => {
            info!(session_id, os_user = %os_user, "Autoryzacja IPC w Named Pipe zakończona powodzeniem");
        }
        PipeRequest::WelcomeAck {
            accepted: false,
            reason,
        } => {
            return Err(anyhow!("Usługa odrzuciła połączenie helpera: {reason}"));
        }
        other => {
            return Err(anyhow!("Nieoczekiwana pierwsza ramka od usługi: {other:?}"));
        }
    }

    let telemetry_notify = Arc::new(Notify::new());
    let lock_ctrl = Arc::new(LockOverlayController::spawn());
    let hud_ctrl = Arc::new(StudentHudController::spawn(telemetry_notify.clone()));
    let pointer_ctrl = Arc::new(ScreenPointerController::spawn());
    let guide_ctrl = Arc::new(StudentGuideController::spawn(pointer_ctrl.clone()));
    {
        let guide_c = guide_ctrl.clone();
        hud_ctrl.set_guide_open_callback(Arc::new(move || {
            guide_c.open_window();
        }));
    }
    let (chat_out_tx, mut chat_out_rx) = mpsc::unbounded_channel::<String>();
    let chat_ctrl = Arc::new(StudentChatController::spawn(chat_out_tx));
    {
        let chat_c = chat_ctrl.clone();
        let hud_c = hud_ctrl.clone();
        hud_ctrl.set_chat_open_callback(Arc::new(move || {
            chat_c.open_window();
            hud_c.set_chat_status(chat_c.has_messages(), 0);
        }));
    }
    let (poll_out_tx, mut poll_out_rx) = mpsc::unbounded_channel::<(String, String)>();
    let poll_ctrl = Arc::new(StudentPollController::spawn(poll_out_tx));
    let (checkin_out_tx, mut checkin_out_rx) = mpsc::unbounded_channel::<String>();
    let checkin_ctrl = Arc::new(StudentCheckinController::spawn(checkin_out_tx));
    let (submit_out_tx, mut submit_out_rx) = mpsc::unbounded_channel::<(String, Vec<u8>)>();
    let submit_ctrl = Arc::new(StudentSubmitController::spawn(submit_out_tx));
    {
        let submit_c = submit_ctrl.clone();
        hud_ctrl.set_submit_open_callback(Arc::new(move || {
            submit_c.open_window();
        }));
    }
    let voice_ctrl = Arc::new(VoicePlayerController::spawn());
    let content_guard = Arc::new(ContentGuard::new());
    content_guard.set_active(crate::helper::user_ops::is_content_block_locked_policy());
    let stream_ctrl = Arc::new(StreamControl::new());

    tokio::task::spawn_blocking(|| {
        crate::helper::user_ops::ensure_session_personalization_synced();
    });
    let latest_frame = Arc::new(LatestFrameSlot::new());
    let (focus_frame_tx, mut focus_frame_rx) = mpsc::channel::<PipeResponse>(4);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Kanał priorytetowy dla telemetrii i odpowiedzi oraz slot wyłącznie najnowszej klatki.
    let (out_tx, mut out_rx) = mpsc::channel::<PipeResponse>(128);

    let chat_out_tx_pipe = out_tx.clone();
    let chat_hud_ctrl = hud_ctrl.clone();
    let chat_ctrl_ref = chat_ctrl.clone();
    let mut chat_shutdown = shutdown_rx.clone();
    let chat_forward_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = chat_shutdown.changed() => {
                    if *chat_shutdown.borrow() {
                        break;
                    }
                }
                maybe_text = chat_out_rx.recv() => {
                    let Some(text) = maybe_text else {
                        break;
                    };
                    chat_hud_ctrl.set_chat_status(true, chat_ctrl_ref.unread_count());
                    let _ = chat_out_tx_pipe.send(PipeResponse::StudentChatMessage { text }).await;
                }
            }
        }
    });

    let student_tools_tx = out_tx.clone();
    let mut student_tools_shutdown = shutdown_rx.clone();
    let student_tools_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = student_tools_shutdown.changed() => {
                    if *student_tools_shutdown.borrow() {
                        break;
                    }
                }
                maybe_vote = poll_out_rx.recv() => {
                    let Some((poll_id, option_id)) = maybe_vote else { break; };
                    let _ = student_tools_tx
                        .send(PipeResponse::StudentPollVote { poll_id, option_id })
                        .await;
                }
                maybe_name = checkin_out_rx.recv() => {
                    let Some(student_name) = maybe_name else { break; };
                    let _ = student_tools_tx
                        .send(PipeResponse::StudentCheckin { student_name })
                        .await;
                }
                maybe_work = submit_out_rx.recv() => {
                    let Some((file_name, bytes)) = maybe_work else { break; };
                    let _ = student_tools_tx
                        .send(PipeResponse::StudentWorkSubmit { file_name, bytes })
                        .await;
                }
            }
        }
    });

    let guard_task = tokio::spawn(content_guard.clone().run_loop(shutdown_rx.clone()));

    let capture_blocked = Arc::new(AtomicBool::new(false));
    let telemetry_task = tokio::spawn(run_telemetry_loop(
        os_user.clone(),
        lock_ctrl.clone(),
        hud_ctrl.clone(),
        stream_ctrl.clone(),
        capture_blocked.clone(),
        telemetry_notify.clone(),
        out_tx.clone(),
        shutdown_rx.clone(),
    ));

    let cap_ctrl = stream_ctrl.clone();
    let cap_slot = latest_frame.clone();
    let cap_blocked = capture_blocked.clone();
    let capture_thread = std::thread::Builder::new()
        .name("tablica-capture".to_string())
        .stack_size(1024 * 1024)
        .spawn(move || run_screen_capture_thread(cap_ctrl, cap_slot, cap_blocked, focus_frame_tx))
        .context("Nie udało się uruchomić wątku przechwytywania ekranu")?;

    // Rozdzielamy zapis od odczytu rury, aby zapis klatek/telemetrii nigdy nie anulował `read_pipe_request`.
    let writer_latest_frame = latest_frame.clone();
    let writer_lock_ctrl = lock_ctrl.clone();
    let writer_stream_ctrl = stream_ctrl.clone();
    let mut writer_shutdown = shutdown_rx.clone();
    let mut focus_closed = false;
    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = writer_shutdown.changed() => {
                    if *writer_shutdown.borrow() {
                        break;
                    }
                }
                maybe_out = out_rx.recv() => {
                    match maybe_out {
                        Some(resp) => {
                            if let Err(err) = write_pipe_response(&mut writer, &resp).await {
                                warn!(error = %err, "Błąd zapisu odpowiedzi IPC");
                                break;
                            }
                            writer_lock_ctrl.touch_service_contact();
                        }
                        None => break,
                    }
                }
                maybe_focus = focus_frame_rx.recv(), if !focus_closed => {
                    match maybe_focus {
                        Some(frame_resp) => {
                            if !writer_stream_ctrl.is_streaming() {
                                continue;
                            }
                            if let Err(err) = write_pipe_response(&mut writer, &frame_resp).await {
                                warn!(error = %err, "Błąd zapisu klatki TDT1 IPC");
                                break;
                            }
                            writer_lock_ctrl.touch_service_contact();
                        }
                        None => {
                            focus_closed = true;
                        }
                    }
                }
                _ = writer_latest_frame.notify.notified() => {
                    if let Some(frame_resp) = writer_latest_frame.take() {
                        if !writer_stream_ctrl.is_streaming() {
                            continue;
                        }
                        if let Err(err) = write_pipe_response(&mut writer, &frame_resp).await {
                            warn!(error = %err, "Błąd zapisu klatki ekranu IPC");
                            break;
                        }
                        writer_lock_ctrl.touch_service_contact();
                    }
                }
            }
        }
    });

    while !writer_task.is_finished() {
        match read_pipe_request(&mut reader).await {
            Ok(req) => {
                lock_ctrl.touch_service_contact();
                if matches!(req, PipeRequest::ShutdownHelper) {
                    info!("Otrzymano ShutdownHelper — czyste zamykanie helpera");
                    break;
                }
                handle_pipe_request(
                    req,
                    &lock_ctrl,
                    &hud_ctrl,
                    &pointer_ctrl,
                    &chat_ctrl,
                    &poll_ctrl,
                    &checkin_ctrl,
                    &submit_ctrl,
                    &voice_ctrl,
                    &content_guard,
                    &stream_ctrl,
                    &latest_frame,
                    &out_tx,
                    &telemetry_notify,
                );
            }
            Err(err) => {
                info!(reason = %err, "Zamknięto kanał Named Pipe od strony usługi");
                break;
            }
        }
    }

    content_guard.set_active(false);
    voice_ctrl.set_active(false);
    pointer_ctrl.clear_arrows();
    hud_ctrl.set_moderator_status(false, None, false);
    hud_ctrl.set_hand_raised(false);
    hud_ctrl.set_lesson_timer(false, String::new(), 0, false);
    poll_ctrl.set_poll(tablica_protocol::model::PollPrompt::default());
    checkin_ctrl.clear();
    submit_ctrl.reset_session();
    lock_ctrl.set_demo_mode(false);
    lock_ctrl.set_lock(false, "", "", false);
    stream_ctrl.request_shutdown();
    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_millis(500), chat_forward_task).await;
    let _ = tokio::time::timeout(Duration::from_millis(500), student_tools_task).await;
    let _ = tokio::time::timeout(Duration::from_millis(500), writer_task).await;
    let _ = tokio::time::timeout(Duration::from_millis(500), guard_task).await;
    let _ = tokio::time::timeout(Duration::from_millis(500), telemetry_task).await;
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        tokio::task::spawn_blocking(move || {
            let _ = capture_thread.join();
        }),
    )
    .await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn handle_pipe_request(
    req: PipeRequest,
    lock_ctrl: &Arc<LockOverlayController>,
    hud_ctrl: &Arc<StudentHudController>,
    pointer_ctrl: &Arc<ScreenPointerController>,
    chat_ctrl: &Arc<StudentChatController>,
    poll_ctrl: &Arc<StudentPollController>,
    checkin_ctrl: &Arc<StudentCheckinController>,
    submit_ctrl: &Arc<StudentSubmitController>,
    voice_ctrl: &Arc<VoicePlayerController>,
    content_guard: &Arc<ContentGuard>,
    stream_ctrl: &Arc<StreamControl>,
    latest_frame: &Arc<LatestFrameSlot>,
    out_tx: &mpsc::Sender<PipeResponse>,
    telemetry_notify: &Arc<Notify>,
) {
    match req {
        PipeRequest::WelcomeAck { .. } | PipeRequest::ShutdownHelper => {}
        PipeRequest::SetScreenStream {
            mode,
            target_width,
            quality,
            interval_ms,
        } => {
            if mode == StreamMode::Off {
                latest_frame.clear();
            }
            let was_streaming = stream_ctrl.is_streaming();
            stream_ctrl.update(StreamConfig {
                mode,
                target_width,
                quality,
                interval_ms: interval_ms.clamp(16, 10_000),
            });
            if mode == StreamMode::Focus && !was_streaming {
                hud_ctrl.show_message("Nauczyciel zagląda na Twój ekran", 4);
            }
            if !was_streaming && mode != StreamMode::Off {
                telemetry_notify.notify_one();
            }
        }
        PipeRequest::InjectInput { event } => {
            crate::helper::dxgi_capture::notify_remote_input_activity();
            if let Err(err) = inject_input(&event) {
                warn!(error = %err, "Błąd wstrzyknięcia zdarzenia SendInput");
            }
        }
        PipeRequest::SetLockScreen {
            active,
            message,
            unlock_pin_hash,
            soft_pause,
            grace_secs,
        } => {
            static LOCK_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let gen = LOCK_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if active && grace_secs > 0 {
                let secs = u32::from(grace_secs.min(15));
                hud_ctrl.show_message(&format!("Za {secs} s pauza — dokończ zdanie"), secs.max(2));
                let lock_ctrl_bg = lock_ctrl.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(u64::from(secs))).await;
                    if LOCK_GEN.load(std::sync::atomic::Ordering::SeqCst) == gen {
                        lock_ctrl_bg.set_lock(true, &message, &unlock_pin_hash, soft_pause);
                    }
                });
            } else {
                lock_ctrl.set_lock(active, &message, &unlock_pin_hash, soft_pause);
            }
        }
        PipeRequest::SetContentBlock { active } => {
            content_guard.set_active(active);
        }
        PipeRequest::SetExamMode { active } => {
            content_guard.set_exam_mode(active);
            let notify = telemetry_notify.clone();
            tokio::task::spawn_blocking(move || {
                if active {
                    if let Err(err) = crate::helper::user_ops::clear_user_clipboard() {
                        tracing::debug!(error = %err, "Czyszczenie schowka w trybie sprawdzianu");
                    }
                }
                notify.notify_one();
            });
        }
        PipeRequest::SetAudioMute { muted } => {
            tokio::task::spawn_blocking(move || {
                if let Err(err) = crate::helper::user_ops::set_system_audio_mute(muted) {
                    warn!(muted, error = %err, "Nie udało się ustawić wyciszenia audio Core Audio");
                }
            });
        }
        PipeRequest::SetHandRaised { raised } => {
            hud_ctrl.set_hand_raised(raised);
        }
        PipeRequest::SetHandQueueStatus { position, total } => {
            hud_ctrl.set_hand_queue_status(position, total);
        }
        PipeRequest::ShowMessage {
            message,
            duration_secs,
        } => {
            hud_ctrl.show_message(&message, duration_secs);
        }
        PipeRequest::LaunchUserTarget { kind, target } => {
            if let Err(err) = launch_user_target(&kind, &target) {
                warn!(kind = %kind, target = %target, error = %err, "Nie udało się uruchomić celu w sesji ucznia");
            }
        }
        PipeRequest::SetDemoMode { active } => {
            lock_ctrl.set_demo_mode(active);
        }
        PipeRequest::DemoFrame { jpeg_bytes, .. } => {
            let ctrl = lock_ctrl.clone();
            tokio::task::spawn_blocking(move || {
                ctrl.set_demo_frame(&jpeg_bytes);
            });
        }
        PipeRequest::DemoTiles { payload } => {
            lock_ctrl.enqueue_demo_tiles(payload);
        }
        PipeRequest::DemoCursor {
            x,
            y,
            canvas_w,
            canvas_h,
            visible,
        } => {
            lock_ctrl.set_demo_cursor(x, y, canvas_w, canvas_h, visible);
        }
        PipeRequest::RunUserShell {
            request_id,
            shell,
            script,
            timeout_secs,
        } => {
            let tx = out_tx.clone();
            tokio::spawn(async move {
                run_user_shell(request_id, shell, script, timeout_secs, tx).await;
            });
        }
        PipeRequest::SaveUserFile {
            request_id,
            destination,
            file_name,
            bytes,
            open_after,
        } => {
            let tx = out_tx.clone();
            tokio::spawn(async move {
                let resp =
                    save_user_file(request_id, destination, file_name, bytes, open_after).await;
                let _ = tx.send(resp).await;
            });
        }
        PipeRequest::CollectUserFiles {
            request_id,
            batch_folder,
            source_subpath,
        } => {
            let tx = out_tx.clone();
            tokio::spawn(async move {
                let resp = collect_user_files(request_id, batch_folder, source_subpath).await;
                let _ = tx.send(resp).await;
            });
        }
        PipeRequest::SetPersonalizationPolicy { locked } => {
            let notify = telemetry_notify.clone();
            tokio::task::spawn_blocking(move || {
                crate::helper::user_ops::apply_user_session_personalization(locked);
                notify.notify_one();
            });
        }
        PipeRequest::SetFileLock { active: _ } => {
            telemetry_notify.notify_one();
        }
        PipeRequest::SetLessonSteps { config } => {
            hud_ctrl.set_lesson_steps(config);
        }
        PipeRequest::SetVoiceActive { active } => {
            voice_ctrl.set_active(active);
            if active {
                tokio::task::spawn_blocking(|| {
                    let _ = crate::helper::user_ops::set_system_audio_mute(false);
                });
            }
        }
        PipeRequest::VoiceAudio {
            seq,
            sample_rate,
            ulaw_bytes,
        } => {
            voice_ctrl.push_ulaw_frame(seq, sample_rate, ulaw_bytes);
        }
        PipeRequest::SetModeratorStatus {
            active,
            panel_url,
            open_now,
        } => {
            hud_ctrl.set_moderator_status(active, panel_url, open_now);
        }
        PipeRequest::DeliverChatMessage { message } => {
            chat_ctrl.deliver_message(&message);
            hud_ctrl.set_chat_status(true, chat_ctrl.unread_count());
        }
        PipeRequest::ShowScreenArrow { arrow } => {
            pointer_ctrl.add_arrow(arrow);
        }
        PipeRequest::ClearScreenArrows => {
            pointer_ctrl.clear_arrows();
        }
        PipeRequest::SetLessonTimer {
            active,
            label,
            remaining_secs,
            paused,
            duration_secs: _,
        } => {
            hud_ctrl.set_lesson_timer(active, label, remaining_secs, paused);
        }
        PipeRequest::SetTeacherPresence {
            viewing,
            controlling,
        } => {
            if controlling {
                hud_ctrl.show_message("Nauczyciel pomaga myszą — możesz obserwować", 5);
            } else if viewing {
                hud_ctrl.show_message("Nauczyciel zagląda na Twój ekran", 4);
            }
        }
        PipeRequest::SetPoll { poll } => {
            poll_ctrl.set_poll(poll);
        }
        PipeRequest::RequestStudentCheckin { prompt } => {
            checkin_ctrl.open(&prompt);
        }
        PipeRequest::ClearStudentSession => {
            hud_ctrl.set_lesson_timer(false, String::new(), 0, false);
            poll_ctrl.set_poll(tablica_protocol::model::PollPrompt::default());
            checkin_ctrl.clear();
            submit_ctrl.reset_session();
        }
    }
}

fn is_screen_blanked_or_locked(capture_blocked: &AtomicBool) -> bool {
    if capture_blocked.load(Ordering::Relaxed) {
        return true;
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::StationsAndDesktops::{
            CloseDesktop, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETSCREENSAVERRUNNING, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        };

        let mut screensaver_running: i32 = 0;
        // SAFETY: `screensaver_running` jest poprawnym wskaźnikiem na `BOOL` (`i32`) dla `SPI_GETSCREENSAVERRUNNING`.
        let spi_ok = unsafe {
            SystemParametersInfoW(
                SPI_GETSCREENSAVERRUNNING,
                0,
                Some((&mut screensaver_running as *mut i32).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_ok()
        };
        if spi_ok && screensaver_running != 0 {
            return true;
        }

        // SAFETY: `OpenInputDesktop` z zerowymi flagami i `DESKTOP_READOBJECTS` jest bezpieczne; uchwyt zamykamy przez `CloseDesktop`.
        match unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) } {
            Ok(hdesk) => {
                // SAFETY: Uchwyt pochodzi bezpośrednio z `OpenInputDesktop`.
                let _ = unsafe { CloseDesktop(hdesk) };
            }
            Err(_) => {
                return true;
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
async fn run_telemetry_loop(
    os_user: String,
    lock_ctrl: Arc<LockOverlayController>,
    hud_ctrl: Arc<StudentHudController>,
    stream_ctrl: Arc<StreamControl>,
    capture_blocked: Arc<AtomicBool>,
    telemetry_notify: Arc<Notify>,
    out_tx: mpsc::Sender<PipeResponse>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut sys = System::new_with_specifics(
        RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing().with_cpu_usage())
            .with_memory(MemoryRefreshKind::nothing().with_ram()),
    );
    sys.refresh_cpu_usage();
    sys.refresh_memory();

    let mut last_personalization_check = Instant::now();

    loop {
        let sleep_dur = if stream_ctrl.is_streaming() {
            Duration::from_secs(3)
        } else {
            Duration::from_secs(10)
        };

        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = telemetry_notify.notified() => {
                let total_bytes = sys.total_memory();
                let used_bytes = sys.used_memory();
                let ram_total_mb = total_bytes / (1024 * 1024);
                let ram_used_mb = used_bytes / (1024 * 1024);
                let ram_percent = if total_bytes > 0 {
                    (used_bytes as f64 * 100.0 / total_bytes as f64) as f32
                } else {
                    0.0
                };
                let cpu_percent = sys.global_cpu_usage();
                let active_window = get_foreground_window_title();
                let locked = lock_ctrl.is_locked();
                let hand_raised = hud_ctrl.is_hand_raised();
                let personalization_locked =
                    crate::helper::user_ops::personalization_assets_ready_and_locked().unwrap_or(true);
                let file_lock_active = crate::helper::user_ops::is_file_ops_locked_policy();
                let (steps_done, steps_total, steps_mask) = hud_ctrl.steps_progress_with_mask();

                let _ = out_tx.try_send(PipeResponse::Telemetry {
                    os_user: os_user.clone(),
                    locked,
                    active_window,
                    cpu_percent,
                    ram_percent,
                    ram_used_mb,
                    ram_total_mb,
                    hand_raised,
                    hand_note: if hand_raised {
                        hud_ctrl.hand_note()
                    } else {
                        String::new()
                    },
                    personalization_locked,
                    file_lock_active,
                    steps_done,
                    steps_total,
                    steps_mask,
                    screen_blanked: is_screen_blanked_or_locked(&capture_blocked),
                });
            }
            _ = tokio::time::sleep(sleep_dur) => {
                if last_personalization_check.elapsed() >= Duration::from_secs(60) {
                    last_personalization_check = Instant::now();
                    if crate::helper::user_ops::personalization_assets_ready_and_locked() == Some(true)
                        || crate::helper::user_ops::cursor_assets_ready()
                    {
                        let _ = tokio::task::spawn_blocking(|| {
                            crate::helper::user_ops::ensure_session_personalization_synced();
                        })
                        .await;
                    }
                }

                sys.refresh_cpu_usage();
                sys.refresh_memory();

                let total_bytes = sys.total_memory();
                let used_bytes = sys.used_memory();
                let ram_total_mb = total_bytes / (1024 * 1024);
                let ram_used_mb = used_bytes / (1024 * 1024);
                let ram_percent = if total_bytes > 0 {
                    (used_bytes as f64 * 100.0 / total_bytes as f64) as f32
                } else {
                    0.0
                };
                let cpu_percent = sys.global_cpu_usage();
                let active_window = get_foreground_window_title();
                let locked = lock_ctrl.is_locked();
                let hand_raised = hud_ctrl.is_hand_raised();
                let personalization_locked =
                    crate::helper::user_ops::personalization_assets_ready_and_locked().unwrap_or(true);
                let file_lock_active = crate::helper::user_ops::is_file_ops_locked_policy();
                let (steps_done, steps_total, steps_mask) = hud_ctrl.steps_progress_with_mask();

                let _ = out_tx.try_send(PipeResponse::Telemetry {
                    os_user: os_user.clone(),
                    locked,
                    active_window,
                    cpu_percent,
                    ram_percent,
                    ram_used_mb,
                    ram_total_mb,
                    hand_raised,
                    hand_note: if hand_raised {
                        hud_ctrl.hand_note()
                    } else {
                        String::new()
                    },
                    personalization_locked,
                    file_lock_active,
                    steps_done,
                    steps_total,
                    steps_mask,
                    screen_blanked: is_screen_blanked_or_locked(&capture_blocked),
                });
            }
        }
    }
}

/// Adaptacyjny kontroler FPS, jakości i rozdzielczości dla bieżącej sesji strumieniowania.
struct AdaptiveCaptureState {
    gen_id: u64,
    base_width: u32,
    base_quality: u8,
    base_interval_ms: u64,
    effective_width: u32,
    effective_quality: u8,
    effective_interval_ms: u64,
    consecutive_static: u32,
    consecutive_slow: u32,
    consecutive_fast: u32,
    last_scale_adjust: Instant,
}

impl AdaptiveCaptureState {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            gen_id: 0,
            base_width: 480,
            base_quality: 65,
            base_interval_ms: 1200,
            effective_width: 480,
            effective_quality: 65,
            effective_interval_ms: 1200,
            consecutive_static: 0,
            consecutive_slow: 0,
            consecutive_fast: 0,
            last_scale_adjust: now,
        }
    }

    fn sync_config(&mut self, cfg: &StreamConfig, gen_id: u64) {
        if self.gen_id == gen_id {
            return;
        }
        let base_interval = cfg.interval_ms.clamp(16, 10_000);
        self.gen_id = gen_id;
        self.base_width = cfg.target_width;
        self.base_quality = cfg.quality.clamp(10, 100);
        self.base_interval_ms = base_interval;
        self.effective_width = cfg.target_width;
        self.effective_quality = self.base_quality;
        self.effective_interval_ms = base_interval;
        self.consecutive_static = 0;
        self.consecutive_slow = 0;
        self.consecutive_fast = 0;
        self.last_scale_adjust = Instant::now();
    }

    fn on_static_frame(&mut self, is_focus: bool) {
        self.consecutive_static = self.consecutive_static.saturating_add(1);
        self.consecutive_slow = 0;
        if is_focus {
            if self.consecutive_static >= 6 {
                let max_idle = (self.base_interval_ms.saturating_mul(3)).clamp(150, 250);
                self.effective_interval_ms =
                    self.effective_interval_ms.saturating_add(25).min(max_idle);
            }
        } else if self.consecutive_static >= 2 {
            let max_idle = (self.base_interval_ms.saturating_mul(2)).min(4000);
            self.effective_interval_ms = self
                .effective_interval_ms
                .saturating_add(300)
                .min(max_idle)
                .max(self.base_interval_ms);
        }
    }

    fn on_active_frame(&mut self, is_focus: bool, capture_elapsed: Duration, congested: bool) {
        self.consecutive_static = 0;
        let elapsed_ms = capture_elapsed.as_millis() as u64;
        let overloaded =
            congested || (is_focus && elapsed_ms > self.base_interval_ms.saturating_mul(2));

        if overloaded {
            self.consecutive_slow = self.consecutive_slow.saturating_add(1);
            self.consecutive_fast = 0;
            if is_focus {
                self.effective_interval_ms = (self.base_interval_ms.saturating_mul(2)).min(180);
                if self.consecutive_slow >= 3 {
                    self.effective_quality = self
                        .effective_quality
                        .saturating_sub(8)
                        .max(50.min(self.base_quality));
                }
                if self.consecutive_slow >= 6
                    && self.last_scale_adjust.elapsed() >= Duration::from_secs(3)
                {
                    let stepped = match self.effective_width {
                        w if w > 1280 => 1280,
                        w if w > 960 => 960,
                        w => w,
                    };
                    if stepped < self.effective_width {
                        self.effective_width = stepped;
                        self.last_scale_adjust = Instant::now();
                    }
                }
            } else {
                self.effective_interval_ms = (self.base_interval_ms.saturating_mul(2)).min(5000);
            }
        } else {
            self.consecutive_slow = 0;
            self.consecutive_fast = self.consecutive_fast.saturating_add(1);
            self.effective_interval_ms = self.base_interval_ms;

            if is_focus && self.consecutive_fast >= 8 {
                if self.effective_quality < self.base_quality {
                    self.effective_quality =
                        (self.effective_quality.saturating_add(4)).min(self.base_quality);
                }
                if self.effective_width < self.base_width
                    && self.last_scale_adjust.elapsed() >= Duration::from_secs(4)
                {
                    let stepped_up = match self.effective_width {
                        w if w < 1280 && self.base_width >= 1280 => 1280,
                        _ => self.base_width,
                    };
                    if stepped_up > self.effective_width {
                        self.effective_width = stepped_up;
                        self.last_scale_adjust = Instant::now();
                    }
                }
            }
        }
    }
}

fn send_focus_frame_interruptible(
    focus_frame_tx: &mpsc::Sender<PipeResponse>,
    stream_ctrl: &StreamControl,
    start_gen: u64,
    mut resp: PipeResponse,
) -> Result<(), bool> {
    loop {
        match focus_frame_tx.try_send(resp) {
            Ok(()) => return Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => return Err(true),
            Err(mpsc::error::TrySendError::Full(returned)) => {
                resp = returned;
                if stream_ctrl.shutdown.load(Ordering::SeqCst)
                    || stream_ctrl.current_gen() != start_gen
                {
                    return Err(false);
                }
                stream_ctrl.wait_for_change_or_timeout(start_gen, Duration::from_millis(12));
                if stream_ctrl.shutdown.load(Ordering::SeqCst)
                    || stream_ctrl.current_gen() != start_gen
                {
                    return Err(false);
                }
            }
        }
    }
}

fn run_screen_capture_thread(
    stream_ctrl: Arc<StreamControl>,
    latest_frame: Arc<LatestFrameSlot>,
    capture_blocked: Arc<AtomicBool>,
    focus_frame_tx: mpsc::Sender<PipeResponse>,
) {
    let mut capturer = ScreenCapturer::new();
    let mut adaptive = AdaptiveCaptureState::new();
    let mut capturer_active = false;
    let mut was_grid = false;
    let mut last_focus_gen: u64 = 0;

    loop {
        if stream_ctrl.shutdown.load(Ordering::SeqCst) {
            break;
        }

        let (cfg, start_gen) = {
            let mut guard = match stream_ctrl.state.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if guard.0.mode == StreamMode::Off && capturer_active {
                drop(guard);
                capturer.reset();
                capturer_active = false;
                was_grid = false;
                last_focus_gen = 0;
                continue;
            }
            while guard.0.mode == StreamMode::Off && !stream_ctrl.shutdown.load(Ordering::SeqCst) {
                was_grid = false;
                last_focus_gen = 0;
                guard = match stream_ctrl.cv.wait(guard) {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
            (guard.0.clone(), guard.1)
        };

        if stream_ctrl.shutdown.load(Ordering::SeqCst) {
            break;
        }
        capturer_active = true;
        adaptive.sync_config(&cfg, start_gen);

        if cfg.mode == StreamMode::Grid && !was_grid {
            was_grid = true;
            let max_stagger = cfg.interval_ms.clamp(1, 400);
            let stagger_ms =
                ((std::process::id() as u64).wrapping_mul(2_654_435_761)) % max_stagger;
            if stagger_ms > 0 {
                stream_ctrl
                    .wait_for_change_or_timeout(start_gen, Duration::from_millis(stagger_ms));
                if stream_ctrl.shutdown.load(Ordering::SeqCst)
                    || stream_ctrl.current_gen() != start_gen
                {
                    continue;
                }
            }
        } else if cfg.mode != StreamMode::Grid {
            was_grid = false;
        }

        let is_focus = cfg.mode == StreamMode::Focus;
        if is_focus {
            if last_focus_gen != start_gen {
                capturer.force_keyframe();
                last_focus_gen = start_gen;
            }
            // Jeśli kolejka TDT1 jest pełna, wstrzymaj kolejne przechwycenie bez blokowania `StreamMode::Off`,
            // aby nie rozsynchronizować klatek delta ani nie marnować CPU.
            if focus_frame_tx.capacity() == 0 {
                adaptive.on_active_frame(true, Duration::from_millis(0), true);
                stream_ctrl.wait_for_change_or_timeout(start_gen, Duration::from_millis(16));
                continue;
            }
        } else {
            last_focus_gen = 0;
        }

        let started = Instant::now();
        let wait_ms = if is_focus { 16 } else { 0 };

        match capturer.capture_encoded(
            adaptive.effective_width,
            adaptive.effective_quality,
            false,
            is_focus,
            wait_ms,
        ) {
            Ok(Some(frame)) => {
                capture_blocked.store(false, Ordering::Relaxed);
                let elapsed = started.elapsed();
                if stream_ctrl.current_gen() == start_gen {
                    let congested = is_focus && focus_frame_tx.capacity() <= 1;
                    adaptive.on_active_frame(is_focus, elapsed, congested);
                    let resp = PipeResponse::ScreenFrame {
                        width: frame.width,
                        height: frame.height,
                        format: frame.format,
                        is_keyframe: frame.is_keyframe,
                        bytes: frame.bytes,
                    };
                    if is_focus || frame.format == ImageFormat::TileDelta {
                        if let Err(closed) = send_focus_frame_interruptible(
                            &focus_frame_tx,
                            &stream_ctrl,
                            start_gen,
                            resp,
                        ) {
                            if closed {
                                break;
                            }
                            continue;
                        }
                    } else {
                        latest_frame.set(resp);
                    }
                }
            }
            Ok(None) => {
                adaptive.on_static_frame(is_focus);
            }
            Err(err) => {
                capture_blocked.store(true, Ordering::Relaxed);
                warn!(error = %err, "Błąd przechwytywania klatki ekranu");
            }
        }

        let interval = Duration::from_millis(adaptive.effective_interval_ms.clamp(16, 10_000));
        let remaining = interval.saturating_sub(started.elapsed());
        if !remaining.is_zero() {
            stream_ctrl.wait_for_change_or_timeout(start_gen, remaining);
        }
    }

    capturer.reset();
}

async fn connect_pipe_with_retry() -> anyhow::Result<NamedPipeClient> {
    for attempt in 0..20 {
        match ClientOptions::new().open(PIPE_NAME) {
            Ok(client) => return Ok(client),
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let _ = attempt;
            }
            Err(err) => {
                if attempt >= 19 {
                    return Err(anyhow!(
                        "Nie udało się połączyć z Named Pipe {PIPE_NAME}: {err}"
                    ));
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }
    Err(anyhow!("Przekroczono liczbę prób połączenia z {PIPE_NAME}"))
}

async fn read_pipe_request<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
) -> anyhow::Result<PipeRequest> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header).await?;
    let len = decode_pipe_header(header)?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    let msg: PipeRequest = decode_msgpack(&buf)?;
    Ok(msg)
}

async fn write_pipe_response<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    resp: &PipeResponse,
) -> anyhow::Result<()> {
    let framed = encode_pipe_frame(resp)?;
    writer.write_all(&framed).await?;
    writer.flush().await?;
    Ok(())
}

fn resolve_current_os_user() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "Uczen".to_string());
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    if domain.trim().is_empty() || domain.eq_ignore_ascii_case(&user) {
        user
    } else {
        format!("{domain}\\{user}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_capture_backs_off_on_static_and_recovers_on_activity() {
        let mut st = AdaptiveCaptureState::new();
        let cfg = StreamConfig {
            mode: StreamMode::Focus,
            target_width: 1600,
            quality: 78,
            interval_ms: 66,
        };
        st.sync_config(&cfg, 1);
        assert_eq!(st.effective_width, 1600);
        assert_eq!(st.effective_quality, 78);
        assert_eq!(st.effective_interval_ms, 66);

        for _ in 0..10 {
            st.on_static_frame(true);
        }
        assert!(st.effective_interval_ms > 66);

        st.on_active_frame(true, Duration::from_millis(12), false);
        assert_eq!(st.effective_interval_ms, 66);

        for _ in 0..4 {
            st.on_active_frame(true, Duration::from_millis(200), true);
        }
        assert!(st.effective_quality < 78);
        assert!(st.effective_interval_ms > 66);
    }
}
