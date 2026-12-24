use anyhow::{anyhow, Context};
use std::ffi::c_void;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tablica_protocol::model::{sanitize_file_name, sanitize_single_segment};
use tablica_protocol::personalization_assets::{
    CursorRole, CURSOR_ACCESSIBILITY_SIZE_POLICY, CURSOR_ACCESSIBILITY_TYPE_BLACK,
    CURSOR_POLICY_BASE_PX, TABLICA_BLACK_CURSOR_SCHEME_NAME,
};
use tablica_protocol::protocol::{
    CollectedFileEntry, FileDestination, OutputStream, PipeResponse, ShellKind,
};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::mpsc;
use uuid::Uuid;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LPARAM, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WIN32_ERROR, WPARAM};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegGetValueW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_NOEXPAND, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextW, SendMessageTimeoutW, SystemParametersInfoW,
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SW_SHOWNORMAL,
    SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_SETTINGCHANGE,
};

const MAX_COLLECT_SINGLE_FILE_BYTES: u64 = 25 * 1024 * 1024;
const MAX_COLLECT_TOTAL_BYTES: usize = 48 * 1024 * 1024;
const MAX_COLLECT_DEPTH: usize = 5;
const FILE_ATTRIBUTE_REPARSE_POINT_MASK: u32 = 0x0400;

struct ComInitGuard {
    should_uninit: bool,
}

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Wywołujemy `CoUninitialize` wyłącznie gdy ten wątek poprawnie zainicjalizował COM.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn with_endpoint_volume<T>(
    f: impl FnOnce(&IAudioEndpointVolume) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    // SAFETY: Inicjalizacja COM (z bezpieczną obsługą `RPC_E_CHANGED_MODE`), pobranie domyślnego
    // urządzenia audio `eRender` / `eConsole` oraz aktywacja interfejsu `IAudioEndpointVolume`.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let should_uninit = hr == S_OK || hr == S_FALSE;
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return Err(anyhow!("CoInitializeEx nie powiodło się: 0x{:08X}", hr.0));
        }
        let _guard = ComInitGuard { should_uninit };
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| anyhow!("Brak MMDeviceEnumerator: {e}"))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|e| anyhow!("Brak domyślnego wyjścia audio: {e}"))?;
        let volume: IAudioEndpointVolume = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| anyhow!("Nie udało się aktywować IAudioEndpointVolume: {e}"))?;
        f(&volume)
    }
}

/// Idempotentnie ustawia wyciszenie głównego wyjścia audio w sesji ucznia (Core Audio COM, bez SendKeys).
pub fn set_system_audio_mute(muted: bool) -> anyhow::Result<()> {
    with_endpoint_volume(|volume| {
        // SAFETY: `volume` jest aktywnym wskaźnikiem COM `IAudioEndpointVolume` ważnym w obrębie wywołania.
        unsafe {
            volume
                .SetMute(muted, std::ptr::null())
                .map_err(|e| anyhow!("IAudioEndpointVolume::SetMute nie powiodło się: {e}"))
        }
    })
}

/// Odczytuje aktualny stan wyciszenia głównego wyjścia audio (Core Audio COM).
#[cfg(test)]
pub fn get_system_audio_mute() -> anyhow::Result<bool> {
    with_endpoint_volume(|volume| {
        // SAFETY: `volume` jest aktywnym wskaźnikiem COM `IAudioEndpointVolume`.
        unsafe {
            let b = volume
                .GetMute()
                .map_err(|e| anyhow!("IAudioEndpointVolume::GetMute nie powiodło się: {e}"))?;
            Ok(b.as_bool())
        }
    })
}

/// Natychmiastowo opróżnia schowek systemowy zalogowanego ucznia bez uruchamiania PowerShella.
pub fn clear_user_clipboard() -> anyhow::Result<()> {
    // SAFETY: Bezpieczna sekwencja Win32 otwarcia, wyczyszczenia i zamknięcia schowka sesji użytkownika.
    unsafe {
        if OpenClipboard(None).is_err() {
            return Err(anyhow!("OpenClipboard nie powiodło się"));
        }
        let res = EmptyClipboard();
        let _ = CloseClipboard();
        res.map_err(|e| anyhow!("EmptyClipboard nie powiodło się: {e}"))
    }
}

/// Zwraca tytuł aktualnie aktywnego okna pierwszoplanowego w sesji użytkownika.
pub fn get_foreground_window_title() -> String {
    // SAFETY: `GetForegroundWindow` i `GetWindowTextW` odczytują tytuł aktywnego okna
    // do przekazanego bufora o znanym rozmiarze na stosie.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len <= 0 {
            return String::new();
        }
        let slice_len = (len as usize).min(buf.len());
        String::from_utf16_lossy(&buf[..slice_len])
            .trim()
            .to_string()
    }
}

/// Zwraca bezpieczną ścieżkę katalogu Pulpit bieżącego użytkownika (`%USERPROFILE%\Desktop`).
pub fn resolve_user_desktop() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(profile).join("Desktop");
        if p.exists() {
            return p;
        }
        let p_pl = PathBuf::from(&p).with_file_name("Pulpit");
        if p_pl.exists() {
            return p_pl;
        }
        return p;
    }
    std::env::temp_dir()
}

/// Wyznacza docelową ścieżkę zapisu pliku z walidacją przed Path Traversal.
pub fn resolve_target_file_path(
    destination: &FileDestination,
    file_name: &str,
) -> anyhow::Result<PathBuf> {
    let safe_name = sanitize_file_name(file_name, "plik_od_nauczyciela.bin");
    match destination {
        FileDestination::Desktop => Ok(resolve_user_desktop().join(safe_name)),
        FileDestination::Custom(raw_dir) => {
            let trimmed = raw_dir.trim();
            if trimmed.is_empty() {
                return Ok(resolve_user_desktop().join(safe_name));
            }
            if trimmed.contains("..") {
                return Err(anyhow!("Niedozwolona sekwencja '..' w ścieżce docelowej"));
            }
            let base = Path::new(trimmed);
            if base.is_absolute() {
                Ok(base.join(safe_name))
            } else {
                let segments = sanitize_subpath_segments(trimmed)?;
                let mut path = resolve_user_desktop();
                for seg in segments {
                    path.push(seg);
                }
                Ok(path.join(safe_name))
            }
        }
    }
}

/// Zapisuje przesłany przez nauczyciela plik w sesji ucznia i opcjonalnie go otwiera.
pub async fn save_user_file(
    request_id: String,
    destination: FileDestination,
    file_name: String,
    bytes: Vec<u8>,
    open_after: bool,
) -> PipeResponse {
    let target = match resolve_target_file_path(&destination, &file_name) {
        Ok(p) => p,
        Err(err) => {
            return PipeResponse::FileTransferStatus {
                request_id,
                ok: false,
                saved_path: String::new(),
                error: Some(err.to_string()),
            };
        }
    };

    if let Some(parent) = target.parent() {
        if let Err(err) = tokio::fs::create_dir_all(parent).await {
            return PipeResponse::FileTransferStatus {
                request_id,
                ok: false,
                saved_path: String::new(),
                error: Some(format!("Nie można utworzyć katalogu docelowego: {err}")),
            };
        }
    }

    if let Err(err) = tokio::fs::write(&target, &bytes).await {
        return PipeResponse::FileTransferStatus {
            request_id,
            ok: false,
            saved_path: String::new(),
            error: Some(format!("Błąd zapisu pliku: {err}")),
        };
    }

    if open_after {
        open_file_in_user_shell(&target);
    }

    PipeResponse::FileTransferStatus {
        request_id,
        ok: true,
        saved_path: target.to_string_lossy().to_string(),
        error: None,
    }
}

fn open_file_in_user_shell(path: &Path) {
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let file: Vec<u16> = format!("{}\0", path.to_string_lossy())
        .encode_utf16()
        .collect();
    let dir: Option<Vec<u16>> = path.parent().map(|p| {
        format!("{}\0", p.to_string_lossy())
            .encode_utf16()
            .collect()
    });
    let dir_ptr = dir.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));

    // SAFETY: Przekazujemy zakończone znakiem NUL ciągi UTF-16 do `ShellExecuteW` w sesji użytkownika.
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            dir_ptr,
            SW_SHOWNORMAL,
        );
    }
}

/// Waliduje podścieżkę (względną wobec Pulpitu ucznia) przeciwko Path Traversal.
pub fn sanitize_subpath_segments(subpath: &str) -> anyhow::Result<Vec<String>> {
    let trimmed = subpath.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains(':')
        || trimmed.contains("..")
    {
        return Err(anyhow!(
            "Nieprawidłowa ścieżka względna (niedozwolone znaki lub próba Path Traversal)"
        ));
    }

    let mut segments = Vec::new();
    for raw_part in trimmed.split(['/', '\\']) {
        if raw_part.trim().is_empty() {
            continue;
        }
        let clean = sanitize_single_segment(raw_part)
            .ok_or_else(|| anyhow!("Nieprawidłowy segment ścieżki: {raw_part}"))?;
        segments.push(clean);
    }
    Ok(segments)
}

/// Zbiera pliki z Pulpitu (lub podfolderu) w sesji ucznia z twardymi limitami bezpieczeństwa.
pub async fn collect_user_files(
    request_id: String,
    batch_folder: String,
    source_subpath: String,
) -> PipeResponse {
    match collect_user_files_inner(&source_subpath).await {
        Ok(files) => PipeResponse::CollectedFiles {
            request_id,
            batch_folder,
            files,
            error: None,
        },
        Err(err) => PipeResponse::CollectedFiles {
            request_id,
            batch_folder,
            files: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

async fn collect_user_files_inner(source_subpath: &str) -> anyhow::Result<Vec<CollectedFileEntry>> {
    let segments = sanitize_subpath_segments(source_subpath)?;
    let mut root = resolve_user_desktop();
    for seg in segments {
        root.push(seg);
    }

    if !root.exists() {
        return Err(anyhow!("Folder źródłowy nie istnieje: {}", root.display()));
    }

    tokio::task::spawn_blocking(move || scan_directory_sync(&root))
        .await
        .context("Błąd wątku zbierania plików")?
}

fn scan_directory_sync(root: &Path) -> anyhow::Result<Vec<CollectedFileEntry>> {
    let mut entries = Vec::new();
    let mut total_bytes = 0usize;
    if root.is_file() {
        maybe_push_file(
            root,
            root.parent().unwrap_or(root),
            &mut entries,
            &mut total_bytes,
        )?;
        return Ok(entries);
    }
    walk_recursive(root, root, 0, &mut entries, &mut total_bytes)?;
    Ok(entries)
}

fn walk_recursive(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<CollectedFileEntry>,
    total_bytes: &mut usize,
) -> anyhow::Result<()> {
    if depth > MAX_COLLECT_DEPTH {
        return Ok(());
    }
    let read_dir = std::fs::read_dir(dir)
        .with_context(|| format!("Nie można odczytać katalogu {}", dir.display()))?;

    for item in read_dir.flatten() {
        let path = item.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        // Pomiń dowiązania symboliczne oraz Windows junction points (reparse points).
        if meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT_MASK) != 0
        {
            continue;
        }
        if meta.is_dir() {
            let _ = walk_recursive(root, &path, depth + 1, out, total_bytes);
        } else if meta.is_file() {
            maybe_push_file(&path, root, out, total_bytes)?;
        }
    }
    Ok(())
}

fn maybe_push_file(
    file_path: &Path,
    root: &Path,
    out: &mut Vec<CollectedFileEntry>,
    total_bytes: &mut usize,
) -> anyhow::Result<()> {
    let name = file_path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let lower = name.to_ascii_lowercase();
    if lower.is_empty() || lower.ends_with(".lnk") || lower == "desktop.ini" || lower == "thumbs.db"
    {
        return Ok(());
    }

    let meta = std::fs::metadata(file_path)?;
    if meta.len() > MAX_COLLECT_SINGLE_FILE_BYTES {
        return Ok(());
    }
    let file_len = meta.len() as usize;
    if total_bytes.saturating_add(file_len) > MAX_COLLECT_TOTAL_BYTES {
        return Ok(());
    }

    let Ok(data) = std::fs::read(file_path) else {
        return Ok(());
    };
    let rel = file_path
        .strip_prefix(root)
        .unwrap_or(file_path)
        .to_string_lossy()
        .replace('\\', "/");

    *total_bytes += data.len();
    out.push(CollectedFileEntry {
        relative_path: rel,
        bytes: data,
    });
    Ok(())
}

/// Uruchamia polecenie powłoki w kontekście sesji ucznia i strumieniuje wyjście przez Named Pipe.
pub async fn run_user_shell(
    request_id: String,
    shell: ShellKind,
    script: String,
    timeout_secs: u64,
    pipe_tx: mpsc::Sender<PipeResponse>,
) {
    let clamped_timeout = timeout_secs.clamp(1, 3600);
    let mut temp_cmd_file = None;

    let mut cmd = match shell {
        ShellKind::PowerShell => {
            let encoded = encode_powershell_utf16_b64(&script);
            let mut c = Command::new("powershell.exe");
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-OutputFormat",
                "Text",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand",
                &encoded,
            ]);
            c
        }
        ShellKind::Cmd => {
            let tmp = std::env::temp_dir().join(format!("tablica_usr_{}.cmd", Uuid::new_v4()));
            let bat = format!("@echo off\r\nchcp 65001 >nul\r\n{script}\r\n");
            if let Err(err) = tokio::fs::write(&tmp, bat.as_bytes()).await {
                let _ = pipe_tx
                    .send(PipeResponse::ShellOutput {
                        request_id,
                        stream: OutputStream::Stderr,
                        chunk: format!("Błąd przygotowania skryptu CMD: {err}\n"),
                        finished: true,
                        exit_code: Some(-1),
                    })
                    .await;
                return;
            }
            let mut c = Command::new("cmd.exe");
            c.arg("/D").arg("/Q").arg("/C").arg(&tmp);
            temp_cmd_file = Some(tmp);
            c
        }
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("TABLICA_PIPE_SECRET")
        .creation_flags(CREATE_NO_WINDOW.0);

    let mut child = match cmd.spawn() {
        Ok(ch) => ch,
        Err(err) => {
            cleanup_temp(&temp_cmd_file).await;
            let _ = pipe_tx
                .send(PipeResponse::ShellOutput {
                    request_id,
                    stream: OutputStream::Stderr,
                    chunk: format!("Nie udało się uruchomić powłoki ucznia: {err}\n"),
                    finished: true,
                    exit_code: Some(-1),
                })
                .await;
            return;
        }
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let out_task = stdout.map(|s| {
        tokio::spawn(stream_output_to_pipe(
            s,
            request_id.clone(),
            OutputStream::Stdout,
            pipe_tx.clone(),
        ))
    });
    let err_task = stderr.map(|s| {
        tokio::spawn(stream_output_to_pipe(
            s,
            request_id.clone(),
            OutputStream::Stderr,
            pipe_tx.clone(),
        ))
    });

    let wait_res = tokio::time::timeout(
        std::time::Duration::from_secs(clamped_timeout),
        child.wait(),
    )
    .await;

    let (exit_code, timed_out) = match wait_res {
        Ok(Ok(status)) => (status.code(), false),
        Ok(Err(_)) => (Some(-1), false),
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            (None, true)
        }
    };

    if let Some(t) = out_task {
        let _ = t.await;
    }
    if let Some(t) = err_task {
        let _ = t.await;
    }

    cleanup_temp(&temp_cmd_file).await;

    let final_chunk = if timed_out {
        format!("[Przekroczono limit czasu: {clamped_timeout}s]\n")
    } else {
        String::new()
    };
    let final_stream = if timed_out {
        OutputStream::Stderr
    } else {
        OutputStream::Stdout
    };

    let _ = pipe_tx
        .send(PipeResponse::ShellOutput {
            request_id,
            stream: final_stream,
            chunk: final_chunk,
            finished: true,
            exit_code,
        })
        .await;
}

async fn cleanup_temp(path: &Option<PathBuf>) {
    if let Some(p) = path {
        let _ = tokio::fs::remove_file(p).await;
    }
}

async fn stream_output_to_pipe<R: AsyncRead + Unpin>(
    mut reader: R,
    request_id: String,
    stream: OutputStream,
    pipe_tx: mpsc::Sender<PipeResponse>,
) {
    let mut read_buf = [0u8; 4096];
    let mut pending = Vec::new();

    loop {
        match reader.read(&mut read_buf).await {
            Ok(0) => break,
            Ok(n) => {
                pending.extend_from_slice(&read_buf[..n]);
                let text = drain_valid_utf8(&mut pending, false);
                if !text.is_empty() {
                    let _ = pipe_tx
                        .send(PipeResponse::ShellOutput {
                            request_id: request_id.clone(),
                            stream,
                            chunk: text,
                            finished: false,
                            exit_code: None,
                        })
                        .await;
                }
            }
            Err(_) => break,
        }
    }

    if !pending.is_empty() {
        let rest = drain_valid_utf8(&mut pending, true);
        if !rest.is_empty() {
            let _ = pipe_tx
                .send(PipeResponse::ShellOutput {
                    request_id,
                    stream,
                    chunk: rest,
                    finished: false,
                    exit_code: None,
                })
                .await;
        }
    }
}

fn drain_valid_utf8(pending: &mut Vec<u8>, flush_all: bool) -> String {
    let mut out = String::new();
    let mut consumed = 0usize;
    while consumed < pending.len() {
        match std::str::from_utf8(&pending[consumed..]) {
            Ok(valid) => {
                out.push_str(valid);
                consumed = pending.len();
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    if let Ok(valid) = std::str::from_utf8(&pending[consumed..consumed + valid_len])
                    {
                        out.push_str(valid);
                    }
                    consumed += valid_len;
                }
                match err.error_len() {
                    Some(bad) => {
                        out.push('\u{FFFD}');
                        consumed += bad;
                    }
                    None => {
                        if flush_all {
                            out.push('\u{FFFD}');
                            consumed = pending.len();
                        }
                        break;
                    }
                }
            }
        }
    }
    pending.drain(..consumed);
    out
}

fn encode_powershell_utf16_b64(script: &str) -> String {
    let wrapped = format!(
        "$ProgressPreference = 'SilentlyContinue'; try {{ [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 }} catch {{}}; $OutputEncoding = [System.Text.Encoding]::UTF8; {script}"
    );
    let mut utf16le = Vec::with_capacity(wrapped.len() * 2);
    for unit in wrapped.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    encode_base64(&utf16le)
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Waliduje i rozbija cel uruchomienia (`url` lub `app`) na `(plik_lub_url, opcjonalne_argumenty)`.
pub fn normalize_launch_target(
    kind: &str,
    raw_target: &str,
) -> anyhow::Result<(String, Option<String>)> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("Pusty adres URL lub nazwa aplikacji"));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(anyhow!("Niedozwolone znaki sterujące w celu uruchomienia"));
    }

    if kind.trim().eq_ignore_ascii_case("url") {
        let lower = trimmed.to_ascii_lowercase();
        let url = if lower.starts_with("http://") || lower.starts_with("https://") {
            trimmed.to_string()
        } else if lower.contains("://")
            || lower.starts_with("javascript:")
            || lower.starts_with("file:")
        {
            return Err(anyhow!(
                "Dozwolone są wyłącznie adresy http:// oraz https://"
            ));
        } else {
            format!("https://{trimmed}")
        };
        Ok((url, None))
    } else if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end_quote) = rest.find('"') {
            let exe = rest[..end_quote].trim().to_string();
            if exe.is_empty() {
                return Err(anyhow!("Pusta ścieżka programu w cudzysłowie"));
            }
            let args = rest[end_quote + 1..].trim();
            let args_opt = if args.is_empty() {
                None
            } else {
                Some(args.to_string())
            };
            Ok((exe, args_opt))
        } else {
            Ok((rest.trim().to_string(), None))
        }
    } else if let Some(space_idx) = trimmed.find(' ') {
        let exe = trimmed[..space_idx].trim().to_string();
        let args = trimmed[space_idx + 1..].trim();
        let args_opt = if args.is_empty() {
            None
        } else {
            Some(args.to_string())
        };
        Ok((exe, args_opt))
    } else {
        Ok((trimmed.to_string(), None))
    }
}

/// Natychmiast otwiera stronę WWW lub aplikację w sesji ucznia przez `ShellExecuteW` (bez narzutu PowerShell).
pub fn launch_user_target(kind: &str, raw_target: &str) -> anyhow::Result<()> {
    let (file_or_url, maybe_args) = normalize_launch_target(kind, raw_target)?;
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let target_w: Vec<u16> = format!("{file_or_url}\0").encode_utf16().collect();
    let args_w: Option<Vec<u16>> = maybe_args.map(|a| format!("{a}\0").encode_utf16().collect());
    let args_ptr = args_w
        .as_ref()
        .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));

    // SAFETY: Przekazujemy zakończone NUL łańcuchy UTF-16 do `ShellExecuteW` w aktywnej sesji użytkownika.
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(target_w.as_ptr()),
            args_ptr,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        return Err(anyhow!(
            "ShellExecuteW zwróciło kod błędu {} dla '{file_or_url}'",
            res.0 as isize
        ));
    }
    Ok(())
}

const USER_ASSETS_WALLPAPER: &str = r"C:\Program Files\LabAgent\assets\wallpaper-navy.bmp";
const USER_ASSETS_CURSORS_DIR: &str = r"C:\Program Files\LabAgent\assets\cursors";
const TABLICA_POLICY_SUBKEY: &str = r"SOFTWARE\Policies\TablicaLabAgent";
const SETTINGS_PAGE_VISIBILITY_LOCKED_HKCU: &str =
    "hide:colors;personalization;personalization-background;personalization-colors;themes;lockscreen;easeofaccess-mousepointer;easeofaccess-cursor;easeofaccess-mouse;accessibility-mousepointer;accessibility-mouse;mousetouch;mouse;devices-mouse";
const SETTINGS_PAGE_VISIBILITY_CURSOR_ONLY_HKCU: &str =
    "hide:easeofaccess-mousepointer;easeofaccess-cursor;easeofaccess-mouse;accessibility-mousepointer;accessibility-mouse;mousetouch;mouse;devices-mouse";
const SPI_SETDESKWALLPAPER_CODE: u32 = 0x0014;
const SPI_SETCURSORS_CODE: u32 = 0x0057;
const SPI_GETCURSORSIZE_CODE: u32 = 0x2028;
const SPI_SETCURSORSIZE_CODE: u32 = 0x2029;

static SESSION_PERSONALIZATION_APPLIED: AtomicBool = AtomicBool::new(false);
static SESSION_CURSOR_APPLIED: AtomicBool = AtomicBool::new(false);

const ASSET_READY_MISS_TTL: Duration = Duration::from_secs(60);

#[derive(Default)]
struct AssetReadyCache {
    cursor_ready: bool,
    cursor_checked_at: Option<Instant>,
    wallpaper_ready: bool,
    wallpaper_checked_at: Option<Instant>,
}

fn asset_ready_cache() -> &'static Mutex<AssetReadyCache> {
    static CACHE: OnceLock<Mutex<AssetReadyCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(AssetReadyCache::default()))
}

#[derive(Default)]
struct DriftBackoffState {
    consecutive_reapplies: u32,
    last_reapply_at: Option<Instant>,
}

fn drift_backoff_state() -> &'static Mutex<DriftBackoffState> {
    static STATE: OnceLock<Mutex<DriftBackoffState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(DriftBackoffState::default()))
}

pub(crate) fn should_allow_drift_reapply(
    consecutive_reapplies: u32,
    last_reapply_at: Option<Instant>,
    now: Instant,
) -> bool {
    match consecutive_reapplies {
        0 => true,
        1 => last_reapply_at
            .map(|t| now.saturating_duration_since(t) >= Duration::from_secs(60))
            .unwrap_or(true),
        2 => last_reapply_at
            .map(|t| now.saturating_duration_since(t) >= Duration::from_secs(300))
            .unwrap_or(true),
        _ => false,
    }
}

fn try_acquire_drift_reapply_slot() -> bool {
    let mut guard = match drift_backoff_state().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let now = Instant::now();
    if should_allow_drift_reapply(guard.consecutive_reapplies, guard.last_reapply_at, now) {
        guard.consecutive_reapplies = guard.consecutive_reapplies.saturating_add(1);
        guard.last_reapply_at = Some(now);
        true
    } else {
        false
    }
}

fn reset_drift_backoff() {
    let mut guard = match drift_backoff_state().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.consecutive_reapplies = 0;
    guard.last_reapply_at = None;
}

fn read_hklm_policy_dword(value_name: &str) -> Option<u32> {
    let sub_w = wide_nul(TABLICA_POLICY_SUBKEY);
    let val_w = wide_nul(value_name);
    let mut out = 0u32;
    let mut size = 4u32;
    // SAFETY: Bezpieczny odczyt polityki tylko-do-odczytu z `HKLM\SOFTWARE\Policies\TablicaLabAgent`.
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

/// Zwraca `true`, jeśli polityka wyglądu i czarnego kursora 12 jest zablokowana (domyślnie `true`).
pub fn is_personalization_locked_policy() -> bool {
    read_hklm_policy_dword("PersonalizationLocked")
        .map(|v| v != 0)
        .unwrap_or(true)
}

/// Zwraca `true`, jeśli systemowa blokada YouTube i gier jest aktywna (domyślnie `true`).
pub fn is_content_block_locked_policy() -> bool {
    read_hklm_policy_dword("ContentBlockLocked")
        .map(|v| v != 0)
        .unwrap_or(true)
}

/// Zwraca `true`, jeśli blokada operacji na plikach uczniów jest aktywna (domyślnie `true`).
pub fn is_file_ops_locked_policy() -> bool {
    read_hklm_policy_dword("FileOpsLocked")
        .map(|v| v != 0)
        .unwrap_or(true)
}

/// Zwraca `true`, jeśli tryb sprawdzianu jest aktywny w rejestrze polityk (czytelne z sesji ucznia).
pub fn is_exam_mode_locked_policy() -> bool {
    read_hklm_policy_dword("ExamModeLocked")
        .map(|v| v != 0)
        .unwrap_or(false)
}

struct OwnedHkcuKey(HKEY);

impl Drop for OwnedHkcuKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Uchwyt pochodzi z `RegCreateKeyExW` i zamykany jest dokładnie raz.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hkcu_create_key(subkey: &str) -> Result<OwnedHkcuKey, WIN32_ERROR> {
    let subkey_w = wide_nul(subkey);
    let mut handle = HKEY::default();
    // SAFETY: `subkey_w` wskazuje na poprawny łańcuch UTF-16 zakończony NUL pod `HKEY_CURRENT_USER`.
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
    if err.0 == 0 {
        Ok(OwnedHkcuKey(handle))
    } else {
        Err(err)
    }
}

fn hkcu_set_sz(key: &OwnedHkcuKey, name: &str, value: &str) {
    let name_w = wide_nul(name);
    let val_w = wide_nul(value);
    // SAFETY: `val_w` ma wyrównanie 2 bajty; rzutowanie na bajty mieści się w `val_w.len() * 2`.
    let bytes = unsafe { std::slice::from_raw_parts(val_w.as_ptr().cast::<u8>(), val_w.len() * 2) };
    // SAFETY: `key.0` jest otwartym kluczem `HKCU` z `KEY_WRITE`.
    unsafe {
        let _ = RegSetValueExW(key.0, PCWSTR(name_w.as_ptr()), 0, REG_SZ, Some(bytes));
    }
}

fn hkcu_set_dword(key: &OwnedHkcuKey, name: &str, value: u32) {
    let name_w = wide_nul(name);
    let bytes = value.to_le_bytes();
    // SAFETY: `bytes` ma dokładny rozmiar 4 bajtów dla `REG_DWORD`.
    unsafe {
        let _ = RegSetValueExW(key.0, PCWSTR(name_w.as_ptr()), 0, REG_DWORD, Some(&bytes));
    }
}

fn hkcu_read_dword(subkey: &str, value_name: &str) -> Option<u32> {
    let sub_w = wide_nul(subkey);
    let val_w = wide_nul(value_name);
    let mut out = 0u32;
    let mut size = 4u32;
    // SAFETY: Odczyt 4-bajtowego `REG_DWORD` z `HKEY_CURRENT_USER` bez otwierania uchwytu ręcznie.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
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

fn hkcu_read_sz(subkey: &str, value_name: &str) -> Option<String> {
    let sub_w = wide_nul(subkey);
    let val_w = wide_nul(value_name);
    let mut buf = [0u16; 512];
    let mut byte_size = u32::try_from(buf.len() * 2).unwrap_or(1024);
    // SAFETY: Odczyt `REG_SZ` lub `REG_EXPAND_SZ` do bufora na stosie o znanym rozmiarze.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            None,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            Some(&mut byte_size),
        )
    };
    if err.0 != 0 {
        return None;
    }
    let u16_len = (byte_size as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..u16_len]);
    Some(s.trim_end_matches('\0').to_string())
}

fn hkcu_delete_value(subkey: &str, value_name: &str) {
    let sub_w = wide_nul(subkey);
    let val_w = wide_nul(value_name);
    // SAFETY: Usuwa opcjonalną wartość w kluczu `HKEY_CURRENT_USER`.
    unsafe {
        let _ = RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            PCWSTR(val_w.as_ptr()),
        );
    }
}

/// Sprawdza czy pliki czarnego kursora rozmiaru 5 (96 px) są obecne na dysku (cache TTL 60s, sticky po `true`).
pub fn cursor_assets_ready() -> bool {
    let mut cache = match asset_ready_cache().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if cache.cursor_ready {
        return true;
    }
    let now = Instant::now();
    if let Some(prev) = cache.cursor_checked_at {
        if now.saturating_duration_since(prev) < ASSET_READY_MISS_TTL {
            return false;
        }
    }
    let ready = Path::new(USER_ASSETS_CURSORS_DIR)
        .join(CursorRole::Arrow.black_filename())
        .is_file();
    cache.cursor_checked_at = Some(now);
    cache.cursor_ready = ready;
    ready
}

fn wallpaper_asset_ready() -> bool {
    let mut cache = match asset_ready_cache().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if cache.wallpaper_ready {
        return true;
    }
    let now = Instant::now();
    if let Some(prev) = cache.wallpaper_checked_at {
        if now.saturating_duration_since(prev) < ASSET_READY_MISS_TTL {
            return false;
        }
    }
    let ready = Path::new(USER_ASSETS_WALLPAPER).is_file();
    cache.wallpaper_checked_at = Some(now);
    cache.wallpaper_ready = ready;
    ready
}

/// Sprawdza czy w zainstalowanym środowisku agenta obowiązuje blokada personalizacji
/// oraz czy zasoby tapety/kursorów są obecne na dysku.
pub fn personalization_assets_ready_and_locked() -> Option<bool> {
    if !wallpaper_asset_ready() || !cursor_assets_ready() {
        return None;
    }
    Some(is_personalization_locked_policy())
}

pub(crate) fn is_expected_black_cursor_arrow_path(arrow_path: &str, expected_arrow: &str) -> bool {
    if arrow_path.eq_ignore_ascii_case(expected_arrow) {
        return true;
    }
    // Windows Ease of Access automatycznie podmienia `Arrow` na `%LOCALAPPDATA%\Microsoft\Windows\Cursors\arrow_eoa.cur`
    // przy aktywnym czarnym kursorze (CursorType=1, CursorSize=5, SPI_SETCURSORSIZE=96).
    let lower = arrow_path.trim().to_ascii_lowercase();
    lower.ends_with(r"\arrow_eoa.cur")
        || lower.ends_with("/arrow_eoa.cur")
        || lower == "arrow_eoa.cur"
}

fn get_live_cursor_base_size() -> Option<u32> {
    let mut size_px = 0u32;
    // SAFETY: `SPI_GETCURSORSIZE` (`0x2028`) zapisuje 32-bitowy rozmiar bazowy kursora do `size_px`.
    let res = unsafe {
        SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(SPI_GETCURSORSIZE_CODE),
            0,
            Some((&mut size_px as *mut u32).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if res.is_ok() && size_px > 0 {
        Some(size_px)
    } else {
        None
    }
}

fn detect_hkcu_cursor_drift() -> bool {
    if !cursor_assets_ready() {
        return false;
    }
    let cursor_type = hkcu_read_dword(r"Software\Microsoft\Accessibility", "CursorType");
    let cursor_size = hkcu_read_dword(r"Software\Microsoft\Accessibility", "CursorSize");
    let base_size = hkcu_read_dword(r"Control Panel\Cursors", "CursorBaseSize");
    let arrow_path = hkcu_read_sz(r"Control Panel\Cursors", "Arrow").unwrap_or_default();
    let expected_arrow = format!(
        r"{}\{}",
        USER_ASSETS_CURSORS_DIR,
        CursorRole::Arrow.black_filename()
    );
    let live_size_ok = get_live_cursor_base_size() == Some(CURSOR_POLICY_BASE_PX);

    cursor_type != Some(CURSOR_ACCESSIBILITY_TYPE_BLACK)
        || cursor_size != Some(CURSOR_ACCESSIBILITY_SIZE_POLICY)
        || base_size != Some(CURSOR_POLICY_BASE_PX)
        || !is_expected_black_cursor_arrow_path(&arrow_path, &expected_arrow)
        || !live_size_ok
}

fn apply_permanent_cursor_size5_live() {
    if !cursor_assets_ready() {
        return;
    }

    if let Ok(key) = hkcu_create_key(r"Control Panel\Cursors") {
        hkcu_set_sz(&key, "", TABLICA_BLACK_CURSOR_SCHEME_NAME);
        hkcu_set_dword(&key, "Scheme Source", 2);
        hkcu_set_dword(&key, "CursorBaseSize", CURSOR_POLICY_BASE_PX);
        for role in CursorRole::ALL {
            let path = format!(r"{USER_ASSETS_CURSORS_DIR}\{}", role.black_filename());
            hkcu_set_sz(&key, role.registry_value_name(), &path);
        }
    }

    if let Ok(key) = hkcu_create_key(r"Software\Microsoft\Accessibility") {
        hkcu_set_dword(&key, "CursorType", CURSOR_ACCESSIBILITY_TYPE_BLACK);
        hkcu_set_dword(&key, "CursorSize", CURSOR_ACCESSIBILITY_SIZE_POLICY);
    }

    // SAFETY: Zapisujemy klucze kursorów i przeładowujemy je poprawną kolejnością oraz flagami Win32:
    // 1) Najpierw `SPI_SETCURSORSIZE` (`0x2029`) ustawia 96 px (rozmiar 5) z `SPIF_UPDATEINIFILE | SPIF_SENDCHANGE`,
    // 2) następnie `SPI_SETCURSORS` (`0x0057`) z `SPIF_SENDCHANGE` ładuje czarne kursory już w nowym rozmiarze 96 px,
    // 3) ponowne `SPI_SETCURSORSIZE` utrwala rozmiar w sesji po przeładowaniu schematu,
    // 4) nieblokujący `SendMessageTimeoutW(..., "Control Panel\\Cursors")` powiadamia powłokę.
    unsafe {
        let _ = SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(SPI_SETCURSORSIZE_CODE),
            0,
            Some((CURSOR_POLICY_BASE_PX as usize) as *mut c_void),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        );
        let _ = SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(SPI_SETCURSORS_CODE),
            0,
            None,
            SPIF_SENDCHANGE,
        );
        let _ = SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(SPI_SETCURSORSIZE_CODE),
            0,
            Some((CURSOR_POLICY_BASE_PX as usize) as *mut c_void),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        );
        let cursors_w = wide_nul(r"Control Panel\Cursors");
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(cursors_w.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            100,
            None,
        );
    }

    SESSION_CURSOR_APPLIED.store(true, Ordering::Release);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PersonalizationDrift {
    theme: bool,
    wallpaper: bool,
    cursor: bool,
}

impl PersonalizationDrift {
    #[inline]
    fn any(self) -> bool {
        self.theme || self.wallpaper || self.cursor
    }
}

fn detect_hkcu_personalization_drift() -> PersonalizationDrift {
    if personalization_assets_ready_and_locked() != Some(true) {
        return PersonalizationDrift {
            theme: false,
            wallpaper: false,
            cursor: detect_hkcu_cursor_drift(),
        };
    }
    let light_apps = hkcu_read_dword(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "AppsUseLightTheme",
    );
    let light_sys = hkcu_read_dword(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "SystemUsesLightTheme",
    );
    let wallpaper = hkcu_read_sz(r"Control Panel\Desktop", "Wallpaper").unwrap_or_default();
    let policy_wallpaper = hkcu_read_sz(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
        "Wallpaper",
    )
    .unwrap_or_default();

    let wp_lower = wallpaper.to_ascii_lowercase();
    let wallpaper_ok = wallpaper.eq_ignore_ascii_case(USER_ASSETS_WALLPAPER)
        || wp_lower.ends_with("transcodedwallpaper")
        || policy_wallpaper.eq_ignore_ascii_case(USER_ASSETS_WALLPAPER);

    PersonalizationDrift {
        theme: light_apps != Some(1) || light_sys != Some(1),
        wallpaper: !wallpaper_ok,
        cursor: detect_hkcu_cursor_drift(),
    }
}

/// Dba o to, aby w aktywnej sesji ucznia przynajmniej raz załadować czarny kursor (rozmiar 5 / 96 px) na stałe,
/// a przy włączonej blokadzie personalizacji również motyw i tapetę — unikając zbędnych przeładowań bez rozjazdu.
pub fn ensure_session_personalization_synced() {
    if personalization_assets_ready_and_locked() == Some(true) {
        if !SESSION_PERSONALIZATION_APPLIED.load(Ordering::Acquire) {
            reset_drift_backoff();
            apply_user_session_personalization_selective(true, true, true);
            return;
        }
        let drift = detect_hkcu_personalization_drift();
        if drift.any() {
            if try_acquire_drift_reapply_slot() {
                apply_user_session_personalization_selective(
                    drift.theme,
                    drift.wallpaper,
                    drift.cursor,
                );
            }
        } else {
            reset_drift_backoff();
        }
        return;
    }

    if cursor_assets_ready() {
        if !SESSION_CURSOR_APPLIED.load(Ordering::Acquire) {
            reset_drift_backoff();
            apply_permanent_cursor_size5_live();
        } else if detect_hkcu_cursor_drift() {
            if try_acquire_drift_reapply_slot() {
                apply_permanent_cursor_size5_live();
            }
        } else {
            reset_drift_backoff();
        }
    }
}

/// Lekkie sprawdzenie w `HKCU`, czy uczeń nie zmodyfikował trybu jasnego, tapety lub czarnego kursora (rozmiar 5).
#[allow(dead_code)]
pub fn hkcu_personalization_needs_reapply() -> bool {
    detect_hkcu_personalization_drift().any()
}

fn apply_user_session_personalization_selective(
    apply_theme: bool,
    apply_wallpaper: bool,
    apply_cursor: bool,
) {
    if apply_cursor {
        apply_permanent_cursor_size5_live();
    }
    if !(apply_theme || apply_wallpaper) {
        return;
    }
    if !Path::new(USER_ASSETS_WALLPAPER).is_file() {
        return;
    }

    if apply_theme {
        if let Ok(key) =
            hkcu_create_key(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        {
            hkcu_set_dword(&key, "AppsUseLightTheme", 1);
            hkcu_set_dword(&key, "SystemUsesLightTheme", 1);
            hkcu_set_dword(&key, "ColorPrevalence", 0);
        }
    }

    if apply_wallpaper {
        if let Ok(key) = hkcu_create_key(r"Control Panel\Desktop") {
            hkcu_set_sz(&key, "Wallpaper", USER_ASSETS_WALLPAPER);
            hkcu_set_sz(&key, "WallpaperStyle", "10");
            hkcu_set_sz(&key, "TileWallpaper", "0");
        }
    }

    if let Ok(key) = hkcu_create_key(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System") {
        hkcu_set_sz(&key, "Wallpaper", USER_ASSETS_WALLPAPER);
        hkcu_set_sz(&key, "WallpaperStyle", "10");
        hkcu_set_dword(&key, "NoDispAppearancePage", 1);
        hkcu_set_dword(&key, "NoDispBackgroundPage", 1);
    }

    if let Ok(key) =
        hkcu_create_key(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\ActiveDesktop")
    {
        hkcu_set_dword(&key, "NoChangingWallPaper", 1);
    }

    if let Ok(key) = hkcu_create_key(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer")
    {
        hkcu_set_sz(
            &key,
            "SettingsPageVisibility",
            SETTINGS_PAGE_VISIBILITY_LOCKED_HKCU,
        );
        hkcu_set_dword(&key, "NoThemesTab", 1);
        hkcu_set_dword(&key, "DisallowCpl", 1);
    }
    if let Ok(key) =
        hkcu_create_key(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\DisallowCpl")
    {
        hkcu_set_sz(&key, "1", "main.cpl");
        hkcu_set_sz(&key, "2", "desk.cpl");
    }

    // SAFETY: Zapisujemy zmiany `HKCU`, a następnie odświeżamy WYŁĄCZNIE zmodyfikowane komponenty systemu.
    unsafe {
        let flags = SPIF_UPDATEINIFILE | SPIF_SENDCHANGE;

        if apply_wallpaper {
            let mut wp_w = wide_nul(USER_ASSETS_WALLPAPER);
            let _ = SystemParametersInfoW(
                SYSTEM_PARAMETERS_INFO_ACTION(SPI_SETDESKWALLPAPER_CODE),
                0,
                Some(wp_w.as_mut_ptr().cast::<c_void>()),
                flags,
            );
        }

        SESSION_PERSONALIZATION_APPLIED.store(true, Ordering::Release);

        if apply_theme {
            let imm_w = wide_nul("ImmersiveColorSet");
            let _ = SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(imm_w.as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                100,
                None,
            );
        }
    }
}

const SPI_SETSONAR_CODE: u32 = 0x101D;

fn junior_ergonomics_dword_entries() -> &'static [(&'static str, &'static str, u32)] {
    &[
        (r"Control Panel\Accessibility", "DynamicScrollbars", 0),
        (
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
            "DisallowShaking",
            1,
        ),
        (
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
            "SnapAssist",
            0,
        ),
        (
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
            "ShowTaskViewButton",
            0,
        ),
        (
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
            "TaskbarDa",
            0,
        ),
        (
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
            "TaskbarMn",
            0,
        ),
        (
            r"Software\Microsoft\Windows\CurrentVersion\PushNotifications",
            "ToastEnabled",
            0,
        ),
        (
            r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager",
            "SubscribedContent-338389Enabled",
            0,
        ),
        (
            r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager",
            "SoftLandingEnabled",
            0,
        ),
        (
            r"Software\Policies\Google\Chrome",
            "DefaultNotificationsSetting",
            2,
        ),
        (
            r"Software\Policies\Microsoft\Edge",
            "DefaultNotificationsSetting",
            2,
        ),
    ]
}

fn junior_ergonomics_sz_entries() -> &'static [(&'static str, &'static str, &'static str)] {
    &[
        (r"Control Panel\Accessibility\StickyKeys", "Flags", "506"),
        (
            r"Control Panel\Accessibility\Keyboard Response",
            "Flags",
            "122",
        ),
        (r"Control Panel\Accessibility\ToggleKeys", "Flags", "58"),
    ]
}

/// Stosuje idempotentny pakiet ergonomii Windows dla szkoły podstawowej:
/// wyłącza StickyKeys/FilterKeys/ToggleKeys, Aero Shake, Snap Assist, Task View,
/// widżety i czat na pasku zadań, powiadomienia systemowe i z przeglądarek,
/// włącza zawsze widoczne paski przewijania oraz lokalizację kursora po `Ctrl`.
pub fn apply_junior_classroom_ergonomics() {
    for &(subkey, name, value) in junior_ergonomics_sz_entries() {
        if let Ok(key) = hkcu_create_key(subkey) {
            hkcu_set_sz(&key, name, value);
        }
    }
    for &(subkey, name, value) in junior_ergonomics_dword_entries() {
        if let Ok(key) = hkcu_create_key(subkey) {
            hkcu_set_dword(&key, name, value);
        }
    }
    // SAFETY: `SPI_SETSONAR` (`0x101D`) przyjmuje flagę bool jako wartość wskaźnika.
    unsafe {
        let _ = SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(SPI_SETSONAR_CODE),
            0,
            Some(std::ptr::dangling_mut::<std::ffi::c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0x01 | 0x02),
        );
        let policy_w = wide_nul("Policy");
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(policy_w.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            100,
            None,
        );
    }
}

/// Stosuje w aktywnej sesji ucznia (`HKCU` + na żywo bez wylogowania przez `SystemParametersInfoW`)
/// tryb jasny, granatową tapetę oraz czarny kursor myszy rozmiaru 5 (96 px).
/// Odblokowanie personalizacji zdejmuje blokady motywu/tapety, lecz pozostawia rozmiar kursora 5 na stałe.
pub fn apply_user_session_personalization(locked: bool) {
    apply_junior_classroom_ergonomics();
    reset_drift_backoff();
    if locked {
        apply_user_session_personalization_selective(true, true, true);
        return;
    }

    let sys_pol = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
    hkcu_delete_value(sys_pol, "Wallpaper");
    hkcu_delete_value(sys_pol, "WallpaperStyle");
    hkcu_delete_value(sys_pol, "NoDispAppearancePage");
    hkcu_delete_value(sys_pol, "NoDispBackgroundPage");
    hkcu_delete_value(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\ActiveDesktop",
        "NoChangingWallPaper",
    );
    let exp_pol = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    if let Ok(key) = hkcu_create_key(exp_pol) {
        hkcu_set_sz(
            &key,
            "SettingsPageVisibility",
            SETTINGS_PAGE_VISIBILITY_CURSOR_ONLY_HKCU,
        );
        hkcu_set_dword(&key, "DisallowCpl", 1);
    }
    hkcu_delete_value(exp_pol, "NoThemesTab");
    if let Ok(key) =
        hkcu_create_key(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\DisallowCpl")
    {
        hkcu_set_sz(&key, "1", "main.cpl");
    }
    hkcu_delete_value(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\DisallowCpl",
        "2",
    );

    // SAFETY: Wyłączamy flagę blokady personalizacji w sesji
    // i powiadamiamy okna o zdjęciu blokady motywu, zachowując stały czarny kursor rozmiaru 5.
    unsafe {
        SESSION_PERSONALIZATION_APPLIED.store(false, Ordering::Release);
        let imm_w = wide_nul("ImmersiveColorSet");
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(imm_w.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            100,
            None,
        );
    }

    apply_permanent_cursor_size5_live();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_url_and_app_launch_targets_safely() {
        assert_eq!(
            normalize_launch_target("url", "scratch.mit.edu").expect("url"),
            ("https://scratch.mit.edu".to_string(), None)
        );
        assert_eq!(
            normalize_launch_target("url", "https://lichess.org").expect("https"),
            ("https://lichess.org".to_string(), None)
        );
        assert!(normalize_launch_target("url", "javascript:alert(1)").is_err());
        assert!(normalize_launch_target("url", "file:///C:/Windows/System32/cmd.exe").is_err());

        assert_eq!(
            normalize_launch_target("app", "mspaint.exe").expect("app"),
            ("mspaint.exe".to_string(), None)
        );
        assert_eq!(
            normalize_launch_target("app", "code.exe --new-window").expect("app args"),
            ("code.exe".to_string(), Some("--new-window".to_string()))
        );
    }

    #[test]
    fn validates_subpath_against_traversal_and_skips_lnk() {
        assert!(sanitize_subpath_segments("../Windows").is_err());
        assert!(sanitize_subpath_segments("C:\\Windows").is_err());
        assert!(sanitize_subpath_segments("\\\\server\\share").is_err());
        assert_eq!(
            sanitize_subpath_segments("Prace/Klasa7").expect("ok"),
            vec!["Prace".to_string(), "Klasa7".to_string()]
        );

        let temp_dir = std::env::temp_dir().join(format!("tablica_collect_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).expect("mkdir");
        std::fs::write(temp_dir.join("skrot.lnk"), b"bad").expect("write lnk");
        std::fs::write(temp_dir.join("desktop.ini"), b"bad").expect("write ini");
        std::fs::write(temp_dir.join("projekt.py"), b"print('ok')").expect("write py");

        let found = scan_directory_sync(&temp_dir).expect("scan");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].relative_path, "projekt.py");
        assert_eq!(found[0].bytes, b"print('ok')");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn spi_cursor_constants_and_live_query_work() {
        assert_eq!(SPI_SETCURSORS_CODE, 0x0057);
        assert_eq!(SPI_GETCURSORSIZE_CODE, 0x2028);
        assert_eq!(SPI_SETCURSORSIZE_CODE, 0x2029);
        let live_px = get_live_cursor_base_size().expect("SPI_GETCURSORSIZE should return px");
        assert!(live_px >= 32, "unexpected cursor base px: {live_px}");
    }

    #[test]
    fn audio_mute_query_does_not_panic_or_mutate_host() {
        // Odczyt tylko do odczytu — na stacji bez karty dźwiękowej zwraca Err bez paniki.
        let _ = get_system_audio_mute();
    }

    #[test]
    fn cursor_drift_accepts_eoa_and_backoff_prevents_stutter_storm() {
        let expected = r"C:\Program Files\LabAgent\assets\cursors\tablica_black_arrow.cur";
        assert!(is_expected_black_cursor_arrow_path(expected, expected));
        assert!(is_expected_black_cursor_arrow_path(
            r"C:\Users\Damian\AppData\Local\Microsoft\Windows\Cursors\arrow_eoa.cur",
            expected
        ));
        assert!(!is_expected_black_cursor_arrow_path(
            r"C:\Windows\Cursors\aero_arrow.cur",
            expected
        ));

        let now = Instant::now();
        assert!(should_allow_drift_reapply(0, None, now));
        assert!(!should_allow_drift_reapply(
            1,
            Some(now - Duration::from_secs(15)),
            now
        ));
        assert!(should_allow_drift_reapply(
            1,
            Some(now - Duration::from_secs(60)),
            now
        ));
        assert!(!should_allow_drift_reapply(
            2,
            Some(now - Duration::from_secs(120)),
            now
        ));
        assert!(should_allow_drift_reapply(
            2,
            Some(now - Duration::from_secs(300)),
            now
        ));
        assert!(!should_allow_drift_reapply(
            3,
            Some(now - Duration::from_secs(3600)),
            now
        ));
    }

    #[test]
    fn junior_ergonomics_constants_and_entries_are_valid() {
        assert_eq!(SPI_SETSONAR_CODE, 0x101D);
        let sz = junior_ergonomics_sz_entries();
        assert!(sz
            .iter()
            .any(|&(k, n, v)| k.ends_with("StickyKeys") && n == "Flags" && v == "506"));
        let dwords = junior_ergonomics_dword_entries();
        assert!(dwords
            .iter()
            .any(|&(_, n, v)| n == "DynamicScrollbars" && v == 0));
        assert!(dwords
            .iter()
            .any(|&(_, n, v)| n == "DisallowShaking" && v == 1));
        assert!(dwords
            .iter()
            .any(|&(_, n, v)| n == "ShowTaskViewButton" && v == 0));
        assert!(dwords.iter().any(|&(k, n, v)| k.ends_with("Chrome")
            && n == "DefaultNotificationsSetting"
            && v == 2));
    }
}
