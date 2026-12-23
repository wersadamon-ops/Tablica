pub mod auth;
pub mod crypto;
pub mod demo_codec;
pub mod demo_relay;
pub mod embedded_config;
pub mod icon_gen;
pub mod model;
pub mod personalization_assets;
pub mod protocol;
pub mod video_frame;
pub mod voice_codec;
pub mod win_installer;
pub mod ws_events;

pub const PROTOCOL_VERSION: u16 = 1;
pub const DEFAULT_TLS_PORT: u16 = 4500;
pub const DEFAULT_LOCAL_UI_PORT: u16 = 4501;
pub const DEFAULT_DEMO_RELAY_PORT: u16 = 4502;
pub const DEFAULT_UDP_PORT: u16 = 45454;
pub const PIPE_NAME: &str = r"\\.\pipe\TablicaLabAgent_IPC_v1";
pub const MAX_WS_FRAME_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_PIPE_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// Maksymalny rozmiar pojedynczego pliku przesyłanego do ucznia (mieści się z zapasem w ramce 64 MiB).
pub const MAX_SEND_FILE_BYTES: usize = 60 * 1024 * 1024;
/// Limit ciała HTTP dla `/api/files/send` (uwzględnia narzut Base64 dla plików do 60 MiB).
pub const MAX_UPLOAD_BYTES: usize = 84 * 1024 * 1024;
/// Maksymalny rozmiar pojedynczego pliku oddawanego samodzielnie przez ucznia (mieści się w ramce 64 MiB).
pub const MAX_STUDENT_SUBMIT_BYTES: usize = 25 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SharedError {
    #[error("Błąd kryptografii lub klucza: {0}")]
    Crypto(String),
    #[error("Błąd serializacji MessagePack: {0}")]
    Serialization(String),
    #[error("Nieprawidłowa ścieżka lub nazwa pliku: {0}")]
    InvalidPath(String),
    #[error("Przekroczono dozwolony rozmiar ramki ({0} bajtów)")]
    FrameTooLarge(usize),
}

/// Bezpiecznie usuwa z katalogu logów pliki dzienne starsze niż `max_age_days` dni,
/// zapobiegając puchnięciu dysku przy wielomiesięcznej pracy pracowni.
pub fn cleanup_old_logs(dir: &std::path::Path, max_age_days: u64) {
    let max_age = std::time::Duration::from_secs(max_age_days.saturating_mul(86_400));
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !name.contains(".log") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if let Ok(age) = now.duration_since(modified) {
            if age > max_age {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}
