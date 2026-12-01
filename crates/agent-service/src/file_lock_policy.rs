use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::{debug, info, warn};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, HANDLE, HLOCAL,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT, WIN32_ERROR,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSidToSidW, GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW,
    DENY_ACCESS, EXPLICIT_ACCESS_W, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP,
    TRUSTEE_W,
};
use windows::Win32::Security::{
    AclSizeInformation, DeleteAce, EqualSid, GetAce, GetAclInformation, ACCESS_DENIED_ACE,
    ACE_FLAGS, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, CONTAINER_INHERIT_ACE,
    DACL_SECURITY_INFORMATION, INHERITED_ACE, PSECURITY_DESCRIPTOR, PSID,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_ACTION, FILE_ACTION_ADDED,
    FILE_ACTION_RENAMED_NEW_NAME, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_INFORMATION,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE,
};
use windows::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

pub const FILES_UNLOCKED_FLAG_PATH: &str = r"C:\ProgramData\TablicaLabAgent\files-unlocked.flag";
const DATA_DIR: &str = r"C:\ProgramData\TablicaLabAgent";
pub const TABLICA_POLICY_SUBKEY: &str = r"SOFTWARE\Policies\TablicaLabAgent";
const EXPLORER_POLICIES_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";

const INTERACTIVE_SID_STR: &str = "S-1-5-4";
const LEGACY_USERS_SID_STR: &str = "S-1-5-32-545";
const ACCESS_DELETE_MASK: u32 = 0x0001_0000;
const ACE_TYPE_ACCESS_DENIED: u8 = 1;
const MAX_LOCK_WALK_DEPTH: usize = 6;
const WATCHER_EVENT_SHUTDOWN_SENTINEL: usize = usize::MAX;
const WATCH_DIR_BUFFER_BYTES: usize = 16 * 1024;
const WATCHER_MAX_DIRS: usize = 63;

static FILE_CACHE_INIT: OnceLock<Instant> = OnceLock::new();
static FILE_CACHE_LAST_CHECK_MS: AtomicU64 = AtomicU64::new(0);
static FILE_CACHE_KNOWN: AtomicBool = AtomicBool::new(false);
static FILE_CACHE_VALUE: AtomicBool = AtomicBool::new(false);

fn monotonic_ms() -> u64 {
    let base = FILE_CACHE_INIT.get_or_init(Instant::now);
    base.elapsed().as_millis().max(1) as u64
}

struct OwnedRegKey(HKEY);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Uchwyt pochodzi z `RegCreateKeyExW` i zamykany jest dokładnie raz.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct LocalAllocGuard(*mut c_void);

impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Pamięć pochodzi z wywołania Win32 alokującego blok `LocalAlloc`.
            unsafe {
                let _ = LocalFree(HLOCAL(self.0));
            }
        }
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: Prawidłowy uchwyt jądra otwarty przez `CreateFileW` / `CreateEventW`.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct OwnedSid(PSID);

impl OwnedSid {
    fn from_str(sid_str: &str) -> Result<Self, WIN32_ERROR> {
        let sid_w = encode_utf16_nul(sid_str);
        let mut psid = PSID::default();
        // SAFETY: `ConvertStringSidToSidW` alokuje `PSID` zwalniany przez `LocalFree` w `Drop`.
        unsafe {
            ConvertStringSidToSidW(PCWSTR(sid_w.as_ptr()), &mut psid)
                .map_err(|e| WIN32_ERROR(e.code().0 as u32))?;
        }
        Ok(Self(psid))
    }
}

impl Drop for OwnedSid {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: `PSID` pochodzi z `ConvertStringSidToSidW` i jest zwalniany raz.
            unsafe {
                let _ = LocalFree(HLOCAL(self.0 .0));
            }
        }
    }
}

fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Zapisuje lustrzaną flagę polityki (`0` lub `1`, `REG_DWORD`) w `HKLM\SOFTWARE\Policies\TablicaLabAgent`
/// (tylko do odczytu dla kont ucznia), dzięki czemu helper działa również całkowicie offline.
pub fn set_tablica_policy_dword(name: &str, active: bool) {
    let sub_w = encode_utf16_nul(TABLICA_POLICY_SUBKEY);
    let mut handle = HKEY::default();
    // SAFETY: Tworzy/otwiera klucz polityk `HKLM\SOFTWARE\Policies\TablicaLabAgent` i zapisuje `REG_DWORD`.
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut handle,
            None,
        )
    };
    if err.0 != 0 {
        return;
    }
    let key = OwnedRegKey(handle);
    let name_w = encode_utf16_nul(name);
    let val_bytes = u32::from(active).to_le_bytes();
    // SAFETY: `val_bytes` ma dokładny rozmiar 4 bajtów dla typu `REG_DWORD`.
    unsafe {
        let _ = RegSetValueExW(
            key.0,
            PCWSTR(name_w.as_ptr()),
            0,
            REG_DWORD,
            Some(&val_bytes),
        );
    }
}

fn set_explorer_no_save_settings(active: bool) {
    let sub_w = encode_utf16_nul(EXPLORER_POLICIES_SUBKEY);
    if active {
        let mut handle = HKEY::default();
        // SAFETY: Zapis wartości `NoSaveSettings` w kluczu polityk Eksploratora.
        let err = unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(sub_w.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut handle,
                None,
            )
        };
        if err.0 == 0 {
            let key = OwnedRegKey(handle);
            let name_w = encode_utf16_nul("NoSaveSettings");
            let val_bytes = 1u32.to_le_bytes();
            // SAFETY: `val_bytes` to 4 bajty dla `REG_DWORD`.
            unsafe {
                let _ = RegSetValueExW(
                    key.0,
                    PCWSTR(name_w.as_ptr()),
                    0,
                    REG_DWORD,
                    Some(&val_bytes),
                );
            }
        }
    } else {
        let name_w = encode_utf16_nul("NoSaveSettings");
        // SAFETY: Usunięcie `NoSaveSettings` z `Policies\Explorer`.
        unsafe {
            let _ = RegDeleteKeyValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(sub_w.as_ptr()),
                PCWSTR(name_w.as_ptr()),
            );
        }
    }
}

/// Zwraca `true`, gdy systemowa blokada usuwania, przenoszenia i zmiany nazw już nazwanych plików jest aktywna.
/// Domyślnie na stanowisku ucznia jest `true` (brak flagi odblokowania).
pub fn is_file_lock_active() -> bool {
    let now = monotonic_ms();
    if FILE_CACHE_KNOWN.load(Ordering::Relaxed) {
        let prev = FILE_CACHE_LAST_CHECK_MS.load(Ordering::Relaxed);
        if now.saturating_sub(prev) < 5_000 {
            return FILE_CACHE_VALUE.load(Ordering::Relaxed);
        }
    }
    let active = !Path::new(FILES_UNLOCKED_FLAG_PATH).is_file();
    FILE_CACHE_VALUE.store(active, Ordering::Release);
    FILE_CACHE_LAST_CHECK_MS.store(now, Ordering::Release);
    FILE_CACHE_KNOWN.store(true, Ordering::Release);
    active
}

fn update_file_lock_flag(active: bool) -> std::io::Result<()> {
    if active {
        if Path::new(FILES_UNLOCKED_FLAG_PATH).exists() {
            std::fs::remove_file(FILES_UNLOCKED_FLAG_PATH)?;
        }
    } else {
        std::fs::create_dir_all(DATA_DIR)?;
        std::fs::write(FILES_UNLOCKED_FLAG_PATH, b"unlocked")?;
    }
    let now = monotonic_ms();
    FILE_CACHE_VALUE.store(active, Ordering::Release);
    FILE_CACHE_LAST_CHECK_MS.store(now, Ordering::Release);
    FILE_CACHE_KNOWN.store(true, Ordering::Release);
    set_tablica_policy_dword("FileOpsLocked", active);
    Ok(())
}

/// Zwraca `true`, jeśli nazwa pliku lub folderu jest domyślną nazwą nowo tworzonego obiektu Windows
/// albo plikiem tymczasowym aplikacji i może jeszcze zostać zmieniona przez ucznia/aplikację.
pub fn is_mutable_new_or_temp_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();

    if matches!(lower.as_str(), "desktop.ini" | "thumbs.db")
        || lower.starts_with("~$")
        || lower.starts_with(".~lock.")
    {
        return true;
    }

    for ext in [
        ".tmp",
        ".temp",
        ".crdownload",
        ".part",
        ".partial",
        ".download",
        ".swp",
        ".bak",
        ".lck",
    ] {
        if lower.ends_with(ext) {
            return true;
        }
    }

    // Usuń rozszerzenie pliku i ewentualny sufiks duplikatu typu ` (2)`, np. `Nowy folder (2)`.
    let stem = match lower.rfind('.') {
        Some(dot_idx)
            if dot_idx > 0
                && !lower.starts_with("nowy folder")
                && !lower.starts_with("new folder") =>
        {
            lower[..dot_idx].trim()
        }
        _ => lower.as_str(),
    };
    let clean_stem = strip_copy_counter_suffix(stem);

    matches!(
        clean_stem,
        "nowy folder" | "new folder" | "bez nazwy" | "untitled"
    ) || clean_stem.starts_with("nowy ")
        || clean_stem.starts_with("nowa ")
        || clean_stem.starts_with("nowe ")
        || clean_stem.starts_with("new ")
}

fn strip_copy_counter_suffix(s: &str) -> &str {
    let t = s.trim();
    if let Some(open_idx) = t.rfind(" (") {
        if t.ends_with(')') {
            let num_part = &t[open_idx + 2..t.len() - 1];
            if !num_part.is_empty() && num_part.bytes().all(|b| b.is_ascii_digit()) {
                return t[..open_idx].trim();
            }
        }
    }
    t
}

fn is_ignored_dir_component_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".git"
            | "node_modules"
            | "target"
            | "__pycache__"
            | ".venv"
            | "venv"
            | ".cache"
            | ".idea"
            | ".vs"
            | "$recycle.bin"
            | "system volume information"
            | "appdata"
    )
}

pub(crate) fn rel_path_has_ignored_component(rel: &Path) -> bool {
    rel.components().any(|comp| {
        matches!(
            comp,
            Component::Normal(os) if os.to_str().is_some_and(is_ignored_dir_component_name)
        )
    })
}

fn is_reparse_or_ignored_dir(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        {
            return true;
        }
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if is_ignored_dir_component_name(name) {
            return true;
        }
    }
    false
}

/// Zbiera katalogi robocze uczniów i `Public`, które podlegają ochronie NTFS (z wykluczeniem `AppData` i plików systemu).
pub fn collect_protected_user_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let users_root = Path::new(r"C:\Users");
    let Ok(entries) = std::fs::read_dir(users_root) else {
        return dirs;
    };

    const SUBDIRS: &[&str] = &[
        "Desktop",
        "Pulpit",
        "Documents",
        "Dokumenty",
        "Downloads",
        "Pobrane",
        "Pictures",
        "Obrazy",
        "Music",
        "Muzyka",
        "Videos",
        "Wideo",
        "Favorites",
        "Links",
        r"OneDrive\Desktop",
        r"OneDrive\Pulpit",
        r"OneDrive\Documents",
        r"OneDrive\Dokumenty",
    ];

    for entry in entries.flatten() {
        let profile = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&profile) {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                continue;
            }
        } else {
            continue;
        }
        let name_lower = profile
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(name_lower.as_str(), "all users" | "default user" | "") {
            continue;
        }

        for sub in SUBDIRS {
            let candidate = profile.join(sub);
            if candidate.is_dir() && !is_reparse_or_ignored_dir(&candidate) {
                dirs.push(candidate);
            }
        }
    }

    dirs
}

/// Usuwa jawne wpisy `ACCESS_DENIED_ACE` należące do `S-1-5-4` (`INTERACTIVE`) lub `S-1-5-32-545` (`Users`)
/// bezpośrednio z DACL wskazanego obiektu bez ruszania pozostałych wpisów `ALLOW` ani dziedziczenia.
fn strip_file_lock_aces(
    path: &Path,
    interactive_sid: PSID,
    legacy_users_sid: PSID,
) -> Result<(), WIN32_ERROR> {
    let path_str = path.to_string_lossy();
    let path_w = encode_utf16_nul(&path_str);
    let mut p_dacl: *mut ACL = std::ptr::null_mut();
    let mut p_sd = PSECURITY_DESCRIPTOR::default();

    // SAFETY: Odczytuje wskaźnik do DACL wewnątrz przydzielonego przez `GetNamedSecurityInfoW` deskryptora `p_sd`.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(path_w.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut p_dacl),
            None,
            &mut p_sd,
        )
    };
    let _sd_guard = LocalAllocGuard(p_sd.0);
    if rc != WIN32_ERROR(0) {
        return Err(rc);
    }
    if p_dacl.is_null() {
        return Ok(());
    }

    let mut size_info = ACL_SIZE_INFORMATION::default();
    // SAFETY: `p_dacl` jest ważnym wskaźnikiem ACL zwróconym przez `GetNamedSecurityInfoW`.
    let ok = unsafe {
        GetAclInformation(
            p_dacl,
            (&mut size_info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
            u32::try_from(size_of::<ACL_SIZE_INFORMATION>()).unwrap_or(12),
            AclSizeInformation,
        )
    };
    if ok.is_err() {
        return Ok(());
    }

    let mut modified = false;
    for idx in (0..size_info.AceCount).rev() {
        let mut ace_ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `idx < size_info.AceCount` dla ważnego `p_dacl`.
        if unsafe { GetAce(p_dacl, idx, &mut ace_ptr) }.is_err() || ace_ptr.is_null() {
            continue;
        }
        // SAFETY: Każdy rekord ACL rozpoczyna się nagłówkiem `ACE_HEADER`.
        let header = unsafe { &*(ace_ptr.cast::<ACE_HEADER>()) };
        if header.AceType != ACE_TYPE_ACCESS_DENIED {
            continue;
        }
        // Pomijamy wpisy odziedziczone (`INHERITED_ACE`), ponieważ zostaną automatycznie usunięte po zdjęciu na rodzicu.
        if (header.AceFlags & (INHERITED_ACE.0 as u8)) != 0 {
            continue;
        }
        // SAFETY: Dla `ACCESS_DENIED_ACE_TYPE` struktura ma układ `ACCESS_DENIED_ACE` zakończony SID-em w `SidStart`.
        let denied = unsafe { &*(ace_ptr.cast::<ACCESS_DENIED_ACE>()) };
        let ace_sid = PSID(std::ptr::addr_of!(denied.SidStart) as *mut c_void);
        // SAFETY: `ace_sid`, `interactive_sid` i `legacy_users_sid` są ważnymi strukturami `SID`.
        let matches_target = unsafe {
            EqualSid(ace_sid, interactive_sid).is_ok()
                || EqualSid(ace_sid, legacy_users_sid).is_ok()
        };
        if matches_target {
            // SAFETY: Usuwamy dopasowany jawny wpis `DENY` z mutowalnego `p_dacl`.
            if unsafe { DeleteAce(p_dacl, idx) }.is_ok() {
                modified = true;
            }
        }
    }

    if modified {
        // SAFETY: Zapisujemy oczyszczony `p_dacl` zachowując automatyczne dziedziczenie obiektu.
        let set_rc = unsafe {
            SetNamedSecurityInfoW(
                PWSTR(path_w.as_ptr() as *mut u16),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(p_dacl),
                None,
            )
        };
        if set_rc != WIN32_ERROR(0) {
            return Err(set_rc);
        }
    }

    Ok(())
}

fn dacl_has_explicit_deny_mask(p_dacl: *const ACL, target_sid: PSID, mask: u32) -> bool {
    if p_dacl.is_null() {
        return false;
    }
    let mut size_info = ACL_SIZE_INFORMATION::default();
    // SAFETY: Odczyt rozmiaru ważnego `ACL`.
    let ok = unsafe {
        GetAclInformation(
            p_dacl,
            (&mut size_info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
            u32::try_from(size_of::<ACL_SIZE_INFORMATION>()).unwrap_or(12),
            AclSizeInformation,
        )
    };
    if ok.is_err() {
        return false;
    }
    for idx in 0..size_info.AceCount {
        let mut ace_ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `idx < size_info.AceCount`.
        if unsafe { GetAce(p_dacl, idx, &mut ace_ptr) }.is_err() || ace_ptr.is_null() {
            continue;
        }
        // SAFETY: Nagłówek każdego wpisu ACE ma typ `ACE_HEADER`.
        let header = unsafe { &*(ace_ptr.cast::<ACE_HEADER>()) };
        if header.AceType != ACE_TYPE_ACCESS_DENIED
            || (header.AceFlags & (INHERITED_ACE.0 as u8)) != 0
        {
            continue;
        }
        // SAFETY: Dla `ACCESS_DENIED_ACE_TYPE` pamięć odpowiada `ACCESS_DENIED_ACE`.
        let denied = unsafe { &*(ace_ptr.cast::<ACCESS_DENIED_ACE>()) };
        let ace_sid = PSID(std::ptr::addr_of!(denied.SidStart) as *mut c_void);
        // SAFETY: Sprawdzenie identyczności SID-u i wymaganej maski praw.
        if unsafe { EqualSid(ace_sid, target_sid).is_ok() } && (denied.Mask & mask) == mask {
            return true;
        }
    }
    false
}

#[derive(Default, Debug, Clone, Copy)]
struct DaclLockState {
    has_legacy_users_deny: bool,
    has_interactive_delete_deny: bool,
    has_interactive_delete_child_ci_deny: bool,
    has_any_other_interactive_deny: bool,
}

fn dacl_state_for_lock(
    p_dacl: *const ACL,
    interactive_sid: PSID,
    legacy_users_sid: PSID,
) -> DaclLockState {
    let mut state = DaclLockState::default();
    if p_dacl.is_null() {
        return state;
    }
    let mut size_info = ACL_SIZE_INFORMATION::default();
    // SAFETY: Odczyt rozmiaru ważnego `ACL`.
    let ok = unsafe {
        GetAclInformation(
            p_dacl,
            (&mut size_info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
            u32::try_from(size_of::<ACL_SIZE_INFORMATION>()).unwrap_or(12),
            AclSizeInformation,
        )
    };
    if ok.is_err() {
        return state;
    }
    for idx in 0..size_info.AceCount {
        let mut ace_ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `idx < size_info.AceCount`.
        if unsafe { GetAce(p_dacl, idx, &mut ace_ptr) }.is_err() || ace_ptr.is_null() {
            continue;
        }
        // SAFETY: Nagłówek każdego wpisu ACE ma typ `ACE_HEADER`.
        let header = unsafe { &*(ace_ptr.cast::<ACE_HEADER>()) };
        if header.AceType != ACE_TYPE_ACCESS_DENIED
            || (header.AceFlags & (INHERITED_ACE.0 as u8)) != 0
        {
            continue;
        }
        // SAFETY: Dla `ACCESS_DENIED_ACE_TYPE` pamięć odpowiada `ACCESS_DENIED_ACE`.
        let denied = unsafe { &*(ace_ptr.cast::<ACCESS_DENIED_ACE>()) };
        let ace_sid = PSID(std::ptr::addr_of!(denied.SidStart) as *mut c_void);
        // SAFETY: Bezpieczne porównanie SID-ów w obrębie bieżącego ACE.
        if unsafe { EqualSid(ace_sid, legacy_users_sid).is_ok() } {
            state.has_legacy_users_deny = true;
        } else if unsafe { EqualSid(ace_sid, interactive_sid).is_ok() } {
            let is_ci = (header.AceFlags & (CONTAINER_INHERIT_ACE.0 as u8)) != 0;
            if !is_ci && denied.Mask == ACCESS_DELETE_MASK {
                state.has_interactive_delete_deny = true;
            } else if is_ci && denied.Mask == FILE_DELETE_CHILD.0 {
                state.has_interactive_delete_child_ci_deny = true;
            } else {
                state.has_any_other_interactive_deny = true;
            }
        }
    }
    state
}

/// Nakłada na katalog główny blokadę `FILE_DELETE_CHILD` (dziedziczoną na podfoldery `CONTAINER_INHERIT_ACE`)
/// oraz nie-dziedziczoną blokadę `DELETE` chroniącą sam katalog główny przed usunięciem lub zmianą nazwy.
fn apply_root_dir_lock_acl(
    dir: &Path,
    interactive_sid: PSID,
    legacy_users_sid: PSID,
) -> Result<(), WIN32_ERROR> {
    let path_str = dir.to_string_lossy();
    let path_w = encode_utf16_nul(&path_str);

    // Szybkie sprawdzenie idempotentności przed jakąkolwiek modyfikacją ACL na NTFS.
    {
        let mut cur_dacl: *mut ACL = std::ptr::null_mut();
        let mut cur_sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: Odczyt bieżącego DACL w celu wykrycia czy wymagane wpisy są już obecne.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(path_w.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut cur_dacl),
                None,
                &mut cur_sd,
            )
        };
        let _cur_sd_guard = LocalAllocGuard(cur_sd.0);
        if rc == WIN32_ERROR(0) {
            let st = dacl_state_for_lock(cur_dacl, interactive_sid, legacy_users_sid);
            if !st.has_legacy_users_deny
                && !st.has_any_other_interactive_deny
                && st.has_interactive_delete_deny
                && st.has_interactive_delete_child_ci_deny
            {
                return Ok(());
            }
        }
    }

    strip_file_lock_aces(dir, interactive_sid, legacy_users_sid)?;

    let mut p_dacl: *mut ACL = std::ptr::null_mut();
    let mut p_sd = PSECURITY_DESCRIPTOR::default();

    // SAFETY: Pobiera bieżący DACL katalogu głównego po wyczyszczeniu starych blokad.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(path_w.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut p_dacl),
            None,
            &mut p_sd,
        )
    };
    let _sd_guard = LocalAllocGuard(p_sd.0);
    if rc != WIN32_ERROR(0) {
        return Err(rc);
    }

    let entries = [
        EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_DELETE_CHILD.0,
            grfAccessMode: DENY_ACCESS,
            grfInheritance: CONTAINER_INHERIT_ACE,
            Trustee: TRUSTEE_W {
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
                ptstrName: PWSTR(interactive_sid.0.cast()),
                ..Default::default()
            },
        },
        EXPLICIT_ACCESS_W {
            grfAccessPermissions: ACCESS_DELETE_MASK,
            grfAccessMode: DENY_ACCESS,
            grfInheritance: ACE_FLAGS(0),
            Trustee: TRUSTEE_W {
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
                ptstrName: PWSTR(interactive_sid.0.cast()),
                ..Default::default()
            },
        },
    ];

    let mut new_dacl: *mut ACL = std::ptr::null_mut();
    // SAFETY: Buduje nową listę DACL z dopisanym `DENY FILE_DELETE_CHILD` (`CI`) oraz `DENY DELETE` dla samego katalogu.
    let acl_rc = unsafe { SetEntriesInAclW(Some(&entries), Some(p_dacl), &mut new_dacl) };
    if acl_rc != WIN32_ERROR(0) {
        return Err(acl_rc);
    }
    let _new_dacl_guard = LocalAllocGuard(new_dacl.cast::<c_void>());

    // SAFETY: Nakłada zaktualizowaną listę DACL na katalog główny.
    let set_rc = unsafe {
        SetNamedSecurityInfoW(
            PWSTR(path_w.as_ptr() as *mut u16),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_dacl),
            None,
        )
    };
    if set_rc != WIN32_ERROR(0) {
        return Err(set_rc);
    }
    Ok(())
}

/// Nakłada nie-dziedziczone `DENY DELETE` dla `S-1-5-4` (`INTERACTIVE`) na już nazwany plik lub podfolder,
/// dzięki czemu nie można go usunąć, przenieść ani zmienić nazwy, ale nadal można tworzyć wewnątrz nowe elementy i zapisywać pliki.
pub fn lock_single_named_path(path: &Path) -> bool {
    if !path.exists() || is_reparse_or_ignored_dir(path) {
        return false;
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if is_mutable_new_or_temp_name(name) {
            return false;
        }
    }
    let Ok(interactive) = OwnedSid::from_str(INTERACTIVE_SID_STR) else {
        return false;
    };
    lock_single_named_path_with_sid(path, interactive.0).is_ok()
}

fn lock_single_named_path_with_sid(path: &Path, interactive_sid: PSID) -> Result<(), WIN32_ERROR> {
    let path_str = path.to_string_lossy();
    let path_w = encode_utf16_nul(&path_str);
    let mut p_dacl: *mut ACL = std::ptr::null_mut();
    let mut p_sd = PSECURITY_DESCRIPTOR::default();

    // SAFETY: Pobranie DACL pojedynczego pliku lub podfolderu.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(path_w.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut p_dacl),
            None,
            &mut p_sd,
        )
    };
    let _sd_guard = LocalAllocGuard(p_sd.0);
    if rc != WIN32_ERROR(0) {
        return Err(rc);
    }

    if dacl_has_explicit_deny_mask(p_dacl, interactive_sid, ACCESS_DELETE_MASK) {
        return Ok(());
    }

    let entry = [EXPLICIT_ACCESS_W {
        grfAccessPermissions: ACCESS_DELETE_MASK,
        grfAccessMode: DENY_ACCESS,
        grfInheritance: ACE_FLAGS(0),
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: PWSTR(interactive_sid.0.cast()),
            ..Default::default()
        },
    }];

    let mut new_dacl: *mut ACL = std::ptr::null_mut();
    // SAFETY: Dopisuje nie-dziedziczone `DENY DELETE` dla wskazanego pliku lub podfolderu.
    let acl_rc = unsafe { SetEntriesInAclW(Some(&entry), Some(p_dacl), &mut new_dacl) };
    if acl_rc != WIN32_ERROR(0) {
        return Err(acl_rc);
    }
    let _new_dacl_guard = LocalAllocGuard(new_dacl.cast::<c_void>());

    // SAFETY: Zapis nowego DACL na obiekcie docelowym.
    let set_rc = unsafe {
        SetNamedSecurityInfoW(
            PWSTR(path_w.as_ptr() as *mut u16),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_dacl),
            None,
        )
    };
    if set_rc != WIN32_ERROR(0) {
        return Err(set_rc);
    }
    Ok(())
}

fn ensure_named_path_locked_idempotent(
    path: &Path,
    interactive_sid: PSID,
    legacy_users_sid: PSID,
) -> Result<(), WIN32_ERROR> {
    let path_str = path.to_string_lossy();
    let path_w = encode_utf16_nul(&path_str);
    let mut cur_dacl: *mut ACL = std::ptr::null_mut();
    let mut cur_sd = PSECURITY_DESCRIPTOR::default();

    // SAFETY: Odczyt DACL obiektu w celu uniknięcia zbędnych zapisów NTFS przy starcie usługi.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(path_w.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut cur_dacl),
            None,
            &mut cur_sd,
        )
    };
    let _cur_sd_guard = LocalAllocGuard(cur_sd.0);
    if rc == WIN32_ERROR(0) {
        let st = dacl_state_for_lock(cur_dacl, interactive_sid, legacy_users_sid);
        if !st.has_legacy_users_deny
            && !st.has_any_other_interactive_deny
            && !st.has_interactive_delete_child_ci_deny
            && st.has_interactive_delete_deny
        {
            return Ok(());
        }
        if st.has_legacy_users_deny
            || st.has_any_other_interactive_deny
            || st.has_interactive_delete_child_ci_deny
        {
            let _ = strip_file_lock_aces(path, interactive_sid, legacy_users_sid);
        }
    }
    lock_single_named_path_with_sid(path, interactive_sid)
}

fn walk_dir_apply_lock(
    dir: &Path,
    depth: usize,
    active: bool,
    interactive_sid: PSID,
    legacy_users_sid: PSID,
) {
    if depth >= MAX_LOCK_WALK_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        if is_reparse_or_ignored_dir(&child) {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if active {
            let mutable_new = child
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_mutable_new_or_temp_name);
            if mutable_new {
                let _ = strip_file_lock_aces(&child, interactive_sid, legacy_users_sid);
            } else {
                let _ =
                    ensure_named_path_locked_idempotent(&child, interactive_sid, legacy_users_sid);
            }
        } else {
            let _ = strip_file_lock_aces(&child, interactive_sid, legacy_users_sid);
        }
        if is_dir {
            walk_dir_apply_lock(&child, depth + 1, active, interactive_sid, legacy_users_sid);
        }
    }
}

/// Nakłada lub zdejmuje precyzyjną ochronę NTFS na wskazanej liście katalogów i ich już nazwanej zawartości.
/// Zwraca liczbę pomyślnie przetworzonych katalogów głównych.
pub fn apply_file_lock_acl_on_dirs(dirs: &[PathBuf], active: bool) -> usize {
    let Ok(interactive) = OwnedSid::from_str(INTERACTIVE_SID_STR) else {
        warn!("Nie udało się utworzyć SID S-1-5-4 dla polityki plików");
        return 0;
    };
    let Ok(legacy_users) = OwnedSid::from_str(LEGACY_USERS_SID_STR) else {
        warn!("Nie udało się utworzyć SID S-1-5-32-545 dla polityki plików");
        return 0;
    };

    let mut ok_count = 0usize;
    for dir in dirs {
        if !dir.is_dir() || is_reparse_or_ignored_dir(dir) {
            continue;
        }
        let root_res = if active {
            apply_root_dir_lock_acl(dir, interactive.0, legacy_users.0)
        } else {
            strip_file_lock_aces(dir, interactive.0, legacy_users.0)
        };

        match root_res {
            Ok(()) => {
                walk_dir_apply_lock(dir, 0, active, interactive.0, legacy_users.0);
                ok_count += 1;
            }
            Err(err) => {
                warn!(
                    dir = %dir.display(),
                    active,
                    code = err.0,
                    "Aktualizacja ACL blokady plików na katalogu nie powiodła się"
                );
            }
        }
    }
    ok_count
}

/// Zapisuje lub zdejmuje trwałą ochronę przed usuwaniem, przenoszeniem i zmianą nazw już nazwanych plików i folderów uczniów.
/// Pozwala nadal tworzyć nowe foldery/pliki oraz nadać im pierwszą nazwę (np. zmienić „Nowy folder”).
pub fn apply_file_lock_policy(active: bool) -> bool {
    if let Err(err) = update_file_lock_flag(active) {
        warn!(error = %err, active, "Błąd aktualizacji flagi blokady plików");
    }
    set_explorer_no_save_settings(active);

    let dirs = collect_protected_user_directories();
    let applied_count = apply_file_lock_acl_on_dirs(&dirs, active);

    info!(
        active,
        directories = dirs.len(),
        applied_count,
        "Zastosowano precyzyjną systemową blokadę nazwanych plików i folderów (tworzenie nowych dozwolone)"
    );
    is_file_lock_active()
}

/// Jeśli blokada plików nie została zdjęta przez nauczyciela, wymusza ją przy instalacji i starcie usługi.
pub fn enforce_startup_file_lock_if_active() {
    let active = is_file_lock_active();
    set_tablica_policy_dword("FileOpsLocked", active);
    if active {
        let _ = apply_file_lock_policy(true);
    }
}

struct WatchedDirState {
    root: PathBuf,
    dir_handle: OwnedHandle,
    event_handle: OwnedHandle,
    overlapped: Box<OVERLAPPED>,
    buffer: Box<[u8; WATCH_DIR_BUFFER_BYTES]>,
    pending_read: bool,
}

impl WatchedDirState {
    fn arm_read(&mut self) -> bool {
        // SAFETY: `ResetEvent` zeruje zdarzenie przed asynchronicznym `ReadDirectoryChangesW`.
        unsafe {
            let _ = ResetEvent(self.event_handle.0);
        }
        *self.overlapped = OVERLAPPED {
            hEvent: self.event_handle.0,
            ..Default::default()
        };
        let mut returned = 0u32;
        // SAFETY: `dir_handle` otwarto z `FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED`,
        // a `buffer` i `overlapped` są przypięte na stercie w `Box`.
        let res = unsafe {
            ReadDirectoryChangesW(
                self.dir_handle.0,
                self.buffer.as_mut_ptr().cast::<c_void>(),
                u32::try_from(WATCH_DIR_BUFFER_BYTES).unwrap_or(16384),
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                Some(&mut returned),
                Some(self.overlapped.as_mut()),
                None,
            )
        };
        match res {
            Ok(()) => {
                self.pending_read = true;
                true
            }
            Err(err) if err.code().0 as u32 == ERROR_IO_PENDING.0 => {
                self.pending_read = true;
                true
            }
            Err(err) => {
                self.pending_read = false;
                debug!(dir = %self.root.display(), error = %err, "ReadDirectoryChangesW nie uruchomił obserwacji");
                false
            }
        }
    }
}

fn parse_notify_events(buf: &[u8], bytes_transferred: usize) -> Vec<(FILE_ACTION, String)> {
    let mut out = Vec::new();
    let limit = bytes_transferred.min(buf.len());
    let mut offset = 0usize;
    while offset + size_of::<FILE_NOTIFY_INFORMATION>() <= limit {
        // SAFETY: `offset + size_of::<FILE_NOTIFY_INFORMATION>() <= limit` dla poprawnie sformatowanego bufora `ReadDirectoryChangesW`.
        let info = unsafe { &*(buf.as_ptr().add(offset).cast::<FILE_NOTIFY_INFORMATION>()) };
        let name_bytes = info.FileNameLength as usize;
        let name_start = offset + 12;
        if name_bytes > 0 && name_start + name_bytes <= limit {
            let u16_len = name_bytes / 2;
            let mut u16_buf = Vec::with_capacity(u16_len);
            for i in 0..u16_len {
                let lo = buf[name_start + i * 2];
                let hi = buf[name_start + i * 2 + 1];
                u16_buf.push(u16::from_le_bytes([lo, hi]));
            }
            let rel = String::from_utf16_lossy(&u16_buf);
            if !rel.is_empty() {
                out.push((info.Action, rel));
            }
        }
        if info.NextEntryOffset == 0 {
            break;
        }
        let step = info.NextEntryOffset as usize;
        if step == 0 || offset.saturating_add(step) <= offset {
            break;
        }
        offset += step;
    }
    out
}

/// Uruchamia lekkiego, pasywnego (0% CPU) strażnika `ReadDirectoryChangesW`, który automatycznie obejmuje
/// ochroną przed usunięciem/zmianą nazwy nowe pliki i foldery natychmiast po nadaniu im docelowej nazwy.
pub fn spawn_file_lock_watcher(mut shutdown_rx: watch::Receiver<bool>) {
    let Ok(raw_shutdown_evt) = (unsafe { CreateEventW(None, true, false, None) }) else {
        warn!("Nie udało się utworzyć zdarzenia shutdown dla strażnika plików");
        return;
    };
    let shutdown_evt_raw = raw_shutdown_evt.0 as usize;

    tokio::spawn(async move {
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            if shutdown_rx.changed().await.is_err() {
                break;
            }
        }
        // SAFETY: Sygnalizuje przerwanie pętli `WaitForMultipleObjects` przy zamykaniu usługi.
        unsafe {
            let _ = SetEvent(HANDLE(shutdown_evt_raw as *mut c_void));
        }
    });

    if let Err(err) = std::thread::Builder::new()
        .name("tablica-file-lock-watcher".to_string())
        .spawn(move || {
            let shutdown_event = OwnedHandle(HANDLE(shutdown_evt_raw as *mut c_void));
            run_file_lock_watcher_thread(shutdown_event);
        })
    {
        warn!(error = %err, "Nie udało się uruchomić wątku strażnika plików");
    }
}

fn run_file_lock_watcher_thread(shutdown_event: OwnedHandle) {
    let candidate_dirs = collect_protected_user_directories();
    let mut watched: Vec<WatchedDirState> = Vec::new();

    for dir in candidate_dirs.into_iter().take(WATCHER_MAX_DIRS) {
        let dir_w = encode_utf16_nul(&dir.to_string_lossy());
        // SAFETY: Otwiera katalog roboczy ucznia wyłącznie w trybie odczytu listy zmian.
        let Ok(dir_h) = (unsafe {
            CreateFileW(
                PCWSTR(dir_w.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
        }) else {
            continue;
        };
        // SAFETY: Ręcznie resetowalne zdarzenie dla operacji overlapped w bieżącym katalogu.
        let Ok(evt_h) = (unsafe { CreateEventW(None, true, false, None) }) else {
            unsafe {
                let _ = CloseHandle(dir_h);
            }
            continue;
        };

        let mut item = WatchedDirState {
            root: dir,
            dir_handle: OwnedHandle(dir_h),
            event_handle: OwnedHandle(evt_h),
            overlapped: Box::new(OVERLAPPED::default()),
            buffer: Box::new([0u8; WATCH_DIR_BUFFER_BYTES]),
            pending_read: false,
        };
        if item.arm_read() {
            watched.push(item);
        }
    }

    if watched.is_empty() {
        return;
    }

    let mut wait_handles: Vec<HANDLE> = Vec::with_capacity(watched.len() + 1);
    let mut pending_locks: HashMap<PathBuf, Instant> = HashMap::new();
    let interactive_sid = OwnedSid::from_str(INTERACTIVE_SID_STR).ok();

    loop {
        wait_handles.clear();
        for w in &watched {
            wait_handles.push(w.event_handle.0);
        }
        let shutdown_idx = wait_handles.len();
        wait_handles.push(shutdown_event.0);

        let now = Instant::now();
        let next_due_ms = pending_locks
            .values()
            .map(|due| due.saturating_duration_since(now).as_millis() as u32)
            .min()
            .map(|ms| ms.clamp(50, 1500))
            .unwrap_or(INFINITE);

        // SAFETY: Wszystkie uchwyty w `wait_handles` pozostają otwarte przez całą iterację pętli.
        let wait_res = unsafe { WaitForMultipleObjects(&wait_handles, false, next_due_ms) };
        if wait_res.0 == WAIT_OBJECT_0.0 + u32::try_from(shutdown_idx).unwrap_or(0) {
            break;
        }

        if wait_res != WAIT_TIMEOUT {
            if let Some(rel) = wait_res.0.checked_sub(WAIT_OBJECT_0.0) {
                let idx = rel as usize;
                if let Some(item) = watched.get_mut(idx) {
                    let mut transferred = 0u32;
                    // SAFETY: Odczytuje wynik zakończonego `ReadDirectoryChangesW` dla zasygnalizowanego uchwytu.
                    let ov_res = unsafe {
                        GetOverlappedResult(
                            item.dir_handle.0,
                            item.overlapped.as_ref(),
                            &mut transferred,
                            false,
                        )
                    };
                    match ov_res {
                        Ok(()) => {
                            if transferred > 0 && is_file_lock_active() {
                                let events = parse_notify_events(
                                    item.buffer.as_slice(),
                                    transferred as usize,
                                );
                                for (action, rel_path) in events {
                                    if action != FILE_ACTION_ADDED
                                        && action != FILE_ACTION_RENAMED_NEW_NAME
                                    {
                                        continue;
                                    }
                                    if rel_path_has_ignored_component(Path::new(&rel_path)) {
                                        continue;
                                    }
                                    let full = item.root.join(&rel_path);
                                    if is_reparse_or_ignored_dir(&full) {
                                        continue;
                                    }
                                    let mutable_new = full
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .is_some_and(is_mutable_new_or_temp_name);
                                    if mutable_new {
                                        continue;
                                    }
                                    let delay_ms = if action == FILE_ACTION_RENAMED_NEW_NAME {
                                        200
                                    } else {
                                        1500
                                    };
                                    let due = Instant::now() + Duration::from_millis(delay_ms);
                                    pending_locks.insert(full, due);
                                }
                            }
                            let _ = item.arm_read();
                        }
                        Err(err) if err.code().0 as u32 == ERROR_OPERATION_ABORTED.0 => {
                            break;
                        }
                        Err(_) => {
                            let _ = item.arm_read();
                        }
                    }
                }
            }
        }

        if !pending_locks.is_empty() {
            let now = Instant::now();
            let mut ready_paths = Vec::new();
            for (path, due) in &pending_locks {
                if now >= *due {
                    ready_paths.push(path.clone());
                }
            }
            for path in ready_paths {
                pending_locks.remove(&path);
                if is_file_lock_active() && path.exists() {
                    if let Some(ref sid) = interactive_sid {
                        let _ = lock_single_named_path_with_sid(&path, sid.0);
                    } else {
                        let _ = lock_single_named_path(&path);
                    }
                }
            }
        }
    }

    for item in &watched {
        if item.pending_read {
            // SAFETY: Przerywamy oczekujące asynchroniczne `ReadDirectoryChangesW` przed zamknięciem uchwytów.
            unsafe {
                let _ = CancelIoEx(item.dir_handle.0, None);
            }
        }
    }
    let _ = WATCHER_EVENT_SHUTDOWN_SENTINEL;
}

// Usuwamy ostrzeżenie nieużywanego typu, gdy `WIN32_ERROR` występuje w podpisach pomocniczych.
#[allow(dead_code)]
fn _keep_win32_types_used(_: *const c_void, _: WIN32_ERROR) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_mutable_new_and_temp_names_vs_named_items() {
        assert!(is_mutable_new_or_temp_name("Nowy folder"));
        assert!(is_mutable_new_or_temp_name("Nowy folder (2)"));
        assert!(is_mutable_new_or_temp_name("Nowy dokument tekstowy.txt"));
        assert!(is_mutable_new_or_temp_name("New folder"));
        assert!(is_mutable_new_or_temp_name(
            "New Microsoft Word Document.docx"
        ));
        assert!(is_mutable_new_or_temp_name("~$praca.docx"));
        assert!(is_mutable_new_or_temp_name("pobieranie.crdownload"));
        assert!(is_mutable_new_or_temp_name("roboczy.tmp"));

        assert!(!is_mutable_new_or_temp_name("Jan_Kowalski"));
        assert!(!is_mutable_new_or_temp_name("Zadanie1.docx"));
        assert!(!is_mutable_new_or_temp_name("Prezentacja"));
        assert!(!is_mutable_new_or_temp_name("NowyJork.png"));
    }

    #[test]
    fn ntfs_allows_creating_and_renaming_new_folder_but_blocks_named_items() {
        let root = std::env::temp_dir().join(format!("tablica_fl_v211_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("mkdir root");

        let named_dir = root.join("StaryFolder");
        std::fs::create_dir_all(&named_dir).expect("mkdir named");
        let named_file = root.join("stary.txt");
        std::fs::write(&named_file, b"zadanie1").expect("seed write");

        let count_lock = apply_file_lock_acl_on_dirs(std::slice::from_ref(&root), true);
        assert_eq!(count_lock, 1);

        // 1. Odczyt i dopisywanie zawartości nadal działają
        assert_eq!(std::fs::read(&named_file).expect("read"), b"zadanie1");
        std::fs::write(&named_file, b"zadanie1_edytowane").expect("edit existing allowed");

        // 2. Utworzenie "Nowy folder" i nadanie mu docelowej nazwy musi się udać
        let new_folder = root.join("Nowy folder");
        std::fs::create_dir(&new_folder).expect("create Nowy folder");
        let renamed_folder = root.join("ZadanieJana");
        std::fs::rename(&new_folder, &renamed_folder).expect("rename Nowy folder -> ZadanieJana");

        // 3. Utworzenie nowego pliku w root oraz wewnątrz nazwanego folderu musi się udać
        let note = root.join("notatka.txt");
        std::fs::write(&note, b"ok").expect("create note");
        let inside = renamed_folder.join("plik2.txt");
        std::fs::write(&inside, b"ok2").expect("create inside named folder");

        // 4. Już nazwane obiekty przed blokadą nie mogą zostać usunięte ani przemianowane
        assert!(std::fs::remove_file(&named_file).is_err());
        assert!(std::fs::rename(&named_file, root.join("zmienione.txt")).is_err());
        assert!(std::fs::remove_dir_all(&named_dir).is_err());
        assert!(std::fs::rename(&named_dir, root.join("InnyFolder")).is_err());

        // 5. Po zablokowaniu nowo nazwanego folderu nie można zmienić jego nazwy ani go usunąć,
        // ale nadal można tworzyć wewnątrz "Nowy folder"
        assert!(lock_single_named_path(&renamed_folder));
        assert!(std::fs::rename(&renamed_folder, root.join("KolejnaNazwa")).is_err());
        assert!(std::fs::remove_dir_all(&renamed_folder).is_err());
        let nested_new = renamed_folder.join("Nowy folder");
        std::fs::create_dir(&nested_new).expect("create Nowy folder inside locked named folder");

        // 6. Po odblokowaniu przez nauczyciela wszystko znów można zmieniać i usuwać
        let count_unlock = apply_file_lock_acl_on_dirs(std::slice::from_ref(&root), false);
        assert_eq!(count_unlock, 1);

        std::fs::rename(&named_file, root.join("po_odblokowaniu.txt")).expect("rename restored");
        std::fs::remove_dir_all(&root).expect("cleanup root");
    }

    #[test]
    fn ignored_components_filter_dev_directories() {
        assert!(rel_path_has_ignored_component(Path::new(
            "projekt\\.git\\objects\\aa"
        )));
        assert!(rel_path_has_ignored_component(Path::new(
            "app/node_modules/lodash/index.js"
        )));
        assert!(rel_path_has_ignored_component(Path::new(
            "python\\.venv\\Lib\\site.py"
        )));
        assert!(rel_path_has_ignored_component(Path::new(
            "src/__pycache__/main.cpython-312.pyc"
        )));
        assert!(!rel_path_has_ignored_component(Path::new(
            "ZadanieJana\\plik2.txt"
        )));
    }
}
