use anyhow::Context;
use std::path::{Path, PathBuf};
use tablica_protocol::model::{
    normalize_station_name, sanitize_station_id, AgentConfig, DiscoveryBeacon,
};
use tracing::{info, warn};

pub const DEFAULT_PROGRAM_DATA_CONFIG: &str = r"C:\ProgramData\TablicaLabAgent\config.toml";
pub const SERVICE_NAME: &str = "TablicaLabAgent";

#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub path: PathBuf,
    pub inner: AgentConfig,
    pub station_name: String,
    pub station_id: String,
    pub hostname: String,
    pub console_mode: bool,
}

impl LoadedConfig {
    /// Ładuje konfigurację z podanej ścieżki, z `C:\ProgramData\TablicaLabAgent\config.toml`
    /// lub obok pliku wykonywalnego w trybie testowym `--console`.
    pub fn load(explicit_path: Option<&Path>, console_mode: bool) -> anyhow::Result<Self> {
        let hostname = resolve_hostname();
        let chosen_path = resolve_config_path(explicit_path, console_mode);

        let inner = if chosen_path.exists() {
            let raw = std::fs::read_to_string(&chosen_path).with_context(|| {
                format!("Nie można odczytać konfiguracji: {}", chosen_path.display())
            })?;
            let parsed: AgentConfig = toml::from_str(&raw)
                .with_context(|| format!("Błąd parsowania TOML w {}", chosen_path.display()))?;
            info!(path = %chosen_path.display(), "Załadowano konfigurację agenta");
            parsed
        } else {
            warn!(
                path = %chosen_path.display(),
                "Brak pliku config.toml — użyto ustawień domyślnych z UDP Discovery"
            );
            AgentConfig::default()
        };

        let raw_name = if inner.station_name.trim().is_empty() {
            hostname.as_str()
        } else {
            inner.station_name.as_str()
        };
        let station_name = normalize_station_name(raw_name, 1);
        let station_id = sanitize_station_id(&station_name);

        Ok(Self {
            path: chosen_path,
            inner,
            station_name,
            station_id,
            hostname,
            console_mode,
        })
    }

    /// Zwraca listę kandydackich adresów WebSocket (konfiguracja statyczna + ewentualny beacon UDP).
    pub fn candidate_ws_urls(&self, discovered: Option<&DiscoveryBeacon>) -> Vec<String> {
        let mut urls = Vec::new();
        for entry in &self.inner.server_addrs {
            append_normalized_urls(entry, self.inner.server_port, &mut urls);
        }
        if let Some(beacon) = discovered {
            let port = if beacon.tls_port == 0 {
                self.inner.server_port
            } else {
                beacon.tls_port
            };
            for ip in &beacon.teacher_ips {
                append_normalized_urls(ip, port, &mut urls);
            }
        }
        urls
    }
}

fn resolve_config_path(explicit_path: Option<&Path>, console_mode: bool) -> PathBuf {
    if let Some(p) = explicit_path {
        return p.to_path_buf();
    }
    let system_path = PathBuf::from(DEFAULT_PROGRAM_DATA_CONFIG);
    if system_path.exists() || !console_mode {
        return system_path;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local_exe_cfg = dir.join("config.toml");
            if local_exe_cfg.exists() {
                return local_exe_cfg;
            }
        }
    }
    let cwd_cfg = PathBuf::from("config.toml");
    if cwd_cfg.exists() {
        return cwd_cfg;
    }
    system_path
}

fn resolve_hostname() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "STANOWISKO-PC".to_string()
}

fn append_normalized_urls(raw: &str, default_port: u16, out: &mut Vec<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }

    let push_unique = |candidate: String, dest: &mut Vec<String>| {
        if !dest.contains(&candidate) {
            dest.push(candidate);
        }
    };

    if trimmed.starts_with("wss://") || trimmed.starts_with("ws://") {
        let clean = trimmed.trim_end_matches('/');
        if clean.matches('/').count() <= 2 {
            push_unique(format!("{clean}/ws/agent"), out);
        } else {
            push_unique(clean.to_string(), out);
        }
        return;
    }

    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);

    let (host_port, explicit_path) = match without_scheme.split_once('/') {
        Some((hp, p)) => (hp, Some(format!("/{}", p.trim_start_matches('/')))),
        None => (without_scheme, None),
    };

    let authority = if has_port(host_port) {
        host_port.to_string()
    } else if host_port.contains(':') && !host_port.starts_with('[') {
        format!("[{host_port}]:{default_port}")
    } else {
        format!("{host_port}:{default_port}")
    };

    if let Some(path) = explicit_path {
        if path == "/" {
            push_unique(format!("wss://{authority}/ws/agent"), out);
        } else {
            push_unique(format!("wss://{authority}{path}"), out);
        }
    } else {
        push_unique(format!("wss://{authority}/ws/agent"), out);
    }
}

fn has_port(host_port: &str) -> bool {
    if host_port.starts_with('[') {
        return host_port.contains("]:");
    }
    if let Some((_, port_str)) = host_port.rsplit_once(':') {
        return !port_str.is_empty() && port_str.chars().all(|c| c.is_ascii_digit());
    }
    false
}

/// Zwraca domyślny katalog logów z automatycznym fallbackiem do `%LOCALAPPDATA%`
/// w trybie konsolowym bez uprawnień zapisu w `ProgramData`.
pub fn resolve_log_directory() -> PathBuf {
    let primary = PathBuf::from(r"C:\ProgramData\TablicaLabAgent\logs");
    if ensure_writable_dir(&primary) {
        return primary;
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let fallback = PathBuf::from(local_app_data)
            .join("TablicaLabAgent")
            .join("logs");
        if ensure_writable_dir(&fallback) {
            return fallback;
        }
    }
    let tmp = std::env::temp_dir().join("TablicaLabAgentLogs");
    let _ = std::fs::create_dir_all(&tmp);
    tmp
}

fn ensure_writable_dir(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write_probe");
    match std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_various_server_addresses() {
        let cfg = AgentConfig {
            server_addrs: vec![
                "10.115.200.186".to_string(),
                "100.64.0.12:8443".to_string(),
                "wss://lab.szkola.pl:4500/ws/agent".to_string(),
            ],
            ..Default::default()
        };
        let loaded = LoadedConfig {
            path: PathBuf::from("test.toml"),
            inner: cfg,
            station_name: normalize_station_name("pc-7", 1),
            station_id: sanitize_station_id("Stanowisko 07"),
            hostname: "PC-7".to_string(),
            console_mode: true,
        };
        let urls = loaded.candidate_ws_urls(None);
        assert!(urls.contains(&"wss://10.115.200.186:4500/ws/agent".to_string()));
        assert!(urls.contains(&"wss://100.64.0.12:8443/ws/agent".to_string()));
        assert!(urls.contains(&"wss://lab.szkola.pl:4500/ws/agent".to_string()));
        assert!(!urls.iter().any(|u| u.ends_with("/ws/student")));
    }
}
