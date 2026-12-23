use crate::state::{ReleaseEntry, SelfUpdateStatus, SharedState};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tablica_protocol::crypto::sha256_hex;

pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/wersadamon-ops/Tablica-Releases/releases?per_page=10";

const TEACHER_ASSET_NAME: &str = "TablicaNauczyciel.exe";
const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS.txt";

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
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

fn backup_exe_path(current_exe: &Path) -> PathBuf {
    current_exe.with_extension("exe.bak")
}

async fn fetch_releases() -> anyhow::Result<Vec<GitHubRelease>> {
    let current_ver = env!("CARGO_PKG_VERSION");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(format!("TablicaNauczyciel/{current_ver}"))
        .build()?;
    let backoffs = [Duration::from_secs(1), Duration::from_secs(2)];
    let mut last_err: Option<anyhow::Error> = None;
    for attempt in 0..=backoffs.len() {
        match client.get(GITHUB_RELEASES_API_URL).send().await {
            Ok(resp) => {
                if resp.status().is_server_error() && attempt < backoffs.len() {
                    last_err = Some(anyhow::anyhow!(
                        "GitHub API zwróciło błąd {}",
                        resp.status()
                    ));
                    tokio::time::sleep(backoffs[attempt]).await;
                    continue;
                }
                let release_json = resp.error_for_status()?.text().await?;
                let releases: Vec<GitHubRelease> = serde_json::from_str(&release_json)?;
                return Ok(releases);
            }
            Err(err) => {
                last_err = Some(err.into());
                if attempt < backoffs.len() {
                    tokio::time::sleep(backoffs[attempt]).await;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("Nie udało się pobrać listy wydań.")))
}

pub fn spawn_background_self_update_check(state: SharedState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        let _ = refresh_self_update_status(&state).await;
    });
}

pub async fn refresh_self_update_status(state: &SharedState) -> SelfUpdateStatus {
    let current_ver = env!("CARGO_PKG_VERSION").to_string();
    let has_local_backup = std::env::current_exe()
        .map(|p| backup_exe_path(&p).exists())
        .unwrap_or(false);

    let mut status = SelfUpdateStatus {
        current_version: current_ver.clone(),
        has_local_backup,
        checked: true,
        ..SelfUpdateStatus::default()
    };

    match fetch_releases().await {
        Ok(releases) => {
            if let Some(latest) = releases.first() {
                status.latest_version = Some(latest.tag_name.clone());
                status.update_available = is_newer_version(&current_ver, &latest.tag_name);
                status.release_notes = latest.body.clone().unwrap_or_default().trim().to_string();
            }
            status.available_releases = releases
                .into_iter()
                .map(|r| ReleaseEntry {
                    title: r.name.unwrap_or_else(|| r.tag_name.clone()),
                    notes: r.body.unwrap_or_default().trim().to_string(),
                    tag: r.tag_name,
                })
                .collect();
            status.error = None;
        }
        Err(err) => {
            tracing::debug!(error = %err, "Nie udało się sprawdzić listy wydań Tablica-Releases");
            status.error = Some(err.to_string());
        }
    }

    state.write().await.self_update_status = status.clone();
    status
}

pub async fn apply_self_update_or_rollback(
    state: SharedState,
    target_tag: Option<String>,
    use_local_backup: bool,
) -> anyhow::Result<String> {
    let current_exe = std::env::current_exe()?;
    if is_dev_cargo_binary(&current_exe) {
        anyhow::bail!("Self-update jest niedostępny w trybie deweloperskim cargo.");
    }

    {
        let mut guard = state.write().await;
        if guard.self_update_status.applying {
            anyhow::bail!("Aktualizacja jest już w toku.");
        }
        guard.self_update_status.applying = true;
    }

    match apply_self_update_inner(&state, &current_exe, target_tag, use_local_backup).await {
        Ok(msg) => Ok(msg),
        Err(err) => {
            state.write().await.self_update_status.applying = false;
            Err(err)
        }
    }
}

async fn apply_self_update_inner(
    state: &SharedState,
    current_exe: &Path,
    target_tag: Option<String>,
    use_local_backup: bool,
) -> anyhow::Result<String> {
    let staged_exe = current_exe.with_extension("exe.new");
    let message = if use_local_backup {
        let bak = backup_exe_path(current_exe);
        if !bak.exists() {
            anyhow::bail!("Brak lokalnej kopii zapasowej TablicaNauczyciel.exe.bak.");
        }
        tokio::fs::copy(&bak, &staged_exe).await?;
        "Przywracanie lokalnej kopii zapasowej (.bak) — trwa restart...".to_string()
    } else {
        let current_ver = env!("CARGO_PKG_VERSION");
        let releases = fetch_releases().await?;
        let selected = if let Some(tag) = target_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            releases
                .into_iter()
                .find(|r| r.tag_name.eq_ignore_ascii_case(tag))
                .ok_or_else(|| {
                    anyhow::anyhow!("Nie znaleziono wydania {tag} w Tablica-Releases.")
                })?
        } else {
            releases
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("Brak wydań w Tablica-Releases."))?
        };

        let exe_asset = selected
            .assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(TEACHER_ASSET_NAME))
            .ok_or_else(|| {
                anyhow::anyhow!("Brak {TEACHER_ASSET_NAME} w wydaniu {}", selected.tag_name)
            })?;
        let sums_asset = selected
            .assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(CHECKSUMS_ASSET_NAME))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Brak {CHECKSUMS_ASSET_NAME} w wydaniu {}",
                    selected.tag_name
                )
            })?;

        let dl_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .user_agent(format!("TablicaNauczyciel/{current_ver}"))
            .build()?;

        let sums_text = dl_client
            .get(&sums_asset.browser_download_url)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        let expected_sha256 = parse_sha256_for_asset(&sums_text, TEACHER_ASSET_NAME)
            .ok_or_else(|| anyhow::anyhow!("Brak sumy SHA-256 dla {TEACHER_ASSET_NAME}."))?;

        let bytes = dl_client
            .get(&exe_asset.browser_download_url)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;

        let actual_sha256 = sha256_hex(&bytes);
        if !actual_sha256.eq_ignore_ascii_case(&expected_sha256) {
            anyhow::bail!("Niezgodność sumy SHA-256 dla {}.", selected.tag_name);
        }

        tokio::fs::write(&staged_exe, &bytes).await?;
        format!(
            "Instalowanie wersji {} — trwa restart...",
            selected.tag_name
        )
    };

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

    let shutdown_tx = state.read().await.shutdown_tx.clone();
    if let Some(tx) = shutdown_tx {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let _ = tx.send(true);
        });
    }

    Ok(message)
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
