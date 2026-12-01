use anyhow::{anyhow, Result};
use std::path::Path;
use tracing::{info, warn};
use windows::core::PCWSTR;
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE,
};

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "TablicaNauczyciel";
const DISABLED_FLAG_FILE: &str = "autostart_disabled.flag";

struct OwnedRegKey(HKEY);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Uchwyt pochodzi z `RegCreateKeyExW` lub `RegOpenKeyExW` i zwalniany jest raz.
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

pub(crate) fn build_autostart_command(exe_path: &Path) -> String {
    format!("\"{}\" --no-browser", exe_path.display())
}

pub(crate) fn is_cargo_test_or_debug_binary(exe_path: &Path) -> bool {
    let lower = exe_path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    lower.contains("\\target\\debug\\") || lower.contains("\\deps\\")
}

/// Sprawdza, czy w rejestrze bieżącego użytkownika istnieje wpis autostartu `TablicaNauczyciel`.
pub fn is_autostart_registered() -> bool {
    let subkey_w = encode_utf16_nul(RUN_SUBKEY);
    let value_w = encode_utf16_nul(RUN_VALUE_NAME);
    let mut handle = HKEY::default();
    // SAFETY: `subkey_w` jest prawidłowym łańcuchem UTF-16 zakończonym NUL, a `handle` odbiera klucz HKEY.
    let err: WIN32_ERROR = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut handle,
        )
    };
    if err.0 != 0 || handle.is_invalid() {
        return false;
    }
    let _key_guard = OwnedRegKey(handle);

    let mut reg_type = REG_VALUE_TYPE(0);
    let mut size_bytes = 0u32;
    // SAFETY: `handle` jest ważnym kluczem z `KEY_READ`; `lpdata = None` zwraca wyłącznie rozmiar wartości.
    let q_err: WIN32_ERROR = unsafe {
        RegQueryValueExW(
            handle,
            PCWSTR(value_w.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut size_bytes),
        )
    };
    q_err.0 == 0 && size_bytes > 2
}

/// Włącza lub wyłącza wpis autostartu w rejestrze `HKCU\...\Run` dla podanej ścieżki pliku wykonywalnego.
pub fn set_autostart_for_exe(data_dir: &Path, exe_path: &Path, enabled: bool) -> Result<()> {
    let flag_path = data_dir.join(DISABLED_FLAG_FILE);
    let subkey_w = encode_utf16_nul(RUN_SUBKEY);
    let value_w = encode_utf16_nul(RUN_VALUE_NAME);

    if enabled {
        if flag_path.exists() {
            std::fs::remove_file(&flag_path)?;
        }

        let mut handle = HKEY::default();
        // SAFETY: Tworzy/otwiera gałąź `HKCU\...\Run` w trybie zapisu `KEY_WRITE`.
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
                "RegCreateKeyExW({RUN_SUBKEY}) zwróciło WIN32_ERROR({})",
                err.0
            ));
        }
        let _key_guard = OwnedRegKey(handle);

        let cmd = build_autostart_command(exe_path);
        let bytes = encode_utf16_nul_bytes(&cmd);
        // SAFETY: `handle` ma prawo `KEY_WRITE`, a `bytes` zawiera pełny ciąg `REG_SZ` UTF-16LE z NUL.
        let set_err =
            unsafe { RegSetValueExW(handle, PCWSTR(value_w.as_ptr()), 0, REG_SZ, Some(&bytes)) };
        if set_err.0 != 0 {
            return Err(anyhow!(
                "RegSetValueExW({RUN_VALUE_NAME}) zwróciło WIN32_ERROR({})",
                set_err.0
            ));
        }
        info!(command = %cmd, "Zarejestrowano autostart TablicaNauczyciel w Windows");
    } else {
        std::fs::create_dir_all(data_dir)?;
        std::fs::write(&flag_path, b"1")?;

        // SAFETY: Bezpiecznie usuwa wartość autostartu, jeśli istnieje w gałęzi użytkownika.
        let _ = unsafe {
            RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                PCWSTR(value_w.as_ptr()),
            )
        };
        info!("Wyłączono autostart TablicaNauczyciel w Windows");
    }

    Ok(())
}

/// Włącza lub wyłącza autostart bieżącej binarki `TablicaNauczyciel.exe`.
pub fn set_autostart_enabled(data_dir: &Path, enabled: bool) -> Result<()> {
    let exe_path = std::env::current_exe()
        .map_err(|err| anyhow!("Nie udało się ustalić ścieżki current_exe: {err}"))?;
    set_autostart_for_exe(data_dir, &exe_path, enabled)
}

/// Automatycznie rejestruje autostart przy uruchomieniu (chyba że użytkownik wyłączył go w menu System Tray).
pub fn ensure_autostart_on_boot(data_dir: &Path) {
    if data_dir.join(DISABLED_FLAG_FILE).is_file() {
        return;
    }
    let Ok(exe_path) = std::env::current_exe() else {
        warn!("Pominięto rejestrację autostartu — nie można odczytać current_exe");
        return;
    };
    if is_cargo_test_or_debug_binary(&exe_path) {
        return;
    }
    if let Err(err) = set_autostart_for_exe(data_dir, &exe_path, true) {
        warn!(error = %err, "Nie udało się automatycznie ustawić autostartu Windows");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_quoted_autostart_command_with_no_browser_flag() {
        let exe = Path::new(r"C:\Program Files\Tablica\TablicaNauczyciel.exe");
        assert_eq!(
            build_autostart_command(exe),
            r#""C:\Program Files\Tablica\TablicaNauczyciel.exe" --no-browser"#
        );
    }

    #[test]
    fn detects_cargo_debug_and_test_binaries_and_allows_dist_release() {
        assert!(is_cargo_test_or_debug_binary(Path::new(
            r"C:\proj\target\debug\TablicaNauczyciel.exe"
        )));
        assert!(is_cargo_test_or_debug_binary(Path::new(
            r"C:/proj/target/debug/deps/TablicaNauczyciel-1234.exe"
        )));
        assert!(is_cargo_test_or_debug_binary(Path::new(
            r"C:\proj\target\release\deps\integration-5678.exe"
        )));
        assert!(!is_cargo_test_or_debug_binary(Path::new(
            r"C:\Users\Damian\Desktop\Antigravity\Tablica\dist\TablicaNauczyciel.exe"
        )));
    }
}
