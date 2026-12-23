use serde::Deserialize;
use std::path::Path;
use std::time::Duration;
use tablica_protocol::crypto::sha256_hex;
use tablica_server::state::SharedState;

pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/wersadamon-ops/Tablica-Releases/releases/latest";

const TEACHER_ASSET_NAME: &str = "TablicaNauczyciel.exe";
const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS.txt";

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw
        .trim()
        .trim_start_matches(['v', 'V'])
        .split('-')
        .next()?
        .trim();
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

pub fn parse_sha256_for_asset(checksums_text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim();
    for line in checksums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?.trim().to_ascii_lowercase();
        let file = parts.next()?.trim().trim_start_matches('*');
        if hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && file.eq_ignore_ascii_case(target)
        {
            return Some(hash);
        }
    }
    None
}

pub fn is_dev_cargo_binary(exe_path: &Path) -> bool {
    let norm = exe_path.to_string_lossy().to_ascii_lowercase();
    norm.contains("\\target\\debug\\")
        || norm.contains("\\target\\release\\")
        || norm.contains("/target/debug/")
        || norm.contains("/target/release/")
}

pub fn build_teacher_swap_cmd(current_exe: &Path, staged_exe: &Path) -> String {
    let cur = current_exe.to_string_lossy().replace('"', "");
    let staged = staged_exe.to_string_lossy().replace('"', "");
    [
        "@echo off".to_string(),
        "setlocal".to_string(),
        format!("set \"TARGET={cur}\""),
        format!("set \"STAGED={staged}\""),
        "for /L %%I in (1,1,20) do (".to_string(),
        "  copy /Y \"%TARGET%\" \"%TARGET%.bak\" >nul 2>&1".to_string(),
        "  move /Y \"%STAGED%\" \"%TARGET%\" >nul 2>&1 && goto :launch".to_string(),
        "  timeout /t 1 /nobreak >nul".to_string(),
        ")".to_string(),
        "goto :cleanup".to_string(),
        ":launch".to_string(),
        "start \"\" \"%TARGET%\"".to_string(),
        ":cleanup".to_string(),
        "del \"%~f0\" >nul 2>&1".to_string(),
    ]
    .join("\r\n")
}

pub fn spawn_background_self_update_check(
    state: SharedState,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
) {
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    if is_dev_cargo_binary(&current_exe) {
        return;
    }

    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(8)).await;
        if let Err(err) = check_and_apply_update(&state, &current_exe, &shutdown_tx).await {
            tracing::debug!(error = %err, "Self-update TablicaNauczyciel pominięty");
        }
    });
}

async fn check_and_apply_update(
    state: &SharedState,
    current_exe: &Path,
    shutdown_tx: &tokio::sync::watch::Sender<bool>,
) -> anyhow::Result<()> {
    let current_ver = env!("CARGO_PKG_VERSION");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("TablicaNauczyciel/{current_ver}"))
        .build()?;

    let release_json = client
        .get(GITHUB_RELEASES_API_URL)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let release: GitHubRelease = serde_json::from_str(&release_json)?;

    if !is_newer_version(current_ver, &release.tag_name) {
        return Ok(());
    }

    let exe_asset = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(TEACHER_ASSET_NAME))
        .ok_or_else(|| {
            anyhow::anyhow!("Brak {TEACHER_ASSET_NAME} w wydaniu {}", release.tag_name)
        })?;
    let sums_asset = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(CHECKSUMS_ASSET_NAME))
        .ok_or_else(|| {
            anyhow::anyhow!("Brak {CHECKSUMS_ASSET_NAME} w wydaniu {}", release.tag_name)
        })?;

    let sums_text = client
        .get(&sums_asset.browser_download_url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let expected_sha256 = parse_sha256_for_asset(&sums_text, TEACHER_ASSET_NAME)
        .ok_or_else(|| anyhow::anyhow!("Brak sumy SHA-256 dla {TEACHER_ASSET_NAME}"))?;

    tracing::info!(
        current = %current_ver,
        latest = %release.tag_name,
        "Znaleziono nową wersję TablicaNauczyciel — pobieranie aktualizacji..."
    );

    let dl_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent(format!("TablicaNauczyciel/{current_ver}"))
        .build()?;
    let bytes = dl_client
        .get(&exe_asset.browser_download_url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;

    let actual_sha256 = sha256_hex(&bytes);
    if !actual_sha256.eq_ignore_ascii_case(&expected_sha256) {
        tracing::warn!(
            expected = %expected_sha256,
            actual = %actual_sha256,
            "Self-update przerwany: niezgodność sumy SHA-256"
        );
        return Ok(());
    }

    let staged_exe = current_exe.with_extension("exe.new");
    tokio::fs::write(&staged_exe, &bytes).await?;

    let mut waited_logged = false;
    loop {
        if shutdown_tx.is_closed() {
            return Ok(());
        }
        let has_online_students = state.read().await.agents.values().any(|a| a.summary.online);
        if !has_online_students {
            break;
        }
        if !waited_logged {
            tracing::info!(
                latest = %release.tag_name,
                "Nowa wersja pobrana — czekam na zakończenie lekcji przed restartem"
            );
            waited_logged = true;
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }

    let script_path = std::env::temp_dir().join("tablica-teacher-self-update.cmd");
    let script = build_teacher_swap_cmd(current_exe, &staged_exe);
    tokio::fs::write(&script_path, script.as_bytes()).await?;

    let mut cmd = std::process::Command::new("cmd.exe");
    cmd.args(["/C", &script_path.to_string_lossy()]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.spawn()?;

    tracing::info!(
        latest = %release.tag_name,
        "Uruchomiono podmianę TablicaNauczyciel — restart do nowej wersji..."
    );
    let _ = shutdown_tx.send(true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{build_teacher_swap_cmd, is_newer_version, parse_sha256_for_asset};
    use std::path::Path;

    #[test]
    fn compares_semver_versions_correctly() {
        assert!(is_newer_version("4.1.0", "v4.1.1"));
        assert!(is_newer_version("4.1.0", "4.2.0"));
        assert!(!is_newer_version("4.1.0", "v4.1.0"));
        assert!(!is_newer_version("4.2.0", "4.1.9"));
        assert!(!is_newer_version("4.1.0", "invalid"));
    }

    #[test]
    fn parses_sha256_for_teacher_asset() {
        let hash = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
        let text = format!("{hash}  TablicaNauczyciel.exe\n0000  other.exe\n");
        assert_eq!(
            parse_sha256_for_asset(&text, "TablicaNauczyciel.exe").as_deref(),
            Some(hash)
        );
        let text_star = format!("{} *tablicanauczyciel.exe\n", hash.to_ascii_uppercase());
        assert_eq!(
            parse_sha256_for_asset(&text_star, "TablicaNauczyciel.exe").as_deref(),
            Some(hash)
        );
        assert_eq!(parse_sha256_for_asset(&text, "Missing.exe"), None);
    }

    #[test]
    fn builds_swap_cmd_with_expected_paths() {
        let cmd = build_teacher_swap_cmd(
            Path::new(r"C:\Apps\TablicaNauczyciel.exe"),
            Path::new(r"C:\Apps\TablicaNauczyciel.exe.new"),
        );
        assert!(cmd.contains(r"C:\Apps\TablicaNauczyciel.exe"));
        assert!(cmd.contains(r"C:\Apps\TablicaNauczyciel.exe.new"));
        assert!(cmd.contains("copy /Y"));
        assert!(cmd.contains(".bak"));
        assert!(cmd.contains("move /Y"));
    }
}
