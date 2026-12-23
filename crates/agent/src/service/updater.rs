use anyhow::{anyhow, Context};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tablica_protocol::crypto::verify_sha256;
use tablica_protocol::protocol::{AgentMessage, UpdateStage};
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use windows::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

use crate::service::config::{LoadedConfig, SERVICE_NAME};

/// Przeprowadza atomową aktualizację binariów agenta i helpera z weryfikacją SHA-256.
#[allow(clippy::too_many_arguments)]
pub async fn perform_ota_update(
    cfg: LoadedConfig,
    tls_config: rustls::ClientConfig,
    version: String,
    service_url: String,
    service_sha256: String,
    helper_url: String,
    helper_sha256: String,
    ws_tx: mpsc::Sender<AgentMessage>,
) {
    let report = |stage: UpdateStage, msg: String| {
        let tx = ws_tx.clone();
        let ver = version.clone();
        async move {
            let _ = tx
                .send(AgentMessage::UpdateStatus {
                    version: ver,
                    stage,
                    message: msg,
                })
                .await;
        }
    };

    report(
        UpdateStage::Downloading,
        "Pobieranie nowej wersji komponentów Tablica Agent...".to_string(),
    )
    .await;

    let client = match build_ota_client(tls_config) {
        Ok(c) => c,
        Err(err) => {
            report(UpdateStage::Failed, format!("Błąd klienta HTTP OTA: {err}")).await;
            return;
        }
    };

    let mut staged_pairs: Vec<(PathBuf, PathBuf)> = Vec::new();
    let current_exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(err) => {
            report(
                UpdateStage::Failed,
                format!("Nie można ustalić ścieżki bieżącej binarki: {err}"),
            )
            .await;
            return;
        }
    };
    let bin_dir = current_exe
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    let mut downloaded_targets: Vec<(&str, PathBuf, Vec<u8>, String)> = Vec::new();

    if !service_url.trim().is_empty() {
        match download_binary(&client, &service_url, &cfg.inner.psk).await {
            Ok(bytes) => {
                downloaded_targets.push((
                    "tablica-agent-service",
                    current_exe.clone(),
                    bytes,
                    service_sha256,
                ));
            }
            Err(err) => {
                report(
                    UpdateStage::Failed,
                    format!("Błąd pobierania agent-service: {err}"),
                )
                .await;
                return;
            }
        }
    }

    let separate_helper = !helper_url.trim().is_empty() && helper_url.trim() != service_url.trim();
    if separate_helper {
        match download_binary(&client, &helper_url, &cfg.inner.psk).await {
            Ok(bytes) => {
                let helper_target = bin_dir.join("tablica-agent-helper.exe");
                downloaded_targets.push((
                    "tablica-agent-helper",
                    helper_target,
                    bytes,
                    helper_sha256,
                ));
            }
            Err(err) => {
                report(
                    UpdateStage::Failed,
                    format!("Błąd pobierania agent-helper: {err}"),
                )
                .await;
                return;
            }
        }
    }

    if downloaded_targets.is_empty() {
        report(
            UpdateStage::Failed,
            "Brak adresów URL aktualizacji w żądaniu OTA".to_string(),
        )
        .await;
        return;
    }

    report(
        UpdateStage::Verifying,
        "Weryfikacja sum kontrolnych SHA-256...".to_string(),
    )
    .await;

    for (label, target_path, bytes, expected_sha) in &downloaded_targets {
        if !verify_sha256(bytes, expected_sha) {
            error!(
                component = *label,
                "Niezgodna suma kontrolna SHA-256 podczas OTA!"
            );
            report(
                UpdateStage::Failed,
                format!("Odrzucono OTA: błędna suma SHA-256 dla {label}"),
            )
            .await;
            return;
        }
        let staged_path = PathBuf::from(format!("{}.new.exe", target_path.display()));
        staged_pairs.push((staged_path, target_path.clone()));
    }

    report(
        UpdateStage::Applying,
        "Zapisywanie plików tymczasowych i przygotowanie podmiany...".to_string(),
    )
    .await;

    for ((staged_path, _), (_, _, bytes, _)) in staged_pairs.iter().zip(downloaded_targets.iter()) {
        if let Err(err) = tokio::fs::write(staged_path, bytes).await {
            cleanup_staged(&staged_pairs).await;
            report(
                UpdateStage::Failed,
                format!("Błąd zapisu {}: {err}", staged_path.display()),
            )
            .await;
            return;
        }
    }

    if cfg.console_mode {
        warn!("Tryb --console: pobrano i zweryfikowano *.new.exe bez restartu usługi Windows");
        report(
            UpdateStage::Restarting,
            "Zapisano pliki *.new.exe (tryb --console nie restartuje usługi Windows)".to_string(),
        )
        .await;
        return;
    }

    report(
        UpdateStage::Restarting,
        format!("Uruchamianie podmiany i restartu usługi {SERVICE_NAME}..."),
    )
    .await;

    if let Err(err) = spawn_detached_swap_script(&staged_pairs) {
        cleanup_staged(&staged_pairs).await;
        report(
            UpdateStage::Failed,
            format!("Nie można uruchomić procesu podmiany OTA: {err}"),
        )
        .await;
        return;
    }

    info!("Wysłano zadanie podmiany OTA i restartu usługi Windows");
}

fn build_ota_client(tls_config: rustls::ClientConfig) -> anyhow::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .connect_timeout(std::time::Duration::from_secs(10))
        .use_preconfigured_tls(tls_config)
        .build()
        .context("Nie udało się zbudować klienta reqwest OTA")
}

async fn download_binary(
    client: &reqwest::Client,
    url: &str,
    psk: &str,
) -> anyhow::Result<Vec<u8>> {
    if !url.trim().starts_with("https://") {
        return Err(anyhow!(
            "Odrzucono niezabezpieczony schemat URL OTA (wymagane https://): {url}"
        ));
    }
    let mut req = client.get(url);
    if !psk.is_empty() {
        req = req.header("X-Tablica-Psk", psk);
    }
    let resp = req.send().await.with_context(|| format!("GET {url}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(anyhow!("Serwer OTA zwrócił kod HTTP {status}"));
    }
    let bytes = resp.bytes().await.context("Błąd odczytu ciała OTA")?;
    Ok(bytes.to_vec())
}

async fn cleanup_staged(pairs: &[(PathBuf, PathBuf)]) {
    for (staged, _) in pairs {
        let _ = tokio::fs::remove_file(staged).await;
    }
}

/// Buduje skrypt PowerShell zatrzymujący usługę, podmieniający pliki z logowaniem do `ota-swap.log`
/// i bezpiecznie restartujący usługę (pure 7-bit ASCII).
pub fn build_ota_swap_script(pairs: &[(PathBuf, PathBuf)], service_name: &str) -> String {
    let svc_escaped = service_name.replace('\'', "''");
    let mut lines = vec![
        "$ProgressPreference = 'SilentlyContinue'".to_string(),
        "$logDir = 'C:\\ProgramData\\TablicaLabAgent\\logs'".to_string(),
        "$logFile = Join-Path $logDir 'ota-swap.log'".to_string(),
        "function Write-OtaLog([string]$msg) { try { if (-not (Test-Path -LiteralPath $logDir)) { New-Item -Path $logDir -ItemType Directory -Force | Out-Null }; $ts = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss'); Add-Content -LiteralPath $logFile -Value \"[$ts] $msg\" -Encoding UTF8 -ErrorAction SilentlyContinue } catch {} }".to_string(),
        format!("Write-OtaLog 'Start OTA swap for {svc_escaped}'"),
        "Start-Sleep -Seconds 1".to_string(),
        format!("try {{ Stop-Service -Name '{svc_escaped}' -Force -ErrorAction SilentlyContinue }} catch {{ Write-OtaLog ('Stop-Service err: ' + $_.Exception.Message) }}"),
        format!("for ($w = 0; $w -lt 24; $w++) {{ $svc = Get-Service -Name '{svc_escaped}' -ErrorAction SilentlyContinue; if ($null -eq $svc -or $svc.Status -eq 'Stopped') {{ break }}; Start-Sleep -Milliseconds 500 }}"),
        format!("$svcAfterWait = Get-Service -Name '{svc_escaped}' -ErrorAction SilentlyContinue"),
        "Write-OtaLog ('Service status after wait: ' + $(if ($svcAfterWait) { $svcAfterWait.Status } else { 'Missing' }))".to_string(),
        "Get-Process -Name 'TablicaUczen','tablica-agent-helper','tablica-agent-service','StudentAgent' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue".to_string(),
        "Start-Sleep -Milliseconds 600".to_string(),
    ];

    for (staged, target) in pairs {
        let s = staged.to_string_lossy().replace('\'', "''");
        let t = target.to_string_lossy().replace('\'', "''");
        let bak = format!("{t}.bak");
        lines.push(format!(
            "$staged = '{s}'; $target = '{t}'; $bak = '{bak}'; $swapped = $false; \
for ($i = 0; $i -lt 20; $i++) {{ \
  try {{ \
    if (-not (Test-Path -LiteralPath $staged)) {{ throw \"Staged file missing: $staged\" }}; \
    if (Test-Path -LiteralPath $bak) {{ Remove-Item -LiteralPath $bak -Force -ErrorAction Stop }}; \
    if (Test-Path -LiteralPath $target) {{ Move-Item -LiteralPath $target -Destination $bak -Force -ErrorAction Stop }}; \
    try {{ \
      Move-Item -LiteralPath $staged -Destination $target -Force -ErrorAction Stop \
    }} catch {{ \
      if ((Test-Path -LiteralPath $bak) -and (-not (Test-Path -LiteralPath $target))) {{ \
        try {{ Move-Item -LiteralPath $bak -Destination $target -Force -ErrorAction Stop; Write-OtaLog \"Rolled back $bak -> $target\" }} catch {{}} \
      }}; \
      throw \
    }}; \
    $swapped = $true; \
    Write-OtaLog (\"Swapped $staged -> $target (attempt \" + ($i + 1) + \")\"); \
    break \
  }} catch {{ \
    Write-OtaLog (\"Attempt \" + ($i + 1) + \" failed for $target : \" + $_.Exception.Message); \
    Get-Process -Name 'TablicaUczen','tablica-agent-helper','tablica-agent-service','StudentAgent' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; \
    Start-Sleep -Milliseconds 500 \
  }} \
}}; \
if (-not $swapped) {{ Write-OtaLog \"FAILED to swap $target\" }}"
        ));
    }

    lines.push(format!(
        "try {{ Start-Service -Name '{svc_escaped}' -ErrorAction Stop; Write-OtaLog 'Started service {svc_escaped} successfully' }} catch {{ Write-OtaLog ('Start-Service error: ' + $_.Exception.Message); & sc.exe start '{svc_escaped}' | Out-Null }}"
    ));

    // Weryfikacja po uruchomieniu: jeśli nowa wersja nie utrzyma stanu Running, automatyczny rollback do *.bak
    lines.push(format!(
        "$healthy = $false; \
for ($h = 0; $h -lt 8; $h++) {{ \
  Start-Sleep -Milliseconds 1500; \
  $svcNow = Get-Service -Name '{svc_escaped}' -ErrorAction SilentlyContinue; \
  if ($null -ne $svcNow -and $svcNow.Status -eq 'Running') {{ \
    if ($h -ge 2) {{ $healthy = $true; break }} \
  }} elseif ($h -ge 3) {{ break }} \
}}; \
if (-not $healthy) {{ \
  Write-OtaLog 'Post-start healthcheck FAILED for {svc_escaped}; initiating rollback to .bak'; \
  try {{ Stop-Service -Name '{svc_escaped}' -Force -ErrorAction SilentlyContinue }} catch {{}}; \
  Get-Process -Name 'TablicaUczen','tablica-agent-helper','tablica-agent-service','StudentAgent' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; \
  Start-Sleep -Milliseconds 600;"
    ));
    for (_, target) in pairs {
        let t = target.to_string_lossy().replace('\'', "''");
        let bak = format!("{t}.bak");
        lines.push(format!(
            "  if (Test-Path -LiteralPath '{bak}') {{ try {{ Move-Item -LiteralPath '{bak}' -Destination '{t}' -Force -ErrorAction Stop; Write-OtaLog 'Restored backup {bak} -> {t}' }} catch {{ Write-OtaLog ('Rollback error for {t}: ' + $_.Exception.Message) }} }};"
        ));
    }
    lines.push(format!(
        "  try {{ Start-Service -Name '{svc_escaped}' -ErrorAction SilentlyContinue; Write-OtaLog 'Restarted previous version after rollback' }} catch {{ & sc.exe start '{svc_escaped}' | Out-Null }} \
}} else {{ Write-OtaLog 'Post-start healthcheck PASSED for {svc_escaped}' }}"
    ));

    lines.join("\n")
}

/// Buduje skrypt CMD (pure 7-bit ASCII) zatrzymujący usługę, podmieniający pliki z logowaniem
/// do `ota-swap.log` oraz restartujący usługę poza Job Objectem przez Harmonogram Zadań.
pub fn build_ota_swap_cmd(pairs: &[(PathBuf, PathBuf)], service_name: &str) -> String {
    let mut lines = vec![
        "@echo off".to_string(),
        "setlocal enableextensions enabledelayedexpansion".to_string(),
        "set \"LOGDIR=C:\\ProgramData\\TablicaLabAgent\\logs\"".to_string(),
        "set \"LOGFILE=%LOGDIR%\\ota-swap.log\"".to_string(),
        "if not exist \"%LOGDIR%\" mkdir \"%LOGDIR%\" >nul 2>&1".to_string(),
        format!("echo [%date% %time%] Start OTA cmd swap for {service_name}>>\"%LOGFILE%\""),
        "ping -n 3 127.0.0.1 >nul".to_string(),
        format!("sc.exe stop \"{service_name}\" >>\"%LOGFILE%\" 2>&1"),
        "for /l %%W in (1,1,30) do (".to_string(),
        format!("  sc.exe query \"{service_name}\" | find /i \"RUNNING\" >nul"),
        "  if errorlevel 1 goto :stopped".to_string(),
        "  ping -n 2 127.0.0.1 >nul".to_string(),
        ")".to_string(),
        ":stopped".to_string(),
        "taskkill /F /IM TablicaUczen.exe /T >nul 2>&1".to_string(),
    ];

    for (_, target) in pairs {
        if let Some(name) = target.file_name().and_then(|n| n.to_str()) {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("TablicaUczen.exe") {
                lines.push(format!("taskkill /F /IM \"{trimmed}\" /T >nul 2>&1"));
            }
        }
    }
    lines.push("ping -n 2 127.0.0.1 >nul".to_string());

    for (idx, (staged, target)) in pairs.iter().enumerate() {
        let s = staged.to_string_lossy();
        let t = target.to_string_lossy();
        let bak = format!("{t}.bak");
        let label = format!("done_swap_{idx}");
        lines.push(format!("set \"SWAPPED_{idx}=0\""));
        lines.push("for /l %%I in (1,1,20) do (".to_string());
        lines.push(format!("  if \"!SWAPPED_{idx}!\"==\"0\" ("));
        lines.push(format!("    if exist \"{s}\" ("));
        lines.push(format!(
            "      if exist \"{bak}\" del /F /Q \"{bak}\" >nul 2>&1"
        ));
        lines.push(format!(
            "      if exist \"{t}\" move /Y \"{t}\" \"{bak}\" >nul 2>&1"
        ));
        lines.push(format!("      move /Y \"{s}\" \"{t}\" >nul 2>&1"));
        lines.push("      if not errorlevel 1 (".to_string());
        lines.push(format!("        set \"SWAPPED_{idx}=1\""));
        lines.push(format!(
            "        echo [%date% %time%] Swapped {s} -^> {t} attempt %%I>>\"%LOGFILE%\""
        ));
        lines.push(format!("        goto :{label}"));
        lines.push("      ) else (".to_string());
        lines.push(format!(
            "        if exist \"{bak}\" if not exist \"{t}\" move /Y \"{bak}\" \"{t}\" >nul 2>&1"
        ));
        lines.push(format!(
            "        echo [%date% %time%] Retry %%I failed for {t}>>\"%LOGFILE%\""
        ));
        lines.push("        taskkill /F /IM TablicaUczen.exe /T >nul 2>&1".to_string());
        lines.push("        ping -n 2 127.0.0.1 >nul".to_string());
        lines.push("      )".to_string());
        lines.push("    )".to_string());
        lines.push("  )".to_string());
        lines.push(")".to_string());
        lines.push(format!(":{label}"));
    }

    lines.push(format!(
        "sc.exe start \"{service_name}\" >>\"%LOGFILE%\" 2>&1"
    ));
    lines.push("schtasks.exe /Delete /F /TN \"TablicaOtaSwapOnce\" >nul 2>&1".to_string());
    lines.push("exit /b 0".to_string());
    lines.join("\r\n")
}

fn spawn_detached_swap_script(pairs: &[(PathBuf, PathBuf)]) -> anyhow::Result<()> {
    let cmd_dir = PathBuf::from(r"C:\ProgramData\TablicaLabAgent");
    let _ = std::fs::create_dir_all(&cmd_dir);
    let cmd_path = cmd_dir.join("ota-swap.cmd");
    let cmd_content = build_ota_swap_cmd(pairs, SERVICE_NAME);
    std::fs::write(&cmd_path, cmd_content.as_bytes())
        .with_context(|| format!("Nie udało się zapisać {}", cmd_path.display()))?;

    let tr = format!("cmd.exe /c \"{}\"", cmd_path.display());
    let created = Command::new("schtasks.exe")
        .args([
            "/Create",
            "/F",
            "/TN",
            "TablicaOtaSwapOnce",
            "/SC",
            "ONCE",
            "/ST",
            "23:59",
            "/RU",
            "SYSTEM",
            "/RL",
            "HIGHEST",
            "/TR",
            &tr,
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();

    if let Ok(out) = created {
        if out.status.success() {
            if let Ok(run_out) = Command::new("schtasks.exe")
                .args(["/Run", "/TN", "TablicaOtaSwapOnce"])
                .creation_flags(CREATE_NO_WINDOW.0)
                .output()
            {
                if run_out.status.success() {
                    return Ok(());
                }
            }
        }
    }

    // Fallback 1: poza Job Objectem usługi (CREATE_BREAKAWAY_FROM_JOB = 0x0100_0000)
    const CREATE_BREAKAWAY_FROM_JOB_FLAG: u32 = 0x0100_0000;
    let cmd_arg = format!("/c \"{}\"", cmd_path.display());
    if Command::new("cmd.exe")
        .raw_arg(&cmd_arg)
        .creation_flags(
            (CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP).0 | CREATE_BREAKAWAY_FROM_JOB_FLAG,
        )
        .spawn()
        .is_ok()
    {
        return Ok(());
    }

    // Fallback 2: bez CREATE_BREAKAWAY_FROM_JOB
    Command::new("cmd.exe")
        .raw_arg(&cmd_arg)
        .creation_flags((CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP).0)
        .spawn()
        .context("Nie udało się uruchomić procesu podmiany OTA (schtasks i cmd.exe zawiodły)")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_safe_ota_swap_script() {
        let pairs = vec![(
            PathBuf::from(r"C:\Program Files\LabAgent\TablicaUczen.exe.new.exe"),
            PathBuf::from(r"C:\Program Files\LabAgent\TablicaUczen.exe"),
        )];
        let script = build_ota_swap_script(&pairs, SERVICE_NAME);
        assert!(script.is_ascii(), "Skrypt OTA musi być czysty 7-bit ASCII");
        assert!(script.contains("ota-swap.log"));
        assert!(script.contains("Stop-Service -Name 'TablicaLabAgent'"));
        assert!(script.contains("$svc.Status -eq 'Stopped'"));
        assert!(script.contains("-ErrorAction Stop"));
        assert!(script.contains("Move-Item -LiteralPath $bak -Destination $target"));
        assert!(script.contains("Start-Service -Name 'TablicaLabAgent'"));
        assert!(script.contains("Post-start healthcheck FAILED"));
        assert!(script.contains("Restored backup"));

        // Twarde sprawdzenie AST wygenerowanego skryptu w powershell.exe
        let check = format!(
            "$s = @'\n{script}\n'@; $err=$null; $tok=$null; [void][System.Management.Automation.Language.Parser]::ParseInput($s, [ref]$tok, [ref]$err); if ($err.Count -gt 0) {{ $err | Out-String | Write-Error; exit 1 }}; Write-Output 'SWAP_AST_OK'"
        );
        let b64 = crate::service::shell_exec::encode_powershell_utf16_b64(&check);
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-OutputFormat",
                "Text",
                "-EncodedCommand",
                &b64,
            ])
            .output()
            .expect("spawn ps ast");
        assert!(
            out.status.success(),
            "PowerShell swap AST check failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("SWAP_AST_OK"));
    }

    #[test]
    fn generates_safe_ota_swap_cmd() {
        let pairs = vec![(
            PathBuf::from(r"C:\Program Files\LabAgent\TablicaUczen.exe.new.exe"),
            PathBuf::from(r"C:\Program Files\LabAgent\TablicaUczen.exe"),
        )];
        let cmd = build_ota_swap_cmd(&pairs, SERVICE_NAME);
        assert!(cmd.is_ascii(), "Skrypt CMD OTA musi być czysty 7-bit ASCII");
        assert!(cmd.contains("ota-swap.log"));
        assert!(cmd.contains("sc.exe stop \"TablicaLabAgent\""));
        assert!(cmd.contains("taskkill /F /IM TablicaUczen.exe /T"));
        assert!(cmd.contains("sc.exe start \"TablicaLabAgent\""));
        assert!(cmd.contains("TablicaOtaSwapOnce"));
    }

    #[tokio::test]
    async fn download_binary_rejects_plaintext_http() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::new();
        let err = download_binary(
            &client,
            "http://192.168.1.10:4500/api/ota/download/service",
            "secret",
        )
        .await
        .expect_err("http:// musi zostać odrzucone przed wysyłką X-Tablica-Psk");
        assert!(err.to_string().contains("https://"));
    }
}
