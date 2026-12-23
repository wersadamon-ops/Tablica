use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use tablica_protocol::auth::{generate_random_hex, hash_secret};
use tablica_protocol::model::ServerConfig;

/// Wbudowana binarka agenta ucznia (`TablicaUczen.exe`), jeśli została dostarczona w czasie kompilacji.
pub const EMBEDDED_AGENT_BYTES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/embedded_agent.bin"));

/// Wbudowana binarka Asystenta Ucznia (`AsystentUcznia.exe`) dla modułu Wizualne Pogotowie.
pub const EMBEDDED_ASSISTANT_BYTES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/embedded_assistant.bin"));

/// Ścieżki katalogów i plików roboczych serwera Tablica RMM.
#[derive(Debug, Clone)]
pub struct ServerPaths {
    pub base_dir: PathBuf,
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub macros_file: PathBuf,
    pub layout_file: PathBuf,
    pub known_stations_file: PathBuf,
    pub lesson_steps_file: PathBuf,
    pub lesson_templates_file: PathBuf,
    pub certs_dir: PathBuf,
    pub cert_file: PathBuf,
    pub key_file: PathBuf,
    pub logs_dir: PathBuf,
    pub collected_dir: PathBuf,
    pub dist_dir: PathBuf,
}

impl ServerPaths {
    /// Buduje strukturę ścieżek względem wskazanego katalogu bazowego (przydatne także w testach).
    pub fn from_base_dir(base_dir: impl Into<PathBuf>) -> Self {
        let base_dir = base_dir.into();
        let data_dir = base_dir.join("data");
        let certs_dir = data_dir.join("certs");
        let logs_dir = data_dir.join("logs");
        let collected_dir = data_dir.join("collected_works");
        let base_is_dist = base_dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.eq_ignore_ascii_case("dist"))
            .unwrap_or(false);
        let dist_dir = if base_is_dist {
            base_dir.clone()
        } else {
            base_dir.join("dist")
        };

        Self {
            config_file: data_dir.join("server.toml"),
            macros_file: data_dir.join("macros.json"),
            layout_file: data_dir.join("layout.json"),
            known_stations_file: data_dir.join("known_stations.json"),
            lesson_steps_file: data_dir.join("lesson_steps.json"),
            lesson_templates_file: data_dir.join("lesson_templates.json"),
            cert_file: certs_dir.join("server.crt"),
            key_file: certs_dir.join("server.key"),
            base_dir,
            data_dir,
            certs_dir,
            logs_dir,
            collected_dir,
            dist_dir,
        }
    }

    /// Tworzy wszystkie wymagane katalogi robocze na dysku.
    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [
            &self.data_dir,
            &self.certs_dir,
            &self.logs_dir,
            &self.collected_dir,
            &self.dist_dir,
        ] {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("Nie można utworzyć katalogu {}", dir.display()))?;
        }
        Ok(())
    }

    fn find_candidate_file(&self, file_name: &str) -> Option<PathBuf> {
        let mut candidates = vec![self.dist_dir.join(file_name)];

        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(exe_dir) = exe_path.parent() {
                candidates.push(exe_dir.join(file_name));
                candidates.push(exe_dir.join("dist").join(file_name));
            }
        }
        candidates.push(self.base_dir.join(file_name));

        candidates.into_iter().find(|p| p.is_file())
    }

    /// Szuka binarnego komponentu OTA (`agent`, `service` lub `helper`) na dysku.
    pub fn resolve_ota_binary(&self, component: &str) -> Option<PathBuf> {
        match component {
            "agent" => self.find_candidate_file("TablicaUczen.exe"),
            "service" => self
                .find_candidate_file("tablica-agent-service.exe")
                .or_else(|| self.find_candidate_file("TablicaUczen.exe")),
            "helper" => self.find_candidate_file("tablica-agent-helper.exe"),
            _ => None,
        }
    }

    /// Sprawdza, czy dostępny jest samowystarczalny obraz `TablicaUczen.exe` (na dysku lub wbudowany w serwer).
    pub fn has_student_agent_binary(&self) -> bool {
        self.resolve_ota_binary("agent").is_some() || !EMBEDDED_AGENT_BYTES.is_empty()
    }

    /// Ładuje bazowe bajty `TablicaUczen.exe` z dysku albo z zasobów wbudowanych w `TablicaNauczyciel.exe`.
    pub fn load_student_agent_bytes(&self) -> Option<Vec<u8>> {
        if let Some(path) = self.resolve_ota_binary("agent") {
            if let Ok(bytes) = std::fs::read(&path) {
                if !bytes.is_empty() {
                    return Some(bytes);
                }
            }
        }
        if !EMBEDDED_AGENT_BYTES.is_empty() {
            return Some(EMBEDDED_AGENT_BYTES.to_vec());
        }
        None
    }

    /// Sprawdza, czy dostępny jest plik `AsystentUcznia.exe` (na dysku lub wbudowany w serwer).
    pub fn has_student_assistant_binary(&self) -> bool {
        self.find_candidate_file("AsystentUcznia.exe").is_some()
            || !EMBEDDED_ASSISTANT_BYTES.is_empty()
    }

    /// Ładuje bajty `AsystentUcznia.exe` z dysku albo z zasobów wbudowanych.
    pub fn load_student_assistant_bytes(&self) -> Option<Vec<u8>> {
        if let Some(path) = self.find_candidate_file("AsystentUcznia.exe") {
            if let Ok(bytes) = std::fs::read(&path) {
                if !bytes.is_empty() {
                    return Some(bytes);
                }
            }
        }
        if !EMBEDDED_ASSISTANT_BYTES.is_empty() {
            return Some(EMBEDDED_ASSISTANT_BYTES.to_vec());
        }
        None
    }
}

/// Mapuje nazwę komponentu OTA na nazwę pliku wykonywalnego agenta.
pub fn ota_component_filename(component: &str) -> Option<&'static str> {
    match component {
        "agent" => Some("TablicaUczen.exe"),
        "service" => Some("tablica-agent-service.exe"),
        "helper" => Some("tablica-agent-helper.exe"),
        _ => None,
    }
}

/// Wynik ładowania lub inicjalizacji konfiguracji serwera.
#[derive(Debug, Clone)]
pub struct LoadedServerConfig {
    pub config: ServerConfig,
    pub paths: ServerPaths,
    pub first_run_generated: bool,
    pub password_from_env: bool,
}

/// Ładuje `data/server.toml` lub generuje nową konfigurację przy pierwszym uruchomieniu.
pub fn load_or_init_config(base_dir: &Path) -> Result<LoadedServerConfig> {
    let paths = ServerPaths::from_base_dir(base_dir);
    paths.ensure_dirs()?;

    let mut first_run_generated = false;
    let mut password_from_env = false;

    let mut config = if paths.config_file.is_file() {
        let raw = std::fs::read_to_string(&paths.config_file).with_context(|| {
            format!(
                "Nie można odczytać pliku konfiguracji {}",
                paths.config_file.display()
            )
        })?;
        toml::from_str::<ServerConfig>(&raw).with_context(|| {
            format!(
                "Nieprawidłowa składnia TOML w {}",
                paths.config_file.display()
            )
        })?
    } else {
        first_run_generated = true;
        ServerConfig::default()
    };

    let mut modified = first_run_generated;

    if config.psk.trim().is_empty() {
        config.psk = generate_random_hex(32);
        modified = true;
    }
    if config.session_secret.trim().is_empty() {
        config.session_secret = generate_random_hex(32);
        modified = true;
    }
    if config.admin_password_hash.trim().is_empty() {
        let env_pass = std::env::var("TABLICA_PASSWORD")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        let initial_password = match env_pass {
            Some(pass) => {
                password_from_env = true;
                pass
            }
            None => "admin123".to_string(),
        };

        config.admin_password_hash = hash_secret(&initial_password)
            .context("Nie udało się zahashować początkowego hasła administratora")?;
        modified = true;
    }

    if modified {
        save_config(&paths.config_file, &config)?;
    }

    apply_env_port_overrides(&mut config);

    Ok(LoadedServerConfig {
        config,
        paths,
        first_run_generated,
        password_from_env,
    })
}

fn save_config(path: &Path, config: &ServerConfig) -> Result<()> {
    let serialized =
        toml::to_string_pretty(config).context("Błąd serializacji konfiguracji TOML")?;
    std::fs::write(path, serialized)
        .with_context(|| format!("Nie udało się zapisać pliku {}", path.display()))?;
    Ok(())
}

fn apply_env_port_overrides(config: &mut ServerConfig) {
    if let Some(port) = parse_env_u16("TABLICA_TLS_PORT") {
        config.tls_port = port;
    }
    if let Some(port) = parse_env_u16("TABLICA_LOCAL_UI_PORT") {
        config.local_ui_port = port;
    }
    if let Some(port) = parse_env_u16("TABLICA_UDP_PORT") {
        config.udp_port = port;
    }
}

fn parse_env_u16(var_name: &str) -> Option<u16> {
    std::env::var(var_name)
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
}

/// Loguje czytelny komunikat startowy po pierwszym wygenerowaniu konfiguracji i sekretów.
pub fn log_initial_setup_banner(loaded: &LoadedServerConfig) {
    if !loaded.first_run_generated {
        return;
    }
    if loaded.password_from_env {
        tracing::warn!(
            config_path = %loaded.paths.config_file.display(),
            "Wygenerowano nową konfigurację serwera (PSK 32B + session_secret). Hasło ustawiono ze zmiennej TABLICA_PASSWORD."
        );
    } else {
        tracing::warn!(
            config_path = %loaded.paths.config_file.display(),
            "PIERWSZE URUCHOMIENIE: Wygenerowano nową konfigurację (PSK 32B + session_secret) oraz domyślne hasło logowania: admin123"
        );
    }
    tracing::info!(
        psk = %loaded.config.psk,
        "Klucz parowania agentów (PSK) dostępny jest też w zakładce Parowanie panelu nauczyciela."
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use tablica_protocol::auth::verify_secret;

    #[test]
    fn generates_and_reloads_server_config() {
        let temp_root = std::env::temp_dir().join(format!("tablica_cfg_{}", uuid::Uuid::new_v4()));
        let loaded = load_or_init_config(&temp_root).expect("init config");
        assert!(loaded.first_run_generated);
        assert_eq!(loaded.config.psk.len(), 64);
        assert_eq!(loaded.config.session_secret.len(), 64);
        assert!(verify_secret(
            "admin123",
            &loaded.config.admin_password_hash
        ));
        assert!(loaded.paths.certs_dir.is_dir());
        assert!(loaded.paths.logs_dir.is_dir());
        assert!(loaded.paths.collected_dir.is_dir());
        assert!(loaded.paths.dist_dir.is_dir());

        let reloaded = load_or_init_config(&temp_root).expect("reload config");
        assert!(!reloaded.first_run_generated);
        assert_eq!(reloaded.config.psk, loaded.config.psk);
        assert_eq!(reloaded.config.session_secret, loaded.config.session_secret);

        let _ = std::fs::remove_dir_all(&temp_root);
    }
}
