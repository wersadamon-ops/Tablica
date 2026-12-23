use anyhow::Context;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tablica_protocol::personalization_assets::{
    build_black_cursor_cur_bytes, build_navy_wallpaper_bmp, CursorRole,
    CURSOR_ACCESSIBILITY_SIZE_POLICY, CURSOR_ACCESSIBILITY_TYPE_BLACK, CURSOR_POLICY_BASE_PX,
    TABLICA_BLACK_CURSOR_SCHEME_NAME,
};
use tracing::{info, warn};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegEnumKeyExW, RegFlushKey, RegSetValueExW,
    HKEY, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE,
    REG_SZ,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

pub const CURSORS_DIR: &str = r"C:\Program Files\LabAgent\assets\cursors";
pub const WALLPAPER_BMP_PATH: &str = r"C:\Program Files\LabAgent\assets\wallpaper-navy.bmp";
pub const PERSONALIZATION_UNLOCKED_FLAG_PATH: &str =
    r"C:\ProgramData\TablicaLabAgent\personalization-unlocked.flag";
const LEGACY_PERSONALIZATION_UNLOCKED_FLAG_PATH: &str =
    r"C:\Program Files\LabAgent\assets\personalization-unlocked.flag";
const ASSETS_VERSION_MARKER_PATH: &str =
    r"C:\Program Files\LabAgent\assets\cursors\cursors_b5_v4.ok";
const SETTINGS_PAGE_VISIBILITY_LOCKED: &str =
    "hide:colors;personalization;personalization-background;personalization-colors;themes;lockscreen;easeofaccess-mousepointer;easeofaccess-cursor;easeofaccess-mouse;accessibility-mousepointer;accessibility-mouse;mousetouch;mouse;devices-mouse";
const SETTINGS_PAGE_VISIBILITY_CURSOR_ONLY: &str =
    "hide:easeofaccess-mousepointer;easeofaccess-cursor;easeofaccess-mouse;accessibility-mousepointer;accessibility-mouse;mousetouch;mouse;devices-mouse";
const TEMP_OFFLINE_HIVE_NAME: &str = "TablicaOfflineUserHive";

struct OwnedRegKey(HKEY);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Uchwyt klucza rejestru pochodzi z `RegCreateKeyExW` i zamykany jest dokładnie raz.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct OfflineHiveMountGuard {
    hku_key: String,
    mounted: bool,
}

impl OfflineHiveMountGuard {
    fn mount(ntuser_dat: &Path) -> Option<Self> {
        let hku_key = format!(r"HKU\{TEMP_OFFLINE_HIVE_NAME}");
        let _ = Command::new("reg.exe")
            .args(["unload", &hku_key])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output();

        let dat_str = ntuser_dat.to_string_lossy().into_owned();
        let out = Command::new("reg.exe")
            .args(["load", &hku_key, &dat_str])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output()
            .ok()?;

        if out.status.success() {
            Some(Self {
                hku_key,
                mounted: true,
            })
        } else {
            None
        }
    }
}

impl Drop for OfflineHiveMountGuard {
    fn drop(&mut self) {
        if self.mounted {
            // SAFETY: Opróżnia zapisane klucze przed odmontowaniem gałęzi offline `NTUSER.DAT`.
            unsafe {
                let _ = RegFlushKey(HKEY_USERS);
            }
            let _ = Command::new("reg.exe")
                .args(["unload", &self.hku_key])
                .creation_flags(CREATE_NO_WINDOW.0)
                .output();
            self.mounted = false;
        }
    }
}

fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn u16_slice_as_bytes(units: &[u16]) -> &[u8] {
    // SAFETY: `u16` ma wyrównanie 2 bajty bez paddingu; konwersja wyłącznie do odczytu `RegSetValueExW`.
    unsafe { std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2) }
}

fn reg_create_key(root: HKEY, subkey: &str) -> Result<OwnedRegKey, WIN32_ERROR> {
    let subkey_w = encode_utf16_nul(subkey);
    let mut handle = HKEY::default();
    // SAFETY: `subkey_w` jest prawidłowym ciągiem UTF-16 zakończonym NUL.
    let err = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE | KEY_READ,
            None,
            &mut handle,
            None,
        )
    };
    if err.0 == 0 {
        Ok(OwnedRegKey(handle))
    } else {
        Err(err)
    }
}

fn reg_set_sz(key: &OwnedRegKey, name: &str, value: &str) -> Result<(), WIN32_ERROR> {
    let name_w = encode_utf16_nul(name);
    let val_w = encode_utf16_nul(value);
    // SAFETY: `key.0` jest otwartym uchwytem klucza rejestru.
    let err = unsafe {
        RegSetValueExW(
            key.0,
            PCWSTR(name_w.as_ptr()),
            0,
            REG_SZ,
            Some(u16_slice_as_bytes(&val_w)),
        )
    };
    if err.0 == 0 {
        Ok(())
    } else {
        Err(err)
    }
}

fn reg_set_dword(key: &OwnedRegKey, name: &str, value: u32) -> Result<(), WIN32_ERROR> {
    let name_w = encode_utf16_nul(name);
    let bytes = value.to_le_bytes();
    // SAFETY: `bytes` ma dokładny rozmiar 4 bajtów dla typu `REG_DWORD`.
    let err = unsafe { RegSetValueExW(key.0, PCWSTR(name_w.as_ptr()), 0, REG_DWORD, Some(&bytes)) };
    if err.0 == 0 {
        Ok(())
    } else {
        Err(err)
    }
}

fn reg_delete_value(root: HKEY, subkey: &str, value_name: &str) {
    let subkey_w = encode_utf16_nul(subkey);
    let value_w = encode_utf16_nul(value_name);
    // SAFETY: Czyszczenie pojedynczej wartości w istniejącym kluczu rejestru.
    unsafe {
        let _ = RegDeleteKeyValueW(root, PCWSTR(subkey_w.as_ptr()), PCWSTR(value_w.as_ptr()));
    }
}

/// Zwraca `true`, gdy trwałe wymuszenie trybu jasnego, granatowej tapety i czarnego kursora 12 jest aktywne.
/// Domyślnie na stanowisku ucznia jest `true` (brak flagi odblokowania).
pub fn is_personalization_locked() -> bool {
    !Path::new(PERSONALIZATION_UNLOCKED_FLAG_PATH).is_file()
        && !Path::new(LEGACY_PERSONALIZATION_UNLOCKED_FLAG_PATH).is_file()
}

/// Tworzy lub weryfikuje pliki zasobów (granatową tapetę BMP oraz 17 czarnych kursorów 96 px) w `C:\Program Files\LabAgent\assets`.
pub fn ensure_personalization_assets() -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(CURSORS_DIR)
        .with_context(|| format!("Nie można utworzyć katalogu zasobów {CURSORS_DIR}"))?;

    if !Path::new(WALLPAPER_BMP_PATH).is_file() {
        let bmp = build_navy_wallpaper_bmp(1920, 1080);
        std::fs::write(WALLPAPER_BMP_PATH, &bmp)
            .with_context(|| format!("Nie można zapisać tapety {WALLPAPER_BMP_PATH}"))?;
    }

    let marker_ok = Path::new(ASSETS_VERSION_MARKER_PATH).is_file();
    let all_cur_present = CursorRole::ALL
        .iter()
        .all(|role| Path::new(CURSORS_DIR).join(role.black_filename()).is_file());

    if !marker_ok || !all_cur_present {
        for role in CursorRole::ALL {
            let cur_path = Path::new(CURSORS_DIR).join(role.black_filename());
            let cur_bytes = build_black_cursor_cur_bytes(role);
            std::fs::write(&cur_path, &cur_bytes)
                .with_context(|| format!("Nie można zapisać kursora {}", cur_path.display()))?;
        }
        let _ = std::fs::write(ASSETS_VERSION_MARKER_PATH, b"v4_spi_setcursors_size5");
    }

    Ok(PathBuf::from(WALLPAPER_BMP_PATH))
}

fn enumerate_loaded_user_hives() -> Vec<String> {
    let mut sids = Vec::new();
    let mut idx = 0u32;
    let mut name_buf = [0u16; 256];

    loop {
        let mut name_len = u32::try_from(name_buf.len()).unwrap_or(256);
        // SAFETY: Iteruje podklucze `HKEY_USERS` w buforze na stosie.
        let err = unsafe {
            RegEnumKeyExW(
                HKEY_USERS,
                idx,
                PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                PWSTR::null(),
                None,
                None,
            )
        };
        if err.0 != 0 {
            break;
        }
        let name = String::from_utf16_lossy(&name_buf[..(name_len as usize).min(name_buf.len())]);
        let upper = name.to_ascii_uppercase();
        if (upper.starts_with("S-1-5-21-") && !upper.ends_with("_CLASSES")) || name == ".DEFAULT" {
            sids.push(name);
        }
        idx = idx.saturating_add(1);
    }

    sids
}

fn apply_hklm_policies(locked: bool) {
    if locked {
        let explorer_sub = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";
        if let Ok(key) = reg_create_key(HKEY_LOCAL_MACHINE, explorer_sub) {
            let _ = reg_set_sz(
                &key,
                "SettingsPageVisibility",
                SETTINGS_PAGE_VISIBILITY_LOCKED,
            );
            let _ = reg_set_dword(&key, "NoThemesTab", 1);
            let _ = reg_set_dword(&key, "DisallowCpl", 1);
        }
        let disallow_sub =
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\DisallowCpl";
        if let Ok(key) = reg_create_key(HKEY_LOCAL_MACHINE, disallow_sub) {
            let _ = reg_set_sz(&key, "1", "main.cpl");
            let _ = reg_set_sz(&key, "2", "desk.cpl");
        }

        let ad_sub = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\ActiveDesktop";
        if let Ok(key) = reg_create_key(HKEY_LOCAL_MACHINE, ad_sub) {
            let _ = reg_set_dword(&key, "NoChangingWallPaper", 1);
        }

        let sys_sub = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
        if let Ok(key) = reg_create_key(HKEY_LOCAL_MACHINE, sys_sub) {
            let _ = reg_set_sz(&key, "Wallpaper", WALLPAPER_BMP_PATH);
            let _ = reg_set_sz(&key, "WallpaperStyle", "10");
            let _ = reg_set_dword(&key, "NoDispBackgroundPage", 1);
            let _ = reg_set_dword(&key, "NoDispAppearancePage", 1);
        }

        let pers_sub = r"SOFTWARE\Policies\Microsoft\Windows\Personalization";
        if let Ok(key) = reg_create_key(HKEY_LOCAL_MACHINE, pers_sub) {
            let _ = reg_set_dword(&key, "NoChangingLockScreen", 1);
        }
    } else {
        let explorer_sub = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";
        if let Ok(key) = reg_create_key(HKEY_LOCAL_MACHINE, explorer_sub) {
            let _ = reg_set_sz(
                &key,
                "SettingsPageVisibility",
                SETTINGS_PAGE_VISIBILITY_CURSOR_ONLY,
            );
            let _ = reg_set_dword(&key, "DisallowCpl", 1);
        }
        reg_delete_value(HKEY_LOCAL_MACHINE, explorer_sub, "NoThemesTab");
        let disallow_sub =
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\DisallowCpl";
        if let Ok(key) = reg_create_key(HKEY_LOCAL_MACHINE, disallow_sub) {
            let _ = reg_set_sz(&key, "1", "main.cpl");
        }
        reg_delete_value(HKEY_LOCAL_MACHINE, disallow_sub, "2");

        reg_delete_value(
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\ActiveDesktop",
            "NoChangingWallPaper",
        );

        let sys_sub = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
        reg_delete_value(HKEY_LOCAL_MACHINE, sys_sub, "Wallpaper");
        reg_delete_value(HKEY_LOCAL_MACHINE, sys_sub, "WallpaperStyle");
        reg_delete_value(HKEY_LOCAL_MACHINE, sys_sub, "NoDispBackgroundPage");
        reg_delete_value(HKEY_LOCAL_MACHINE, sys_sub, "NoDispAppearancePage");

        reg_delete_value(
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Policies\Microsoft\Windows\Personalization",
            "NoChangingLockScreen",
        );
    }
}

fn subkey_in_prefix(prefix: &str, sub: &str) -> String {
    if prefix.is_empty() {
        sub.to_string()
    } else {
        format!(r"{prefix}\{sub}")
    }
}

fn resolve_windows_cursors_dir() -> String {
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    format!(r"{}\cursors", sys_root.trim_end_matches('\\'))
}

fn apply_permanent_cursor_to_user_hive(root: HKEY, prefix: &str) {
    if let Ok(key) = reg_create_key(root, &subkey_in_prefix(prefix, r"Control Panel\Cursors")) {
        let _ = reg_set_sz(&key, "", TABLICA_BLACK_CURSOR_SCHEME_NAME);
        let _ = reg_set_dword(&key, "Scheme Source", 2);
        let _ = reg_set_dword(&key, "CursorBaseSize", CURSOR_POLICY_BASE_PX);
        for role in CursorRole::ALL {
            let full_cur = format!(r"{CURSORS_DIR}\{}", role.black_filename());
            let _ = reg_set_sz(&key, role.registry_value_name(), &full_cur);
        }
    }

    if let Ok(key) = reg_create_key(
        root,
        &subkey_in_prefix(prefix, r"Software\Microsoft\Accessibility"),
    ) {
        let _ = reg_set_dword(&key, "CursorType", CURSOR_ACCESSIBILITY_TYPE_BLACK);
        let _ = reg_set_dword(&key, "CursorSize", CURSOR_ACCESSIBILITY_SIZE_POLICY);
    }
}

fn restore_default_cursor_in_user_hive(root: HKEY, prefix: &str) {
    let win_cur = resolve_windows_cursors_dir();
    if let Ok(key) = reg_create_key(root, &subkey_in_prefix(prefix, r"Control Panel\Cursors")) {
        let _ = reg_set_sz(&key, "", "Windows Aero");
        let _ = reg_set_dword(&key, "Scheme Source", 2);
        let _ = reg_set_dword(&key, "CursorBaseSize", 32);
        for role in CursorRole::ALL {
            let aero = role.default_aero_filename();
            let val = if aero.is_empty() {
                String::new()
            } else {
                format!(r"{win_cur}\{aero}")
            };
            let _ = reg_set_sz(&key, role.registry_value_name(), &val);
        }
    }
    if let Ok(key) = reg_create_key(
        root,
        &subkey_in_prefix(prefix, r"Software\Microsoft\Accessibility"),
    ) {
        let _ = reg_set_dword(&key, "CursorType", 0);
        let _ = reg_set_dword(&key, "CursorSize", 1);
    }
}

fn apply_personalization_to_user_hive(root: HKEY, prefix: &str, locked: bool) {
    if locked {
        if let Ok(key) = reg_create_key(
            root,
            &subkey_in_prefix(
                prefix,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            ),
        ) {
            let _ = reg_set_dword(&key, "AppsUseLightTheme", 1);
            let _ = reg_set_dword(&key, "SystemUsesLightTheme", 1);
            let _ = reg_set_dword(&key, "ColorPrevalence", 0);
        }

        if let Ok(key) = reg_create_key(root, &subkey_in_prefix(prefix, r"Control Panel\Desktop")) {
            let _ = reg_set_sz(&key, "Wallpaper", WALLPAPER_BMP_PATH);
            let _ = reg_set_sz(&key, "WallpaperStyle", "10");
            let _ = reg_set_sz(&key, "TileWallpaper", "0");
        }

        apply_permanent_cursor_to_user_hive(root, prefix);

        if let Ok(key) = reg_create_key(
            root,
            &subkey_in_prefix(
                prefix,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
            ),
        ) {
            let _ = reg_set_sz(&key, "Wallpaper", WALLPAPER_BMP_PATH);
            let _ = reg_set_sz(&key, "WallpaperStyle", "10");
            let _ = reg_set_dword(&key, "NoDispAppearancePage", 1);
            let _ = reg_set_dword(&key, "NoDispBackgroundPage", 1);
        }

        if let Ok(key) = reg_create_key(
            root,
            &subkey_in_prefix(
                prefix,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\ActiveDesktop",
            ),
        ) {
            let _ = reg_set_dword(&key, "NoChangingWallPaper", 1);
        }

        if let Ok(key) = reg_create_key(
            root,
            &subkey_in_prefix(
                prefix,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer",
            ),
        ) {
            let _ = reg_set_sz(
                &key,
                "SettingsPageVisibility",
                SETTINGS_PAGE_VISIBILITY_LOCKED,
            );
            let _ = reg_set_dword(&key, "NoThemesTab", 1);
            let _ = reg_set_dword(&key, "DisallowCpl", 1);
        }
        if let Ok(key) = reg_create_key(
            root,
            &subkey_in_prefix(
                prefix,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\DisallowCpl",
            ),
        ) {
            let _ = reg_set_sz(&key, "1", "main.cpl");
            let _ = reg_set_sz(&key, "2", "desk.cpl");
        }
    } else {
        let sys_pol = subkey_in_prefix(
            prefix,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
        );
        reg_delete_value(root, &sys_pol, "Wallpaper");
        reg_delete_value(root, &sys_pol, "WallpaperStyle");
        reg_delete_value(root, &sys_pol, "NoDispAppearancePage");
        reg_delete_value(root, &sys_pol, "NoDispBackgroundPage");

        reg_delete_value(
            root,
            &subkey_in_prefix(
                prefix,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\ActiveDesktop",
            ),
            "NoChangingWallPaper",
        );

        let exp_pol = subkey_in_prefix(
            prefix,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer",
        );
        if let Ok(key) = reg_create_key(root, &exp_pol) {
            let _ = reg_set_sz(
                &key,
                "SettingsPageVisibility",
                SETTINGS_PAGE_VISIBILITY_CURSOR_ONLY,
            );
            let _ = reg_set_dword(&key, "DisallowCpl", 1);
        }
        reg_delete_value(root, &exp_pol, "NoThemesTab");
        let disallow_sub = subkey_in_prefix(
            prefix,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\DisallowCpl",
        );
        if let Ok(key) = reg_create_key(root, &disallow_sub) {
            let _ = reg_set_sz(&key, "1", "main.cpl");
        }
        reg_delete_value(root, &disallow_sub, "2");

        // Odblokowanie motywu i tapety pozostawia czarny kursor rozmiaru 5 (96 px) na stałe.
        apply_permanent_cursor_to_user_hive(root, prefix);
    }
}

fn discover_user_profile_hives() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let users_root = Path::new(r"C:\Users");
    let Ok(entries) = std::fs::read_dir(users_root) else {
        return paths;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(name.as_str(), "public" | "all users" | "default user" | "") {
            continue;
        }
        let dat = dir.join("NTUSER.DAT");
        if dat.is_file() {
            paths.push(dat);
        }
    }
    paths
}

/// Nakłada lub zdejmuje trwałą politykę kont uczniów (tryb jasny, granatowa tapeta, blokada zmian),
/// zawsze utrzymując na stałe czarny kursor rozmiaru 5 (96 px).
pub fn apply_system_personalization_policy(locked: bool) -> bool {
    if let Err(err) = ensure_personalization_assets() {
        warn!(error = %err, "Nie udało się utworzyć zasobów tapety/kursorów");
    }
    if locked {
        if Path::new(PERSONALIZATION_UNLOCKED_FLAG_PATH).exists() {
            let _ = std::fs::remove_file(PERSONALIZATION_UNLOCKED_FLAG_PATH);
        }
        if Path::new(LEGACY_PERSONALIZATION_UNLOCKED_FLAG_PATH).exists() {
            let _ = std::fs::remove_file(LEGACY_PERSONALIZATION_UNLOCKED_FLAG_PATH);
        }
    } else {
        let _ = std::fs::create_dir_all(r"C:\ProgramData\TablicaLabAgent");
        let _ = std::fs::write(PERSONALIZATION_UNLOCKED_FLAG_PATH, b"unlocked");
        if Path::new(LEGACY_PERSONALIZATION_UNLOCKED_FLAG_PATH).exists() {
            let _ = std::fs::remove_file(LEGACY_PERSONALIZATION_UNLOCKED_FLAG_PATH);
        }
    }

    crate::service::file_lock_policy::set_tablica_policy_dword("PersonalizationLocked", locked);
    apply_hklm_policies(locked);

    let loaded_hives = enumerate_loaded_user_hives();
    for sid in &loaded_hives {
        apply_personalization_to_user_hive(HKEY_USERS, sid, locked);
    }

    // Zapis również w niezaładowanych profilach oraz profilu `C:\Users\Default\NTUSER.DAT`
    // dla nowych kont uczniów logujących się pierwszy raz w pracowni.
    let mut offline_applied = 0usize;
    for dat in discover_user_profile_hives() {
        if let Some(_mount) = OfflineHiveMountGuard::mount(&dat) {
            apply_personalization_to_user_hive(HKEY_USERS, TEMP_OFFLINE_HIVE_NAME, locked);
            offline_applied += 1;
        }
    }

    info!(
        locked,
        loaded_profiles = loaded_hives.len(),
        offline_profiles = offline_applied,
        "Zastosowano politykę wyglądu oraz stały czarny kursor rozmiaru 5 (96 px) na kontach stanowiska"
    );
    is_personalization_locked()
}

/// Szybkie nałożenie aktywnych polityk i wygenerowanie plików `.cur` przy starcie usługi przed uruchomieniem helpera;
/// wolniejsze profile offline (`NTUSER.DAT`) są odświeżane w tle.
pub fn enforce_fast_online_personalization_if_locked() {
    let locked = is_personalization_locked();
    if Path::new(LEGACY_PERSONALIZATION_UNLOCKED_FLAG_PATH).is_file() && !locked {
        let _ = std::fs::create_dir_all(r"C:\ProgramData\TablicaLabAgent");
        let _ = std::fs::write(PERSONALIZATION_UNLOCKED_FLAG_PATH, b"unlocked");
        let _ = std::fs::remove_file(LEGACY_PERSONALIZATION_UNLOCKED_FLAG_PATH);
    }
    crate::service::file_lock_policy::set_tablica_policy_dword("PersonalizationLocked", locked);

    if let Err(err) = ensure_personalization_assets() {
        warn!(error = %err, "Nie udało się utworzyć zasobów tapety/kursorów przy starcie");
    }
    if locked {
        apply_hklm_policies(true);
    }

    let loaded_hives = enumerate_loaded_user_hives();
    for sid in &loaded_hives {
        if locked {
            apply_personalization_to_user_hive(HKEY_USERS, sid, true);
        } else {
            apply_permanent_cursor_to_user_hive(HKEY_USERS, sid);
        }
    }

    std::thread::spawn(move || {
        for dat in discover_user_profile_hives() {
            if let Some(_mount) = OfflineHiveMountGuard::mount(&dat) {
                if locked {
                    apply_personalization_to_user_hive(HKEY_USERS, TEMP_OFFLINE_HIVE_NAME, true);
                } else {
                    apply_permanent_cursor_to_user_hive(HKEY_USERS, TEMP_OFFLINE_HIVE_NAME);
                }
            }
        }
    });
}

/// Jeśli funkcja nie została odblokowana przez admina/nauczyciela, wymusza zasady przy instalacji i starcie usługi,
/// a przy odblokowanym motywie utrzymuje na stałe czarny kursor rozmiaru 5 (96 px).
pub fn enforce_startup_personalization_if_locked() {
    if is_personalization_locked() {
        let _ = apply_system_personalization_policy(true);
    } else {
        crate::service::file_lock_policy::set_tablica_policy_dword("PersonalizationLocked", false);
        if let Err(err) = ensure_personalization_assets() {
            warn!(error = %err, "Nie udało się utworzyć zasobów kursorów przy starcie");
        }
        let loaded_hives = enumerate_loaded_user_hives();
        for sid in &loaded_hives {
            apply_permanent_cursor_to_user_hive(HKEY_USERS, sid);
        }
        for dat in discover_user_profile_hives() {
            if let Some(_mount) = OfflineHiveMountGuard::mount(&dat) {
                apply_permanent_cursor_to_user_hive(HKEY_USERS, TEMP_OFFLINE_HIVE_NAME);
            }
        }
        // SAFETY: Opróżniamy bufory `HKEY_USERS` po zapisie ustawień kursora w profilach.
        unsafe {
            let _ = RegFlushKey(HKEY_USERS);
        }
    }
}

/// Przywraca domyślny kursor `Windows Aero` (`32 px`) wyłącznie podczas deinstalacji agenta.
pub fn restore_default_cursors_on_uninstall() {
    let loaded_hives = enumerate_loaded_user_hives();
    for sid in &loaded_hives {
        restore_default_cursor_in_user_hive(HKEY_USERS, sid);
    }
    for dat in discover_user_profile_hives() {
        if let Some(_mount) = OfflineHiveMountGuard::mount(&dat) {
            restore_default_cursor_in_user_hive(HKEY_USERS, TEMP_OFFLINE_HIVE_NAME);
        }
    }
    // SAFETY: Opróżniamy `HKEY_USERS` po przywróceniu domyślnych kursorów podczas deinstalacji.
    unsafe {
        let _ = RegFlushKey(HKEY_USERS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_asset_paths_and_page_visibility_mask() {
        assert!(WALLPAPER_BMP_PATH.ends_with("wallpaper-navy.bmp"));
        assert!(CURSORS_DIR.starts_with(r"C:\Program Files\LabAgent"));
        assert!(SETTINGS_PAGE_VISIBILITY_LOCKED.contains("easeofaccess-mousepointer"));
        assert!(SETTINGS_PAGE_VISIBILITY_CURSOR_ONLY.contains("easeofaccess-mousepointer"));
        assert!(SETTINGS_PAGE_VISIBILITY_CURSOR_ONLY.contains("mousetouch"));
        assert!(SETTINGS_PAGE_VISIBILITY_LOCKED.contains("personalization-background"));
        assert!(SETTINGS_PAGE_VISIBILITY_LOCKED.contains("colors"));
        assert_eq!(CURSOR_POLICY_BASE_PX, 96);
        assert_eq!(CURSOR_ACCESSIBILITY_SIZE_POLICY, 5);
        assert_eq!(CURSOR_ACCESSIBILITY_TYPE_BLACK, 1);
    }
}
