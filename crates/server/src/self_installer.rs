use anyhow::{anyhow, Context, Result};
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tablica_protocol::embedded_config::append_embedded_config;
use tablica_protocol::model::AgentConfig;
use tablica_protocol::win_installer::{
    copy_file_resilient, InstallerProgressWindow, SingleInstanceGuard,
};
use tracing::{info, warn};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, TerminateProcess, WaitForSingleObject,
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, SHGetKnownFolderPath, ShellExecuteW,
    ShellLink, KNOWN_FOLDER_FLAG,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, SW_SHOWNORMAL,
};

use crate::autostart;
use tablica_server::config::load_or_init_config;
use tablica_server::discovery::detect_network_info;
use tablica_server::tls::load_or_init_tls;

const UNINSTALL_REG_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\TablicaNauczyciel";
const APP_DISPLAY_NAME: &str = "Tablica Nauczyciel";
const START_MENU_SHORTCUT_NAME: &str = "Tablica Nauczyciel.lnk";
const START_MENU_UNINSTALL_NAME: &str = "Odinstaluj Tablica Nauczyciel.lnk";

#[derive(Debug, Default, Clone)]
pub struct TeacherInstallOpts {
    pub silent: bool,
    pub no_elevate: bool,
    pub install_dir: Option<PathBuf>,
    pub desktop_dir: Option<PathBuf>,
    pub startmenu_dir: Option<PathBuf>,
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Uchwyt jest własnością struktury i zwalniany dokładnie raz.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct OwnedRegKey(HKEY);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Klucz pochodzi z `RegCreateKeyExW` i zwalniany jest raz.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn encode_utf16_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn encode_utf16_nul_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// Sprawdza, czy nazwa pliku wykonywalnego sugeruje tryb instalatora (`*instalator*` / `*installer*` / `*setup*`).
pub fn is_installer_filename(exe_path: &Path) -> bool {
    let Some(stem) = exe_path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = stem.to_ascii_lowercase();
    lower.contains("instalator") || lower.contains("installer") || lower.contains("setup")
}

/// Sprawdza, czy bieżący proces ma podniesione uprawnienia Administratora (UAC).
pub fn is_elevated() -> bool {
    let mut raw_token = HANDLE::default();
    // SAFETY: `GetCurrentProcess()` zwraca ważny pseudouchwyt bieżącego procesu.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }.is_ok();
    if !ok {
        return false;
    }
    let token = OwnedHandle(raw_token);
    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len = 0u32;
    let size = u32::try_from(std::mem::size_of::<TOKEN_ELEVATION>()).unwrap_or(4);

    // SAFETY: `token.0` jest otwartym uchwytem z prawem `TOKEN_QUERY`, a `elevation` ma poprawny rozmiar.
    let info_ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
            size,
            &mut ret_len,
        )
    }
    .is_ok();

    info_ok && elevation.TokenIsElevated != 0
}

pub fn show_message_box(title: &str, text: &str, is_error: bool) {
    let title_w = encode_utf16_nul(title);
    let text_w = encode_utf16_nul(text);
    let flags = MB_OK
        | if is_error {
            MB_ICONERROR
        } else {
            MB_ICONINFORMATION
        };
    // SAFETY: Oba łańcuchy UTF-16 kończą się znakiem NUL i pozostają ważne w trakcie `MessageBoxW`.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(text_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            flags,
        );
    }
}

pub fn quote_windows_args<I, S>(args: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut parts = Vec::new();
    for raw in args {
        let s = raw.as_ref();
        if s.is_empty() || s.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
            let mut quoted = String::with_capacity(s.len() + 2);
            quoted.push('"');
            for ch in s.chars() {
                if ch == '"' {
                    quoted.push('\\');
                }
                quoted.push(ch);
            }
            quoted.push('"');
            parts.push(quoted);
        } else {
            parts.push(s.to_string());
        }
    }
    parts.join(" ")
}

fn relaunch_elevated(args: &str) -> Result<()> {
    let exe = std::env::current_exe().context("Nie można ustalić ścieżki bieżącego EXE")?;
    let verb_w = encode_utf16_nul("runas");
    let exe_w = encode_utf16_nul(&exe.to_string_lossy());
    let params_w = encode_utf16_nul(args);
    let params_ptr = if args.trim().is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(params_w.as_ptr())
    };

    // SAFETY: Bufory UTF-16 są zakończone NUL i ważne przez czas wywołania `ShellExecuteW`.
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(exe_w.as_ptr()),
            params_ptr,
            None,
            SW_SHOWNORMAL,
        )
    };
    let code = res.0 as isize;
    if code <= 32 {
        return Err(anyhow!(
            "Podniesienie uprawnień (UAC) odrzucone lub niedostępne (kod {code})"
        ));
    }
    Ok(())
}

fn get_known_folder_path(folder_id: &windows::core::GUID) -> Option<PathBuf> {
    // SAFETY: `SHGetKnownFolderPath` alokuje ciąg UTF-16 przez allocator COM; zwalniamy go dokładnie raz w `CoTaskMemFree`.
    let pwstr = unsafe { SHGetKnownFolderPath(folder_id, KNOWN_FOLDER_FLAG(0), None) }.ok()?;
    let res = unsafe { pwstr.to_string() }.ok();
    // SAFETY: `pwstr` pochodzi bezpośrednio z `SHGetKnownFolderPath`.
    unsafe { CoTaskMemFree(Some(pwstr.as_ptr().cast())) };
    res.map(PathBuf::from).filter(|p| !p.as_os_str().is_empty())
}

fn resolve_special_folders() -> (PathBuf, PathBuf) {
    let desktop = get_known_folder_path(&FOLDERID_Desktop).unwrap_or_else(|| {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"))
            .join("Desktop")
    });
    let programs = get_known_folder_path(&FOLDERID_Programs).unwrap_or_else(|| {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public\AppData\Roaming"))
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
    });
    (desktop, programs)
}

fn default_install_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let p = PathBuf::from(local);
        if !p.as_os_str().is_empty() {
            return p.join("TablicaNauczyciel");
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let p = PathBuf::from(profile);
        if !p.as_os_str().is_empty() {
            return p.join("AppData").join("Local").join("TablicaNauczyciel");
        }
    }
    PathBuf::from(r"C:\TablicaNauczyciel")
}

fn paths_equivalent(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca.to_string_lossy()
        .eq_ignore_ascii_case(&cb.to_string_lossy())
}

fn terminate_other_teacher_processes() {
    let current_pid = std::process::id();
    // SAFETY: Snapshot listy procesów systemu Windows.
    let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    let Ok(snap_handle) = raw_snap else {
        return;
    };
    if snap_handle.is_invalid() {
        return;
    }
    let _snap = OwnedHandle(snap_handle);

    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).unwrap_or(568),
        ..Default::default()
    };

    // SAFETY: `entry.dwSize` jest poprawnie ustawione przed wywołaniem `Process32FirstW`.
    if unsafe { Process32FirstW(snap_handle, &mut entry) }.is_err() {
        return;
    }

    loop {
        if entry.th32ProcessID != current_pid && entry.th32ProcessID > 4 {
            let nul_pos = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..nul_pos]).to_ascii_lowercase();
            if name == "tablicanauczyciel.exe" || name == "tablicanauczyciel-instalator.exe" {
                // SAFETY: Zamykamy wyłącznie inne działające procesy serwera TablicaNauczyciel.
                if let Ok(proc_h) = unsafe {
                    OpenProcess(
                        PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
                        false,
                        entry.th32ProcessID,
                    )
                } {
                    let _proc = OwnedHandle(proc_h);
                    // SAFETY: `proc_h` otwarty z `PROCESS_TERMINATE | PROCESS_SYNCHRONIZE`.
                    unsafe {
                        let _ = TerminateProcess(proc_h, 0);
                        let _ = WaitForSingleObject(proc_h, 2500);
                    }
                }
            }
        }
        // SAFETY: Kontynuujemy iterację po snapshocie procesów.
        if unsafe { Process32NextW(snap_handle, &mut entry) }.is_err() {
            break;
        }
    }
}

fn copy_dir_if_missing(src: &Path, dst: &Path) -> Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dst)?;
    for entry_res in std::fs::read_dir(src)? {
        let entry = entry_res?;
        let file_type = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_if_missing(&from, &to)?;
        } else if file_type.is_file() && !to.exists() {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

struct ComApartmentGuard(bool);

impl ComApartmentGuard {
    fn init() -> Self {
        // SAFETY: Standardowa inicjalizacja STA COM w bieżącym wątku instalatora.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComApartmentGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Wywołane wyłącznie gdy odpowiadające `CoInitializeEx` zwróciło sukces (`S_OK` / `S_FALSE`).
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn create_windows_shortcut(
    lnk_path: &Path,
    target_exe: &Path,
    args: &str,
    work_dir: &Path,
    description: &str,
) -> Result<()> {
    if let Some(parent) = lnk_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let _com = ComApartmentGuard::init();
    let target_w = encode_utf16_nul(&target_exe.to_string_lossy());
    let args_w = encode_utf16_nul(args);
    let work_w = encode_utf16_nul(&work_dir.to_string_lossy());
    let desc_w = encode_utf16_nul(description);
    let lnk_w = encode_utf16_nul(&lnk_path.to_string_lossy());

    // SAFETY: Tworzymy natywny obiekt COM `ShellLink` i zapisujemy plik `.lnk` przez `IPersistFile`.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .context("Nie udało się utworzyć obiektu COM ShellLink")?;
        link.SetPath(PCWSTR(target_w.as_ptr()))
            .context("IShellLinkW::SetPath nie powiodło się")?;
        link.SetArguments(PCWSTR(args_w.as_ptr()))
            .context("IShellLinkW::SetArguments nie powiodło się")?;
        link.SetWorkingDirectory(PCWSTR(work_w.as_ptr()))
            .context("IShellLinkW::SetWorkingDirectory nie powiodło się")?;
        link.SetDescription(PCWSTR(desc_w.as_ptr()))
            .context("IShellLinkW::SetDescription nie powiodło się")?;
        link.SetIconLocation(PCWSTR(target_w.as_ptr()), 0)
            .context("IShellLinkW::SetIconLocation nie powiodło się")?;

        let persist: IPersistFile = link.cast().context("Rzutowanie na IPersistFile")?;
        persist
            .Save(PCWSTR(lnk_w.as_ptr()), true)
            .context("IPersistFile::Save nie powiodło się")?;
    }

    Ok(())
}

fn set_reg_sz(handle: HKEY, name: &str, value: &str) -> Result<()> {
    let name_w = encode_utf16_nul(name);
    let bytes = encode_utf16_nul_bytes(value);
    // SAFETY: `handle` ma prawo `KEY_WRITE`, a `name_w` i `bytes` są poprawnymi danymi `REG_SZ`.
    let err = unsafe { RegSetValueExW(handle, PCWSTR(name_w.as_ptr()), 0, REG_SZ, Some(&bytes)) };
    if err.0 != 0 {
        return Err(anyhow!(
            "RegSetValueExW({name}) zwróciło WIN32_ERROR({})",
            err.0
        ));
    }
    Ok(())
}

fn set_reg_dword(handle: HKEY, name: &str, value: u32) -> Result<()> {
    let name_w = encode_utf16_nul(name);
    let bytes = value.to_le_bytes();
    // SAFETY: `handle` ma prawo `KEY_WRITE`, a `bytes` to 4 bajty `REG_DWORD`.
    let err =
        unsafe { RegSetValueExW(handle, PCWSTR(name_w.as_ptr()), 0, REG_DWORD, Some(&bytes)) };
    if err.0 != 0 {
        return Err(anyhow!(
            "RegSetValueExW({name}) zwróciło WIN32_ERROR({})",
            err.0
        ));
    }
    Ok(())
}

pub fn build_uninstall_reg_values(
    install_dir: &Path,
    target_exe: &Path,
) -> Vec<(&'static str, String)> {
    vec![
        ("DisplayName", APP_DISPLAY_NAME.to_string()),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").to_string()),
        ("Publisher", "Tablica Lab RMM".to_string()),
        ("DisplayIcon", format!("{},0", target_exe.display())),
        (
            "InstallLocation",
            install_dir.to_string_lossy().into_owned(),
        ),
        (
            "UninstallString",
            format!("\"{}\" --uninstall", target_exe.display()),
        ),
        (
            "QuietUninstallString",
            format!("\"{}\" --uninstall --silent", target_exe.display()),
        ),
    ]
}

fn register_teacher_uninstall_entry(install_dir: &Path, target_exe: &Path) -> Result<()> {
    let subkey_w = encode_utf16_nul(UNINSTALL_REG_SUBKEY);
    let mut handle = HKEY::default();
    // SAFETY: Otwiera/tworzy klucz odinstalowania w gałęzi bieżącego użytkownika `HKCU`.
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut handle,
            None,
        )
    };
    if err.0 != 0 || handle.is_invalid() {
        return Err(anyhow!(
            "RegCreateKeyExW({UNINSTALL_REG_SUBKEY}) zwróciło WIN32_ERROR({})",
            err.0
        ));
    }
    let _key_guard = OwnedRegKey(handle);

    for (name, val) in build_uninstall_reg_values(install_dir, target_exe) {
        set_reg_sz(handle, name, &val)?;
    }
    set_reg_dword(handle, "NoModify", 1)?;
    set_reg_dword(handle, "NoRepair", 1)?;
    let size_kb = std::fs::metadata(target_exe)
        .map(|m| u32::try_from((m.len() / 1024).max(1)).unwrap_or(u32::MAX))
        .unwrap_or(12_000);
    set_reg_dword(handle, "EstimatedSize", size_kb)?;
    Ok(())
}

fn remove_teacher_uninstall_entry_best_effort() {
    let subkey_w = encode_utf16_nul(UNINSTALL_REG_SUBKEY);
    // SAFETY: Bezpieczne usunięcie gałęzi w `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall`.
    let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr())) };
}

fn configure_teacher_firewall_for_exe(target_exe: &Path, tls_port: u16, udp_port: u16) {
    let program_arg = format!("program={}", target_exe.display());
    for (rule_name, proto, port) in [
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
    ] {
        let name_arg = format!("name={rule_name}");
        let _ = Command::new("netsh.exe")
            .args(["advfirewall", "firewall", "delete", "rule", &name_arg])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output();

        let port_arg = format!("localport={port}");
        let _ = Command::new("netsh.exe")
            .args([
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &name_arg,
                "dir=in",
                "action=allow",
                &format!("protocol={proto}"),
                &port_arg,
                &program_arg,
                "enable=yes",
                "profile=any",
            ])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output();
    }
}

fn remove_teacher_firewall_rules_best_effort(tls_port: u16, udp_port: u16) {
    for rule_name in [
        format!("Tablica Nauczyciel (TCP {tls_port})"),
        format!("Tablica Nauczyciel (UDP {udp_port})"),
    ] {
        let _ = Command::new("netsh.exe")
            .args([
                "advfirewall",
                "firewall",
                "delete",
                "rule",
                &format!("name={rule_name}"),
            ])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output();
    }
}

fn add_defender_exclusion_best_effort(install_dir: &Path) {
    let _ = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "try { Add-MpPreference -ExclusionPath $env:TABLICA_DEF_DIR -ErrorAction Stop } catch {}",
        ])
        .env("TABLICA_DEF_DIR", install_dir.as_os_str())
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();
}

/// Instaluje `TablicaNauczyciel.exe` w `%LOCALAPPDATA%\TablicaNauczyciel`, tworzy skróty z ikoną,
/// rejestruje autostart i wpis w „Dodaj/usuń programy”. Działa także bez uprawnień Administratora.
pub fn run_teacher_install(opts: TeacherInstallOpts) -> Result<()> {
    let install_dir = opts.install_dir.clone().unwrap_or_else(default_install_dir);
    let (detected_desktop, detected_startmenu) =
        if opts.desktop_dir.is_none() || opts.startmenu_dir.is_none() {
            resolve_special_folders()
        } else {
            (PathBuf::new(), PathBuf::new())
        };
    let desktop_dir = opts.desktop_dir.clone().unwrap_or(detected_desktop);
    let startmenu_dir = opts.startmenu_dir.clone().unwrap_or(detected_startmenu);

    if !is_elevated() && !opts.no_elevate && !opts.silent {
        let passthrough = quote_windows_args([
            "--install".to_string(),
            "--no-elevate".to_string(),
            "--install-dir".to_string(),
            install_dir.to_string_lossy().into_owned(),
            "--desktop-dir".to_string(),
            desktop_dir.to_string_lossy().into_owned(),
            "--startmenu-dir".to_string(),
            startmenu_dir.to_string_lossy().into_owned(),
        ]);
        if relaunch_elevated(&passthrough).is_ok() {
            return Ok(());
        }
        info!("Kontynuacja instalacji TablicaNauczyciel w trybie zwykłego użytkownika (bez UAC)");
    }

    let Some(_single_guard) =
        SingleInstanceGuard::try_acquire("Local\\TablicaNauczycielInstaller_v1")
    else {
        if !opts.silent {
            show_message_box(
                "Tablica Nauczyciel",
                "Instalator Tablica Nauczyciel jest już uruchomiony.",
                false,
            );
        }
        return Ok(());
    };

    let mut progress = (!opts.silent).then(|| {
        InstallerProgressWindow::start(
            "Instalacja: Tablica Nauczyciel",
            "Zatrzymywanie poprzedniej wersji i przygotowanie folderu...",
            0x00EB_6325,
        )
    });
    if let Some(ref p) = progress {
        p.set_step(
            15,
            "Zatrzymywanie poprzedniej wersji i przygotowanie folderu...",
        );
    }

    let current_exe = std::env::current_exe().context("Brak ścieżki bieżącego pliku EXE")?;
    terminate_other_teacher_processes();
    std::thread::sleep(Duration::from_millis(350));

    std::fs::create_dir_all(&install_dir)
        .with_context(|| format!("Nie można utworzyć katalogu {}", install_dir.display()))?;

    if let Some(ref p) = progress {
        p.set_step(40, "Kopiowanie aplikacji Tablica Nauczyciel...");
    }
    let target_exe = install_dir.join("TablicaNauczyciel.exe");
    if !paths_equivalent(&current_exe, &target_exe) {
        copy_file_resilient(&current_exe, &target_exe).map_err(|e| anyhow!("{e}"))?;
    }

    let dst_data_dir = install_dir.join("data");
    if !dst_data_dir.join("server.toml").is_file() {
        if let Some(src_dir) = current_exe.parent() {
            let candidate_data = src_dir.join("data");
            if candidate_data.is_dir() && !paths_equivalent(&candidate_data, &dst_data_dir) {
                let _ = copy_dir_if_missing(&candidate_data, &dst_data_dir);
            }
        }
    }

    if let Some(ref p) = progress {
        p.set_step(
            65,
            "Konfiguracja certyfikatu TLS, Zapory i instalatora ucznia...",
        );
    }
    let loaded = load_or_init_config(&install_dir)?;
    let net_info = detect_network_info();
    if let Err(err) = load_or_init_tls(&loaded.paths, &net_info) {
        warn!(error = %err, "Nie udało się wstępnie zainicjalizować certyfikatu TLS podczas instalacji");
    }

    let elevated = is_elevated();
    if elevated {
        configure_teacher_firewall_for_exe(
            &target_exe,
            loaded.config.tls_port,
            loaded.config.udp_port,
        );
        add_defender_exclusion_best_effort(&install_dir);
    }

    let exported_student_installer = install_dir.join("TablicaUczen-Instalator.exe");
    if let Err(err) = export_paired_student_installer(&install_dir, &exported_student_installer) {
        warn!(error = %err, "Pominięto wstępny eksport instalatora ucznia");
    }

    if let Some(ref p) = progress {
        p.set_step(
            85,
            "Tworzenie skrótów na Pulpicie, w Menu Start i autostartu...",
        );
    }
    if let Err(err) = create_windows_shortcut(
        &desktop_dir.join(START_MENU_SHORTCUT_NAME),
        &target_exe,
        "",
        &install_dir,
        "Panel nauczyciela Tablica RMM",
    ) {
        warn!(error = %err, "Nie udało się utworzyć skrótu na pulpicie");
    }
    if let Err(err) = create_windows_shortcut(
        &startmenu_dir.join(START_MENU_SHORTCUT_NAME),
        &target_exe,
        "",
        &install_dir,
        "Panel nauczyciela Tablica RMM",
    ) {
        warn!(error = %err, "Nie udało się utworzyć skrótu w Menu Start");
    }
    if let Err(err) = create_windows_shortcut(
        &startmenu_dir.join(START_MENU_UNINSTALL_NAME),
        &target_exe,
        "--uninstall",
        &install_dir,
        "Odinstaluj Tablica Nauczyciel RMM",
    ) {
        warn!(error = %err, "Nie udało się utworzyć skrótu deinstalacji");
    }

    if let Err(err) = autostart::set_autostart_for_exe(&loaded.paths.data_dir, &target_exe, true) {
        warn!(error = %err, "Nie udało się zarejestrować autostartu");
    }
    if let Err(err) = register_teacher_uninstall_entry(&install_dir, &target_exe) {
        warn!(error = %err, "Nie udało się zarejestrować wpisu Dodaj/usuń programy");
    }

    if let Some(ref p) = progress {
        p.set_step(100, "Uruchamianie panelu Tablica Nauczyciel...");
    }
    if let Some(ref mut p) = progress {
        p.close();
    }

    if !opts.silent {
        let _ = Command::new(&target_exe)
            .current_dir(&install_dir)
            .env_remove("TABLICA_DATA_DIR")
            .creation_flags(CREATE_NEW_PROCESS_GROUP.0)
            .spawn();

        let fw_note = if elevated {
            "Zapora Windows została skonfigurowana automatycznie."
        } else {
            "Jeśli pojawi się okno Zapory Windows, kliknij „Zezwalaj na dostęp”, aby uczniowie mogli się połączyć."
        };
        show_message_box(
            "Tablica Nauczyciel — instalacja zakończona",
            &format!(
                "Gotowe! Program Tablica Nauczyciel został zainstalowany w:\n{}\n\n\
                 Dodano skrót na Pulpicie, w Menu Start oraz autostart po zalogowaniu.\n\
                 Gotowy instalator dla uczniów zapisano też jako:\n{}\n\
                 (lub pobierzesz go w panelu przyciskiem „+ Dodaj ucznia”).\n\n\
                 Panel otworzy się automatycznie w oknie aplikacji.\n\n{}",
                install_dir.display(),
                exported_student_installer.display(),
                fw_note
            ),
            false,
        );
    }

    Ok(())
}

/// Usuwa aplikację nauczyciela (`TablicaNauczyciel`), skróty, autostart oraz wpis z „Dodaj/usuń programy”.
pub fn run_teacher_uninstall(keep_data: bool, silent: bool) -> Result<()> {
    let install_dir = default_install_dir();
    let target_exe = install_dir.join("TablicaNauczyciel.exe");
    let (desktop_dir, startmenu_dir) = resolve_special_folders();

    terminate_other_teacher_processes();
    std::thread::sleep(Duration::from_millis(300));

    let _ = std::fs::remove_file(desktop_dir.join(START_MENU_SHORTCUT_NAME));
    let _ = std::fs::remove_file(startmenu_dir.join(START_MENU_SHORTCUT_NAME));
    let _ = std::fs::remove_file(startmenu_dir.join(START_MENU_UNINSTALL_NAME));

    let _ = autostart::set_autostart_for_exe(&install_dir.join("data"), &target_exe, false);
    remove_teacher_uninstall_entry_best_effort();
    if let Ok(loaded) = load_or_init_config(&install_dir) {
        remove_teacher_firewall_rules_best_effort(loaded.config.tls_port, loaded.config.udp_port);
    } else {
        remove_teacher_firewall_rules_best_effort(
            tablica_protocol::DEFAULT_TLS_PORT,
            tablica_protocol::DEFAULT_UDP_PORT,
        );
    }

    if install_dir.exists() {
        let cmd_str = if keep_data {
            format!(
                "ping -n 3 127.0.0.1 >nul & del /f /q \"{}\"",
                target_exe.display()
            )
        } else {
            format!(
                "ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"",
                install_dir.display()
            )
        };
        let _ = Command::new("cmd.exe")
            .args(["/C", &cmd_str])
            .creation_flags((CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP).0)
            .spawn();
    }

    if !silent {
        show_message_box(
            "Tablica Nauczyciel",
            "Program Tablica Nauczyciel został odinstalowany z tego komputera.",
            false,
        );
    }
    Ok(())
}

/// Generuje gotowy instalator uczniowski (`TablicaUczen-Instalator.exe`) z wbudowaną konfiguracją
/// aktywnego serwera nauczyciela (`TABCFG01`: PSK + cert_sha256 + IP LAN/Tailscale + UDP).
pub fn export_paired_student_installer(base_dir: &Path, output_path: &Path) -> Result<()> {
    let loaded = load_or_init_config(base_dir)?;
    let net_info = detect_network_info();
    let tls_materials = load_or_init_tls(&loaded.paths, &net_info)?;

    let mut server_addrs = Vec::new();
    for ip in net_info.lan_ips.into_iter().chain(net_info.tailscale_ips) {
        if !server_addrs.contains(&ip) {
            server_addrs.push(ip);
        }
    }

    let agent_cfg = AgentConfig {
        station_name: String::new(),
        server_addrs,
        server_port: loaded.config.tls_port,
        udp_port: loaded.config.udp_port,
        psk: loaded.config.psk,
        cert_sha256: tls_materials.cert_sha256,
        unlock_pin_hash: String::new(),
        allow_udp_discovery: true,
    };

    let base_bytes = loaded
        .paths
        .load_student_agent_bytes()
        .ok_or_else(|| anyhow!("Brak bazowej binarki TablicaUczen.exe w zasobach serwera"))?;
    let bundled = append_embedded_config(&base_bytes, &agent_cfg)?;

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(output_path, bundled)
        .with_context(|| format!("Nie można zapisać {}", output_path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_installer_filenames_case_insensitively() {
        assert!(is_installer_filename(Path::new(
            r"C:\Downloads\TablicaNauczyciel-Instalator.exe"
        )));
        assert!(is_installer_filename(Path::new(
            "TablicaNauczyciel-Instalator (2).exe"
        )));
        assert!(is_installer_filename(Path::new("Tablica-Setup-v2.5.exe")));
        assert!(!is_installer_filename(Path::new(
            r"C:\Users\Damian\AppData\Local\TablicaNauczyciel\TablicaNauczyciel.exe"
        )));
    }

    #[test]
    fn creates_valid_windows_lnk_shortcut_via_com() {
        let tmp_dir = std::env::temp_dir().join(format!("tablica_lnk_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).expect("mkdir");

        let lnk = tmp_dir.join("Tablica Nauczyciel.lnk");
        let target = std::env::current_exe().expect("current_exe");
        create_windows_shortcut(
            &lnk,
            &target,
            "--no-browser",
            &tmp_dir,
            "Test skrótu COM Tablica",
        )
        .expect("create shortcut");

        let meta = std::fs::metadata(&lnk).expect("lnk metadata");
        assert!(meta.is_file());
        assert!(meta.len() > 100);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn builds_expected_uninstall_registry_entries() {
        let dir = Path::new(r"C:\Users\Jan\AppData\Local\TablicaNauczyciel");
        let exe = Path::new(r"C:\Users\Jan\AppData\Local\TablicaNauczyciel\TablicaNauczyciel.exe");
        let pairs = build_uninstall_reg_values(dir, exe);
        assert!(pairs
            .iter()
            .any(|(k, v)| *k == "DisplayName" && v == "Tablica Nauczyciel"));
        assert!(pairs
            .iter()
            .any(|(k, v)| *k == "DisplayIcon" && v.ends_with(",0")));
        assert!(pairs
            .iter()
            .any(|(k, v)| *k == "UninstallString" && v.contains("--uninstall")));
    }
}
