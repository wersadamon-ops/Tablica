use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;
use tracing::{info, warn};
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, FreeLibrary, HANDLE, HMODULE, WIN32_ERROR};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegOpenKeyExW,
    RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_DWORD, REG_MULTI_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_DWORD,
};
use windows::Win32::System::Threading::{
    OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};

pub const GAMES_BLOCK_FLAG_PATH: &str = r"C:\ProgramData\TablicaLabAgent\games-block.flag";
pub const CONTENT_UNLOCKED_FLAG_PATH: &str =
    r"C:\ProgramData\TablicaLabAgent\content-unlocked.flag";
pub const EXAM_BLOCK_FLAG_PATH: &str = r"C:\ProgramData\TablicaLabAgent\exam-mode.flag";
const DATA_DIR: &str = r"C:\ProgramData\TablicaLabAgent";
const HOSTS_MARKER: &str = "# TABLICA_RMM_BLOCK";
const EXAM_HOSTS_MARKER: &str = "# TABLICA_EXAM_BLOCK";
const NRPT_RULE_SUBKEY: &str =
    r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig\TablicaRmmBlock";
const EXAM_NRPT_RULE_SUBKEY: &str =
    r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig\TablicaExamBlock";
const IFEO_BASE_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options";
const EXPLORER_POLICIES_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";
const EXPLORER_DISALLOW_RUN_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\DisallowRun";

const EXAM_EXTRA_DOMAINS: &[&str] = &[
    "chatgpt.com",
    "chat.openai.com",
    "openai.com",
    "claude.ai",
    "anthropic.com",
    "gemini.google.com",
    "aistudio.google.com",
    "copilot.microsoft.com",
    "perplexity.ai",
    "deepseek.com",
    "chat.deepseek.com",
    "grok.com",
    "poe.com",
    "phind.com",
    "you.com",
    "character.ai",
    "huggingface.co",
    "blackbox.ai",
    "codeium.com",
    "cursor.com",
    "v0.dev",
    "bolt.new",
    "lovable.dev",
    "brainly.pl",
    "brainly.com",
    "zadane.pl",
    "odrabiamy.pl",
    "zapytaj.onet.pl",
    "bryk.pl",
    "sciaga.pl",
    "klp.pl",
    "pastebin.com",
    "gist.github.com",
    "chegg.com",
    "coursehero.com",
    "discordapp.com",
    "web.whatsapp.com",
    "whatsapp.com",
    "messenger.com",
    "facebook.com",
    "web.telegram.org",
    "telegram.org",
    "reddit.com",
    "x.com",
    "twitter.com",
    "snapchat.com",
];

const EXAM_COMMUNICATOR_PROCESS_NAMES: &[&str] = &[
    "chatgpt.exe",
    "claude.exe",
    "whatsapp.exe",
    "telegram.exe",
    "signal.exe",
];

const BLOCKED_DOMAINS: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "youtube-nocookie.com",
    "googlevideo.com",
    "ytimg.com",
    "poki.com",
    "poki.pl",
    "crazygames.com",
    "roblox.com",
    "rbxcdn.com",
    "tiktok.com",
    "twitch.tv",
    "discord.com",
    "discord.gg",
    "instagram.com",
    "gry.pl",
    "friv.com",
    "coolmathgames.com",
    "steampowered.com",
    "steamcommunity.com",
    "epicgames.com",
    "geforcenow.com",
    "krunker.io",
    "slither.io",
    "agar.io",
    "1v1.lol",
    "kurnik.pl",
    "jeja.pl",
    "kick.com",
    "y8.com",
    "kizi.com",
    "miniclip.com",
    "armorgames.com",
    "kongregate.com",
    "silvergames.com",
    "addictinggames.com",
    "agame.com",
    "twoplayergames.org",
    "playhop.com",
    "gameflare.com",
    "lagged.com",
    "onlinegames.io",
    "itch.io",
    "bloxd.io",
    "smashkarts.io",
    "diep.io",
    "paper-io.com",
    "hole.io",
    "shellshock.io",
    "skribbl.io",
    "gartic.io",
    "garticphone.com",
    "tetr.io",
    "wyspagier.pl",
    "giercownia.pl",
    "1001gry.pl",
    "gry-online.pl",
    "grajteraz.pl",
    "gierki.pl",
    "supergry.pl",
    "snokido.com",
    "kbhgames.com",
    "gamepix.com",
    "gamejolt.com",
    "gamezop.com",
    "gamedistribution.com",
    "gamemonetize.com",
];

const EXTRA_HOSTS_SUBDOMAINS: &[&str] = &[
    "m.youtube.com",
    "music.youtube.com",
    "studio.youtube.com",
    "shorts.youtube.com",
    "i.ytimg.com",
    "s.ytimg.com",
    "store.steampowered.com",
];

const CHROMIUM_POLICY_BASES: &[&str] = &[
    r"SOFTWARE\Policies\Google\Chrome",
    r"SOFTWARE\Policies\Microsoft\Edge",
    r"SOFTWARE\Policies\BraveSoftware\Brave",
    r"SOFTWARE\Policies\Opera Software\Opera",
    r"SOFTWARE\Policies\Vivaldi",
];

const FIREFOX_DOH_KEY: &str = r"SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS";
const FIREFOX_FILTER_ROOT: &str = r"SOFTWARE\Policies\Mozilla\Firefox\WebsiteFilter";

const BROWSER_PROCESS_NAMES: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "brave.exe",
    "opera.exe",
    "opera_gx.exe",
    "vivaldi.exe",
];

const GAME_PROCESS_NAMES: &[&str] = &[
    "robloxplayerbeta.exe",
    "robloxstudiobeta.exe",
    "robloxplayerlauncher.exe",
    "roblox.exe",
    "steam.exe",
    "steamwebhelper.exe",
    "discord.exe",
    "minecraft.exe",
    "minecraft.windows.exe",
    "minecraftlauncher.exe",
    "tlauncher.exe",
    "epicgameslauncher.exe",
    "fortniteclient-win64-shipping.exe",
    "riotclientservices.exe",
    "riotclientux.exe",
    "leagueclient.exe",
    "valorant.exe",
    "cs2.exe",
    "csgo.exe",
    "hl2.exe",
    "gta5.exe",
    "genshinimpact.exe",
    "starrail.exe",
    "battle.net.exe",
    "eadesktop.exe",
    "upc.exe",
    "ubisoftconnect.exe",
    "galaxyclient.exe",
    "overwolf.exe",
    "curseforge.exe",
    "prismlauncher.exe",
    "lunar client.exe",
    "feather.exe",
    "badlion client.exe",
    "hd-player.exe",
    "bluestacks.exe",
    "nox.exe",
    "ldplayer.exe",
    "osu!.exe",
    "geometrydash.exe",
    "among us.exe",
    "terraria.exe",
    "brawlhalla.exe",
    "stumble guys.exe",
];

/// Podsumowanie wykonania natywnego przełączenia blokady treści i gier.
#[derive(Debug, Default, Clone)]
pub struct ContentBlockSummary {
    pub active: bool,
    pub killed_network_services: usize,
    pub killed_games: usize,
}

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

struct OwnedModule(HMODULE);

impl Drop for OwnedModule {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Moduł załadowany przez `LoadLibraryW` zwalniany jest raz po wyjściu z zakresu.
            unsafe {
                let _ = FreeLibrary(self.0);
            }
        }
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Uchwyt systemowy otwarty przez bieżący proces jest zwalniany dokładnie raz.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn u16_slice_as_bytes(units: &[u16]) -> &[u8] {
    // SAFETY: `u16` nie ma paddingu i jego wyrównanie jest równe 2; rzutowanie na bajty o długości `units.len() * 2`
    // wyłącznie do odczytu pod `RegSetValueExW` mieści się dokładnie w granicach bufora `units`.
    unsafe { std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2) }
}

/// Koduje listę łańcuchów do formatu `REG_MULTI_SZ` (UTF-16LE z terminatorem `\0\0`).
pub fn encode_multi_sz_utf16(items: &[&str]) -> Vec<u8> {
    let mut units = Vec::new();
    for item in items {
        let trimmed = item.trim();
        if !trimmed.is_empty() {
            units.extend(trimmed.encode_utf16());
            units.push(0);
        }
    }
    if units.is_empty() {
        units.push(0);
    }
    units.push(0);
    u16_slice_as_bytes(&units).to_vec()
}

static BLOCK_CACHE_INIT: OnceLock<Instant> = OnceLock::new();
static BLOCK_CACHE_LAST_CHECK_MS: AtomicU64 = AtomicU64::new(0);
static BLOCK_CACHE_KNOWN: AtomicBool = AtomicBool::new(false);
static BLOCK_CACHE_VALUE: AtomicBool = AtomicBool::new(false);
static EXAM_CACHE_LAST_CHECK_MS: AtomicU64 = AtomicU64::new(0);
static EXAM_CACHE_KNOWN: AtomicBool = AtomicBool::new(false);
static EXAM_CACHE_VALUE: AtomicBool = AtomicBool::new(false);

fn monotonic_ms() -> u64 {
    let base = BLOCK_CACHE_INIT.get_or_init(Instant::now);
    base.elapsed().as_millis().max(1) as u64
}

/// Zwraca informację, czy blokada YouTube i gier jest aktualnie aktywna (domyślnie aktywna na stałe, z cache 5 s).
pub fn is_content_block_active() -> bool {
    let now = monotonic_ms();
    if BLOCK_CACHE_KNOWN.load(Ordering::Relaxed) {
        let prev = BLOCK_CACHE_LAST_CHECK_MS.load(Ordering::Relaxed);
        if now.saturating_sub(prev) < 5_000 {
            return BLOCK_CACHE_VALUE.load(Ordering::Relaxed);
        }
    }
    let active = !Path::new(CONTENT_UNLOCKED_FLAG_PATH).is_file();
    BLOCK_CACHE_VALUE.store(active, Ordering::Release);
    BLOCK_CACHE_LAST_CHECK_MS.store(now, Ordering::Release);
    BLOCK_CACHE_KNOWN.store(true, Ordering::Release);
    active
}

/// Zwraca informację, czy tryb sprawdzianu (AI i ściągi) jest aktualnie aktywny.
pub fn is_exam_mode_active() -> bool {
    let now = monotonic_ms();
    if EXAM_CACHE_KNOWN.load(Ordering::Relaxed) {
        let prev = EXAM_CACHE_LAST_CHECK_MS.load(Ordering::Relaxed);
        if now.saturating_sub(prev) < 5_000 {
            return EXAM_CACHE_VALUE.load(Ordering::Relaxed);
        }
    }
    let active = Path::new(EXAM_BLOCK_FLAG_PATH).is_file();
    EXAM_CACHE_VALUE.store(active, Ordering::Release);
    EXAM_CACHE_LAST_CHECK_MS.store(now, Ordering::Release);
    EXAM_CACHE_KNOWN.store(true, Ordering::Release);
    active
}

/// Lista głównych blokowanych domen.
pub fn blocked_domains() -> &'static [&'static str] {
    BLOCKED_DOMAINS
}

/// Nakłada lub zdejmuje wielowarstwową blokadę YouTube, gier i komunikatorów w czystym Ruście (bez PowerShella).
pub fn apply_content_block(active: bool) -> ContentBlockSummary {
    let mut summary = ContentBlockSummary {
        active,
        killed_network_services: 0,
        killed_games: 0,
    };

    if !active && Path::new(EXAM_BLOCK_FLAG_PATH).exists() {
        let _ = std::fs::remove_file(EXAM_BLOCK_FLAG_PATH);
    }
    let exam_active = active && is_exam_mode_active();

    if let Err(err) = update_block_flag_file(active) {
        warn!(error = %err, active, "Nie udało się zaktualizować flagi blokady treści");
    }

    if let Err(err) = apply_nrpt_dns_rule(active, exam_active) {
        warn!(error = %err, active, "Błąd aktualizacji reguły NRPT DnsPolicyConfig");
    }

    if let Err(err) = update_hosts_file(active, exam_active) {
        warn!(error = %err, active, "Błąd aktualizacji systemowego pliku hosts");
    }

    if let Err(err) = apply_browser_policies(active, exam_active) {
        warn!(error = %err, active, "Błąd aktualizacji polityk przeglądarek w rejestrze");
    }

    if let Err(err) = apply_game_execution_policies(active) {
        warn!(error = %err, active, "Błąd aktualizacji polityk IFEO/DisallowRun dla gier");
    }

    flush_windows_dns_and_policies();
    summary.killed_network_services = restart_browser_network_services();

    if active {
        if exam_active {
            summary.killed_games = terminate_processes_by_name_groups(&[
                GAME_PROCESS_NAMES,
                EXAM_COMMUNICATOR_PROCESS_NAMES,
            ]);
        } else {
            summary.killed_games = terminate_processes_by_name_groups(&[GAME_PROCESS_NAMES]);
        }
    }

    info!(
        active = summary.active,
        exam_active,
        killed_network_services = summary.killed_network_services,
        killed_games = summary.killed_games,
        "Zastosowano natywny stan blokady YouTube/gier"
    );
    summary
}

/// Nakłada lub zdejmuje wielowarstwowy tryb sprawdzianu (AI, ściągi, komunikatory) w czystym Ruście (bez PowerShella).
pub fn apply_exam_mode(active: bool) -> ContentBlockSummary {
    if active {
        if let Err(err) = std::fs::create_dir_all(DATA_DIR) {
            warn!(error = %err, "Nie można utworzyć katalogu flag dla trybu sprawdzianu");
        }
        if let Err(err) = std::fs::write(EXAM_BLOCK_FLAG_PATH, b"1") {
            warn!(error = %err, "Nie można zapisać exam-mode.flag");
        }
    } else if Path::new(EXAM_BLOCK_FLAG_PATH).exists() {
        let _ = std::fs::remove_file(EXAM_BLOCK_FLAG_PATH);
    }

    let now = monotonic_ms();
    EXAM_CACHE_VALUE.store(active, Ordering::Release);
    EXAM_CACHE_LAST_CHECK_MS.store(now, Ordering::Release);
    EXAM_CACHE_KNOWN.store(true, Ordering::Release);
    crate::service::file_lock_policy::set_tablica_policy_dword("ExamModeLocked", active);

    let effective_content_block = if active {
        true
    } else {
        is_content_block_active()
    };
    apply_content_block(effective_content_block)
}

/// Jeśli aktywna jest flaga blokady, natychmiast kończy uruchomione procesy gier i komunikatorów w jednym przelocie.
pub fn enforce_games_block_if_active() {
    if !is_content_block_active() {
        return;
    }
    if is_exam_mode_active() {
        let _ = terminate_processes_by_name_groups(&[
            GAME_PROCESS_NAMES,
            EXAM_COMMUNICATOR_PROCESS_NAMES,
        ]);
    } else {
        let _ = terminate_processes_by_name_groups(&[GAME_PROCESS_NAMES]);
    }
}

fn hklm_subkey_exists(subkey: &str) -> bool {
    let subkey_w = encode_utf16_nul(subkey);
    let mut handle = HKEY::default();
    // SAFETY: Testuje istnienie klucza `HKLM` z prawem tylko-do-odczytu `KEY_READ`.
    let err = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut handle,
        )
    };
    if err.0 == 0 && !handle.is_invalid() {
        // SAFETY: Zamyka otwarty uchwyt `RegOpenKeyExW`.
        unsafe {
            let _ = RegCloseKey(handle);
        }
        true
    } else {
        false
    }
}

fn is_startup_content_block_already_synced(exam_active: bool) -> bool {
    if !hklm_subkey_exists(NRPT_RULE_SUBKEY) {
        return false;
    }
    if exam_active && !hklm_subkey_exists(EXAM_NRPT_RULE_SUBKEY) {
        return false;
    }
    let Ok(hosts) = std::fs::read_to_string(resolve_hosts_path()) else {
        return false;
    };
    if !hosts.contains(HOSTS_MARKER) {
        return false;
    }
    if exam_active && !hosts.contains(EXAM_HOSTS_MARKER) {
        return false;
    }
    true
}

/// Jeśli blokada YouTube i gier nie została odblokowana przez nauczyciela, nakłada ją trwale na starcie.
/// Gdy reguły NRPT i `hosts` są już zapisane, pomija ciężkie czyszczenie DNS i ubijanie usług sieciowych przeglądarek.
pub fn enforce_startup_content_block_if_locked() {
    let active = is_content_block_active();
    crate::service::file_lock_policy::set_tablica_policy_dword("ContentBlockLocked", active);
    if active {
        let exam_active = is_exam_mode_active();
        crate::service::file_lock_policy::set_tablica_policy_dword("ExamModeLocked", exam_active);
        if is_startup_content_block_already_synced(exam_active) {
            enforce_games_block_if_active();
        } else {
            let _ = apply_content_block(true);
        }
    }
}

fn update_block_flag_file(active: bool) -> std::io::Result<()> {
    if Path::new(GAMES_BLOCK_FLAG_PATH).exists() {
        let _ = std::fs::remove_file(GAMES_BLOCK_FLAG_PATH);
    }
    if active {
        if Path::new(CONTENT_UNLOCKED_FLAG_PATH).exists() {
            std::fs::remove_file(CONTENT_UNLOCKED_FLAG_PATH)?;
        }
    } else {
        std::fs::create_dir_all(DATA_DIR)?;
        std::fs::write(CONTENT_UNLOCKED_FLAG_PATH, b"unlocked")?;
    }
    let now = monotonic_ms();
    BLOCK_CACHE_VALUE.store(active, Ordering::Release);
    BLOCK_CACHE_LAST_CHECK_MS.store(now, Ordering::Release);
    BLOCK_CACHE_KNOWN.store(true, Ordering::Release);
    crate::service::file_lock_policy::set_tablica_policy_dword("ContentBlockLocked", active);
    if !active {
        crate::service::file_lock_policy::set_tablica_policy_dword("ExamModeLocked", false);
        EXAM_CACHE_VALUE.store(false, Ordering::Release);
        EXAM_CACHE_LAST_CHECK_MS.store(now, Ordering::Release);
        EXAM_CACHE_KNOWN.store(true, Ordering::Release);
    }
    Ok(())
}

fn reg_create_hklm_key(subkey: &str) -> Result<OwnedRegKey, WIN32_ERROR> {
    let subkey_w = encode_utf16_nul(subkey);
    let mut handle = HKEY::default();
    // SAFETY: `subkey_w` jest prawidłowym ciągiem UTF-16 zakończonym NUL, a `handle` przyjmuje otwarty uchwyt HKEY.
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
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
    if err.0 == 0 {
        Ok(OwnedRegKey(handle))
    } else {
        Err(err)
    }
}

fn reg_set_sz(key: &OwnedRegKey, name: &str, value: &str) -> Result<(), WIN32_ERROR> {
    let name_w = encode_utf16_nul(name);
    let val_w = encode_utf16_nul(value);
    // SAFETY: `key.0` jest otwartym kluczem `HKEY` z `KEY_WRITE`, a bufory są zakończone NUL.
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
    // SAFETY: `key.0` jest otwartym kluczem `HKEY` z `KEY_WRITE`, a `bytes` ma dokładny rozmiar `REG_DWORD` (4 B).
    let err = unsafe { RegSetValueExW(key.0, PCWSTR(name_w.as_ptr()), 0, REG_DWORD, Some(&bytes)) };
    if err.0 == 0 {
        Ok(())
    } else {
        Err(err)
    }
}

fn reg_set_multi_sz(key: &OwnedRegKey, name: &str, items: &[&str]) -> Result<(), WIN32_ERROR> {
    let name_w = encode_utf16_nul(name);
    let payload = encode_multi_sz_utf16(items);
    // SAFETY: `payload` zawiera poprawnie zakodowany ciąg `REG_MULTI_SZ` UTF-16LE zakończony `\0\0`.
    let err = unsafe {
        RegSetValueExW(
            key.0,
            PCWSTR(name_w.as_ptr()),
            0,
            REG_MULTI_SZ,
            Some(&payload),
        )
    };
    if err.0 == 0 {
        Ok(())
    } else {
        Err(err)
    }
}

fn reg_delete_tree_hklm(subkey: &str) {
    let subkey_w = encode_utf16_nul(subkey);
    // SAFETY: `subkey_w` wskazuje gałąź pod `HKEY_LOCAL_MACHINE`; brak klucza zwraca kod błędu ignorowany bezpiecznie.
    unsafe {
        let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(subkey_w.as_ptr()));
    }
}

fn reg_delete_value_hklm(subkey: &str, value_name: &str) {
    let subkey_w = encode_utf16_nul(subkey);
    let value_w = encode_utf16_nul(value_name);
    // SAFETY: `subkey_w` i `value_w` są zakończonymi NUL łańcuchami UTF-16 pod `HKEY_LOCAL_MACHINE`.
    unsafe {
        let _ = RegDeleteKeyValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey_w.as_ptr()),
            PCWSTR(value_w.as_ptr()),
        );
    }
}

fn write_nrpt_rule_subkey(subkey: &str, comment: &str, domains: &[&str]) -> Result<(), String> {
    let key = reg_create_hklm_key(subkey)
        .map_err(|e| format!("RegCreateKeyExW({subkey}) -> WIN32_ERROR({})", e.0))?;

    let mut patterns = Vec::with_capacity(domains.len() * 2);
    for domain in domains {
        patterns.push(format!(".{domain}"));
        patterns.push((*domain).to_string());
    }
    let refs: Vec<&str> = patterns.iter().map(String::as_str).collect();

    reg_set_dword(&key, "Version", 2).map_err(|e| format!("NRPT Version WIN32_ERROR({})", e.0))?;
    reg_set_dword(&key, "ConfigOptions", 0x8)
        .map_err(|e| format!("NRPT ConfigOptions WIN32_ERROR({})", e.0))?;
    reg_set_sz(&key, "GenericDNSServers", "0.0.0.0")
        .map_err(|e| format!("NRPT GenericDNSServers WIN32_ERROR({})", e.0))?;
    reg_set_sz(&key, "Comment", comment)
        .map_err(|e| format!("NRPT Comment WIN32_ERROR({})", e.0))?;
    reg_set_multi_sz(&key, "Name", &refs).map_err(|e| format!("NRPT Name WIN32_ERROR({})", e.0))?;
    Ok(())
}

fn apply_nrpt_dns_rule(active: bool, exam_active: bool) -> Result<(), String> {
    if !active {
        reg_delete_tree_hklm(NRPT_RULE_SUBKEY);
        reg_delete_tree_hklm(EXAM_NRPT_RULE_SUBKEY);
        return Ok(());
    }

    write_nrpt_rule_subkey(NRPT_RULE_SUBKEY, "TABLICA_RMM_BLOCK", blocked_domains())?;
    if exam_active {
        write_nrpt_rule_subkey(
            EXAM_NRPT_RULE_SUBKEY,
            "TABLICA_EXAM_BLOCK",
            EXAM_EXTRA_DOMAINS,
        )?;
    } else {
        reg_delete_tree_hklm(EXAM_NRPT_RULE_SUBKEY);
    }
    Ok(())
}

fn resolve_hosts_path() -> PathBuf {
    if let Ok(sys_root) = std::env::var("SystemRoot") {
        if !sys_root.trim().is_empty() {
            return PathBuf::from(sys_root)
                .join("System32")
                .join("drivers")
                .join("etc")
                .join("hosts");
        }
    }
    PathBuf::from(r"C:\Windows\System32\drivers\etc\hosts")
}

/// Przekształca treść pliku `hosts`, dodając lub usuwając wpisy blokady gier oraz opcjonalnie AI/ściąg.
pub fn rewrite_hosts_content_with_exam(existing: &str, active: bool, include_exam: bool) -> String {
    let mut kept_lines: Vec<String> = existing
        .lines()
        .filter(|line| !line.contains(HOSTS_MARKER) && !line.contains(EXAM_HOSTS_MARKER))
        .map(str::to_string)
        .collect();

    if active {
        let mut all_hosts: Vec<String> = Vec::with_capacity(blocked_domains().len() * 2 + 8);
        for d in blocked_domains() {
            all_hosts.push((*d).to_string());
            all_hosts.push(format!("www.{d}"));
        }
        for extra in EXTRA_HOSTS_SUBDOMAINS {
            let s = (*extra).to_string();
            if !all_hosts.iter().any(|h| h == &s) {
                all_hosts.push(s);
            }
        }
        for host in all_hosts {
            kept_lines.push(format!("0.0.0.0 {host} {HOSTS_MARKER}"));
            kept_lines.push(format!(":: {host} {HOSTS_MARKER}"));
        }

        if include_exam {
            let mut exam_hosts: Vec<String> = Vec::with_capacity(EXAM_EXTRA_DOMAINS.len() * 2);
            for d in EXAM_EXTRA_DOMAINS {
                exam_hosts.push((*d).to_string());
                if !d.starts_with("chat.") && !d.starts_with("web.") && !d.starts_with("gist.") {
                    exam_hosts.push(format!("www.{d}"));
                }
            }
            for host in exam_hosts {
                kept_lines.push(format!("0.0.0.0 {host} {EXAM_HOSTS_MARKER}"));
                kept_lines.push(format!(":: {host} {EXAM_HOSTS_MARKER}"));
            }
        }
    }

    if kept_lines.is_empty() {
        String::new()
    } else {
        let mut out = kept_lines.join("\r\n");
        out.push_str("\r\n");
        out
    }
}

/// Przekształca treść pliku `hosts`, dodając lub usuwając wpisy oznaczone `# TABLICA_RMM_BLOCK` (oraz `# TABLICA_EXAM_BLOCK`).
#[cfg(test)]
pub fn rewrite_hosts_content(existing: &str, active: bool) -> String {
    rewrite_hosts_content_with_exam(existing, active, false)
}

fn update_hosts_file(active: bool, exam_active: bool) -> std::io::Result<()> {
    let hosts_path = resolve_hosts_path();
    let existing = match std::fs::read_to_string(&hosts_path) {
        Ok(txt) => txt,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };

    let updated = rewrite_hosts_content_with_exam(&existing, active, exam_active);

    if hosts_path.exists() {
        if let Ok(meta) = std::fs::metadata(&hosts_path) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                // `tablica-agent-service` działa wyłącznie na Windows; na Windows `set_readonly(false)`
                // zdejmuje jedynie atrybut `FILE_ATTRIBUTE_READONLY` z pliku `hosts`.
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = std::fs::set_permissions(&hosts_path, perms);
            }
        }
    } else if let Some(parent) = hosts_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    std::fs::write(&hosts_path, updated.as_bytes())
}

fn reg_read_hklm_dword(subkey: &str, value_name: &str) -> Option<u32> {
    let sub_w = encode_utf16_nul(subkey);
    let val_w = encode_utf16_nul(value_name);
    let mut out = 0u32;
    let mut size = 4u32;
    // SAFETY: Bezpieczny odczyt wartości `REG_DWORD` z `HKEY_LOCAL_MACHINE`.
    let err = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub_w.as_ptr()),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut out as *mut u32).cast::<c_void>()),
            Some(&mut size),
        )
    };
    if err.0 == 0 {
        Some(out)
    } else {
        None
    }
}

fn apply_browser_policies(active: bool, exam_active: bool) -> Result<(), String> {
    if active {
        for base in CHROMIUM_POLICY_BASES {
            if let Ok(key) = reg_create_hklm_key(base) {
                let _ = reg_set_sz(&key, "DnsOverHttpsMode", "off");
                let _ = reg_set_dword(&key, "QuicAllowed", 0);
            }
            let blocklist_path = format!(r"{base}\URLBlocklist");
            reg_delete_tree_hklm(&blocklist_path);
            if let Ok(bl_key) = reg_create_hklm_key(&blocklist_path) {
                let mut idx = 1usize;
                for domain in BLOCKED_DOMAINS {
                    let _ = reg_set_sz(&bl_key, &idx.to_string(), domain);
                    idx += 1;
                }
                if exam_active {
                    for domain in EXAM_EXTRA_DOMAINS {
                        let _ = reg_set_sz(&bl_key, &idx.to_string(), domain);
                        idx += 1;
                    }
                }
            }
        }

        if let Ok(ff_doh) = reg_create_hklm_key(FIREFOX_DOH_KEY) {
            let _ = reg_set_dword(&ff_doh, "Enabled", 0);
        }
        reg_delete_tree_hklm(FIREFOX_FILTER_ROOT);
        let ff_block_key = format!(r"{FIREFOX_FILTER_ROOT}\Block");
        if let Ok(ff_bl) = reg_create_hklm_key(&ff_block_key) {
            let mut idx = 1usize;
            for domain in BLOCKED_DOMAINS {
                let _ = reg_set_sz(&ff_bl, &idx.to_string(), &format!("*://{domain}/*"));
                idx += 1;
                let _ = reg_set_sz(&ff_bl, &idx.to_string(), &format!("*://*.{domain}/*"));
                idx += 1;
            }
            if exam_active {
                for domain in EXAM_EXTRA_DOMAINS {
                    let _ = reg_set_sz(&ff_bl, &idx.to_string(), &format!("*://{domain}/*"));
                    idx += 1;
                    let _ = reg_set_sz(&ff_bl, &idx.to_string(), &format!("*://*.{domain}/*"));
                    idx += 1;
                }
            }
        }
    } else {
        for base in CHROMIUM_POLICY_BASES {
            reg_delete_value_hklm(base, "DnsOverHttpsMode");
            reg_delete_value_hklm(base, "QuicAllowed");
            let blocklist_path = format!(r"{base}\URLBlocklist");
            reg_delete_tree_hklm(&blocklist_path);
        }
        reg_delete_tree_hklm(FIREFOX_DOH_KEY);
        reg_delete_tree_hklm(FIREFOX_FILTER_ROOT);
    }

    Ok(())
}

fn apply_game_execution_policies(active: bool) -> Result<(), String> {
    if active {
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let systray_path = PathBuf::from(sys_root.trim_end_matches('\\'))
            .join("System32")
            .join("systray.exe");
        let use_ifeo = systray_path.is_file();
        let debugger_val = systray_path.to_string_lossy().into_owned();

        if use_ifeo {
            for exe in GAME_PROCESS_NAMES {
                let sub = format!(r"{IFEO_BASE_SUBKEY}\{exe}");
                if let Ok(key) = reg_create_hklm_key(&sub) {
                    let _ = reg_set_sz(&key, "Debugger", &debugger_val);
                    let _ = reg_set_dword(&key, "TablicaManaged", 1);
                }
            }
        }

        if let Ok(exp) = reg_create_hklm_key(EXPLORER_POLICIES_SUBKEY) {
            let _ = reg_set_dword(&exp, "DisallowRun", 1);
        }
        reg_delete_tree_hklm(EXPLORER_DISALLOW_RUN_SUBKEY);
        if let Ok(dis) = reg_create_hklm_key(EXPLORER_DISALLOW_RUN_SUBKEY) {
            for (idx, exe) in GAME_PROCESS_NAMES.iter().enumerate() {
                let _ = reg_set_sz(&dis, &(idx + 1).to_string(), exe);
            }
        }
    } else {
        for exe in GAME_PROCESS_NAMES {
            let sub = format!(r"{IFEO_BASE_SUBKEY}\{exe}");
            if reg_read_hklm_dword(&sub, "TablicaManaged") == Some(1) {
                reg_delete_tree_hklm(&sub);
            }
        }
        reg_delete_value_hklm(EXPLORER_POLICIES_SUBKEY, "DisallowRun");
        reg_delete_tree_hklm(EXPLORER_DISALLOW_RUN_SUBKEY);
    }
    Ok(())
}

/// Wywołuje natywne API Win32 `dnsapi!DnsFlushResolverCache` oraz `userenv!RefreshPolicyEx`
/// bez tworzenia podprocesów powłoki.
pub fn flush_windows_dns_and_policies() {
    let dnsapi_w = encode_utf16_nul("dnsapi.dll");
    // SAFETY: Dynamicznie ładujemy standardową bibliotekę systemową `dnsapi.dll` oraz opcjonalną
    // funkcję `DnsFlushResolverCache` bez parametrów.
    unsafe {
        if let Ok(raw_mod) = LoadLibraryW(PCWSTR(dnsapi_w.as_ptr())) {
            let _module = OwnedModule(raw_mod);
            if let Some(proc_ptr) =
                GetProcAddress(raw_mod, PCSTR(c"DnsFlushResolverCache".as_ptr().cast()))
            {
                let func: unsafe extern "system" fn() -> i32 = std::mem::transmute(proc_ptr);
                let _ = func();
            }
        }
    }

    let userenv_w = encode_utf16_nul("userenv.dll");
    // SAFETY: Dynamicznie ładujemy standardową bibliotekę `userenv.dll` i wywołujemy
    // `RefreshPolicyEx(TRUE, RP_FORCE)` (oba argumenty liczbowe) w celu wymuszenia odświeżenia polityk.
    unsafe {
        if let Ok(raw_mod) = LoadLibraryW(PCWSTR(userenv_w.as_ptr())) {
            let _module = OwnedModule(raw_mod);
            if let Some(proc_ptr) =
                GetProcAddress(raw_mod, PCSTR(c"RefreshPolicyEx".as_ptr().cast()))
            {
                let func: unsafe extern "system" fn(i32, u32) -> i32 =
                    std::mem::transmute(proc_ptr);
                let _ = func(1, 1);
            }
        }
    }
}

type NtQueryInfoFn = unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;

fn load_nt_query_info() -> Option<(OwnedModule, NtQueryInfoFn)> {
    let ntdll_w = encode_utf16_nul("ntdll.dll");
    // SAFETY: Ładujemy `ntdll.dll` i pobieramy wskaźnik `NtQueryInformationProcess` o dokładnej sygnaturze C.
    unsafe {
        let raw_mod = LoadLibraryW(PCWSTR(ntdll_w.as_ptr())).ok()?;
        let module = OwnedModule(raw_mod);
        let proc_ptr =
            GetProcAddress(raw_mod, PCSTR(c"NtQueryInformationProcess".as_ptr().cast()))?;
        let func: NtQueryInfoFn = std::mem::transmute(proc_ptr);
        Some((module, func))
    }
}

fn query_process_command_line(proc_handle: HANDLE, query_fn: NtQueryInfoFn) -> Option<String> {
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    let mut buf = vec![0u64; 2048];
    let byte_len = u32::try_from(buf.len() * std::mem::size_of::<u64>()).ok()?;
    let mut ret_len = 0u32;

    // SAFETY: `buf` ma pojemność 16 KiB oraz wyrównanie 8B dla struktury `UnicodeString`.
    let status = unsafe {
        query_fn(
            proc_handle,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr().cast::<c_void>(),
            byte_len,
            &mut ret_len,
        )
    };
    if status != 0 {
        return None;
    }

    // SAFETY: Przy sukcesie `NtQueryInformationProcess(60)` zapisuje na początku bufora `UnicodeString`,
    // którego wskaźnik `buffer` wskazuje na łańcuch UTF-16 w dalszej części tego samego bufora `buf`.
    unsafe {
        let us = &*(buf.as_ptr().cast::<UnicodeString>());
        if us.buffer.is_null() || us.length == 0 {
            return None;
        }
        let buf_start = buf.as_ptr() as usize;
        let buf_end = buf_start + buf.len() * std::mem::size_of::<u64>();
        let str_start = us.buffer as usize;
        let byte_count = usize::from(us.length);
        let str_end = str_start.checked_add(byte_count)?;
        if str_start < buf_start || str_end > buf_end || !str_start.is_multiple_of(2) {
            return None;
        }
        let char_count = byte_count / 2;
        let units = std::slice::from_raw_parts(us.buffer, char_count);
        Some(String::from_utf16_lossy(units))
    }
}

/// Restartuje wyłącznie procesy potomne `network.mojom.NetworkService` w otwartych przeglądarkach Chromium,
/// opróżniając ich cache DNS i aktywne gniazda QUIC/HTTP2 bez zamykania kart ucznia.
fn restart_browser_network_services() -> usize {
    let Some((_nt_mod, query_fn)) = load_nt_query_info() else {
        return 0;
    };

    // SAFETY: Snapshot procesów Toolhelp32 jest zwalniany przez RAII `OwnedHandle`.
    let Ok(snap_raw) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return 0;
    };
    let snap = OwnedHandle(snap_raw);

    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).unwrap_or(568),
        ..Default::default()
    };

    // SAFETY: `entry.dwSize` odpowiada rozmiarowi struktury `PROCESSENTRY32W`.
    if unsafe { Process32FirstW(snap.0, &mut entry) }.is_err() {
        return 0;
    }

    let current_pid = std::process::id();
    let mut killed = 0usize;

    loop {
        if entry.th32ProcessID != 0 && entry.th32ProcessID != current_pid {
            let nul_pos = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..nul_pos]).to_ascii_lowercase();
            if BROWSER_PROCESS_NAMES.iter().any(|b| name == *b) {
                // SAFETY: Otwieramy proces przeglądarki do odczytu linii poleceń oraz ewentualnego
                // zamknięcia wyłącznie procesu potomnego `NetworkService`.
                if let Ok(raw_proc) = unsafe {
                    OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                        false,
                        entry.th32ProcessID,
                    )
                } {
                    let proc_h = OwnedHandle(raw_proc);
                    if let Some(cmdline) = query_process_command_line(proc_h.0, query_fn) {
                        if cmdline
                            .to_ascii_lowercase()
                            .contains("network.mojom.networkservice")
                        {
                            // SAFETY: Zweryfikowano, że proces jest wyłącznie usługą sieciową przeglądarki.
                            if unsafe { TerminateProcess(proc_h.0, 1) }.is_ok() {
                                killed += 1;
                            }
                        }
                    }
                }
            }
        }

        // SAFETY: Iteracja kolejnych wpisów snapshotu procesów.
        if unsafe { Process32NextW(snap.0, &mut entry) }.is_err() {
            break;
        }
    }

    killed
}

fn eq_utf16_ascii_ignore_case(u16_slice: &[u16], ascii_lower: &str) -> bool {
    let bytes = ascii_lower.as_bytes();
    if u16_slice.len() != bytes.len() {
        return false;
    }
    u16_slice
        .iter()
        .zip(bytes.iter())
        .all(|(&w, &b)| w <= 0x7F && (w as u8).to_ascii_lowercase() == b)
}

/// Kończy w jednym przelocie snapshotu Toolhelp32 procesy ze wskazanych grup nazw (bez alokacji `String`).
fn terminate_processes_by_name_groups(groups: &[&[&str]]) -> usize {
    let current_pid = std::process::id();
    // SAFETY: Snapshot listy procesów systemowych zwalniany przez `OwnedHandle`.
    let snap_raw = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(h) => h,
        Err(err) => {
            warn!(error = %err, "Nie można utworzyć snapshotu procesów Toolhelp32");
            return 0;
        }
    };
    let snap = OwnedHandle(snap_raw);

    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).unwrap_or(568),
        ..Default::default()
    };

    // SAFETY: `entry.dwSize` jest ustawione dokładnie na rozmiar `PROCESSENTRY32W`.
    if unsafe { Process32FirstW(snap.0, &mut entry) }.is_err() {
        return 0;
    }

    let mut killed = 0usize;
    loop {
        if entry.th32ProcessID != 0 && entry.th32ProcessID != current_pid {
            let nul_pos = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name_u16 = &entry.szExeFile[..nul_pos];
            let matched = groups.iter().any(|targets| {
                targets
                    .iter()
                    .any(|t| eq_utf16_ascii_ignore_case(name_u16, t))
            });
            if matched {
                // SAFETY: Otwieramy wskazany proces wyłącznie w celu jego zakończenia (`PROCESS_TERMINATE`).
                if let Ok(raw_proc) =
                    unsafe { OpenProcess(PROCESS_TERMINATE, false, entry.th32ProcessID) }
                {
                    let proc_h = OwnedHandle(raw_proc);
                    // SAFETY: `proc_h.0` jest ważnym uchwytem z uprawnieniem `PROCESS_TERMINATE`.
                    if unsafe { TerminateProcess(proc_h.0, 1) }.is_ok() {
                        killed += 1;
                    }
                }
            }
        }

        // SAFETY: Kontynuacja iteracji po otwartym snapshocie procesów.
        if unsafe { Process32NextW(snap.0, &mut entry) }.is_err() {
            break;
        }
    }
    killed
}

/// Kończy procesy z podanej listy nazw (wielkość liter ignorowana), zwracając liczbę zakończonych procesów.
pub fn terminate_processes_by_names(targets: &[&str]) -> usize {
    terminate_processes_by_name_groups(&[targets])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_domains_list_has_no_duplicates() {
        let mut seen = std::collections::HashSet::new();
        for domain in BLOCKED_DOMAINS {
            assert!(
                seen.insert(*domain),
                "Zduplikowana domena w BLOCKED_DOMAINS: {domain}"
            );
        }
        assert!(BLOCKED_DOMAINS.len() >= 60);
    }

    #[test]
    fn encodes_multi_sz_with_double_nul_terminator() {
        let bytes = encode_multi_sz_utf16(&[".youtube.com", "youtube.com"]);
        assert!(bytes.len() >= 4);
        assert_eq!(&bytes[bytes.len() - 4..], &[0, 0, 0, 0]);
        let expected_chars: Vec<u16> = ".youtube.com\0youtube.com\0\0".encode_utf16().collect();
        assert_eq!(bytes, u16_slice_as_bytes(&expected_chars));
    }

    #[test]
    fn rewrites_hosts_cleanly_on_block_and_unblock() {
        let initial = "127.0.0.1 localhost\r\n192.168.1.50 drukarka\r\n";
        let blocked = rewrite_hosts_content(initial, true);
        assert!(blocked.contains("127.0.0.1 localhost"));
        assert!(blocked.contains("192.168.1.50 drukarka"));
        assert!(blocked.contains("0.0.0.0 youtube.com # TABLICA_RMM_BLOCK"));
        assert!(blocked.contains(":: youtube.com # TABLICA_RMM_BLOCK"));
        assert!(blocked.contains("0.0.0.0 www.poki.com # TABLICA_RMM_BLOCK"));

        let blocked_twice = rewrite_hosts_content(&blocked, true);
        assert_eq!(blocked, blocked_twice);

        let unblocked = rewrite_hosts_content(&blocked, false);
        assert!(!unblocked.contains("# TABLICA_RMM_BLOCK"));
        assert!(unblocked.contains("127.0.0.1 localhost"));
        assert!(unblocked.contains("192.168.1.50 drukarka"));
    }

    #[test]
    fn win32_dns_and_policy_flush_does_not_panic() {
        flush_windows_dns_and_policies();
    }

    #[test]
    fn rewrites_hosts_with_and_without_exam_domains_cleanly() {
        let initial = "127.0.0.1 localhost\r\n";
        let exam_hosts = rewrite_hosts_content_with_exam(initial, true, true);
        assert!(exam_hosts.contains("0.0.0.0 youtube.com # TABLICA_RMM_BLOCK"));
        assert!(exam_hosts.contains("0.0.0.0 chatgpt.com # TABLICA_EXAM_BLOCK"));
        assert!(exam_hosts.contains("0.0.0.0 brainly.pl # TABLICA_EXAM_BLOCK"));

        let cleaned = rewrite_hosts_content_with_exam(&exam_hosts, false, false);
        assert!(!cleaned.contains("# TABLICA_RMM_BLOCK"));
        assert!(!cleaned.contains("# TABLICA_EXAM_BLOCK"));
        assert!(cleaned.contains("127.0.0.1 localhost"));
    }

    #[test]
    fn matches_utf16_process_names_case_insensitively_without_alloc() {
        let chrome: Vec<u16> = "Chrome.EXE".encode_utf16().collect();
        let discord: Vec<u16> = "Discord.exe".encode_utf16().collect();
        assert!(eq_utf16_ascii_ignore_case(&chrome, "chrome.exe"));
        assert!(eq_utf16_ascii_ignore_case(&discord, "discord.exe"));
        assert!(!eq_utf16_ascii_ignore_case(&discord, "discord_ptb.exe"));
    }
}
