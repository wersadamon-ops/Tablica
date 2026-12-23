#![cfg_attr(not(test), windows_subsystem = "windows")]

use anyhow::{Context, Result};
use axum::extract::ConnectInfo;
use axum::Router;
use hyper::body::Incoming;
use hyper::service::{service_fn, Service as HyperService};
use hyper::Request;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use tokio_rustls::TlsAcceptor;
use tracing_subscriber::fmt::writer::MakeWriterExt;

const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

mod autostart;
mod self_installer;
mod teacher_sidebar;
mod tray;

use tablica_server::config::{load_or_init_config, log_initial_setup_banner};
use tablica_server::discovery::{detect_network_info, detect_teacher_host, run_udp_discovery_loop};
use tablica_server::routes::build_router;
use tablica_server::state::AppState;
use tablica_server::tls::load_or_init_tls;

fn make_hyper_service(
    router: Router,
    peer_addr: SocketAddr,
) -> impl HyperService<
    Request<Incoming>,
    Response = axum::response::Response,
    Error = Infallible,
    Future = impl Future<Output = Result<axum::response::Response, Infallible>> + Send,
> {
    service_fn(move |mut req: Request<Incoming>| {
        let router = router.clone();
        async move {
            req.extensions_mut().insert(ConnectInfo(peer_addr));
            let mapped = req.map(axum::body::Body::new);
            let hyper_svc = TowerToHyperService::new(router);
            hyper_svc.call(mapped).await
        }
    })
}

async fn run_https_server(listener: TcpListener, acceptor: TlsAcceptor, router: Router) {
    loop {
        let (tcp_stream, peer_addr) = match listener.accept().await {
            Ok(conn) => conn,
            Err(err) => {
                tracing::warn!(error = %err, "Błąd accept() na serwerze HTTPS/WSS");
                continue;
            }
        };
        let _ = tcp_stream.set_nodelay(true);
        let acceptor = acceptor.clone();
        let router = router.clone();

        tokio::spawn(async move {
            let tls_stream = match acceptor.accept(tcp_stream).await {
                Ok(s) => s,
                Err(err) => {
                    tracing::debug!(%peer_addr, error = %err, "Nieudany handshake TLS");
                    return;
                }
            };
            let io = TokioIo::new(tls_stream);
            let svc = make_hyper_service(router, peer_addr);
            if let Err(err) = Builder::new(TokioExecutor::new())
                .serve_connection_with_upgrades(io, svc)
                .await
            {
                tracing::debug!(%peer_addr, error = %err, "Zakończono połączenie HTTPS");
            }
        });
    }
}

async fn run_local_http_server(listener: TcpListener, router: Router) {
    loop {
        let (tcp_stream, peer_addr) = match listener.accept().await {
            Ok(conn) => conn,
            Err(err) => {
                tracing::warn!(error = %err, "Błąd accept() na lokalnym HTTP UI");
                continue;
            }
        };
        let _ = tcp_stream.set_nodelay(true);
        let router = router.clone();

        tokio::spawn(async move {
            let io = TokioIo::new(tcp_stream);
            let svc = make_hyper_service(router, peer_addr);
            if let Err(err) = Builder::new(TokioExecutor::new())
                .serve_connection_with_upgrades(io, svc)
                .await
            {
                tracing::debug!(%peer_addr, error = %err, "Zakończono połączenie lokalnego HTTP UI");
            }
        });
    }
}

fn has_flag_or_env(flag: &str, env_var: &str) -> bool {
    if std::env::args_os().skip(1).any(|a| a == flag) {
        return true;
    }
    match std::env::var(env_var) {
        Ok(val) => {
            let clean = val.trim();
            clean == "1" || clean.eq_ignore_ascii_case("true")
        }
        Err(_) => false,
    }
}

fn ensure_teacher_firewall_rules(tls_port: u16, udp_port: u16) {
    let exe_str = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "TablicaNauczyciel.exe".to_string());
    let rules = [
        (
            format!("Tablica Nauczyciel (TCP {tls_port})"),
            "TCP",
            tls_port,
        ),
        (
            format!("Tablica Nauczyciel (UDP {udp_port})"),
            "UDP",
            udp_port,
        ),
    ];

    let mut needs_admin_hint = false;
    for (rule_name, proto, port) in rules {
        let show_res = Command::new("netsh.exe")
            .args([
                "advfirewall",
                "firewall",
                "show",
                "rule",
                &format!("name={rule_name}"),
            ])
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .output();

        if let Ok(out) = show_res {
            if out.status.success() {
                continue;
            }
        }

        let add_res = Command::new("netsh.exe")
            .args([
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name={rule_name}"),
                "dir=in",
                "action=allow",
                &format!("protocol={proto}"),
                &format!("localport={port}"),
                &format!("program={exe_str}"),
                "enable=yes",
                "profile=any",
            ])
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .output();

        match add_res {
            Ok(out) if out.status.success() => {
                tracing::info!(
                    rule = %rule_name,
                    port,
                    proto,
                    "Dodano regułę Zapory Windows (profile=any)"
                );
            }
            _ => {
                needs_admin_hint = true;
            }
        }
    }

    if needs_admin_hint {
        tracing::warn!(
            tls_port,
            udp_port,
            "Brak uprawnień do automatycznego dodania reguł Zapory Windows (uruchom raz jako Administrator)"
        );
        println!(
            "Uwaga: uruchom TablicaNauczyciel.exe raz jako Administrator, aby automatycznie odblokowac porty TCP {tls_port} i UDP {udp_port} w Zaporze Windows (profil Prywatny i Publiczny)."
        );
    }
}

fn build_app_window_args(url: &str) -> [String; 2] {
    [format!("--app={url}"), "--new-window".to_string()]
}

fn open_ui_browser_tab(url: &str) {
    let _ = Command::new("cmd.exe")
        .args(["/C", "start", "", url])
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .spawn();
}

fn open_ui_app_window(url: &str) {
    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ];
    if let Some(browser_exe) = candidates.into_iter().find(|p| Path::new(p).is_file()) {
        if Command::new(browser_exe)
            .args(build_app_window_args(url))
            .spawn()
            .is_ok()
        {
            return;
        }
    }

    open_ui_browser_tab(url);
}

fn open_ui_window_now(url: &str) {
    if has_flag_or_env("--browser-tab", "TABLICA_BROWSER_TAB") {
        open_ui_browser_tab(url);
    } else {
        open_ui_app_window(url);
    }
}

async fn is_local_ui_already_running(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    matches!(
        tokio::time::timeout(
            std::time::Duration::from_millis(250),
            tokio::net::TcpStream::connect(addr),
        )
        .await,
        Ok(Ok(_))
    )
}

fn spawn_open_browser(url: String) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        open_ui_window_now(&url);
    });
}

async fn run_server() -> Result<()> {
    // SAFETY: Jednorazowe włączenie świadomości DPI dla poprawnego zrzutu fizycznego ekranu w trybie Demo.
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetProcessDPIAware();
    }

    if let Err(err) = rustls::crypto::ring::default_provider().install_default() {
        tracing::debug!("Provider kryptograficzny rustls już zainstalowany: {err:?}");
    }

    let base_dir = std::env::var_os("TABLICA_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    let loaded = load_or_init_config(&base_dir)?;

    if loaded.config.local_ui_port > 0
        && is_local_ui_already_running(loaded.config.local_ui_port).await
    {
        let ui_url = format!("http://127.0.0.1:{}", loaded.config.local_ui_port);
        if !has_flag_or_env("--no-browser", "TABLICA_NO_BROWSER") {
            open_ui_window_now(&ui_url);
        }
        println!("TablicaNauczyciel juz dziala — otwarto panel: {ui_url}");
        return Ok(());
    }

    tablica_protocol::cleanup_old_logs(&loaded.paths.logs_dir, 14);
    let file_appender = tracing_appender::rolling::daily(&loaded.paths.logs_dir, "server.log");
    let (non_blocking, _log_guard) = tracing_appender::non_blocking(file_appender);
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    let init_res = if std::env::var("TABLICA_LOG_STDOUT").as_deref() == Ok("1") {
        let combined_writer = non_blocking.and(std::io::stdout);
        tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .with_writer(combined_writer)
            .with_ansi(false)
            .try_init()
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .with_writer(non_blocking)
            .with_ansi(false)
            .try_init()
    };
    if let Err(err) = init_res {
        eprintln!("Ostrzeżenie inicjalizacji loggera: {err}");
    }

    log_initial_setup_banner(&loaded);

    if !has_flag_or_env("--no-autostart", "TABLICA_NO_AUTOSTART")
        && !has_flag_or_env("--no-tray", "TABLICA_NO_TRAY")
    {
        autostart::ensure_autostart_on_boot(&loaded.paths.data_dir);
    }

    let net_info = tokio::task::spawn_blocking(detect_network_info)
        .await
        .unwrap_or_default();
    let teacher_host = detect_teacher_host();
    let tls_materials = load_or_init_tls(&loaded.paths, &net_info)?;

    let tls_port = loaded.config.tls_port;
    let local_ui_port = loaded.config.local_ui_port;
    let udp_port = loaded.config.udp_port;
    let listen_addr = loaded.config.listen_addr.clone();
    let cert_sha256 = tls_materials.cert_sha256.clone();

    let app_state = Arc::new(RwLock::new(AppState::new(
        loaded.config,
        loaded.paths,
        cert_sha256.clone(),
        teacher_host.clone(),
    )?));

    let router = build_router(app_state.clone());

    let udp_sha = cert_sha256.clone();
    let udp_host = teacher_host.clone();
    tokio::spawn(async move {
        if let Err(err) = run_udp_discovery_loop(udp_port, tls_port, udp_sha, udp_host).await {
            tracing::error!(error = %err, "Pętla UDP Discovery zakończyła działanie");
        }
    });

    let mut tray_ui_url: Option<String> = None;
    if local_ui_port > 0 {
        let local_bind = format!("127.0.0.1:{local_ui_port}");
        match TcpListener::bind(&local_bind).await {
            Ok(local_listener) => {
                let ui_url = format!("http://127.0.0.1:{local_ui_port}");
                tray_ui_url = Some(ui_url.clone());
                tracing::info!(
                    url = %ui_url,
                    "Uruchomiono lokalny panel HTTP nauczyciela (loopback)"
                );
                println!("Panel nauczyciela: {ui_url}");
                let local_router = router.clone();
                tokio::spawn(async move {
                    run_local_http_server(local_listener, local_router).await;
                });
                if !has_flag_or_env("--no-browser", "TABLICA_NO_BROWSER") {
                    spawn_open_browser(ui_url);
                }
            }
            Err(err) => {
                tracing::warn!(
                    addr = %local_bind,
                    error = %err,
                    "Nie udało się uruchomić lokalnego HTTP UI — dostęp możliwy nadal przez HTTPS"
                );
            }
        }
    }

    if !has_flag_or_env("--no-firewall", "TABLICA_NO_FIREWALL") {
        tokio::task::spawn_blocking(move || ensure_teacher_firewall_rules(tls_port, udp_port));
    }

    let https_bind = format!("{listen_addr}:{tls_port}");
    let https_listener = TcpListener::bind(&https_bind)
        .await
        .with_context(|| format!("Nie można uruchomić serwera HTTPS/WSS na {https_bind}"))?;
    let tls_acceptor = TlsAcceptor::from(tls_materials.server_config);

    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    app_state.write().await.shutdown_tx = Some(shutdown_tx.clone());
    tablica_server::self_updater::spawn_background_self_update_check(app_state.clone());
    let sidebar_ui_url = tray_ui_url
        .clone()
        .unwrap_or_else(|| format!("https://127.0.0.1:{tls_port}"));
    let tray_handle = if !has_flag_or_env("--no-tray", "TABLICA_NO_TRAY") {
        let callbacks = tray::TrayCallbacks {
            ui_url: sidebar_ui_url.clone(),
            data_dir: base_dir.clone(),
            open_app_window: Arc::new(open_ui_app_window),
            open_browser_tab: Arc::new(open_ui_browser_tab),
        };
        match tray::TrayHandle::start(callbacks, shutdown_tx.clone()) {
            Ok(handle) => Some(handle),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "Nie udało się uruchomić ikony System Tray — serwer działa nadal w tle"
                );
                None
            }
        }
    } else {
        None
    };

    let teacher_sidebar_handle = if !has_flag_or_env("--no-tray", "TABLICA_NO_TRAY")
        && !has_flag_or_env("--no-sidebar", "TABLICA_NO_SIDEBAR")
    {
        let sb_state_lock = app_state.clone();
        let rt_handle = tokio::runtime::Handle::current();
        let url_app = sidebar_ui_url.clone();
        let url_browser = sidebar_ui_url.clone();
        let callbacks = teacher_sidebar::TeacherSidebarCallbacks {
            open_app_window: Arc::new(move || open_ui_app_window(&url_app)),
            open_browser_tab: Arc::new(move || open_ui_browser_tab(&url_browser)),
            toggle_lock_all: Arc::new(move || {
                let st = sb_state_lock.clone();
                rt_handle.spawn(async move {
                    let cmds = {
                        let mut guard = st.write().await;
                        let online_ids: Vec<String> = guard
                            .agents
                            .iter()
                            .filter(|(_, a)| a.summary.online)
                            .map(|(id, _)| id.clone())
                            .collect();
                        let currently_all_locked = !online_ids.is_empty()
                            && online_ids.iter().all(|id| {
                                guard
                                    .agents
                                    .get(id)
                                    .map(|a| a.summary.locked)
                                    .unwrap_or(false)
                            });
                        let next_locked = !currently_all_locked;
                        let mut out = Vec::new();
                        for id in online_ids {
                            if let Some(agent) = guard.agents.get_mut(&id) {
                                agent.summary.locked = next_locked;
                                if let Some(tx) = agent.cmd_tx.clone() {
                                    out.push((
                                        tx,
                                        tablica_protocol::protocol::ServerCommand::SetLockScreen {
                                            active: next_locked,
                                            soft_pause: false,
                                            grace_secs: 0,
                                            message: if next_locked {
                                                "Uwaga — spójrz na tablicę.".to_string()
                                            } else {
                                                String::new()
                                            },
                                        },
                                    ));
                                }
                            }
                        }
                        out
                    };
                    if !cmds.is_empty() {
                        tablica_server::state::dispatch_commands(cmds).await;
                    }
                });
            }),
        };
        match teacher_sidebar::TeacherSidebarHandle::start(
            teacher_sidebar::TeacherSidebarSnapshot::default(),
            callbacks,
        ) {
            Ok(h) => {
                let handle = Arc::new(std::sync::Mutex::new(Some(h)));
                let poll_handle = Arc::clone(&handle);
                let poll_state = app_state.clone();
                let mut poll_shutdown = shutdown_tx.subscribe();
                tokio::spawn(async move {
                    let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
                    loop {
                        tokio::select! {
                            _ = interval.tick() => {
                                let snap = {
                                    let guard = poll_state.read().await;
                                    let online_agents: Vec<_> = guard
                                        .agents
                                        .values()
                                        .filter(|a| a.summary.online)
                                        .collect();
                                    let online_count = online_agents.len();
                                    let raised_hands_count = online_agents
                                        .iter()
                                        .filter(|a| a.summary.hand_raised)
                                        .count();
                                    let all_locked = online_count > 0
                                        && online_agents.iter().all(|a| a.summary.locked);
                                    teacher_sidebar::TeacherSidebarSnapshot {
                                        dark_mode: false,
                                        collapsed: false,
                                        hovered_slot: None,
                                        online_count,
                                        raised_hands_count,
                                        all_locked,
                                        demo_active: guard.demo_active,
                                    }
                                };
                                if let Ok(g) = poll_handle.lock() {
                                    if let Some(ref sb) = *g {
                                        sb.update_snapshot(snap);
                                    }
                                }
                            }
                            _ = poll_shutdown.changed() => break,
                        }
                    }
                });
                Some(handle)
            }
            Err(err) => {
                tracing::warn!(error = %err, "Nie udało się uruchomić sidebara nauczyciela");
                None
            }
        }
    } else {
        None
    };

    tracing::info!(
        addr = %https_bind,
        lan_ips = ?net_info.lan_ips,
        tailscale_ips = ?net_info.tailscale_ips,
        cert_sha256 = %cert_sha256,
        "Serwer Tablica RMM gotowy (HTTPS/WSS)"
    );

    tokio::select! {
        _ = run_https_server(https_listener, tls_acceptor, router) => {}
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("Otrzymano sygnał zamknięcia Ctrl+C — zamykanie serwera Tablica RMM");
        }
        _ = async {
            while !*shutdown_rx.borrow() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        } => {
            tracing::info!("Otrzymano żądanie zamknięcia z ikony System Tray — zamykanie serwera Tablica RMM");
        }
    }

    drop(shutdown_tx);
    if let Some(sb_arc) = teacher_sidebar_handle {
        if let Ok(mut g) = sb_arc.lock() {
            if let Some(mut sb) = g.take() {
                sb.shutdown();
            }
        }
    }
    if let Some(mut handle) = tray_handle {
        handle.shutdown();
    }

    Ok(())
}

struct CliArgs {
    install: bool,
    uninstall: bool,
    keep_data: bool,
    silent: bool,
    no_elevate: bool,
    no_install: bool,
    install_dir: Option<PathBuf>,
    desktop_dir: Option<PathBuf>,
    startmenu_dir: Option<PathBuf>,
    export_student_installer: Option<PathBuf>,
}

fn parse_cli_args() -> CliArgs {
    let mut cli = CliArgs {
        install: false,
        uninstall: false,
        keep_data: false,
        silent: false,
        no_elevate: false,
        no_install: false,
        install_dir: None,
        desktop_dir: None,
        startmenu_dir: None,
        export_student_installer: None,
    };
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let s = arg.to_string_lossy();
        match s.as_ref() {
            "--install" => cli.install = true,
            "--uninstall" => cli.uninstall = true,
            "--keep-data" => cli.keep_data = true,
            "--silent" => cli.silent = true,
            "--no-elevate" => cli.no_elevate = true,
            "--no-install" | "--portable" => cli.no_install = true,
            "--install-dir" => {
                if let Some(v) = args.next() {
                    cli.install_dir = Some(PathBuf::from(v));
                }
            }
            "--desktop-dir" => {
                if let Some(v) = args.next() {
                    cli.desktop_dir = Some(PathBuf::from(v));
                }
            }
            "--startmenu-dir" => {
                if let Some(v) = args.next() {
                    cli.startmenu_dir = Some(PathBuf::from(v));
                }
            }
            "--export-student-installer" => {
                if let Some(v) = args.next() {
                    cli.export_student_installer = Some(PathBuf::from(v));
                }
            }
            _ => {}
        }
    }
    cli
}

fn should_run_installer_mode(cli: &CliArgs, current_exe: Option<&Path>) -> bool {
    if cli.install {
        return true;
    }
    if cli.no_install || std::env::var_os("TABLICA_DATA_DIR").is_some() {
        return false;
    }
    current_exe
        .map(self_installer::is_installer_filename)
        .unwrap_or(false)
}

fn resolve_server_base_dir() -> PathBuf {
    std::env::var_os("TABLICA_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn main() -> Result<()> {
    let cli = parse_cli_args();

    if let Some(ref output_path) = cli.export_student_installer {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let base_dir = resolve_server_base_dir();
        return self_installer::export_paired_student_installer(&base_dir, output_path);
    }

    if cli.uninstall {
        if let Err(err) = self_installer::run_teacher_uninstall(cli.keep_data, cli.silent) {
            if !cli.silent {
                self_installer::show_message_box(
                    "Tablica Nauczyciel — błąd deinstalacji",
                    &format!("{err:#}"),
                    true,
                );
            }
            return Err(err);
        }
        return Ok(());
    }

    let current_exe = std::env::current_exe().ok();
    if should_run_installer_mode(&cli, current_exe.as_deref()) {
        let opts = self_installer::TeacherInstallOpts {
            silent: cli.silent,
            no_elevate: cli.no_elevate,
            install_dir: cli.install_dir,
            desktop_dir: cli.desktop_dir,
            startmenu_dir: cli.startmenu_dir,
        };
        if let Err(err) = self_installer::run_teacher_install(opts) {
            if !cli.silent {
                self_installer::show_message_box(
                    "Tablica Nauczyciel — błąd instalacji",
                    &format!("{err:#}"),
                    true,
                );
            }
            return Err(err);
        }
        return Ok(());
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(8)
        .enable_all()
        .build()
        .context("Nie można zainicjalizować środowiska Tokio")?;

    if let Err(err) = rt.block_on(run_server()) {
        tracing::error!(error = %err, "Krytyczny błąd uruchomienia TablicaNauczyciel");
        if !has_flag_or_env("--no-tray", "TABLICA_NO_TRAY") {
            tray::show_error_dialog(
                "Tablica Nauczyciel — błąd uruchomienia",
                &format!("{err:#}"),
            );
        }
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_mode_respects_filename_and_override_flags() {
        let mut cli = CliArgs {
            install: false,
            uninstall: false,
            keep_data: false,
            silent: false,
            no_elevate: false,
            no_install: false,
            install_dir: None,
            desktop_dir: None,
            startmenu_dir: None,
            export_student_installer: None,
        };
        let inst = Path::new(r"C:\Downloads\TablicaNauczyciel-Instalator.exe");
        let app = Path::new(r"C:\Users\Jan\AppData\Local\TablicaNauczyciel\TablicaNauczyciel.exe");

        assert!(should_run_installer_mode(&cli, Some(inst)));
        assert!(!should_run_installer_mode(&cli, Some(app)));

        cli.no_install = true;
        assert!(!should_run_installer_mode(&cli, Some(inst)));

        cli.install = true;
        assert!(should_run_installer_mode(&cli, Some(app)));
    }

    #[test]
    fn app_window_args_use_standalone_app_flag() {
        let args = build_app_window_args("http://127.0.0.1:4501");
        assert_eq!(args, ["--app=http://127.0.0.1:4501", "--new-window"]);
    }

    #[tokio::test]
    async fn detects_running_and_stopped_local_ui_port() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral loopback bind should succeed");
        let port = listener
            .local_addr()
            .expect("local_addr should succeed")
            .port();

        assert!(is_local_ui_already_running(port).await);

        drop(listener);
        assert!(!is_local_ui_already_running(port).await);
    }
}
