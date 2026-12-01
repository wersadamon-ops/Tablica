mod content_guard;
mod dxgi_capture;
mod input_control;
mod lock_overlay;
mod screen_pointer;
mod student_chat;
mod student_hud;
mod user_ops;
mod voice_player;

use anyhow::{anyhow, Context};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use std::time::{Duration, Instant};
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
use tablica_shared::protocol::{
    decode_msgpack, decode_pipe_header, encode_pipe_frame, ImageFormat, PipeRequest, PipeResponse,
    StreamMode,
};
use tablica_shared::PIPE_NAME;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::sync::{mpsc, watch, Notify};
use tracing::{error, info, warn};
use tracing_subscriber::prelude::*;
use windows::Win32::Foundation::ERROR_PIPE_BUSY;

use crate::content_guard::ContentGuard;
use crate::dxgi_capture::ScreenCapturer;
use crate::input_control::inject_input;
use crate::lock_overlay::LockOverlayController;
use crate::screen_pointer::ScreenPointerController;
use crate::student_chat::StudentChatController;
use crate::student_hud::StudentHudController;
use crate::user_ops::{
    collect_user_files, get_foreground_window_title, launch_user_target, run_user_shell,
    save_user_file,
};
use crate::voice_player::VoicePlayerController;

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
    tablica_shared::cleanup_old_logs(&dir, 14);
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
    let voice_ctrl = Arc::new(VoicePlayerController::spawn());
    let content_guard = Arc::new(ContentGuard::new());
    content_guard.set_active(crate::user_ops::is_content_block_locked_policy());
    let stream_ctrl = Arc::new(StreamControl::new());

    tokio::task::spawn_blocking(|| {
        crate::user_ops::ensure_session_personalization_synced();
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

    let guard_task = tokio::spawn(content_guard.clone().run_loop(shutdown_rx.clone()));

    let telemetry_task = tokio::spawn(run_telemetry_loop(
        os_user.clone(),
        lock_ctrl.clone(),
        hud_ctrl.clone(),
        stream_ctrl.clone(),
        telemetry_notify.clone(),
        out_tx.clone(),
        shutdown_rx.clone(),
    ));

    let cap_ctrl = stream_ctrl.clone();
    let cap_slot = latest_frame.clone();
    let capture_thread = std::thread::Builder::new()
        .name("tablica-capture".to_string())
        .stack_size(1024 * 1024)
        .spawn(move || run_screen_capture_thread(cap_ctrl, cap_slot, focus_frame_tx))
        .context("Nie udało się uruchomić wątku przechwytywania ekranu")?;

    // Rozdzielamy zapis od odczytu rury, aby zapis klatek/telemetrii nigdy nie anulował `read_pipe_request`.
    let writer_latest_frame = latest_frame.clone();
    let writer_lock_ctrl = lock_ctrl.clone();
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
    lock_ctrl.set_demo_mode(false);
    lock_ctrl.set_lock(false, "", "");
    stream_ctrl.request_shutdown();
    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_millis(500), chat_forward_task).await;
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
            if !was_streaming && mode != StreamMode::Off {
                telemetry_notify.notify_one();
            }
        }
        PipeRequest::InjectInput { event } => {
            crate::dxgi_capture::notify_remote_input_activity();
            if let Err(err) = inject_input(&event) {
                warn!(error = %err, "Błąd wstrzyknięcia zdarzenia SendInput");
            }
        }
        PipeRequest::SetLockScreen {
            active,
            message,
            unlock_pin_hash,
        } => {
            lock_ctrl.set_lock(active, &message, &unlock_pin_hash);
        }
        PipeRequest::SetContentBlock { active } => {
            content_guard.set_active(active);
        }
        PipeRequest::SetExamMode { active } => {
            content_guard.set_exam_mode(active);
            let notify = telemetry_notify.clone();
            tokio::task::spawn_blocking(move || {
                if active {
                    if let Err(err) = crate::user_ops::clear_user_clipboard() {
                        tracing::debug!(error = %err, "Czyszczenie schowka w trybie sprawdzianu");
                    }
                }
                notify.notify_one();
            });
        }
        PipeRequest::SetAudioMute { muted } => {
            tokio::task::spawn_blocking(move || {
                if let Err(err) = crate::user_ops::set_system_audio_mute(muted) {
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
                crate::user_ops::apply_user_session_personalization(locked);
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
                    let _ = crate::user_ops::set_system_audio_mute(false);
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
    }
}

async fn run_telemetry_loop(
    os_user: String,
    lock_ctrl: Arc<LockOverlayController>,
    hud_ctrl: Arc<StudentHudController>,
    stream_ctrl: Arc<StreamControl>,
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
                    crate::user_ops::personalization_assets_ready_and_locked().unwrap_or(true);
                let file_lock_active = crate::user_ops::is_file_ops_locked_policy();
                let (steps_done, steps_total) = hud_ctrl.steps_progress();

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
                });
            }
            _ = tokio::time::sleep(sleep_dur) => {
                if last_personalization_check.elapsed() >= Duration::from_secs(60) {
                    last_personalization_check = Instant::now();
                    if crate::user_ops::personalization_assets_ready_and_locked() == Some(true)
                        || crate::user_ops::cursor_assets_ready()
                    {
                        let _ = tokio::task::spawn_blocking(|| {
                            crate::user_ops::ensure_session_personalization_synced();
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
                    crate::user_ops::personalization_assets_ready_and_locked().unwrap_or(true);
                let file_lock_active = crate::user_ops::is_file_ops_locked_policy();
                let (steps_done, steps_total) = hud_ctrl.steps_progress();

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
                });
            }
        }
    }
}

fn run_screen_capture_thread(
    stream_ctrl: Arc<StreamControl>,
    latest_frame: Arc<LatestFrameSlot>,
    focus_frame_tx: mpsc::Sender<PipeResponse>,
) {
    let mut capturer = ScreenCapturer::new();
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

        let started = Instant::now();
        let is_focus = cfg.mode == StreamMode::Focus;
        if is_focus {
            if last_focus_gen != start_gen {
                capturer.force_keyframe();
                last_focus_gen = start_gen;
            }
        } else {
            last_focus_gen = 0;
        }
        let wait_ms = if is_focus { 16 } else { 8 };

        match capturer.capture_encoded(cfg.target_width, cfg.quality, false, is_focus, wait_ms) {
            Ok(Some(frame)) => {
                if stream_ctrl.current_gen() == start_gen {
                    let resp = PipeResponse::ScreenFrame {
                        width: frame.width,
                        height: frame.height,
                        format: frame.format,
                        is_keyframe: frame.is_keyframe,
                        bytes: frame.bytes,
                    };
                    if is_focus || frame.format == ImageFormat::TileDelta {
                        if focus_frame_tx.blocking_send(resp).is_err() {
                            break;
                        }
                    } else {
                        latest_frame.set(resp);
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                warn!(error = %err, "Błąd przechwytywania klatki ekranu");
            }
        }

        let interval = Duration::from_millis(cfg.interval_ms.clamp(16, 10_000));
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
