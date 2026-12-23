use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{watch, Notify};
use tracing::{debug, info};
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
};

const EXAM_BLOCK_FLAG_PATH: &str = r"C:\ProgramData\TablicaLabAgent\exam-mode.flag";

const EXAM_BLOCKED_TAB_SUBSTRINGS: &[&str] = &[
    "chatgpt",
    "openai",
    "claude",
    "gemini",
    "copilot",
    "perplexity",
    "deepseek",
    "grok",
    "poe.com",
    "phind",
    "blackbox",
    "brainly",
    "zadane.pl",
    "odrabiamy",
    "bryk.pl",
    "sciaga.pl",
    "ściąga.pl",
    "zapytaj.onet",
    "pastebin",
    "whatsapp",
    "messenger",
    "telegram",
];

const BROWSER_EXECUTABLES: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "opera.exe",
    "opera_gx.exe",
    "brave.exe",
    "vivaldi.exe",
    "waterfox.exe",
    "librewolf.exe",
    "arc.exe",
    "yandex.exe",
    "browser.exe",
];

const ALWAYS_BLOCKED_BYPASS_TOKENS: &[&str] = &[
    "unblocked",
    "classroom 6x",
    "classroom-6x",
    "classroom6x",
    "classroom 66",
    "classroom-66",
    "classroom 76",
    "classroom-76",
];

const EDUCATIONAL_ALLOW_TOKENS: &[&str] = &[
    "tablica rmm",
    "scratch",
    "pixblocks",
    "code.org",
    "lichess",
    "wikipedia",
    "wikimedia",
    "wolne lektury",
    "epodreczniki",
    "zpe.gov.pl",
    "google classroom",
    "librus",
    "vulcan",
    "uonet",
    "edziennik",
    "mobidziennik",
    "dokumenty google",
    "google docs",
    "arkusze google",
    "google sheets",
    "prezentacje google",
    "google slides",
    "dysk google",
    "google drive",
    "formularze google",
    "google forms",
    "tłumacz google",
    "google translate",
    "microsoft word",
    "microsoft excel",
    "powerpoint",
    "onedrive",
    "microsoft teams",
    "onenote",
    "canva.com",
    "geogebra",
    "desmos",
    "wolfram",
    "khan academy",
    "duolingo",
    "quizlet",
    "kahoot",
    "wordwall",
    "genially",
    "learningapps",
    "padlet",
    "mentimeter",
    "quizizz",
    "stackoverflow",
    "mdn",
    "w3schools",
    "python.org",
    "rust-lang",
    "cppreference",
    "pasja informatyki",
    "szkopul",
    "cke.gov.pl",
    "edu.pl",
    "deepl",
    "sjp.pwn",
    "diki",
];

const BLOCKED_TAB_SUBSTRINGS: &[&str] = &[
    "youtube",
    "youtu.be",
    "poki.com",
    "poki.pl",
    "crazygames",
    "crazy games",
    "gry.pl",
    "friv.com",
    "coolmath",
    "roblox",
    "krunker",
    "slither.io",
    "agar.io",
    "1v1.lol",
    "shell shockers",
    "kurnik.pl",
    "jeja.pl",
    "geforce now",
    "xbox cloud",
    "steampowered",
    "epic games",
    "minecraft",
    "brawl stars",
    "among us",
    "angry birds",
    "subway surfers",
    "twitch",
    "tiktok",
    "discord",
    "instagram",
    "kick.com",
    "playhop",
    "gameflare",
    "itch.io",
    "bloxd.io",
    "smashkarts",
    "diep.io",
    "paper-io",
    "hole.io",
    "shellshock",
    "deadshot.io",
    "voxiom.io",
    "kirka.io",
    "slowroads.io",
    "skribbl.io",
    "gartic.io",
    "gartic phone",
    "tetr.io",
    "drift hunters",
    "cookie clicker",
    "happy wheels",
    "geometry dash",
    "moto x3m",
    "fireboy and watergirl",
    "ogień i woda",
    "retro bowl",
    "monkey mart",
    "drive mad",
    "friday night funkin",
    "snokido",
    "kbhgames",
    "giercownia",
    "wyspagier",
    "swiatgier",
    "światgier",
    "strefagier",
    "miastogier",
    "krainagier",
    "gryonline",
    "gry-online",
    "grydla",
    "grypl",
    "gryflash",
    "gryhtml",
    "gryjeja",
    "grymania",
    "gryakcji",
    "grylogiczne",
    "grysamochodowe",
    "grystrzelanki",
    "gryplanszowe",
    "grykarciane",
    "grykomputerowe",
    "gryprzegladarkowe",
    "gryprzeglądarkowe",
    "grydarmowe",
    "gra online",
    "darmowa gra",
    "gra przeglądarkowa",
    "gra przegladarkowa",
    "gra akcji",
    "gra wyścigowa",
    "gra wyscigowa",
    "gra zręcznościowa",
    "gra zrecznosciowa",
    "gra strategiczna",
    "gra logiczna",
    "gra przygodowa",
    "gra sportowa",
    "gra multiplayer",
    "graj teraz",
    "graj za darmo",
    "play free",
    "play online",
    "free online game",
];

const BLOCKED_TAB_EXACT_WORDS: &[&str] = &[
    "gry",
    "gier",
    "gierki",
    "gierka",
    "gierek",
    "graj",
    "zagraj",
    "granie",
    "strzelanki",
    "strzelanka",
    "wyścigówki",
    "wyscigowki",
    "platformówki",
    "platformowki",
    "game",
    "games",
    "gaming",
    "gamer",
    "gamers",
    "gameplay",
    "minigame",
    "minigames",
    "arcade",
    "y8",
    "kizi",
    "poki",
    "friv",
    "kurnik",
    "miniclip",
    "kongregate",
    "newgrounds",
    "lagged",
    "agame",
    "fortnite",
    "valorant",
    "jeja",
    "bloxd",
];

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Uchwyt procesu otwarty w tym module jest zwalniany dokładnie raz.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Aktywny w sesji pulpitu ucznia strażnik zamykający karty YouTube i gier przeglądarkowych (`Ctrl+W`).
pub struct ContentGuard {
    active: AtomicBool,
    exam_mode: AtomicBool,
    notify: Notify,
}

impl Default for ContentGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentGuard {
    /// Tworzy nowego nieaktywnego strażnika kart przeglądarek.
    pub fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            exam_mode: AtomicBool::new(false),
            notify: Notify::new(),
        }
    }

    /// Włącza lub wyłącza aktywne monitorowanie tytułów kart przeglądarek.
    pub fn set_active(&self, enabled: bool) {
        let prev = self.active.swap(enabled, Ordering::SeqCst);
        if prev != enabled {
            info!(
                active = enabled,
                "Zmieniono stan strażnika kart przeglądarek"
            );
        }
        self.notify.notify_one();
    }

    /// Natychmiastowo aktualizuje flagę trybu sprawdzianu przekazaną przez serwer bez czekania na odczyt dysku/rejestru.
    pub fn set_exam_mode(&self, enabled: bool) {
        let prev = self.exam_mode.swap(enabled, Ordering::SeqCst);
        if prev != enabled {
            info!(
                exam_mode = enabled,
                "Zmieniono tryb sprawdzianu w strażniku kart"
            );
        }
        self.notify.notify_one();
    }

    /// Główna pętla strażnika: 0% CPU gdy wyłączony, sprawdzanie co 600 ms z cachem PID, typu procesu i czystego tytułu.
    pub async fn run_loop(self: Arc<Self>, mut shutdown_rx: watch::Receiver<bool>) {
        let mut last_hwnd_raw: isize = 0;
        let mut last_close_at: Option<Instant> = None;
        let mut cached_disk_exam_mode = false;
        let mut last_exam_check: Option<Instant> = None;
        let mut cached_pid: u32 = 0;
        let mut cached_exe = String::new();
        let mut cached_is_browser = false;
        let mut last_clean_hwnd: isize = 0;
        let mut last_clean_title = String::new();
        let mut last_clean_exam = false;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            if !self.active.load(Ordering::SeqCst) {
                last_exam_check = None;
                cached_pid = 0;
                cached_exe.clear();
                cached_is_browser = false;
                last_clean_hwnd = 0;
                last_clean_title.clear();
                tokio::select! {
                    _ = self.notify.notified() => {}
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
                continue;
            }

            let exam_refresh_due = match last_exam_check {
                None => true,
                Some(prev) => prev.elapsed() >= Duration::from_secs(30),
            };
            if exam_refresh_due {
                cached_disk_exam_mode = crate::helper::user_ops::is_exam_mode_locked_policy()
                    || Path::new(EXAM_BLOCK_FLAG_PATH).is_file();
                last_exam_check = Some(Instant::now());
            }
            let effective_exam = self.exam_mode.load(Ordering::SeqCst) || cached_disk_exam_mode;

            if let Some((hwnd_raw, exe_name, title)) = get_foreground_process_and_title(
                &mut cached_pid,
                &mut cached_exe,
                &mut cached_is_browser,
            ) {
                if !(hwnd_raw == last_clean_hwnd
                    && effective_exam == last_clean_exam
                    && title == last_clean_title)
                {
                    let cooldown_ok = match last_close_at {
                        None => true,
                        Some(prev) => prev.elapsed().as_millis() >= 700,
                    };
                    if is_blocked_browser_tab_in_mode(&exe_name, &title, effective_exam) {
                        if (hwnd_raw != last_hwnd_raw || cooldown_ok)
                            && close_active_tab_if_still_focused(hwnd_raw)
                        {
                            last_hwnd_raw = hwnd_raw;
                            last_close_at = Some(Instant::now());
                            last_clean_hwnd = 0;
                            last_clean_title.clear();
                            debug!(exe = %exe_name, title = %title, "Zamknięto zablokowaną kartę przeglądarki (Ctrl+W)");
                        }
                    } else {
                        last_clean_hwnd = hwnd_raw;
                        last_clean_title = title;
                        last_clean_exam = effective_exam;
                    }
                }
            }

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(600)) => {}
                _ = self.notify.notified() => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }
    }
}

pub(crate) fn is_watched_browser_exe(exe_name: &str) -> bool {
    BROWSER_EXECUTABLES
        .iter()
        .any(|b| exe_name.eq_ignore_ascii_case(b))
}

/// Sprawdza czysto (case-insensitive), czy aktywna karta przeglądarki powinna zostać natychmiast zamknięta.
#[cfg(test)]
pub fn is_blocked_browser_tab(exe_name: &str, window_title: &str) -> bool {
    let exam_mode = crate::helper::user_ops::is_exam_mode_locked_policy()
        || Path::new(EXAM_BLOCK_FLAG_PATH).is_file();
    is_blocked_browser_tab_in_mode(exe_name, window_title, exam_mode)
}

/// Wariant sprawdzania kart przeglądarki z jawnym parametrem trybu sprawdzianu.
pub fn is_blocked_browser_tab_in_mode(exe_name: &str, window_title: &str, exam_mode: bool) -> bool {
    let exe_lower = Path::new(exe_name.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(exe_name.trim())
        .to_ascii_lowercase();

    if !BROWSER_EXECUTABLES.iter().any(|b| *b == exe_lower) {
        return false;
    }

    let title_lower = window_title.to_lowercase();
    if title_lower.trim().is_empty() {
        return false;
    }

    if ALWAYS_BLOCKED_BYPASS_TOKENS
        .iter()
        .any(|tok| title_lower.contains(tok))
    {
        return true;
    }

    if exam_mode
        && EXAM_BLOCKED_TAB_SUBSTRINGS
            .iter()
            .any(|tok| title_lower.contains(tok))
    {
        return true;
    }

    let word_tokens: Vec<&str> = title_lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .collect();

    if EDUCATIONAL_ALLOW_TOKENS
        .iter()
        .any(|tok| title_lower.contains(tok))
        || word_tokens.contains(&"canva")
    {
        return false;
    }

    if BLOCKED_TAB_SUBSTRINGS
        .iter()
        .any(|tok| title_lower.contains(tok))
    {
        return true;
    }

    word_tokens.into_iter().any(is_blocked_word_token)
}

fn is_blocked_word_token(tok: &str) -> bool {
    if BLOCKED_TAB_EXACT_WORDS.contains(&tok) {
        return true;
    }
    matches!(
        tok,
        "minigames"
            | "webgames"
            | "flashgames"
            | "crazygames"
            | "coolmathgames"
            | "pokigames"
            | "silvergames"
            | "twoplayergames"
            | "gameflare"
            | "gierki"
            | "gierkionline"
    )
}

fn get_foreground_process_and_title(
    cached_pid: &mut u32,
    cached_exe: &mut String,
    cached_is_browser: &mut bool,
) -> Option<(isize, String, String)> {
    // SAFETY: `GetForegroundWindow`, `GetWindowThreadProcessId` i `GetWindowTextW` operują na uchwycie
    // aktywnego okna pierwszoplanowego oraz lokalnych buforach na stosie.
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }

        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }

        if *cached_pid != pid || cached_exe.is_empty() {
            let Ok(raw_proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return None;
            };
            let proc_h = OwnedHandle(raw_proc);

            let mut path_buf = [0u16; 520];
            let mut path_len = u32::try_from(path_buf.len()).unwrap_or(520);
            if QueryFullProcessImageNameW(
                proc_h.0,
                PROCESS_NAME_FORMAT(0),
                PWSTR(path_buf.as_mut_ptr()),
                &mut path_len,
            )
            .is_err()
            {
                return None;
            }

            let full_path =
                String::from_utf16_lossy(&path_buf[..(path_len as usize).min(path_buf.len())]);
            let exe_name = Path::new(&full_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();

            if exe_name.is_empty() {
                return None;
            }
            *cached_pid = pid;
            *cached_is_browser = is_watched_browser_exe(&exe_name);
            *cached_exe = exe_name;
        }

        // Szybka ścieżka: nie marnuj wywołania GetWindowTextW i alokacji dla okien niebędących przeglądarką.
        if !*cached_is_browser {
            return None;
        }

        let mut title_buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut title_buf);
        if len <= 0 {
            return None;
        }
        let slice_len = (len as usize).min(title_buf.len());
        let title = String::from_utf16_lossy(&title_buf[..slice_len])
            .trim()
            .to_string();
        if title.is_empty() {
            return None;
        }

        Some((hwnd.0 as isize, cached_exe.clone(), title))
    }
}

fn make_key_input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn close_active_tab_if_still_focused(expected_hwnd_raw: isize) -> bool {
    // SAFETY: Weryfikujemy, że docelowe okno przeglądarki nadal ma fokus przed wysłaniem `Ctrl+W`,
    // a następnie przekazujemy ciągłą tablicę struktur `INPUT` do `SendInput`.
    unsafe {
        let current = GetForegroundWindow();
        if current.0 as isize != expected_hwnd_raw {
            return false;
        }
        const VK_W: VIRTUAL_KEY = VIRTUAL_KEY(0x57);
        let inputs = [
            make_key_input(VK_MENU, KEYEVENTF_KEYUP),
            make_key_input(VK_SHIFT, KEYEVENTF_KEYUP),
            make_key_input(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
            make_key_input(VK_W, KEYBD_EVENT_FLAGS(0)),
            make_key_input(VK_W, KEYEVENTF_KEYUP),
            make_key_input(VK_CONTROL, KEYEVENTF_KEYUP),
        ];
        let sent = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        sent > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_blocked_tabs_across_browsers_and_preserves_educational_sites() {
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Muzyka - YouTube - Google Chrome"
        ));
        assert!(is_blocked_browser_tab(
            "msedge.exe",
            "Poki - Darmowe gry online - Microsoft Edge"
        ));
        assert!(is_blocked_browser_tab(
            "firefox.exe",
            "CrazyGames - Play Free Games — Mozilla Firefox"
        ));
        assert!(is_blocked_browser_tab("opera.exe", "Roblox - Opera"));
        assert!(is_blocked_browser_tab(
            "brave.exe",
            "Twitch - Stream - Brave"
        ));
        assert!(is_blocked_browser_tab("chrome.exe", "Discord | #ogólny"));

        // Mniej popularne portale z grami i słowa kluczowe (`gry`, `game`, `games`, `arcade`, `unblocked`)
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "SuperGry.net - Najlepsze gry online"
        ));
        assert!(is_blocked_browser_tab(
            "msedge.exe",
            "1001Gry - Darmowe gry przeglądarkowe"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "WyspaGier.pl — Graj za darmo"
        ));
        assert!(is_blocked_browser_tab(
            "firefox.exe",
            "Y8.com - Action Games — Mozilla Firefox"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Playhop - Play free online"
        ));
        assert!(is_blocked_browser_tab("chrome.exe", "GameFlare — Arcade"));
        assert!(is_blocked_browser_tab("chrome.exe", "SilverGames - HTML5"));
        assert!(is_blocked_browser_tab("chrome.exe", "TwoPlayerGames.org"));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Endgame - opracowanie lektury - Google Chrome"
        ));
        assert!(is_blocked_browser_tab(
            "msedge.exe",
            "Unblocked Games 66 - Microsoft Edge"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Classroom 6x - Unblocked Games"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Google Docs - Unblocked Games"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "gry online - Szukaj w Google"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Zagraj w wyścigówki - Opera"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Cookie Clicker - Google Chrome"
        ));
        assert!(is_blocked_browser_tab(
            "msedge.exe",
            "Bloxd.io - Microsoft Edge"
        ));
        assert!(is_blocked_browser_tab(
            "firefox.exe",
            "Moto X3M — Mozilla Firefox"
        ));

        // Biała lista edukacyjna nawet gdyby w tytule pojawiło się wykluczone słowo
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Tablica RMM — Panel Nauczyciela"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Scratch - Tutorial jak zrobić grę jak YouTube"
        ));
        assert!(!is_blocked_browser_tab(
            "msedge.exe",
            "PixBlocks - Lekcja 3"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Code.org - Create a Game in App Lab"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Wordwall - Zagraj w quiz ortograficzny"
        ));
        assert!(!is_blocked_browser_tab("chrome.exe", "Kahoot! - Play Game"));
        assert!(!is_blocked_browser_tab(
            "firefox.exe",
            "Wikipedia — YouTube (encyklopedia)"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Lichess.org - Szachy online"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Dokumenty Google — Sprawozdanie"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Zajęcia - Google Classroom"
        ));

        // Zero fałszywych trafień dla polskich i angielskich słów szkolnych / IT
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Programowanie w Pythonie - Google Chrome"
        ));
        assert!(!is_blocked_browser_tab(
            "msedge.exe",
            "Grafika wektorowa - Microsoft Edge"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Geografia Polski — Mapa"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Ortografia i gramatyka - Ćwiczenia"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Diagram blokowy algorytmu"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Wgrywanie pliku na dysk - Google Chrome"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Nagrywanie dźwięku w Audacity - Poradnik"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Grypa sezonowa - objawy i profilaktyka"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Gamety i podział komórki - Biologia"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Historia Węgier - Notatki z lekcji"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Węgry — Geografia Europy"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Algier — stolica Algierii"
        ));

        // Regresje po audycie bezpieczenstwa (canvas/canva, epoki, angry/hungry, Classroom-6x, hostingi)
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "HTML5 Canvas Games - CrazyGames"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Play Canvas 2D Game Online"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Roblox - GitHub Pages"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Poki Games - GitLab Pages"
        ));
        assert!(is_blocked_browser_tab("chrome.exe", "Slope Game - Replit"));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Classroom-6x - Darmowe gry"
        ));
        assert!(is_blocked_browser_tab(
            "chrome.exe",
            "Angry Birds - Zagraj w Google Chrome"
        ));

        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Canva - Projekt plakatu na biologię"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "tablica-rmm - GitHub"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Epoki literackie - Język polski"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Epoki historyczne - Podsumowanie"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "Feelings: happy, sad, angry - Angielski"
        ));
        assert!(!is_blocked_browser_tab(
            "chrome.exe",
            "The Very Hungry Caterpillar - Czytanka"
        ));

        // Nie-przeglądarki nigdy nie dostają Ctrl+W
        assert!(!is_blocked_browser_tab("notepad.exe", "YouTube - Notatnik"));
        assert!(!is_blocked_browser_tab(
            "Code.exe",
            "youtube_api.rs - Visual Studio Code"
        ));
    }

    #[test]
    fn blocks_ai_and_cheat_sites_only_during_exam_mode() {
        assert!(!is_blocked_browser_tab_in_mode(
            "chrome.exe",
            "ChatGPT - Google Chrome",
            false
        ));
        assert!(is_blocked_browser_tab_in_mode(
            "firefox.exe",
            "ChatGPT - Mozilla Firefox",
            true
        ));
        assert!(is_blocked_browser_tab_in_mode(
            "chrome.exe",
            "Claude — Google Chrome",
            true
        ));
        assert!(is_blocked_browser_tab_in_mode(
            "msedge.exe",
            "Brainly.pl - Zadania - Microsoft Edge",
            true
        ));
        assert!(!is_blocked_browser_tab_in_mode(
            "chrome.exe",
            "Tablica RMM — Panel nauczyciela",
            true
        ));
    }

    #[test]
    fn exam_mode_atomic_and_browser_filter_work() {
        let guard = ContentGuard::new();
        assert!(!guard.exam_mode.load(Ordering::SeqCst));
        guard.set_exam_mode(true);
        assert!(guard.exam_mode.load(Ordering::SeqCst));
        guard.set_exam_mode(false);
        assert!(!guard.exam_mode.load(Ordering::SeqCst));

        assert!(is_watched_browser_exe("chrome.exe"));
        assert!(is_watched_browser_exe("MsEdge.exe"));
        assert!(!is_watched_browser_exe("notepad.exe"));
        assert!(!is_watched_browser_exe("Code.exe"));
    }
}
