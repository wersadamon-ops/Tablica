use anyhow::{anyhow, Context};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use tablica_protocol::protocol::PowerKind;
use tracing::{info, warn};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, STILL_ACTIVE};
use windows::Win32::Security::{
    DuplicateTokenEx, SecurityIdentification, TokenPrimary, TOKEN_ALL_ACCESS,
};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::RemoteDesktop::{
    WTSDomainName, WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW,
    WTSQueryUserToken, WTSUserName, WTS_CURRENT_SERVER_HANDLE,
};
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, GetExitCodeProcess, TerminateProcess, CREATE_NO_WINDOW,
    CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
};

const INVALID_SESSION_ID: u32 = 0xFFFF_FFFF;

/// Bezpieczny uchwyt procesu pomocniczego (`tablica-agent-helper.exe`) uruchomionego w sesji ucznia
/// lub w trybie awaryjnym `--console`.
pub enum HelperProcessHandle {
    Win32 {
        process: HANDLE,
        thread: HANDLE,
        pid: u32,
        session_id: u32,
    },
    Child {
        child: Child,
        session_id: u32,
    },
}

// SAFETY: Uchwyty Win32 `HANDLE` procesów/wątków w Windows nie mają powinowactwa wątkowego
// i mogą być bezpiecznie przenoszone oraz zamykane z innych wątków.
unsafe impl Send for HelperProcessHandle {}

impl HelperProcessHandle {
    pub fn session_id(&self) -> u32 {
        match self {
            Self::Win32 { session_id, .. } | Self::Child { session_id, .. } => *session_id,
        }
    }

    pub fn pid(&self) -> u32 {
        match self {
            Self::Win32 { pid, .. } => *pid,
            Self::Child { child, .. } => child.id(),
        }
    }

    /// Sprawdza, czy proces helpera nadal działa.
    pub fn is_alive(&mut self) -> bool {
        match self {
            Self::Win32 { process, .. } => {
                let mut code: u32 = 0;
                // SAFETY: `process` jest prawidłowym uchwytem procesu otwartym w `spawn_win32_session_helper`
                // i nie został jeszcze zamknięty przed `Drop`.
                let ok = unsafe { GetExitCodeProcess(*process, &mut code) }.is_ok();
                ok && code == STILL_ACTIVE.0 as u32
            }
            Self::Child { child, .. } => matches!(child.try_wait(), Ok(None)),
        }
    }

    /// Bezpiecznie kończy proces helpera, jeśli nie zamknął się sam po `ShutdownHelper`.
    pub fn terminate(&mut self) {
        let alive = self.is_alive();
        match self {
            Self::Win32 { process, .. } => {
                if alive {
                    // SAFETY: `process` jest żywym, prawidłowym uchwytem procesu Win32.
                    let _ = unsafe { TerminateProcess(*process, 1) };
                }
            }
            Self::Child { child, .. } => {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl Drop for HelperProcessHandle {
    fn drop(&mut self) {
        if let Self::Win32 {
            process, thread, ..
        } = self
        {
            // SAFETY: Uchwyty `thread` i `process` pochodzą z `CreateProcessAsUserW`
            // i są zamykane dokładnie raz w `Drop`.
            unsafe {
                if !thread.is_invalid() {
                    let _ = CloseHandle(*thread);
                }
                if !process.is_invalid() {
                    let _ = CloseHandle(*process);
                }
            }
        }
    }
}

/// Zwraca identyfikator aktywnej sesji konsoli pulpitu Windows lub `None`, jeśli brak aktywnej sesji.
pub fn get_active_console_session_id() -> Option<u32> {
    // SAFETY: `WTSGetActiveConsoleSessionId` nie przyjmuje wskaźników i jest bezpieczna do wywołania w każdym kontekście.
    let sid = unsafe { WTSGetActiveConsoleSessionId() };
    if sid == INVALID_SESSION_ID {
        None
    } else {
        Some(sid)
    }
}

/// Zwraca nazwę użytkownika zalogowanego w danej sesji WTS (np. `Uczen` lub `DOMENA\Uczen`).
pub fn query_session_username(session_id: u32) -> Option<String> {
    let user = query_wts_string(session_id, WTSUserName)?;
    let trimmed_user = user.trim();
    if trimmed_user.is_empty() {
        return None;
    }
    let domain = query_wts_string(session_id, WTSDomainName).unwrap_or_default();
    let trimmed_domain = domain.trim();
    if trimmed_domain.is_empty() {
        Some(trimmed_user.to_string())
    } else {
        Some(format!("{trimmed_domain}\\{trimmed_user}"))
    }
}

fn query_wts_string(
    session_id: u32,
    info_class: windows::Win32::System::RemoteDesktop::WTS_INFO_CLASS,
) -> Option<String> {
    let mut ptr = PWSTR::null();
    let mut bytes_returned: u32 = 0;
    // SAFETY: Wywołujemy `WTSQuerySessionInformationW` dla aktualnego serwera WTS;
    // zaalokowany bufor zwalniamy bezwarunkowo przez `WTSFreeMemory`.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session_id,
            info_class,
            &mut ptr,
            &mut bytes_returned,
        )
    }
    .is_ok();

    if !ok || ptr.is_null() {
        return None;
    }

    // SAFETY: `WTSQuerySessionInformationW` gwarantuje ciąg UTF-16 zakończony znakiem NUL o długości <= `bytes_returned / 2`.
    let out = unsafe {
        let max_u16 = (bytes_returned as usize) / 2;
        let slice = std::slice::from_raw_parts(ptr.0, max_u16);
        let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        let s = String::from_utf16_lossy(&slice[..nul_pos]);
        WTSFreeMemory(ptr.0 as *mut c_void);
        s
    };
    Some(out)
}

/// Wyznacza ścieżkę do bieżącego pliku wykonywalnego `TablicaUczen.exe` (uruchamianego ponownie z `--helper`).
pub fn resolve_helper_executable() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("TablicaUczen.exe"))
}

/// Uruchamia `tablica-agent-helper.exe` w aktywnej sesji użytkownika (`WTSQueryUserToken` ->
/// `DuplicateTokenEx` -> `CreateEnvironmentBlock` -> `CreateProcessAsUserW`).
/// W trybie `--console` (brak przywileju `SYSTEM` / `SeTcbPrivilege`) wykonuje łagodny fallback.
pub fn spawn_helper_in_session(
    helper_exe: &Path,
    session_id: u32,
    pipe_secret: &str,
    allow_console_fallback: bool,
) -> anyhow::Result<HelperProcessHandle> {
    if !helper_exe.exists() {
        return Err(anyhow!(
            "Nie znaleziono pliku wykonywalnego helpera: {}",
            helper_exe.display()
        ));
    }

    match spawn_win32_session_helper(helper_exe, session_id, pipe_secret) {
        Ok(handle) => {
            info!(
                session_id,
                pid = handle.pid(),
                "Uruchomiono helpera w aktywnej sesji użytkownika (WTSQueryUserToken)"
            );
            Ok(handle)
        }
        Err(err) => {
            if allow_console_fallback {
                warn!(
                    session_id,
                    error = %err,
                    "WTSQueryUserToken/CreateProcessAsUserW niedostępne w trybie konsoli — użyto bezpiecznego fallbacku Command"
                );
                spawn_console_fallback(helper_exe, session_id, pipe_secret)
            } else {
                Err(err)
            }
        }
    }
}

fn spawn_console_fallback(
    helper_exe: &Path,
    session_id: u32,
    pipe_secret: &str,
) -> anyhow::Result<HelperProcessHandle> {
    let mut cmd = Command::new(helper_exe);
    cmd.arg("--helper")
        .env("TABLICA_PIPE_SECRET", pipe_secret)
        .env("TABLICA_SESSION_ID", session_id.to_string())
        .creation_flags(CREATE_NO_WINDOW.0);
    if let Some(dir) = helper_exe.parent() {
        cmd.current_dir(dir);
    }
    let child = cmd.spawn().with_context(|| {
        format!(
            "Fallback uruchomienia helpera nie powiódł się: {}",
            helper_exe.display()
        )
    })?;
    Ok(HelperProcessHandle::Child { child, session_id })
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Własny uchwyt zamykany dokładnie raz przy wyjściu z zakresu.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct OwnedEnvBlock(*mut c_void);

impl Drop for OwnedEnvBlock {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Wskaźnik został zaalokowany przez `CreateEnvironmentBlock`.
            unsafe {
                let _ = DestroyEnvironmentBlock(self.0);
            }
        }
    }
}

fn spawn_win32_session_helper(
    helper_exe: &Path,
    session_id: u32,
    pipe_secret: &str,
) -> anyhow::Result<HelperProcessHandle> {
    let mut raw_user_token = HANDLE::default();
    // SAFETY: `WTSQueryUserToken` wypełnia `raw_user_token` dla aktywnej sesji; przejmujemy własność w `OwnedHandle`.
    unsafe { WTSQueryUserToken(session_id, &mut raw_user_token) }
        .map_err(|e| anyhow!("WTSQueryUserToken(session={session_id}) nie powiódł się: {e}"))?;
    let user_token = OwnedHandle(raw_user_token);

    let mut raw_primary_token = HANDLE::default();
    // SAFETY: Tworzymy duplikat tokena pierwotnego (`TokenPrimary`) na bazie `user_token`.
    unsafe {
        DuplicateTokenEx(
            user_token.0,
            TOKEN_ALL_ACCESS,
            None,
            SecurityIdentification,
            TokenPrimary,
            &mut raw_primary_token,
        )
    }
    .map_err(|e| anyhow!("DuplicateTokenEx nie powiódł się: {e}"))?;
    let primary_token = OwnedHandle(raw_primary_token);

    let mut raw_env: *mut c_void = std::ptr::null_mut();
    // SAFETY: `CreateEnvironmentBlock` buduje środowisko użytkownika na bazie `primary_token`.
    unsafe { CreateEnvironmentBlock(&mut raw_env, primary_token.0, false) }
        .map_err(|e| anyhow!("CreateEnvironmentBlock nie powiódł się: {e}"))?;
    let env_guard = OwnedEnvBlock(raw_env);

    let mut env_pairs = parse_unicode_env_block(env_guard.0);
    env_pairs.push(("TABLICA_PIPE_SECRET".to_string(), pipe_secret.to_string()));
    env_pairs.push(("TABLICA_SESSION_ID".to_string(), session_id.to_string()));
    let mut env_utf16 = build_unicode_env_block(&env_pairs);

    let mut desktop_utf16 = encode_utf16_nul(r"winsta0\default");
    let exe_str = helper_exe.to_string_lossy();
    let app_utf16 = encode_utf16_nul(&exe_str);
    let mut cmdline_utf16 = encode_utf16_nul(&format!("\"{exe_str}\" --helper"));
    let dir_utf16 = helper_exe
        .parent()
        .map(|p| encode_utf16_nul(&p.to_string_lossy()));

    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop_utf16.as_mut_ptr()),
        ..Default::default()
    };

    let mut proc_info = PROCESS_INFORMATION::default();
    let current_dir = dir_utf16
        .as_ref()
        .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));

    // SAFETY: Wszystkie bufory UTF-16 oraz blok środowiska żyją dłużej niż wywołanie `CreateProcessAsUserW`.
    // Zwrócone uchwyty `hProcess` i `hThread` przejmuje RAII `HelperProcessHandle`.
    unsafe {
        CreateProcessAsUserW(
            primary_token.0,
            PCWSTR(app_utf16.as_ptr()),
            PWSTR(cmdline_utf16.as_mut_ptr()),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            Some(env_utf16.as_mut_ptr() as *const c_void),
            current_dir,
            &startup,
            &mut proc_info,
        )
    }
    .map_err(|e| anyhow!("CreateProcessAsUserW nie powiódł się: {e}"))?;

    Ok(HelperProcessHandle::Win32 {
        process: proc_info.hProcess,
        thread: proc_info.hThread,
        pid: proc_info.dwProcessId,
        session_id,
    })
}

fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn parse_unicode_env_block(ptr: *const c_void) -> Vec<(String, String)> {
    if ptr.is_null() {
        return Vec::new();
    }
    let mut pairs = Vec::new();
    let mut cursor = ptr as *const u16;
    // Limit bezpieczeństwa przed zapętleniem w uszkodzonym bloku pamięci (64k znaków UTF-16).
    let mut remaining = 65_536usize;

    // SAFETY: `CreateEnvironmentBlock` zwraca ciąg UTF-16 par `K=V\0` zakończony podwójnym `\0\0`.
    unsafe {
        while remaining > 0 {
            let mut len = 0usize;
            while len < remaining && *cursor.add(len) != 0 {
                len += 1;
            }
            if len == 0 {
                break;
            }
            let slice = std::slice::from_raw_parts(cursor, len);
            let entry = String::from_utf16_lossy(slice);
            if let Some((k, v)) = entry.split_once('=') {
                if !k.is_empty() {
                    pairs.push((k.to_string(), v.to_string()));
                }
            }
            cursor = cursor.add(len + 1);
            remaining = remaining.saturating_sub(len + 1);
        }
    }
    pairs
}

/// Buduje blok środowiska Unicode (`KEY=VALUE\0...\0\0`) posortowany zgodnie z wymogiem Win32
/// `CreateProcessAsUserW`.
pub fn build_unicode_env_block(pairs: &[(String, String)]) -> Vec<u16> {
    let mut map: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (k, v) in pairs {
        if !k.is_empty() && !k.contains('\0') && !v.contains('\0') {
            map.insert(k.to_ascii_uppercase(), (k.clone(), v.clone()));
        }
    }

    let mut out = Vec::new();
    for (_, (k, v)) in map {
        out.extend(k.encode_utf16());
        out.push(b'=' as u16);
        out.extend(v.encode_utf16());
        out.push(0);
    }
    out.push(0);
    if out.len() == 1 {
        out.push(0);
    }
    out
}

/// Wykonuje bezpieczną akcję zasilania (`Shutdown`, `Restart`, `Logoff`) poprzez `shutdown.exe`.
pub fn execute_power_action(action: PowerKind, delay_secs: u32) -> anyhow::Result<()> {
    let clamped_delay = delay_secs.min(3600);
    let mut cmd = Command::new("shutdown.exe");
    cmd.creation_flags(CREATE_NO_WINDOW.0);

    match action {
        PowerKind::Shutdown => {
            cmd.args(["/s", "/f", "/t", &clamped_delay.to_string()]);
        }
        PowerKind::Restart => {
            cmd.args(["/r", "/f", "/t", &clamped_delay.to_string()]);
        }
        PowerKind::Logoff => {
            cmd.args(["/l", "/f"]);
        }
    }

    let status = cmd
        .status()
        .context("Nie udało się uruchomić shutdown.exe")?;
    if !status.success() {
        return Err(anyhow!(
            "shutdown.exe zakończył się kodem: {:?}",
            status.code()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_sorted_double_nul_terminated_unicode_env_block() {
        let pairs = vec![
            ("ZZ_VAR".to_string(), "2".to_string()),
            ("TABLICA_PIPE_SECRET".to_string(), "old".to_string()),
            ("TABLICA_PIPE_SECRET".to_string(), "newsecret".to_string()),
            ("AA_VAR".to_string(), "1".to_string()),
        ];
        let block = build_unicode_env_block(&pairs);
        assert!(block.ends_with(&[0, 0]));
        let text = String::from_utf16_lossy(&block[..block.len() - 2]);
        let items: Vec<&str> = text.split('\0').collect();
        assert_eq!(
            items,
            vec!["AA_VAR=1", "TABLICA_PIPE_SECRET=newsecret", "ZZ_VAR=2"]
        );
    }
}
