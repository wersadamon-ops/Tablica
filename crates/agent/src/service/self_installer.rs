use anyhow::{anyhow, Context};
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tablica_protocol::embedded_config::{extract_embedded_config, strip_embedded_config};
use tablica_protocol::model::AgentConfig;
use tablica_protocol::win_installer::{
    replace_file_resilient, InstallerProgressWindow, SingleInstanceGuard,
};
use tracing::{info, warn};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_LOCAL_MACHINE};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcessToken, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, SW_SHOWNORMAL,
};

use crate::service::config::SERVICE_NAME;
use crate::service::content_blocker::{
    apply_content_block, enforce_startup_content_block_if_locked, terminate_processes_by_names,
};
use crate::service::file_lock_policy::{
    apply_file_lock_policy, enforce_startup_file_lock_if_active,
};
use crate::service::personalization_policy::{
    apply_system_personalization_policy, enforce_startup_personalization_if_locked,
    restore_default_cursors_on_uninstall,
};

pub const INSTALL_DIR: &str = r"C:\Program Files\LabAgent";
pub const TARGET_EXE_NAME: &str = "TablicaUczen.exe";
pub const DATA_DIR: &str = r"C:\ProgramData\TablicaLabAgent";
pub const CONFIG_FILE_PATH: &str = r"C:\ProgramData\TablicaLabAgent\config.toml";
pub const WATCHDOG_TASK_NAME: &str = "TablicaLabAgentWatchdog";
const LEGACY_DATA_DIR: &str = r"C:\ProgramData\Tablica";
const UNINSTALL_REG_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\TablicaUczen";
const SERVICE_HARDENED_SDDL: &str =
    "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWLOCRRC;;;IU)";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InstallOverrides {
    pub server_addrs: Vec<String>,
    pub server_port: Option<u16>,
    pub udp_port: Option<u16>,
    pub psk: Option<String>,
    pub cert_sha256: Option<String>,
    pub station_name: Option<String>,
    pub unlock_pin_hash: Option<String>,
    pub disable_udp: bool,
}

impl InstallOverrides {
    pub fn has_any(&self) -> bool {
        !self.server_addrs.is_empty()
            || self.server_port.is_some()
            || self.udp_port.is_some()
            || self.psk.is_some()
            || self.cert_sha256.is_some()
            || self.station_name.is_some()
            || self.unlock_pin_hash.is_some()
            || self.disable_udp
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Uchwyt jest własnością tej struktury i zamykany dokładnie raz przy wyjściu z zakresu.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Sprawdza, czy bieżący proces posiada podniesione uprawnienia Administratora (UAC).
pub fn is_elevated() -> bool {
    let mut raw_token = HANDLE::default();
    // SAFETY: `GetCurrentProcess()` zwraca pseudouchwyt bieżącego procesu, a `raw_token` przyjmuje otwarty token.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }.is_ok();
    if !ok {
        return false;
    }
    let token = OwnedHandle(raw_token);
    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len = 0u32;
    let size = u32::try_from(std::mem::size_of::<TOKEN_ELEVATION>()).unwrap_or(4);

    // SAFETY: Przekazujemy ważny uchwyt tokena oraz wyzerowany bufor `TOKEN_ELEVATION` o dokładnym rozmiarze.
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

/// Ponownie uruchamia bieżący plik `.exe` z monitem UAC ("Uruchom jako administrator").
pub fn relaunch_elevated(args: &str) -> anyhow::Result<()> {
    let exe = std::env::current_exe().context("Nie można ustalić ścieżki bieżącego EXE")?;
    let verb_w = encode_utf16_nul("runas");
    let exe_w = encode_utf16_nul(&exe.to_string_lossy());
    let params_w = encode_utf16_nul(args);
    let params_ptr = if args.trim().is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(params_w.as_ptr())
    };

    // SAFETY: Wszystkie bufory UTF-16 pozostają ważne przez czas wywołania `ShellExecuteW`.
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
            "Nie udało się uzyskać uprawnień Administratora (ShellExecuteW kod {code})"
        ));
    }
    Ok(())
}

/// Wyświetla natywne okno komunikatu Windows (`MessageBoxW`).
pub fn show_message_box(title: &str, text: &str, is_error: bool) {
    let title_w = encode_utf16_nul(title);
    let text_w = encode_utf16_nul(text);
    let flags = MB_OK
        | if is_error {
            MB_ICONERROR
        } else {
            MB_ICONINFORMATION
        };
    // SAFETY: Wskaźniki UTF-16 wskazują poprawne łańcuchy zakończone znakiem NUL.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(text_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            flags,
        );
    }
}

/// Cytuje argumenty w bezpieczny sposób dla ponownego uruchomienia w systemie Windows.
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

/// Kończy inne działające instancje agenta/helpera (w tym stary `StudentAgent.exe`), bez własnego PID instalatora.
pub fn terminate_other_agent_processes() {
    let _ = terminate_processes_by_names(&[
        "tablicauczen.exe",
        "tablica-agent-service.exe",
        "tablica-agent-helper.exe",
        "studentagent.exe",
    ]);
}

fn cleanup_legacy_csharp_agent_best_effort() {
    let _ = Command::new("schtasks.exe")
        .args(["/Delete", "/TN", "TablicaStudentAgent", "/F"])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();

    for hive in [
        r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
    ] {
        let _ = Command::new("reg.exe")
            .args(["delete", hive, "/v", "TablicaStudentAgent", "/f"])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output();
    }

    if Path::new(LEGACY_DATA_DIR).exists() {
        let _ = std::fs::remove_dir_all(LEGACY_DATA_DIR);
    }
}

/// Buduje bezpieczny argument `binPath=` dla `sc.exe` z wewnętrznym cytowaniem ścieżki zawierającej spacje.
pub fn build_sc_bin_path_arg(exe_path: &Path) -> String {
    format!("binPath= \"\\\"{}\\\" --service\"", exe_path.display())
}

/// Sprawdza, czy bieżąca binarka ma doklejoną poprawną stopkę konfiguracyjną `TABCFG01`.
pub fn current_exe_has_embedded_config() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Ok(bytes) = std::fs::read(exe) else {
        return false;
    };
    matches!(extract_embedded_config(&bytes), Ok(Some(_)))
}

/// Sprawdza, czy nazwa uruchomionego pliku EXE sugeruje instalator (np. `TablicaUczen-Instalator.exe`).
pub fn current_exe_is_installer_name() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    is_installer_filename(&exe)
}

fn is_installer_filename(exe_path: &Path) -> bool {
    let Some(stem) = exe_path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = stem.to_ascii_lowercase();
    lower.contains("instalator") || lower.contains("installer") || lower.contains("setup")
}

fn remove_student_uninstall_entry_best_effort() {
    let subkey_w = encode_utf16_nul(UNINSTALL_REG_SUBKEY);
    // SAFETY: Bezpieczne usunięcie klucza odinstalowania `TablicaUczen` z `HKLM`, aby uczeń nie widział aplikacji na liście usuwania.
    let _ = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(subkey_w.as_ptr())) };
}

fn configure_service_dacl_best_effort() {
    let res = Command::new("sc.exe")
        .args(["sdset", SERVICE_NAME, SERVICE_HARDENED_SDDL])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();
    match res {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let detail = format!(
                "{} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            warn!(detail = %detail.trim(), "sc.exe sdset zwrócił ostrzeżenie");
        }
        Err(err) => {
            warn!(error = %err, "Nie można uruchomić sc.exe sdset");
        }
    }
}

fn load_existing_toml_config() -> Option<AgentConfig> {
    let raw = std::fs::read_to_string(CONFIG_FILE_PATH).ok()?;
    toml::from_str::<AgentConfig>(&raw).ok()
}

fn resolve_install_config(
    self_bytes: &[u8],
    overrides: &InstallOverrides,
) -> anyhow::Result<AgentConfig> {
    let embedded = extract_embedded_config(self_bytes)
        .map_err(|e| anyhow!("Wbudowana konfiguracja pliku EXE jest uszkodzona: {e}"))?;

    let mut cfg = embedded
        .or_else(load_existing_toml_config)
        .unwrap_or_default();

    if !overrides.server_addrs.is_empty() {
        cfg.server_addrs = overrides.server_addrs.clone();
    }
    if let Some(p) = overrides.server_port {
        cfg.server_port = p;
    }
    if let Some(udp) = overrides.udp_port {
        cfg.udp_port = udp;
    }
    if let Some(ref psk) = overrides.psk {
        cfg.psk = psk.trim().to_string();
    }
    if let Some(ref cert) = overrides.cert_sha256 {
        cfg.cert_sha256 = cert.trim().to_string();
    }
    if let Some(ref st) = overrides.station_name {
        cfg.station_name = st.trim().to_string();
    }
    if let Some(ref pin) = overrides.unlock_pin_hash {
        cfg.unlock_pin_hash = pin.trim().to_string();
    }
    if overrides.disable_udp {
        cfg.allow_udp_discovery = false;
    }

    cfg.cert_sha256 = cfg
        .cert_sha256
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | ':'))
        .collect::<String>()
        .to_ascii_lowercase();

    if !cfg.cert_sha256.is_empty()
        && (cfg.cert_sha256.len() != 64 || !cfg.cert_sha256.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(anyhow!(
            "Nieprawidłowy odcisk certyfikatu SHA-256 (wymagane 64 znaki hex)."
        ));
    }

    if cfg.psk.trim().is_empty() {
        return Err(anyhow!(
            "Brak danych parowania (klucz PSK) w tym pliku.\n\n\
            Pobierz gotowy plik TablicaUczen.exe bezpośrednio z panelu nauczyciela \
            (przycisk „+ Dodaj ucznia”), aby połączenie było automatyczne."
        ));
    }

    if cfg.station_name.trim().is_empty() {
        cfg.station_name = std::env::var("COMPUTERNAME").unwrap_or_default();
    }

    Ok(cfg)
}

fn stop_existing_service_best_effort() {
    let _ = Command::new("sc.exe")
        .args(["stop", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let Ok(out) = Command::new("sc.exe")
            .args(["query", SERVICE_NAME])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output()
        else {
            break;
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() || stdout.contains("STOPPED") {
            break;
        }
        std::thread::sleep(Duration::from_millis(350));
    }
}

fn configure_ntfs_acls() -> anyhow::Result<()> {
    let out_data = Command::new("icacls.exe")
        .args([
            DATA_DIR,
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-544:(OI)(CI)F",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .context("Nie można uruchomić icacls.exe dla C:\\ProgramData\\TablicaLabAgent")?;
    if !out_data.status.success() {
        let msg = String::from_utf8_lossy(&out_data.stderr);
        return Err(anyhow!("icacls dla {DATA_DIR} zwrócił błąd: {msg}"));
    }

    let out_bin = Command::new("icacls.exe")
        .args([
            INSTALL_DIR,
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-544:(OI)(CI)F",
            "*S-1-5-32-545:(OI)(CI)RX",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .context("Nie można uruchomić icacls.exe dla C:\\Program Files\\LabAgent")?;
    if !out_bin.status.success() {
        let msg = String::from_utf8_lossy(&out_bin.stderr);
        return Err(anyhow!("icacls dla {INSTALL_DIR} zwrócił błąd: {msg}"));
    }
    Ok(())
}

fn add_defender_exclusions_best_effort() {
    let script = format!(
        "try {{ Add-MpPreference -ExclusionPath '{INSTALL_DIR}','{DATA_DIR}' -ErrorAction Stop }} catch {{}}"
    );
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();
}

fn remove_firewall_rules_best_effort() {
    for rule_name in [
        "Tablica Lab Agent (Service Outbound)",
        "Tablica Lab Agent (UDP Discovery)",
        "Tablica Uczen Demo Relay (TCP 4502)",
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
    // Usuń też ewentualne starsze reguły z sufiksem portu (z wcześniejszych skryptów PS1).
    let _ = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-NetFirewallRule -DisplayName 'Tablica Lab Agent*' -ErrorAction SilentlyContinue | Remove-NetFirewallRule -ErrorAction SilentlyContinue",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();
}

/// Dodaje regułę Zapory Windows zezwalającą na przychodzący ruch TCP 4502 (Demo Relay)
/// dla wskazanego lub zainstalowanego pliku `TablicaUczen.exe`.
pub fn ensure_agent_relay_firewall_rule_best_effort(exe_override: Option<&Path>) {
    let exe_path = exe_override
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from(INSTALL_DIR).join(TARGET_EXE_NAME));
    let program_arg = format!("program={}", exe_path.display());
    let rule_name = format!(
        "Tablica Uczen Demo Relay (TCP {})",
        tablica_protocol::DEFAULT_DEMO_RELAY_PORT
    );
    let show_ok = Command::new("netsh.exe")
        .args([
            "advfirewall",
            "firewall",
            "show",
            "rule",
            &format!("name={rule_name}"),
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if show_ok {
        return;
    }

    let port_arg = format!("localport={}", tablica_protocol::DEFAULT_DEMO_RELAY_PORT);
    let _ = Command::new("netsh.exe")
        .args([
            "advfirewall",
            "firewall",
            "add",
            "rule",
            &format!("name={rule_name}"),
            "dir=in",
            "action=allow",
            "protocol=TCP",
            &port_arg,
            &program_arg,
            "enable=yes",
            "profile=any",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();
}

fn configure_firewall_rules(target_exe: &Path, cfg: &AgentConfig) {
    remove_firewall_rules_best_effort();
    let program_arg = format!("program={}", target_exe.display());
    let _ = Command::new("netsh.exe")
        .args([
            "advfirewall",
            "firewall",
            "add",
            "rule",
            "name=Tablica Lab Agent (Service Outbound)",
            "dir=out",
            "action=allow",
            &program_arg,
            "enable=yes",
            "profile=any",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();

    if cfg.allow_udp_discovery {
        let port_arg = format!("localport={}", cfg.udp_port);
        let _ = Command::new("netsh.exe")
            .args([
                "advfirewall",
                "firewall",
                "add",
                "rule",
                "name=Tablica Lab Agent (UDP Discovery)",
                "dir=in",
                "action=allow",
                "protocol=UDP",
                &port_arg,
                &program_arg,
                "enable=yes",
                "profile=any",
            ])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output();
    }

    ensure_agent_relay_firewall_rule_best_effort(Some(target_exe));
}

fn register_and_start_service(target_exe: &Path) -> anyhow::Result<()> {
    let exists = Command::new("sc.exe")
        .args(["query", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    let subcmd = if exists { "config" } else { "create" };
    let bin_arg = build_sc_bin_path_arg(target_exe);
    let out = Command::new("sc.exe")
        .arg(subcmd)
        .arg(SERVICE_NAME)
        .raw_arg(&bin_arg)
        .args([
            "start=",
            "auto",
            "obj=",
            "LocalSystem",
            "depend=",
            "Tcpip",
            "DisplayName=",
            "Tablica Lab RMM Agent",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .with_context(|| format!("Nie można uruchomić sc.exe {subcmd}"))?;

    if !out.status.success() {
        let msg = format!(
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return Err(anyhow!("Błąd rejestracji usługi Windows ({subcmd}): {msg}"));
    }

    let _ = Command::new("sc.exe")
        .args([
            "description",
            SERVICE_NAME,
            "Tablica Lab RMM Agent Service (NT AUTHORITY\\SYSTEM)",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();

    let fail_out = Command::new("sc.exe")
        .args([
            "failure",
            SERVICE_NAME,
            "reset=",
            "86400",
            "actions=",
            "restart/3000/restart/5000/restart/10000",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .context("Nie można uruchomić sc.exe failure")?;
    if !fail_out.status.success() {
        let msg = String::from_utf8_lossy(&fail_out.stdout);
        return Err(anyhow!("Nie udało się ustawić sc.exe failure: {msg}"));
    }

    let _ = Command::new("sc.exe")
        .args(["failureflag", SERVICE_NAME, "1"])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();

    configure_service_dacl_best_effort();

    let start_out = Command::new("sc.exe")
        .args(["start", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .context("Nie można uruchomić usługi TablicaLabAgent")?;
    if !start_out.status.success() {
        let combined = format!(
            "{} {}",
            String::from_utf8_lossy(&start_out.stdout),
            String::from_utf8_lossy(&start_out.stderr)
        );
        if !combined.contains("1056") {
            return Err(anyhow!(
                "Nie udało się uruchomić usługi {SERVICE_NAME}: {combined}"
            ));
        }
    }
    Ok(())
}

/// Buduje XML zadania Harmonogramu Zadań Windows uruchamiającego usługę przy starcie i co 5 minut jako SYSTEM (`S-1-5-18`).
pub fn build_watchdog_task_xml() -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo>\r\n\
    <Description>Tablica Lab RMM Agent Watchdog</Description>\r\n\
  </RegistrationInfo>\r\n\
  <Triggers>\r\n\
    <BootTrigger>\r\n\
      <Enabled>true</Enabled>\r\n\
      <Delay>PT15S</Delay>\r\n\
    </BootTrigger>\r\n\
    <TimeTrigger>\r\n\
      <Repetition>\r\n\
        <Interval>PT5M</Interval>\r\n\
        <StopAtDurationEnd>false</StopAtDurationEnd>\r\n\
      </Repetition>\r\n\
      <StartBoundary>2026-01-01T00:00:00</StartBoundary>\r\n\
      <Enabled>true</Enabled>\r\n\
    </TimeTrigger>\r\n\
  </Triggers>\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">\r\n\
      <UserId>S-1-5-18</UserId>\r\n\
      <RunLevel>HighestAvailable</RunLevel>\r\n\
    </Principal>\r\n\
  </Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <Enabled>true</Enabled>\r\n\
    <Hidden>true</Hidden>\r\n\
    <ExecutionTimeLimit>PT1M</ExecutionTimeLimit>\r\n\
    <Priority>7</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\">\r\n\
    <Exec>\r\n\
      <Command>C:\\Windows\\System32\\sc.exe</Command>\r\n\
      <Arguments>start {SERVICE_NAME}</Arguments>\r\n\
    </Exec>\r\n\
  </Actions>\r\n\
</Task>\r\n"
    )
}

fn configure_watchdog_task_best_effort() {
    let xml_path = Path::new(DATA_DIR).join("watchdog-task.xml");
    let xml_text = build_watchdog_task_xml();
    let mut utf16le_bytes = Vec::with_capacity(2 + xml_text.len() * 2);
    utf16le_bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in xml_text.encode_utf16() {
        utf16le_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    if let Err(err) = std::fs::write(&xml_path, &utf16le_bytes) {
        warn!(error = %err, "Nie można zapisać tymczasowego XML zadania Watchdog");
        return;
    }

    let xml_str = xml_path.to_string_lossy().into_owned();
    let res = Command::new("schtasks.exe")
        .args(["/Create", "/TN", WATCHDOG_TASK_NAME, "/XML", &xml_str, "/F"])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();

    let _ = std::fs::remove_file(&xml_path);

    match res {
        Ok(out) if out.status.success() => {
            info!(
                task = WATCHDOG_TASK_NAME,
                "Zarejestrowano Watchdog Harmonogramu Zadań Windows (SYSTEM, co 5 min)"
            );
        }
        Ok(out) => {
            let msg = format!(
                "{} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            warn!(error = %msg.trim(), "schtasks.exe /Create zwrócił ostrzeżenie");
        }
        Err(err) => {
            warn!(error = %err, "Nie udało się uruchomić schtasks.exe /Create");
        }
    }
}

fn remove_watchdog_task_best_effort() {
    let _ = Command::new("schtasks.exe")
        .args(["/Delete", "/TN", WATCHDOG_TASK_NAME, "/F"])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();
}

/// Jednorazowa bezobsługowa konserwacja po starcie usługi (szczególnie po aktualizacji OTA z v2.0.0):
/// usuwa pozostałości starego agenta C#, uzupełnia Watchdog Harmonogramu Zadań i utwardza flagi `sc.exe`.
pub fn ensure_runtime_maintenance_best_effort() {
    let _ = terminate_processes_by_names(&["studentagent.exe"]);
    cleanup_legacy_csharp_agent_best_effort();

    let watchdog_exists = Command::new("schtasks.exe")
        .args(["/Query", "/TN", WATCHDOG_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !watchdog_exists {
        configure_watchdog_task_best_effort();
    }

    for (label, args) in [
        (
            "config depend= Tcpip",
            vec!["config", SERVICE_NAME, "start=", "auto", "depend=", "Tcpip"],
        ),
        (
            "failure restart actions",
            vec![
                "failure",
                SERVICE_NAME,
                "reset=",
                "86400",
                "actions=",
                "restart/3000/restart/5000/restart/10000",
            ],
        ),
        ("failureflag", vec!["failureflag", SERVICE_NAME, "1"]),
    ] {
        match Command::new("sc.exe")
            .args(&args)
            .creation_flags(CREATE_NO_WINDOW.0)
            .output()
        {
            Ok(out) if out.status.success() => {}
            Ok(out) => {
                let combined = format!(
                    "{} {}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                warn!(op = label, detail = %combined.trim(), "Konserwacja usługi sc.exe zwróciła ostrzeżenie");
            }
            Err(err) => {
                warn!(op = label, error = %err, "Nie udało się uruchomić sc.exe podczas konserwacji");
            }
        }
    }

    ensure_agent_relay_firewall_rule_best_effort(None);
    remove_student_uninstall_entry_best_effort();
    if let Err(err) = configure_ntfs_acls() {
        warn!(error = %err, "Konserwacja NTFS ACL zwróciła ostrzeżenie");
    }
    configure_service_dacl_best_effort();
    enforce_startup_content_block_if_locked();
    enforce_startup_file_lock_if_active();
}

fn wait_for_service_running(timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if let Ok(out) = Command::new("sc.exe")
            .args(["query", SERVICE_NAME])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output()
        {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if stdout.contains("RUNNING") {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

/// Samowystarczalny instalator `TablicaUczen.exe` (auto-UAC, zapis oczyszczonej binarki, config.toml, ACL, zapora, usługa).
pub fn run_self_install(overrides: InstallOverrides, silent: bool) -> anyhow::Result<()> {
    if !is_elevated() {
        let passthrough = build_elevated_install_args(silent);
        relaunch_elevated(&passthrough)?;
        return Ok(());
    }

    let Some(_single_guard) = SingleInstanceGuard::try_acquire("Global\\TablicaUczenInstaller_v1")
    else {
        if !silent {
            show_message_box(
                "Tablica Uczeń",
                "Instalator Tablica Uczeń jest już uruchomiony.",
                false,
            );
        }
        return Ok(());
    };

    let current_exe = std::env::current_exe().context("Brak ścieżki bieżącego EXE")?;
    let self_bytes = std::fs::read(&current_exe)
        .with_context(|| format!("Nie można odczytać pliku {}", current_exe.display()))?;

    let cfg = resolve_install_config(&self_bytes, &overrides)?;

    let mut progress = (!silent).then(|| {
        InstallerProgressWindow::start(
            "Instalacja: Tablica Uczeń",
            "Zatrzymywanie poprzedniej wersji...",
            0x0069_9605,
        )
    });
    if let Some(ref p) = progress {
        p.set_step(20, "Zatrzymywanie poprzedniej wersji...");
    }

    stop_existing_service_best_effort();
    terminate_other_agent_processes();
    cleanup_legacy_csharp_agent_best_effort();
    std::thread::sleep(Duration::from_millis(450));

    if let Some(ref p) = progress {
        p.set_step(45, "Kopiowanie plików agenta Tablica Uczeń...");
    }
    std::fs::create_dir_all(INSTALL_DIR)
        .with_context(|| format!("Nie można utworzyć {INSTALL_DIR}"))?;
    std::fs::create_dir_all(Path::new(DATA_DIR).join("logs"))
        .with_context(|| format!("Nie można utworzyć {DATA_DIR}\\logs"))?;

    // Nakładamy restrykcyjne NTFS ACL PRZED zapisem pliku wykonywalnego oraz `config.toml` (best-effort na nietypowych GPO).
    if let Err(err) = configure_ntfs_acls() {
        warn!(error = %err, "Ostrzeżenie ustawiania wstępnych uprawnień NTFS ACL");
    }

    let target_exe = PathBuf::from(INSTALL_DIR).join(TARGET_EXE_NAME);
    // KRYTYCZNE: do C:\Program Files\LabAgent zapisujemy WYŁĄCZNIE czyste EXE bez stopki PSK.
    let clean_exe_bytes = strip_embedded_config(&self_bytes);
    let same_target_path = paths_equivalent(&current_exe, &target_exe);
    if !same_target_path || clean_exe_bytes.len() != self_bytes.len() {
        if same_target_path {
            return Err(anyhow!(
                "Uruchom instalator spoza katalogu docelowego {INSTALL_DIR}, aby odświeżyć plik wykonywalny."
            ));
        }
        replace_file_resilient(&target_exe, clean_exe_bytes).map_err(|e| anyhow!("{e}"))?;
    }

    if let Some(ref p) = progress {
        p.set_step(65, "Zapisywanie konfiguracji i reguł Zapory Windows...");
    }
    let toml_text = toml::to_string_pretty(&cfg).context("Błąd serializacji config.toml")?;
    std::fs::write(CONFIG_FILE_PATH, toml_text.as_bytes())
        .with_context(|| format!("Nie można zapisać {CONFIG_FILE_PATH}"))?;

    if let Err(err) = configure_ntfs_acls() {
        warn!(error = %err, "Ostrzeżenie ustawiania końcowych uprawnień NTFS ACL");
    }
    add_defender_exclusions_best_effort();
    configure_firewall_rules(&target_exe, &cfg);

    if let Some(ref p) = progress {
        p.set_step(85, "Konfigurowanie usługi i zasad pulpitu ucznia...");
    }
    enforce_startup_personalization_if_locked();
    enforce_startup_content_block_if_locked();
    enforce_startup_file_lock_if_active();
    register_and_start_service(&target_exe)?;
    configure_watchdog_task_best_effort();
    remove_student_uninstall_entry_best_effort();

    if let Some(ref p) = progress {
        p.set_step(100, "Uruchamianie usługi w tle...");
    }
    let service_running = wait_for_service_running(3000);
    if let Some(ref mut p) = progress {
        p.close();
    }

    info!(
        target = %target_exe.display(),
        config = CONFIG_FILE_PATH,
        service_running,
        "Zainstalowano i uruchomiono TablicaUczen jako usługę Windows"
    );

    if !silent {
        let server_info = if cfg.server_addrs.is_empty() {
            "Automatyczne wykrywanie serwera w sieci LAN".to_string()
        } else {
            cfg.server_addrs.join(", ")
        };
        let status_info = if service_running {
            "Działa w tle (RUNNING)"
        } else {
            "Zarejestrowana w Windows (uruchamianie w tle)"
        };
        show_message_box(
            "Tablica Uczeń — instalacja zakończona",
            &format!(
                "Gotowe! Komputer został podłączony do Tablica RMM i uruchamia się automatycznie z systemem.\n\n\
                 Serwer nauczyciela: {server_info}\n\
                 Status usługi ({SERVICE_NAME}): {status_info}"
            ),
            false,
        );
    }
    Ok(())
}

/// Usuwa usługę `TablicaLabAgent`, zadanie Watchdog, reguły zapory oraz pliki instalacyjne.
pub fn run_self_uninstall(keep_config: bool, silent: bool) -> anyhow::Result<()> {
    if !is_elevated() {
        let mut args = vec!["--uninstall".to_string()];
        if keep_config {
            args.push("--keep-config".to_string());
        }
        if silent {
            args.push("--silent".to_string());
        }
        relaunch_elevated(&quote_windows_args(args))?;
        return Ok(());
    }

    stop_existing_service_best_effort();
    let _ = Command::new("sc.exe")
        .args(["delete", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();
    remove_watchdog_task_best_effort();
    let _ = apply_content_block(false);
    let _ = apply_system_personalization_policy(false);
    restore_default_cursors_on_uninstall();
    let _ = apply_file_lock_policy(false);
    terminate_other_agent_processes();
    cleanup_legacy_csharp_agent_best_effort();
    std::thread::sleep(Duration::from_millis(500));

    remove_firewall_rules_best_effort();
    remove_student_uninstall_entry_best_effort();

    if !keep_config && Path::new(DATA_DIR).exists() {
        let _ = std::fs::remove_dir_all(DATA_DIR);
    }

    if Path::new(INSTALL_DIR).exists() && std::fs::remove_dir_all(INSTALL_DIR).is_err() {
        let cleanup_cmd = format!("ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{INSTALL_DIR}\"");
        let _ = Command::new("cmd.exe")
            .args(["/C", &cleanup_cmd])
            .creation_flags((CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP).0)
            .spawn();
    }

    if !silent {
        show_message_box(
            "Tablica RMM",
            "Odinstalowano agenta Tablica RMM z tego komputera.",
            false,
        );
    }
    Ok(())
}

fn paths_equivalent(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca.to_string_lossy()
        .eq_ignore_ascii_case(&cb.to_string_lossy())
}

fn build_elevated_install_args(silent: bool) -> String {
    let raw: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    if raw.is_empty() {
        return if silent {
            "--install --silent".to_string()
        } else {
            "--install".to_string()
        };
    }
    quote_windows_args(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tablica_protocol::embedded_config::append_embedded_config;

    #[test]
    fn builds_exact_sc_bin_path_raw_arg() {
        let p = Path::new(r"C:\Program Files\LabAgent\TablicaUczen.exe");
        assert_eq!(
            build_sc_bin_path_arg(p),
            "binPath= \"\\\"C:\\Program Files\\LabAgent\\TablicaUczen.exe\\\" --service\""
        );
    }

    #[test]
    fn quotes_windows_cli_args_safely() {
        let res = quote_windows_args(["--install", "--station", "Pracownia 01", "--psk", "abc"]);
        assert_eq!(res, "--install --station \"Pracownia 01\" --psk abc");
    }

    #[test]
    fn resolves_and_strips_embedded_config_without_leaving_psk_in_exe() {
        let base_exe = b"MZ-clean-binary-image";
        let embedded_cfg = AgentConfig {
            station_name: "Stanowisko 07".to_string(),
            server_addrs: vec!["192.168.10.5".to_string()],
            server_port: 4500,
            udp_port: 45454,
            psk: "secret-psk-token".to_string(),
            cert_sha256: "AA:BB:".to_string() + &"cc".repeat(30),
            unlock_pin_hash: String::new(),
            allow_udp_discovery: true,
        };
        let bundled = append_embedded_config(base_exe, &embedded_cfg).expect("bundle");

        let overrides = InstallOverrides {
            station_name: Some("Stanowisko 99".to_string()),
            ..Default::default()
        };
        let resolved = resolve_install_config(&bundled, &overrides).expect("resolve");
        assert_eq!(resolved.station_name, "Stanowisko 99");
        assert_eq!(resolved.psk, "secret-psk-token");
        assert_eq!(resolved.cert_sha256.len(), 64);

        let stripped = strip_embedded_config(&bundled);
        assert_eq!(stripped, base_exe);
        assert!(extract_embedded_config(stripped).expect("ok").is_none());
    }

    #[test]
    fn builds_valid_watchdog_task_xml() {
        let xml = build_watchdog_task_xml();
        assert!(xml.contains("<UserId>S-1-5-18</UserId>"));
        assert!(xml.contains("<BootTrigger>"));
        assert!(xml.contains("<Interval>PT5M</Interval>"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(xml.contains(r"<Command>C:\Windows\System32\sc.exe</Command>"));
        assert!(xml.contains("<Arguments>start TablicaLabAgent</Arguments>"));
    }

    #[test]
    fn detects_student_installer_filenames() {
        assert!(is_installer_filename(Path::new(
            r"C:\Users\Uczen\Downloads\TablicaUczen-Instalator.exe"
        )));
        assert!(is_installer_filename(Path::new("TablicaUczen-Setup.exe")));
        assert!(!is_installer_filename(Path::new(
            r"C:\Program Files\LabAgent\TablicaUczen.exe"
        )));
    }

    #[test]
    fn service_dacl_sddl_protects_service_from_interactive_users() {
        assert!(SERVICE_HARDENED_SDDL.contains(";;;SY)"));
        assert!(SERVICE_HARDENED_SDDL.contains(";;;BA)"));
        let iu_ace = SERVICE_HARDENED_SDDL
            .split(')')
            .find(|part| part.ends_with(";;;IU"))
            .expect("IU ACE");
        assert!(!iu_ace.contains("WP"));
        assert!(!iu_ace.contains("DT"));
        assert!(!iu_ace.contains("SD"));
        assert!(!iu_ace.contains("WD"));
        assert!(!iu_ace.contains("WO"));
    }
}
