use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

use crate::protocol::{ExecContext, ShellKind, StreamMode};
use crate::{SharedError, DEFAULT_LOCAL_UI_PORT, DEFAULT_TLS_PORT, DEFAULT_UDP_PORT};

/// Normalizuje nazwę stanowiska, np. "pc-3" -> "Stanowisko 03".
pub fn normalize_station_name(raw_name: &str, fallback_index: u32) -> String {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return format!("Stanowisko {:02}", fallback_index.max(1));
    }
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["stanowisko", "pc", "komputer", "st"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let digits: String = rest
                .chars()
                .skip_while(|c| *c == '-' || *c == '_' || c.is_whitespace())
                .collect();
            if !digits.is_empty() && digits.len() <= 3 && digits.chars().all(|c| c.is_ascii_digit())
            {
                if let Ok(num) = digits.parse::<u32>() {
                    return format!("Stanowisko {:02}", num);
                }
            }
        }
    }
    trimmed.chars().take(48).collect()
}

/// Tworzy bezpieczny identyfikator stanowiska (ASCII lowercase + podkreślenia).
pub fn sanitize_station_id(name: &str) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;

    for ch in name.trim().chars() {
        let mapped = match ch {
            'ą' | 'Ą' => 'a',
            'ć' | 'Ć' => 'c',
            'ę' | 'Ę' => 'e',
            'ł' | 'Ł' => 'l',
            'ń' | 'Ń' => 'n',
            'ó' | 'Ó' => 'o',
            'ś' | 'Ś' => 's',
            'ź' | 'Ź' | 'ż' | 'Ż' => 'z',
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            _ => '_',
        };
        if mapped == '_' {
            if !prev_underscore && !out.is_empty() {
                out.push('_');
            }
            prev_underscore = true;
        } else {
            out.push(mapped);
            prev_underscore = false;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        "stanowisko".to_string()
    } else {
        out
    }
}

/// Czyści nazwę pojedynczego pliku — usuwa znaki zakazane przez Windows oraz próby Path Traversal.
pub fn sanitize_file_name(name: &str, fallback: &str) -> String {
    let normalized = name.trim().replace('\\', "/");
    let base = normalized.rsplit('/').next().unwrap_or("").trim();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut no_parent_dots = cleaned.trim().to_string();
    while no_parent_dots.contains("..") {
        no_parent_dots = no_parent_dots.replace("..", "_");
    }
    let trimmed = no_parent_dots.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed.chars().all(|c| c == '.' || c == '_') {
        fallback.to_string()
    } else {
        trimmed.chars().take(180).collect()
    }
}

/// Waliduje pojedynczy segment ścieżki (np. nazwa folderu lub partii).
pub fn sanitize_single_segment(segment: &str) -> Option<String> {
    let trimmed = segment.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.chars().all(|c| c == '.')
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return None;
    }
    let cleaned: String = trimmed
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') && !c.is_control())
        .collect();
    let final_seg = cleaned.trim().to_string();
    if final_seg.is_empty() || final_seg == "." || final_seg == ".." {
        None
    } else {
        Some(final_seg)
    }
}

/// Buduje bezpieczną względną ścieżkę zapisu pracy uczniowskiej w formacie
/// `<session_folder>/<station_id>__<bezpieczna_nazwa_pliku>`.
pub fn build_collected_rel_path(
    session_folder: &str,
    station_name: &str,
    original_file_name: &str,
) -> Result<(String, String), SharedError> {
    let safe_session = sanitize_single_segment(session_folder)
        .ok_or_else(|| SharedError::InvalidPath("Nieprawidłowy folder sesji".to_string()))?;
    let safe_station = sanitize_station_id(station_name);
    let safe_file = sanitize_file_name(original_file_name, "praca.bin");
    let combined_file = format!("{safe_station}__{safe_file}");
    Ok((safe_session, combined_file))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeskSlot {
    pub row: u32,
    pub col: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClassroomLayout {
    pub rows: u32,
    pub cols: u32,
    pub placements: BTreeMap<String, DeskSlot>,
}

impl Default for ClassroomLayout {
    fn default() -> Self {
        Self {
            rows: 4,
            cols: 5,
            placements: BTreeMap::new(),
        }
    }
}

impl ClassroomLayout {
    /// Zwraca zwalidowany układ ławek pozbawiony kolizji miejsc i wyjść poza wymiary siatki.
    pub fn validated(&self) -> Self {
        let rows = self.rows.clamp(1, 10);
        let cols = self.cols.clamp(1, 10);
        let mut placements = BTreeMap::new();
        let mut occupied = HashSet::new();

        for (raw_id, slot) in &self.placements {
            if slot.row < rows && slot.col < cols && occupied.insert((slot.row, slot.col)) {
                placements.insert(sanitize_station_id(raw_id), slot.clone());
            }
        }

        Self {
            rows,
            cols,
            placements,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Konfiguracja panelu instrukcji „krok po kroku” przypinanego po prawej stronie ekranu ucznia.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct LessonStepsConfig {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub current_step: Option<usize>,
}

impl LessonStepsConfig {
    /// Czyści tekst tytułu oraz kroków i pilnuje spójności indeksu aktywnego kroku.
    pub fn sanitized(&self) -> Self {
        let title_clean: String = self
            .title
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .trim()
            .chars()
            .take(120)
            .collect();
        let title = if title_clean.is_empty() {
            "Zadanie do wykonania".to_string()
        } else {
            title_clean
        };

        let steps: Vec<String> = self
            .steps
            .iter()
            .map(|raw| {
                raw.chars()
                    .filter(|c| *c != '\0' && (*c == '\t' || !c.is_control()))
                    .collect::<String>()
                    .trim()
                    .chars()
                    .take(240)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .take(20)
            .collect();

        let active = self.active && !steps.is_empty();
        let current_step = if steps.is_empty() {
            None
        } else {
            self.current_step.filter(|&idx| idx < steps.len())
        };

        Self {
            active,
            title,
            steps,
            current_step,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClassroomMode {
    #[default]
    Work,
    Attention,
    Demo,
    Exam,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChatSenderRole {
    Teacher,
    Moderator,
    Student,
}

/// Czyści treść wiadomości czatu (usuwa znaki sterujące poza `\n`, przycina do 500 znaków).
pub fn sanitize_chat_text(raw: &str) -> String {
    raw.chars()
        .filter(|c| *c == '\n' || (!c.is_control() && *c != '\0'))
        .collect::<String>()
        .trim()
        .chars()
        .take(500)
        .collect()
}

/// Waliduje kolor hex `#RRGGBB`, zwracając domyślny `#f97316` przy niepoprawnym formacie.
pub fn sanitize_hex_color(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() == 7
        && trimmed.starts_with('#')
        && trimmed[1..].chars().all(|c| c.is_ascii_hexdigit())
    {
        trimmed.to_ascii_lowercase()
    } else {
        "#f97316".to_string()
    }
}

/// Pojedyncza wiadomość w wątku czatu pomocy dla danego stanowiska.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatMessage {
    pub id: String,
    pub station_id: String,
    pub sender_role: ChatSenderRole,
    pub sender_id: String,
    pub sender_name: String,
    pub text: String,
    pub timestamp_ms: i64,
}

/// Strzałka wskazująca wyświetlana na ekranie ucznia w znormalizowanych współrzędnych `0.0..=1.0`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScreenArrow {
    pub id: String,
    pub from_x: f32,
    pub from_y: f32,
    pub to_x: f32,
    pub to_y: f32,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub duration_secs: u32,
}

impl ScreenArrow {
    /// Normalizuje współrzędne, kolor, podpis oraz czas wyświetlania strzałki.
    pub fn sanitized(&self) -> Self {
        let clamp_coord = |v: f32| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.5
            }
        };
        let label: String = self
            .label
            .chars()
            .filter(|c| !c.is_control() && *c != '\0')
            .collect::<String>()
            .trim()
            .chars()
            .take(64)
            .collect();
        let sender_name: String = self
            .sender_name
            .chars()
            .filter(|c| !c.is_control() && *c != '\0')
            .collect::<String>()
            .trim()
            .chars()
            .take(48)
            .collect();
        let duration = if self.duration_secs == 0 {
            10
        } else {
            self.duration_secs.clamp(2, 30)
        };
        Self {
            id: self.id.trim().chars().take(64).collect(),
            from_x: clamp_coord(self.from_x),
            from_y: clamp_coord(self.from_y),
            to_x: clamp_coord(self.to_x),
            to_y: clamp_coord(self.to_y),
            label,
            color: sanitize_hex_color(&self.color),
            sender_name,
            duration_secs: duration,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StationSummary {
    pub id: String,
    pub name: String,
    pub hostname: String,
    pub os_user: String,
    pub ip: String,
    pub online: bool,
    pub session_id: u32,
    pub helper_connected: bool,
    pub locked: bool,
    pub lock_message: String,
    pub active_window: String,
    pub cpu_percent: f32,
    pub ram_percent: f32,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    #[serde(default)]
    pub content_blocked: bool,
    #[serde(default)]
    pub exam_mode: bool,
    #[serde(default)]
    pub hand_raised: bool,
    #[serde(default)]
    pub hand_note: String,
    #[serde(default)]
    pub hand_queue_pos: Option<u32>,
    #[serde(default)]
    pub hand_raised_at_ms: i64,
    #[serde(default)]
    pub demo_mode: bool,
    #[serde(default = "default_true")]
    pub personalization_locked: bool,
    #[serde(default = "default_true")]
    pub file_lock_active: bool,
    #[serde(default)]
    pub steps_done: u16,
    #[serde(default)]
    pub steps_total: u16,
    #[serde(default)]
    pub voice_receiving: bool,
    #[serde(default)]
    pub is_moderator: bool,
    #[serde(default)]
    pub unread_chat_count: u16,
    #[serde(default)]
    pub mac_addr: String,
    pub agent_version: String,
    pub stream_mode: StreamMode,
    pub last_seen_ms: i64,
    pub desk_slot: Option<DeskSlot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroPreset {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub category: String,
    pub description: String,
    pub context: ExecContext,
    pub shell: ShellKind,
    pub script: String,
    pub builtin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuickApp {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub kind: String,
    pub command_or_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryBeacon {
    pub magic: String,
    pub version: u16,
    pub teacher_host: String,
    pub teacher_ips: Vec<String>,
    pub tls_port: u16,
    pub udp_port: u16,
    pub cert_sha256: String,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub listen_addr: String,
    pub tls_port: u16,
    pub local_ui_port: u16,
    pub udp_port: u16,
    pub psk: String,
    pub session_secret: String,
    pub admin_password_hash: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0".to_string(),
            tls_port: DEFAULT_TLS_PORT,
            local_ui_port: DEFAULT_LOCAL_UI_PORT,
            udp_port: DEFAULT_UDP_PORT,
            psk: String::new(),
            session_secret: String::new(),
            admin_password_hash: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    pub station_name: String,
    pub server_addrs: Vec<String>,
    pub server_port: u16,
    pub udp_port: u16,
    pub psk: String,
    pub cert_sha256: String,
    pub unlock_pin_hash: String,
    pub allow_udp_discovery: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            station_name: String::new(),
            server_addrs: vec![],
            server_port: DEFAULT_TLS_PORT,
            udp_port: DEFAULT_UDP_PORT,
            psk: String::new(),
            cert_sha256: String::new(),
            unlock_pin_hash: String::new(),
            allow_udp_discovery: true,
        }
    }
}

/// Domyślny zestaw makr PowerShell przeniesiony z potrzeb pracowni szkolnej.
pub fn default_macros() -> Vec<MacroPreset> {
    vec![
        MacroPreset {
            id: "exam_mode_toggle".to_string(),
            name: "Tryb sprawdzianu (AI i ściągi)".to_string(),
            icon: "🛡️".to_string(),
            category: "Dyscyplina".to_string(),
            description: "Blokuje ChatGPT, Claude, Gemini, Copilot, Perplexity, DeepSeek, Brainly, Odrabiamy, Ściąga.pl, Discord, WhatsApp, gry, wycisza dźwięk i czyści schowek.".to_string(),
            context: ExecContext::System,
            shell: ShellKind::PowerShell,
            script: "Write-Output 'Przełączanie trybu sprawdzianu...'".to_string(),
            builtin: true,
        },
        MacroPreset {
            id: "kill_games".to_string(),
            name: "Zabij gry i komunikatory".to_string(),
            icon: "🎮".to_string(),
            category: "Dyscyplina".to_string(),
            description: "Natychmiast zamyka Discord, Steam, Roblox, Minecraft, EpicGamesLauncher oraz procesy gier w tle.".to_string(),
            context: ExecContext::System,
            shell: ShellKind::PowerShell,
            script: "$procs = @('Discord','Steam','RobloxPlayerBeta','Minecraft','EpicGamesLauncher','FortniteClient-Win64-Shipping','javaw'); Get-Process -Name $procs -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; Write-Output 'Zakonczono procesy gier i komunikatorow.'".to_string(),
            builtin: true,
        },
        MacroPreset {
            id: "kill_browsers".to_string(),
            name: "Zamknij przeglądarki".to_string(),
            icon: "🌐".to_string(),
            category: "Dyscyplina".to_string(),
            description: "Zamyka Edge, Chrome i Firefox na stanowiskach (np. przed sprawdzianem w innym programie).".to_string(),
            context: ExecContext::User,
            shell: ShellKind::PowerShell,
            script: "Get-Process -Name msedge,chrome,firefox,opera,brave -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; Write-Output 'Przegladarki zostaly zamkniete.'".to_string(),
            builtin: true,
        },
        MacroPreset {
            id: "block_distracting_hosts".to_string(),
            name: "Zablokuj YouTube i gry".to_string(),
            icon: "🛡️".to_string(),
            category: "Sieć".to_string(),
            description: "Blokuje YouTube, gry przeglądarkowe i komunikatory przez polityki Chrome/Edge/Brave/Firefox (URLBlocklist + DoH off + QuicAllowed=0), hosts (IPv4/IPv6) i stały strażnik procesów.".to_string(),
            context: ExecContext::System,
            shell: ShellKind::PowerShell,
            script: concat!(
                "$domains = @('youtube.com','youtu.be','youtube-nocookie.com','googlevideo.com','ytimg.com','poki.com','crazygames.com','roblox.com','tiktok.com','twitch.tv','discord.com','instagram.com','gry.pl','friv.com','coolmathgames.com','store.steampowered.com','epicgames.com'); ",
                "$chromiumBases = @('HKLM:\\SOFTWARE\\Policies\\Google\\Chrome','HKLM:\\SOFTWARE\\Policies\\Microsoft\\Edge','HKLM:\\SOFTWARE\\Policies\\BraveSoftware\\Brave'); ",
                "foreach ($b in $chromiumBases) { New-Item -Path $b -Force | Out-Null; Set-ItemProperty -Path $b -Name 'DnsOverHttpsMode' -Value 'off' -Type String -Force; Set-ItemProperty -Path $b -Name 'QuicAllowed' -Value 0 -Type DWord -Force; $bl = Join-Path $b 'URLBlocklist'; if (Test-Path $bl) { Remove-Item -Path $bl -Recurse -Force -ErrorAction SilentlyContinue }; New-Item -Path $bl -Force | Out-Null; $idx = 1; foreach ($d in $domains) { Set-ItemProperty -Path $bl -Name \"$idx\" -Value $d -Type String -Force; $idx++ } }; ",
                "$ffDoh = 'HKLM:\\SOFTWARE\\Policies\\Mozilla\\Firefox\\DNSOverHTTPS'; $ffBlock = 'HKLM:\\SOFTWARE\\Policies\\Mozilla\\Firefox\\WebsiteFilter\\Block'; ",
                "New-Item -Path $ffDoh -Force | Out-Null; Set-ItemProperty -Path $ffDoh -Name 'Enabled' -Value 0 -Type DWord -Force; ",
                "if (Test-Path $ffBlock) { Remove-Item -Path $ffBlock -Recurse -Force -ErrorAction SilentlyContinue }; New-Item -Path $ffBlock -Force | Out-Null; ",
                "$fi = 1; foreach ($d in $domains) { Set-ItemProperty -Path $ffBlock -Name \"$fi\" -Value \"*://$d/*\" -Type String -Force; $fi++; Set-ItemProperty -Path $ffBlock -Name \"$fi\" -Value \"*://*.$d/*\" -Type String -Force; $fi++ }; ",
                "$hosts = \"$env:SystemRoot\\System32\\drivers\\etc\\hosts\"; ",
                "$hostDomains = (@($domains) + ($domains | ForEach-Object { \"www.$_\" }) + @('m.youtube.com','music.youtube.com')) | Select-Object -Unique; ",
                "$existing = @(Get-Content -Path $hosts -ErrorAction SilentlyContinue | Where-Object { $_ -notmatch '# TABLICA_RMM_BLOCK' }); ",
                "$add = @(); foreach ($hd in $hostDomains) { $add += \"0.0.0.0 $hd # TABLICA_RMM_BLOCK\"; $add += \":: $hd # TABLICA_RMM_BLOCK\" }; ",
                "($existing + $add) | Set-Content -Path $hosts -Encoding ASCII; ipconfig /flushdns | Out-Null; ",
                "$flagDir = 'C:\\ProgramData\\TablicaLabAgent'; New-Item -Path $flagDir -ItemType Directory -Force | Out-Null; ",
                "Set-Content -Path (Join-Path $flagDir 'games-block.flag') -Value '1' -Encoding ASCII -Force; ",
                "$procs = @('Discord','Steam','RobloxPlayerBeta','RobloxStudioBeta','Minecraft','Minecraft.Windows','EpicGamesLauncher','FortniteClient-Win64-Shipping','TLauncher'); ",
                "Get-Process -Name $procs -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; ",
                "Write-Output 'Zablokowano YouTube i gry (Chrome/Edge/Firefox/Brave + QuicAllowed=0 + hosts IPv4/IPv6 + straznik procesow).'"
            ).to_string(),
            builtin: true,
        },
        MacroPreset {
            id: "unblock_hosts".to_string(),
            name: "Odblokuj YouTube i gry".to_string(),
            icon: "🔓".to_string(),
            category: "Sieć".to_string(),
            description: "Usuwa blokady przeglądarek (Chrome, Edge, Brave, Firefox), wpisy # TABLICA_RMM_BLOCK z pliku hosts oraz zatrzymuje strażnika blokady gier.".to_string(),
            context: ExecContext::System,
            shell: ShellKind::PowerShell,
            script: concat!(
                "$chromiumBases = @('HKLM:\\SOFTWARE\\Policies\\Google\\Chrome','HKLM:\\SOFTWARE\\Policies\\Microsoft\\Edge','HKLM:\\SOFTWARE\\Policies\\BraveSoftware\\Brave'); ",
                "foreach ($b in $chromiumBases) { Remove-ItemProperty -Path $b -Name 'DnsOverHttpsMode' -ErrorAction SilentlyContinue; Remove-ItemProperty -Path $b -Name 'QuicAllowed' -ErrorAction SilentlyContinue; $bl = Join-Path $b 'URLBlocklist'; if (Test-Path $bl) { Remove-Item -Path $bl -Recurse -Force -ErrorAction SilentlyContinue } }; ",
                "foreach ($ffp in @('HKLM:\\SOFTWARE\\Policies\\Mozilla\\Firefox\\DNSOverHTTPS','HKLM:\\SOFTWARE\\Policies\\Mozilla\\Firefox\\WebsiteFilter')) { if (Test-Path $ffp) { Remove-Item -Path $ffp -Recurse -Force -ErrorAction SilentlyContinue } }; ",
                "$hosts = \"$env:SystemRoot\\System32\\drivers\\etc\\hosts\"; ",
                "$lines = @(Get-Content -Path $hosts -ErrorAction SilentlyContinue | Where-Object { $_ -notmatch '# TABLICA_RMM_BLOCK' }); ",
                "$lines | Set-Content -Path $hosts -Encoding ASCII; ipconfig /flushdns | Out-Null; ",
                "Remove-Item -Path 'C:\\ProgramData\\TablicaLabAgent\\games-block.flag' -Force -ErrorAction SilentlyContinue; ",
                "Write-Output 'Odblokowano YouTube i gry (polityki przegladarek + hosts + straznik).'"
            ).to_string(),
            builtin: true,
        },
        MacroPreset {
            id: "clean_desktop".to_string(),
            name: "Wyczyść Pulpit ucznia".to_string(),
            icon: "🧹".to_string(),
            category: "Porządek".to_string(),
            description: "Przenosi robocze pliki i foldery z Pulpitu (poza skrótami .lnk i desktop.ini) do C:\\ProgramData\\TablicaArchiwum.".to_string(),
            context: ExecContext::User,
            shell: ShellKind::PowerShell,
            script: "$desk = [Environment]::GetFolderPath('DesktopDirectory'); $arch = Join-Path $env:TEMP ('TablicaPulpitBackup_' + (Get-Date -Format 'yyyyMMdd_HHmm')); New-Item -ItemType Directory -Path $arch -Force | Out-Null; $moved = 0; Get-ChildItem -Path $desk -Force | Where-Object { $_.Extension -ne '.lnk' -and $_.Name -ne 'desktop.ini' } | ForEach-Object { Move-Item -Path $_.FullName -Destination $arch -Force -ErrorAction SilentlyContinue; $moved++ }; Write-Output \"Przeniesiono elementow z Pulpitu: $moved -> $arch\"".to_string(),
            builtin: true,
        },
        MacroPreset {
            id: "enforce_light_navy_theme".to_string(),
            name: "Tryb jasny + granatowa tapeta (zablokuj zmiany)".to_string(),
            icon: "🎨".to_string(),
            category: "Porządek".to_string(),
            description: "Wymusza tryb jasny Windows, generuje elegancką granatową tapetę 1920x1080 oraz blokuje możliwość zmiany motywu (trybu ciemnego) i tapety.".to_string(),
            context: ExecContext::System,
            shell: ShellKind::PowerShell,
            script: concat!(
                "$dir = 'C:\\ProgramData\\TablicaLabAgent'; New-Item -Path $dir -ItemType Directory -Force | Out-Null; ",
                "$wp = Join-Path $dir 'wallpaper-navy.bmp'; Add-Type -AssemblyName System.Drawing; ",
                "$bmp = New-Object System.Drawing.Bitmap 1920, 1080; ",
                "$g = [System.Drawing.Graphics]::FromImage($bmp); ",
                "$g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias; ",
                "$rect = New-Object System.Drawing.Rectangle 0, 0, 1920, 1080; ",
                "$grad = New-Object System.Drawing.Drawing2D.LinearGradientBrush $rect, ([System.Drawing.Color]::FromArgb(11, 22, 44)), ([System.Drawing.Color]::FromArgb(27, 59, 115)), 135; ",
                "$blend = New-Object System.Drawing.Drawing2D.ColorBlend; ",
                "$blend.Colors = @([System.Drawing.Color]::FromArgb(11, 22, 44), [System.Drawing.Color]::FromArgb(19, 42, 82), [System.Drawing.Color]::FromArgb(27, 59, 115)); ",
                "$blend.Positions = @(0.0, 0.55, 1.0); $grad.InterpolationColors = $blend; ",
                "$g.FillRectangle($grad, $rect); ",
                "$path = New-Object System.Drawing.Drawing2D.GraphicsPath; $path.AddEllipse(1020, -180, 1160, 1160); ",
                "$pgb = New-Object System.Drawing.Drawing2D.PathGradientBrush $path; ",
                "$pgb.CenterColor = [System.Drawing.Color]::FromArgb(46, 79, 145, 255); ",
                "$pgb.SurroundColors = @([System.Drawing.Color]::FromArgb(0, 19, 42, 82)); ",
                "$g.FillEllipse($pgb, 1020, -180, 1160, 1160); ",
                "$pgb.Dispose(); $path.Dispose(); $grad.Dispose(); $g.Dispose(); ",
                "$bmp.Save($wp, [System.Drawing.Imaging.ImageFormat]::Bmp); $bmp.Dispose(); ",
                "icacls $wp /inheritance:r /grant '*S-1-5-18:F' /grant '*S-1-5-32-544:F' /grant '*S-1-5-32-545:R' | Out-Null; ",
                "$sids = @(Get-ChildItem 'Registry::HKEY_USERS' -ErrorAction SilentlyContinue | Where-Object { $_.PSChildName -match '^S-1-5-21-' -and $_.PSChildName -notlike '*_Classes' } | ForEach-Object { $_.PSChildName }); ",
                "foreach ($sid in $sids) { ",
                "$base = \"Registry::HKEY_USERS\\$sid\"; ",
                "$pers = \"$base\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\"; ",
                "New-Item -Path $pers -Force | Out-Null; ",
                "Set-ItemProperty -Path $pers -Name 'AppsUseLightTheme' -Value 1 -Type DWord -Force; ",
                "Set-ItemProperty -Path $pers -Name 'SystemUsesLightTheme' -Value 1 -Type DWord -Force; ",
                "Set-ItemProperty -Path $pers -Name 'ColorPrevalence' -Value 0 -Type DWord -Force; ",
                "$desk = \"$base\\Control Panel\\Desktop\"; New-Item -Path $desk -Force | Out-Null; ",
                "Set-ItemProperty -Path $desk -Name 'Wallpaper' -Value $wp -Type String -Force; ",
                "Set-ItemProperty -Path $desk -Name 'WallpaperStyle' -Value '10' -Type String -Force; ",
                "Set-ItemProperty -Path $desk -Name 'TileWallpaper' -Value '0' -Type String -Force; ",
                "$polSys = \"$base\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System\"; ",
                "New-Item -Path $polSys -Force | Out-Null; ",
                "Set-ItemProperty -Path $polSys -Name 'Wallpaper' -Value $wp -Type String -Force; ",
                "Set-ItemProperty -Path $polSys -Name 'WallpaperStyle' -Value '10' -Type String -Force; ",
                "Set-ItemProperty -Path $polSys -Name 'NoDispAppearancePage' -Value 1 -Type DWord -Force; ",
                "Set-ItemProperty -Path $polSys -Name 'NoDispBackgroundPage' -Value 1 -Type DWord -Force; ",
                "$polAd = \"$base\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\ActiveDesktop\"; ",
                "New-Item -Path $polAd -Force | Out-Null; ",
                "Set-ItemProperty -Path $polAd -Name 'NoChangingWallPaper' -Value 1 -Type DWord -Force; ",
                "$polExp = \"$base\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer\"; ",
                "New-Item -Path $polExp -Force | Out-Null; ",
                "Set-ItemProperty -Path $polExp -Name 'NoThemesTab' -Value 1 -Type DWord -Force; ",
                "$cur = \"$base\\Control Panel\\Cursors\"; New-Item -Path $cur -Force | Out-Null; ",
                "Set-ItemProperty -Path $cur -Name 'CursorBaseSize' -Value 96 -Type DWord -Force; ",
                "$acc = \"$base\\Software\\Microsoft\\Accessibility\"; New-Item -Path $acc -Force | Out-Null; ",
                "Set-ItemProperty -Path $acc -Name 'CursorType' -Value 1 -Type DWord -Force; ",
                "Set-ItemProperty -Path $acc -Name 'CursorSize' -Value 5 -Type DWord -Force ",
                "}; ",
                "$hklmExp = 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer'; ",
                "New-Item -Path $hklmExp -Force | Out-Null; ",
                "Set-ItemProperty -Path $hklmExp -Name 'SettingsPageVisibility' -Value 'hide:colors;personalization-background;themes' -Type String -Force; ",
                "Set-ItemProperty -Path $hklmExp -Name 'NoThemesTab' -Value 1 -Type DWord -Force; ",
                "$hklmAd = 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\ActiveDesktop'; ",
                "New-Item -Path $hklmAd -Force | Out-Null; ",
                "Set-ItemProperty -Path $hklmAd -Name 'NoChangingWallPaper' -Value 1 -Type DWord -Force; ",
                "$hklmPers = 'HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\Personalization'; ",
                "New-Item -Path $hklmPers -Force | Out-Null; ",
                "Set-ItemProperty -Path $hklmPers -Name 'NoChangingLockScreen' -Value 1 -Type DWord -Force; ",
                "Write-Output \"Ustawiono tryb jasny i granatowa tapete z blokada zmian (profili: $($sids.Count)).\""
            ).to_string(),
            builtin: true,
        },
        MacroPreset {
            id: "unlock_personalization".to_string(),
            name: "Odblokuj zmianę motywu i tapety".to_string(),
            icon: "🔓".to_string(),
            category: "Porządek".to_string(),
            description: "Zdejmuje blokady zmiany trybu jasny/ciemny oraz zmiany tapety pulpitu na stanowiskach uczniów.".to_string(),
            context: ExecContext::System,
            shell: ShellKind::PowerShell,
            script: concat!(
                "$hklmExp = 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer'; ",
                "Remove-ItemProperty -Path $hklmExp -Name 'SettingsPageVisibility' -ErrorAction SilentlyContinue; ",
                "Remove-ItemProperty -Path $hklmExp -Name 'NoThemesTab' -ErrorAction SilentlyContinue; ",
                "$hklmAd = 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\ActiveDesktop'; ",
                "Remove-ItemProperty -Path $hklmAd -Name 'NoChangingWallPaper' -ErrorAction SilentlyContinue; ",
                "$hklmPers = 'HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\Personalization'; ",
                "Remove-ItemProperty -Path $hklmPers -Name 'NoChangingLockScreen' -ErrorAction SilentlyContinue; ",
                "$sids = @(Get-ChildItem 'Registry::HKEY_USERS' -ErrorAction SilentlyContinue | Where-Object { $_.PSChildName -match '^S-1-5-21-' -and $_.PSChildName -notlike '*_Classes' } | ForEach-Object { $_.PSChildName }); ",
                "foreach ($sid in $sids) { ",
                "$base = \"Registry::HKEY_USERS\\$sid\"; ",
                "$polSys = \"$base\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System\"; ",
                "Remove-ItemProperty -Path $polSys -Name 'Wallpaper' -ErrorAction SilentlyContinue; ",
                "Remove-ItemProperty -Path $polSys -Name 'WallpaperStyle' -ErrorAction SilentlyContinue; ",
                "Remove-ItemProperty -Path $polSys -Name 'NoDispAppearancePage' -ErrorAction SilentlyContinue; ",
                "Remove-ItemProperty -Path $polSys -Name 'NoDispBackgroundPage' -ErrorAction SilentlyContinue; ",
                "$polAd = \"$base\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\ActiveDesktop\"; ",
                "Remove-ItemProperty -Path $polAd -Name 'NoChangingWallPaper' -ErrorAction SilentlyContinue; ",
                "$polExp = \"$base\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer\"; ",
                "Remove-ItemProperty -Path $polExp -Name 'NoThemesTab' -ErrorAction SilentlyContinue ",
                "}; ",
                "Write-Output \"Odblokowano mozliwosc zmiany motywu i tapety (profili: $($sids.Count)).\""
            ).to_string(),
            builtin: true,
        },
        MacroPreset {
            id: "mute_audio".to_string(),
            name: "Wyłącz dźwięk (Mute)".to_string(),
            icon: "🔇".to_string(),
            category: "Dyscyplina".to_string(),
            description: "Przełącza systemowe wyciszenie dźwięku na stanowisku ucznia.".to_string(),
            context: ExecContext::User,
            shell: ShellKind::PowerShell,
            script: "$wsh = New-Object -ComObject WScript.Shell; $wsh.SendKeys([char]173); Write-Output 'Przelaczono wyciszenie dzwieku.'".to_string(),
            builtin: true,
        },
        MacroPreset {
            id: "winget_install_python".to_string(),
            name: "Zainstaluj Python 3 (winget)".to_string(),
            icon: "📦".to_string(),
            category: "Oprogramowanie".to_string(),
            description: "Cicha instalacja Python.Python.3.12 poprzez menedżer pakietów winget w kontekście systemu.".to_string(),
            context: ExecContext::System,
            shell: ShellKind::PowerShell,
            script: "winget install --id Python.Python.3.12 --silent --accept-package-agreements --accept-source-agreements".to_string(),
            builtin: true,
        },
        MacroPreset {
            id: "top_ram_processes".to_string(),
            name: "Sprawdź co zużywa RAM".to_string(),
            icon: "📊".to_string(),
            category: "Diagnostyka".to_string(),
            description: "Wyświetla 12 procesów zużywających najwięcej pamięci RAM (WorkingSet w MB) oraz łączne zużycie pamięci na stanowisku.".to_string(),
            context: ExecContext::System,
            shell: ShellKind::PowerShell,
            script: concat!(
                "$os = Get-CimInstance Win32_OperatingSystem; ",
                "$tot = [math]::Round($os.TotalVisibleMemorySize / 1024); ",
                "$free = [math]::Round($os.FreePhysicalMemory / 1024); ",
                "$used = $tot - $free; ",
                "$pct = [math]::Round(($used / [math]::Max(1, $tot)) * 100, 1); ",
                "Write-Output \"RAM calkowity: $used / $tot MB ($pct%)\"; ",
                "Write-Output '--- TOP 12 PROCESOW (WorkingSet MB) ---'; ",
                "Get-Process | Group-Object ProcessName | ForEach-Object { ",
                "$sum = ($_.Group | Measure-Object WorkingSet64 -Sum).Sum; ",
                "[pscustomobject]@{ Proces = $_.Name; Instancje = $_.Count; RAM_MB = [math]::Round($sum / 1MB, 1) } ",
                "} | Sort-Object RAM_MB -Descending | Select-Object -First 12 | Format-Table -AutoSize | Out-String; ",
                "$t = @(Get-Process -Name 'TablicaUczen','tablica-agent-service','tablica-agent-helper' -ErrorAction SilentlyContinue); ",
                "if ($t.Count -gt 0) { $tMb = [math]::Round((($t | Measure-Object WorkingSet64 -Sum).Sum) / 1MB, 1); ",
                "Write-Output \"Agent TablicaUczen (usluga + helper): $tMb MB\" } ",
                "else { Write-Output 'Agent TablicaUczen: brak aktywnych procesow' }; ",
                "exit 0"
            ).to_string(),
            builtin: true,
        },
    ]
}

/// Zestaw szybkich aplikacji i edukacyjnych stron przeniesiony ze starszej wersji Tablicy.
pub fn default_quick_apps() -> Vec<QuickApp> {
    vec![
        QuickApp {
            id: "paint".into(),
            label: "Paint".into(),
            icon: "🎨".into(),
            kind: "app".into(),
            command_or_url: "mspaint.exe".into(),
        },
        QuickApp {
            id: "notepad".into(),
            label: "Notatnik".into(),
            icon: "📝".into(),
            kind: "app".into(),
            command_or_url: "notepad.exe".into(),
        },
        QuickApp {
            id: "calc".into(),
            label: "Kalkulator".into(),
            icon: "🧮".into(),
            kind: "app".into(),
            command_or_url: "calc.exe".into(),
        },
        QuickApp {
            id: "word".into(),
            label: "MS Word".into(),
            icon: "📘".into(),
            kind: "app".into(),
            command_or_url: "winword.exe".into(),
        },
        QuickApp {
            id: "excel".into(),
            label: "MS Excel".into(),
            icon: "📗".into(),
            kind: "app".into(),
            command_or_url: "excel.exe".into(),
        },
        QuickApp {
            id: "pixblocks".into(),
            label: "PixBlocks".into(),
            icon: "🧩".into(),
            kind: "url".into(),
            command_or_url: "https://pixblocks.com".into(),
        },
        QuickApp {
            id: "codeorg".into(),
            label: "Code.org".into(),
            icon: "💡".into(),
            kind: "url".into(),
            command_or_url: "https://studio.code.org".into(),
        },
        QuickApp {
            id: "scratch".into(),
            label: "Scratch Online".into(),
            icon: "🐱".into(),
            kind: "url".into(),
            command_or_url: "https://scratch.mit.edu/projects/editor/".into(),
        },
        QuickApp {
            id: "lichess".into(),
            label: "Lichess".into(),
            icon: "♟️".into(),
            kind: "url".into(),
            command_or_url: "https://lichess.org".into(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_sanitize_paths() {
        assert_eq!(normalize_station_name("pc-3", 1), "Stanowisko 03");
        assert_eq!(normalize_station_name("ST_12", 1), "Stanowisko 12");
        assert_eq!(normalize_station_name("", 5), "Stanowisko 05");

        assert_eq!(
            sanitize_station_id("Stanowisko 04 (Żółć)"),
            "stanowisko_04_zolc"
        );
        assert_eq!(
            sanitize_file_name("..\\..\\evil.exe", "fallback.txt"),
            "evil.exe"
        );
        assert_eq!(sanitize_file_name(" .. ", "fallback.txt"), "fallback.txt");
        let sanitized_dots = sanitize_file_name("zadanie..py", "fallback.txt");
        assert!(!sanitized_dots.contains(".."));
        assert!(sanitize_single_segment(&sanitized_dots).is_some());
        assert_eq!(
            sanitize_single_segment("bad\"name"),
            Some("badname".to_string())
        );
        assert_eq!(sanitize_single_segment("../windows"), None);
        assert_eq!(
            sanitize_single_segment("Lekcja5"),
            Some("Lekcja5".to_string())
        );

        let res = build_collected_rel_path("2026-11-19_08-00", "Stanowisko 02", "zadanie.py")
            .expect("path");
        assert_eq!(
            res,
            (
                "2026-11-19_08-00".to_string(),
                "stanowisko_02__zadanie.py".to_string()
            )
        );
    }

    #[test]
    fn layout_validation_removes_collisions() {
        let mut map = BTreeMap::new();
        map.insert("st_01".to_string(), DeskSlot { row: 0, col: 0 });
        map.insert("st_02".to_string(), DeskSlot { row: 0, col: 0 });
        map.insert("st_03".to_string(), DeskSlot { row: 99, col: 1 });
        map.insert("st_04".to_string(), DeskSlot { row: 2, col: 4 });
        let layout = ClassroomLayout {
            rows: 4,
            cols: 5,
            placements: map,
        }
        .validated();
        assert_eq!(layout.placements.len(), 2);
        assert!(layout.placements.contains_key("st_01"));
        assert!(layout.placements.contains_key("st_04"));
    }

    #[test]
    fn youtube_and_games_macros_cover_browser_policies_ipv6_and_watchdog_flag() {
        let macros = default_macros();
        let block = macros
            .iter()
            .find(|m| m.id == "block_distracting_hosts")
            .expect("block macro");
        assert!(block.script.contains("URLBlocklist"));
        assert!(block.script.contains("DnsOverHttpsMode"));
        assert!(block.script.contains("QuicAllowed"));
        assert!(block.script.contains("youtube-nocookie.com"));
        assert!(block.script.contains("WebsiteFilter"));
        assert!(block.script.contains(":: $hd # TABLICA_RMM_BLOCK"));
        assert!(block.script.contains("games-block.flag"));

        let unblock = macros
            .iter()
            .find(|m| m.id == "unblock_hosts")
            .expect("unblock macro");
        assert!(unblock.script.contains("URLBlocklist"));
        assert!(unblock.script.contains("DnsOverHttpsMode"));
        assert!(unblock.script.contains("QuicAllowed"));
        assert!(unblock.script.contains("WebsiteFilter"));
        assert!(unblock.script.contains("games-block.flag"));
    }

    #[test]
    fn light_navy_theme_and_unlock_macros_are_well_formed() {
        let macros = default_macros();
        let enforce = macros
            .iter()
            .find(|m| m.id == "enforce_light_navy_theme")
            .expect("enforce_light_navy_theme");
        assert!(enforce.builtin);
        assert_eq!(enforce.context, ExecContext::System);
        assert!(enforce.script.is_ascii());
        assert!(enforce.script.contains("AppsUseLightTheme"));
        assert!(enforce.script.contains("SystemUsesLightTheme"));
        assert!(enforce.script.contains("wallpaper-navy.bmp"));
        assert!(enforce.script.contains("NoChangingWallPaper"));
        assert!(enforce
            .script
            .contains("hide:colors;personalization-background;themes"));
        assert!(enforce
            .script
            .contains("Set-ItemProperty -Path $cur -Name 'CursorBaseSize' -Value 96"));
        assert!(enforce
            .script
            .contains("Set-ItemProperty -Path $acc -Name 'CursorSize' -Value 5"));

        let unlock = macros
            .iter()
            .find(|m| m.id == "unlock_personalization")
            .expect("unlock_personalization");
        assert!(unlock.builtin);
        assert_eq!(unlock.context, ExecContext::System);
        assert!(unlock.script.is_ascii());
        assert!(unlock.script.contains("SettingsPageVisibility"));
        assert!(unlock.script.contains("NoChangingWallPaper"));
        assert!(unlock.script.contains("NoDispBackgroundPage"));
    }

    #[test]
    fn lesson_steps_config_sanitizes_inputs_and_current_step() {
        let cfg = LessonStepsConfig {
            active: true,
            title: "  \0  ".to_string(),
            steps: vec![
                "  ".to_string(),
                "1. Zaloguj się\0".to_string(),
                "2. Napisz program".to_string(),
            ],
            current_step: Some(10),
        }
        .sanitized();

        assert!(cfg.active);
        assert_eq!(cfg.title, "Zadanie do wykonania");
        assert_eq!(
            cfg.steps,
            vec![
                "1. Zaloguj się".to_string(),
                "2. Napisz program".to_string()
            ]
        );
        assert_eq!(cfg.current_step, None);

        let empty_steps = LessonStepsConfig {
            active: true,
            title: "Lekcja".to_string(),
            steps: vec!["   ".to_string()],
            current_step: Some(0),
        }
        .sanitized();
        assert!(!empty_steps.active);
        assert!(empty_steps.steps.is_empty());
        assert_eq!(empty_steps.current_step, None);
    }

    #[test]
    fn chat_text_and_screen_arrow_sanitization() {
        let cleaned = sanitize_chat_text("  Kliknij\x00 tutaj\nKolejna linia  ");
        assert_eq!(cleaned, "Kliknij tutaj\nKolejna linia");

        let long_text = "ą".repeat(600);
        assert_eq!(sanitize_chat_text(&long_text).chars().count(), 500);

        let arrow = ScreenArrow {
            id: "arr-1".to_string(),
            from_x: -0.5,
            from_y: f32::NAN,
            to_x: 1.4,
            to_y: 0.25,
            label: "  Kliknij\x07 Zapisz  ".to_string(),
            color: "not-a-color".to_string(),
            sender_name: "Moderator".to_string(),
            duration_secs: 99,
        }
        .sanitized();

        assert_eq!(arrow.from_x, 0.0);
        assert_eq!(arrow.from_y, 0.5);
        assert_eq!(arrow.to_x, 1.0);
        assert_eq!(arrow.to_y, 0.25);
        assert_eq!(arrow.label, "Kliknij Zapisz");
        assert_eq!(arrow.color, "#f97316");
        assert_eq!(arrow.duration_secs, 30);

        assert_eq!(sanitize_hex_color("#2563EB"), "#2563eb");
    }
}
