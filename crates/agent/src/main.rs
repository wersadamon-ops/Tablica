#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
use std::sync::Arc;
use std::time::Duration;
use tablica_protocol::auth::generate_random_hex;
use tablica_protocol::protocol::{PipeRequest, PipeResponse};
use tokio::sync::{mpsc, watch, RwLock};
use tracing::{error, info, warn};
use tracing_subscriber::prelude::*;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

use anyhow::Context;
use tablica_agent::service::config::{resolve_log_directory, LoadedConfig, SERVICE_NAME};
use tablica_agent::service::pipe_server::{run_pipe_server_loop, LatestSlot, PipeEvent};
use tablica_agent::service::self_installer::{
    current_exe_has_embedded_config, run_self_install, run_self_uninstall, show_message_box,
    InstallOverrides,
};
use tablica_agent::service::win32_session::{
    get_active_console_session_id, query_session_username, resolve_helper_executable,
    spawn_helper_in_session, HelperProcessHandle,
};
use tablica_agent::service::ws_client::run_ws_client_loop;

define_windows_service!(ffi_service_main, windows_service_entry);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    Auto,
    Helper,
    Service,
    Console,
    Install,
    Uninstall,
}

struct CliArgs {
    mode: RunMode,
    config_path: Option<PathBuf>,
    overrides: InstallOverrides,
    keep_config: bool,
    silent: bool,
}

fn parse_cli_args() -> CliArgs {
    let mut mode = RunMode::Auto;
    let mut config_path = None;
    let mut overrides = InstallOverrides::default();
    let mut keep_config = false;
    let mut silent = false;

    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let s = arg.to_string_lossy();
        match s.as_ref() {
            "--helper" => mode = RunMode::Helper,
            "--service" => mode = RunMode::Service,
            "--console" => mode = RunMode::Console,
            "--install" => mode = RunMode::Install,
            "--uninstall" => mode = RunMode::Uninstall,
            "--keep-config" => keep_config = true,
            "--silent" => silent = true,
            "--no-udp" => overrides.disable_udp = true,
            "--config" => {
                if let Some(p) = args.next() {
                    config_path = Some(PathBuf::from(p));
                }
            }
            "--server" => {
                if let Some(v) = args.next() {
                    for part in v.to_string_lossy().split([',', ';', ' ']) {
                        let clean = part.trim();
                        if !clean.is_empty() {
                            overrides.server_addrs.push(clean.to_string());
                        }
                    }
                }
            }
            "--port" => {
                if let Some(v) = args.next() {
                    if let Ok(p) = v.to_string_lossy().trim().parse::<u16>() {
                        overrides.server_port = Some(p);
                    }
                }
            }
            "--udp-port" => {
                if let Some(v) = args.next() {
                    if let Ok(p) = v.to_string_lossy().trim().parse::<u16>() {
                        overrides.udp_port = Some(p);
                    }
                }
            }
            "--psk" => {
                if let Some(v) = args.next() {
                    overrides.psk = Some(v.to_string_lossy().into_owned());
                }
            }
            "--cert" => {
                if let Some(v) = args.next() {
                    overrides.cert_sha256 = Some(v.to_string_lossy().into_owned());
                }
            }
            "--station" => {
                if let Some(v) = args.next() {
                    overrides.station_name = Some(v.to_string_lossy().into_owned());
                }
            }
            "--pin-hash" => {
                if let Some(v) = args.next() {
                    overrides.unlock_pin_hash = Some(v.to_string_lossy().into_owned());
                }
            }
            _ => {}
        }
    }

    CliArgs {
        mode,
        config_path,
        overrides,
        keep_config,
        silent,
    }
}

fn init_logging(console_mode: bool) -> tracing_appender::non_blocking::WorkerGuard {
    let log_dir = resolve_log_directory();
    tablica_protocol::cleanup_old_logs(&log_dir, 14);
    let file_appender = tracing_appender::rolling::daily(&log_dir, "agent-service.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(non_blocking)
        .with_ansi(false);

    if console_mode {
        let stdout_layer = tracing_subscriber::fmt::layer().with_writer(std::io::stdout);
        let _ = tracing_subscriber::registry()
            .with(env_filter)
            .with(file_layer)
            .with(stdout_layer)
            .try_init();
    } else {
        let _ = tracing_subscriber::registry()
            .with(env_filter)
            .with(file_layer)
            .try_init();
    }

    guard
}

fn execute_install_flow(overrides: InstallOverrides, silent: bool) {
    let _log_guard = init_logging(false);
    if let Err(err) = run_self_install(overrides, silent) {
        error!(error = %err, "Instalacja TablicaUczen nie powiodła się");
        if !silent {
            show_message_box("Tablica RMM — Błąd instalacji", &err.to_string(), true);
        }
        std::process::exit(1);
    }
}

fn main() {
    let cli = parse_cli_args();

    if cli.mode != RunMode::Helper {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

    match cli.mode {
        RunMode::Helper => std::process::exit(tablica_agent::helper::run_helper_main()),
        RunMode::Console => {
            let _log_guard = init_logging(true);
            info!(
                version = env!("CARGO_PKG_VERSION"),
                "Uruchamianie TablicaLabAgent w trybie --console"
            );
            let (tx, rx) = watch::channel(false);
            if let Err(err) = run_agent_runtime(true, cli.config_path, rx, Some(tx)) {
                error!(error = %err, "Błąd krytyczny agent-service w trybie konsoli");
                std::process::exit(1);
            }
        }
        RunMode::Service => {
            if let Err(err) = service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
                let _log_guard = init_logging(false);
                error!(error = %err, "Nie udało się połączyć z Windows SCM w trybie --service");
                std::process::exit(1);
            }
        }
        RunMode::Install => {
            execute_install_flow(cli.overrides, cli.silent);
        }
        RunMode::Uninstall => {
            let _log_guard = init_logging(false);
            if let Err(err) = run_self_uninstall(cli.keep_config, cli.silent) {
                error!(error = %err, "Deinstalacja TablicaUczen nie powiodła się");
                if !cli.silent {
                    show_message_box("Tablica RMM — Błąd deinstalacji", &err.to_string(), true);
                }
                std::process::exit(1);
            }
        }
        RunMode::Auto => {
            if cli.overrides.has_any()
                || current_exe_has_embedded_config()
                || tablica_agent::service::self_installer::current_exe_is_installer_name()
            {
                execute_install_flow(cli.overrides, cli.silent);
            } else if let Err(err) = service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
                info!(
                    error = %err,
                    "Uruchomienie poza Windows SCM — przełączanie do trybu instalatora"
                );
                execute_install_flow(cli.overrides, cli.silent);
            }
        }
    }
}

fn windows_service_entry(_arguments: Vec<OsString>) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _log_guard = init_logging(false);
    let cli = parse_cli_args();

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let event_handler = move |control_event| -> ServiceControlHandlerResult {
        match control_event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = shutdown_tx.send(true);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };

    let status_handle = match service_control_handler::register(SERVICE_NAME, event_handler) {
        Ok(h) => h,
        Err(err) => {
            error!(error = %err, "Nie można zarejestrować ServiceControlHandler");
            return;
        }
    };

    let _ = status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Running,
        controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    });

    if let Err(err) = run_agent_runtime(false, cli.config_path, shutdown_rx, None) {
        error!(error = %err, "Błąd wykonania usługi agent-service");
    }

    let _ = status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Stopped,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    });
}

fn run_agent_runtime(
    console_mode: bool,
    config_path: Option<PathBuf>,
    mut shutdown_rx: watch::Receiver<bool>,
    console_shutdown_tx: Option<watch::Sender<bool>>,
) -> anyhow::Result<()> {
    let cfg = LoadedConfig::load(config_path.as_deref(), console_mode)?;
    info!(
        config = %cfg.path.display(),
        station_id = %cfg.station_id,
        station_name = %cfg.station_name,
        "Inicjalizacja środowiska uruchomieniowego agenta"
    );
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(4)
        .thread_stack_size(1024 * 1024)
        .enable_all()
        .build()
        .context("Nie udało się zainicjalizować runtime Tokio")?;

    rt.block_on(async move {
        if let Some(ctrl_tx) = console_shutdown_tx {
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    info!("Otrzymano Ctrl+C — zamykanie agenta...");
                    let _ = ctrl_tx.send(true);
                }
            });
        }

        let shared_secret = Arc::new(RwLock::new(generate_random_hex(32)));
        let (pipe_req_tx, pipe_req_rx) = mpsc::channel::<PipeRequest>(128);
        let (voice_pipe_tx, voice_pipe_rx) = mpsc::channel::<PipeRequest>(12);
        let (pipe_evt_tx, pipe_evt_rx) = mpsc::channel::<PipeEvent>(128);
        let (focus_frames_tx, focus_frames_rx) = mpsc::channel::<PipeResponse>(6);
        let focus_mode_active = Arc::new(AtomicBool::new(false));
        let (demo_tiles_tx, demo_tiles_rx) = mpsc::channel::<Vec<u8>>(32);
        let latest_frame = Arc::new(LatestSlot::new());
        let latest_mouse = Arc::new(LatestSlot::new());
        let latest_demo_frame = Arc::new(LatestSlot::new());
        let latest_demo_cursor = Arc::new(LatestSlot::new());
        let helper_last_seen_ms = Arc::new(AtomicU64::new(0));

        let pipe_server_handle = tokio::spawn(run_pipe_server_loop(
            shared_secret.clone(),
            pipe_req_rx,
            voice_pipe_rx,
            pipe_evt_tx,
            latest_frame.clone(),
            focus_frames_tx,
            focus_mode_active.clone(),
            latest_mouse.clone(),
            latest_demo_frame.clone(),
            demo_tiles_rx,
            latest_demo_cursor.clone(),
            helper_last_seen_ms.clone(),
        ));

        let monitor_shutdown = shutdown_rx.clone();
        let monitor_pipe_tx = pipe_req_tx.clone();
        let helper_monitor_handle = tokio::spawn(run_session_helper_monitor(
            console_mode,
            shared_secret,
            monitor_pipe_tx,
            helper_last_seen_ms,
            monitor_shutdown,
        ));

        let ws_shutdown = shutdown_rx.clone();
        let ws_pipe_tx = pipe_req_tx.clone();
        let ws_handle = tokio::spawn(run_ws_client_loop(
            cfg,
            ws_pipe_tx,
            voice_pipe_tx,
            pipe_evt_rx,
            latest_frame,
            focus_frames_rx,
            focus_mode_active,
            latest_mouse,
            latest_demo_frame,
            demo_tiles_tx,
            latest_demo_cursor,
            ws_shutdown,
        ));

        if !console_mode {
            tablica_agent::service::personalization_policy::enforce_fast_online_personalization_if_locked();
            let active_cb = tablica_agent::service::content_blocker::is_content_block_active();
            tablica_agent::service::file_lock_policy::set_tablica_policy_dword("ContentBlockLocked", active_cb);
            let active_fl = tablica_agent::service::file_lock_policy::is_file_lock_active();
            tablica_agent::service::file_lock_policy::set_tablica_policy_dword("FileOpsLocked", active_fl);
            tokio::task::spawn_blocking(
                tablica_agent::service::self_installer::ensure_runtime_maintenance_best_effort,
            );
            tablica_agent::service::file_lock_policy::spawn_file_lock_watcher(shutdown_rx.clone());
        }

        while !*shutdown_rx.borrow() {
            if shutdown_rx.changed().await.is_err() {
                break;
            }
        }

        let _ = pipe_req_tx.send(PipeRequest::ShutdownHelper).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        ws_handle.abort();
        helper_monitor_handle.abort();
        pipe_server_handle.abort();
        Ok(())
    })
}

/// Nadzoruje aktywną sesję konsoli Windows i utrzymuje działający proces `tablica-agent-helper.exe`.
async fn run_session_helper_monitor(
    console_mode: bool,
    shared_secret: Arc<RwLock<String>>,
    pipe_tx: mpsc::Sender<PipeRequest>,
    helper_last_seen_ms: Arc<AtomicU64>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    const HELPER_HEARTBEAT_TIMEOUT_MS: u64 = 30_000;
    let helper_exe = resolve_helper_executable();
    let mut current_helper: Option<HelperProcessHandle> = None;
    let mut helper_started_ms: u64 = 0;
    let mut tick_count: u64 = 0;

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let now_ms = current_epoch_ms();
        let active_sid = get_active_console_session_id();

        let needs_restart = match (&mut current_helper, active_sid) {
            (Some(handle), Some(sid)) => {
                if handle.session_id() != sid {
                    info!(
                        old_session = handle.session_id(),
                        new_session = sid,
                        "Wykryto zmianę sesji konsoli — restart helpera"
                    );
                    true
                } else if !handle.is_alive() {
                    warn!(
                        pid = handle.pid(),
                        "Proces helpera zakończył się — ponowne uruchomienie"
                    );
                    true
                } else if now_ms.saturating_sub(helper_started_ms) > HELPER_HEARTBEAT_TIMEOUT_MS
                    && now_ms.saturating_sub(helper_last_seen_ms.load(Ordering::Relaxed))
                        > HELPER_HEARTBEAT_TIMEOUT_MS
                {
                    warn!(
                        pid = handle.pid(),
                        "Brak odpowiedzi z potoku helpera przez >30s — restart awaryjny"
                    );
                    true
                } else {
                    false
                }
            }
            (Some(_), None) => true,
            (None, Some(_)) => true,
            (None, None) => false,
        };

        if needs_restart {
            if let Some(mut old) = current_helper.take() {
                let _ = pipe_tx.send(PipeRequest::ShutdownHelper).await;
                tokio::time::sleep(Duration::from_millis(250)).await;
                old.terminate();
            }

            if let Some(sid) = active_sid {
                // Uruchamiamy helpera jeśli w sesji jest zalogowany użytkownik lub w trybie --console.
                let logged_user = query_session_username(sid);
                if logged_user.is_some() || console_mode {
                    let new_secret = generate_random_hex(32);
                    {
                        let mut guard = shared_secret.write().await;
                        *guard = new_secret.clone();
                    }
                    let exe_clone = helper_exe.clone();
                    let spawn_res = tokio::task::spawn_blocking(move || {
                        spawn_helper_in_session(&exe_clone, sid, &new_secret, console_mode)
                    })
                    .await;

                    match spawn_res {
                        Ok(Ok(handle)) => {
                            helper_started_ms = current_epoch_ms();
                            helper_last_seen_ms.store(helper_started_ms, Ordering::Relaxed);
                            current_helper = Some(handle);
                        }
                        Ok(Err(err)) => {
                            warn!(session_id = sid, error = %err, "Nie udało się uruchomić helpera w sesji");
                        }
                        Err(err) => {
                            warn!(error = %err, "Błąd wątku uruchamiania helpera");
                        }
                    }
                }
            }
        }

        tick_count = tick_count.wrapping_add(1);
        if tick_count.is_multiple_of(15)
            && tablica_agent::service::content_blocker::is_content_block_active()
        {
            let _ = tokio::task::spawn_blocking(
                tablica_agent::service::content_blocker::enforce_games_block_if_active,
            )
            .await;
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(2000)) => {}
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }

    if let Some(mut handle) = current_helper.take() {
        let _ = pipe_tx.send(PipeRequest::ShutdownHelper).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        handle.terminate();
    }
}
