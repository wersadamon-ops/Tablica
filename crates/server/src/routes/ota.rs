use super::*;

#[derive(Default, Deserialize)]
pub(super) struct OtaTriggerReq {
    #[serde(default)]
    station_ids: Vec<String>,
    version: Option<String>,
    base_url: Option<String>,
}

pub(super) fn select_ota_base_url(
    explicit_base: Option<&str>,
    peer_ip: &str,
    lan_ip: Option<&str>,
    ts_ip: Option<&str>,
    tls_port: u16,
) -> String {
    if let Some(raw) = explicit_base.map(str::trim).filter(|s| !s.is_empty()) {
        let clean = raw.trim_end_matches('/');
        let lower = clean.to_ascii_lowercase();
        if lower.starts_with("https://")
            && !lower.contains("127.0.0.1")
            && !lower.contains("localhost")
        {
            return clean.to_string();
        }
    }

    if let Ok(Ipv4Addr { .. }) = peer_ip.parse::<Ipv4Addr>() {
        if let Ok(v4) = peer_ip.parse::<Ipv4Addr>() {
            if is_tailscale_ipv4(v4) {
                if let Some(ip) = ts_ip {
                    return format!("https://{ip}:{tls_port}");
                }
            }
        }
    }

    if let Some(ip) = lan_ip {
        return format!("https://{ip}:{tls_port}");
    }
    if let Some(ip) = ts_ip {
        return format!("https://{ip}:{tls_port}");
    }
    format!("https://127.0.0.1:{tls_port}")
}

/// Buduje jednoliniowy skrypt PowerShell (pure 7-bit ASCII) ratunkowo podmieniający już
/// pobrany plik `TablicaUczen.exe.new.exe` na komputerach z agentem `v2.0.0`, w którym
/// `spawn_detached_swap_script` nie wykonywał skryptu przez `DETACHED_PROCESS`.
pub fn build_legacy_v200_ota_rescue_script(expected_sha256: &str) -> Option<String> {
    let sha_clean: String = expected_sha256
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | ':' | '-'))
        .collect::<String>()
        .to_ascii_lowercase();
    if sha_clean.len() != 64 || !sha_clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }

    let cmd_script_lines = concat!(
        "'@echo off', ",
        "'setlocal enableextensions enabledelayedexpansion', ",
        "'set \"LOGDIR=C:\\ProgramData\\TablicaLabAgent\\logs\"', ",
        "'set \"LOGFILE=%LOGDIR%\\ota-swap.log\"', ",
        "'if not exist \"%LOGDIR%\" mkdir \"%LOGDIR%\" >nul 2>&1', ",
        "'echo [%date% %time%] Start OTA rescue cmd swap for TablicaLabAgent>>\"%LOGFILE%\"', ",
        "'ping -n 3 127.0.0.1 >nul', ",
        "'sc.exe stop \"TablicaLabAgent\" >>\"%LOGFILE%\" 2>&1', ",
        "'for /l %%W in (1,1,30) do (', ",
        "'  sc.exe query \"TablicaLabAgent\" | find /i \"RUNNING\" >nul', ",
        "'  if errorlevel 1 goto :stopped', ",
        "'  ping -n 2 127.0.0.1 >nul', ",
        "')', ",
        "':stopped', ",
        "'taskkill /F /IM TablicaUczen.exe /T >nul 2>&1', ",
        "'ping -n 2 127.0.0.1 >nul', ",
        "'set \"SWAPPED=0\"', ",
        "'for /l %%I in (1,1,20) do (', ",
        "'  if \"!SWAPPED!\"==\"0\" (', ",
        "'    if exist \"%STAGED%\" (', ",
        "'      if exist \"%BAK%\" del /F /Q \"%BAK%\" >nul 2>&1', ",
        "'      if exist \"%TARGET%\" move /Y \"%TARGET%\" \"%BAK%\" >nul 2>&1', ",
        "'      move /Y \"%STAGED%\" \"%TARGET%\" >nul 2>&1', ",
        "'      if not errorlevel 1 (', ",
        "'        set \"SWAPPED=1\"', ",
        "'        echo [%date% %time%] Rescue swapped %STAGED% -^> %TARGET% attempt %%I>>\"%LOGFILE%\"', ",
        "'        goto :done_swap', ",
        "'      ) else (', ",
        "'        if exist \"%BAK%\" if not exist \"%TARGET%\" move /Y \"%BAK%\" \"%TARGET%\" >nul 2>&1', ",
        "'        echo [%date% %time%] Rescue retry %%I failed>>\"%LOGFILE%\"', ",
        "'        taskkill /F /IM TablicaUczen.exe /T >nul 2>&1', ",
        "'        ping -n 2 127.0.0.1 >nul', ",
        "'      )', ",
        "'    )', ",
        "'  )', ",
        "')', ",
        "':done_swap', ",
        "'sc.exe start \"TablicaLabAgent\" >>\"%LOGFILE%\" 2>&1', ",
        "'schtasks.exe /Delete /F /TN \"TablicaOtaSwapOnce\" >nul 2>&1', ",
        "'exit /b 0'"
    );

    let script = format!(
        "$ProgressPreference = 'SilentlyContinue'; \
$rawImg = (Get-ItemProperty -LiteralPath 'HKLM:\\SYSTEM\\CurrentControlSet\\Services\\TablicaLabAgent' -Name 'ImagePath' -ErrorAction Stop).ImagePath; \
if ($rawImg -match '^\\s*\"([^\"]+?\\.exe)\"') {{ $t = $Matches[1] }} elseif ($rawImg -match '^(.*?\\.exe)(?:\\s|$)') {{ $t = $Matches[1].Trim('\" ') }} else {{ Write-Error \"Cannot parse ImagePath: $rawImg\"; exit 1 }}; \
$s = \"$t.new.exe\"; \
if (-not (Test-Path -LiteralPath $s)) {{ Write-Error \"Missing staged file: $s\"; exit 2 }}; \
$actualHash = (Get-FileHash -LiteralPath $s -Algorithm SHA256 -ErrorAction Stop).Hash.ToLowerInvariant(); \
if ($actualHash -ne '{sha_clean}') {{ Write-Error \"SHA-256 mismatch: $actualHash\"; exit 3 }}; \
$cmdDir = 'C:\\ProgramData\\TablicaLabAgent'; \
if (-not (Test-Path -LiteralPath $cmdDir)) {{ New-Item -Path $cmdDir -ItemType Directory -Force | Out-Null }}; \
$cmdPath = Join-Path $cmdDir 'ota-swap.cmd'; \
$header = @(\"set `\"STAGED=$s`\"\", \"set `\"TARGET=$t`\"\", \"set `\"BAK=$t.bak`\"\"); \
$body = @({cmd_script_lines}); \
($header + $body) -join \"`r`n\" | Set-Content -LiteralPath $cmdPath -Encoding ASCII -Force; \
& schtasks.exe /Create /F /TN 'TablicaOtaSwapOnce' /SC ONCE /ST 23:59 /RU SYSTEM /RL HIGHEST /TR \"cmd.exe /c `\"$cmdPath`\"\" | Out-Null; \
if ($LASTEXITCODE -eq 0) {{ & schtasks.exe /Run /TN 'TablicaOtaSwapOnce' | Out-Null }} else {{ Start-Process -FilePath 'cmd.exe' -ArgumentList @('/c', $cmdPath) -WindowStyle Hidden }}; \
Write-Output 'OTA_RESCUE_SPAWNED'"
    );
    Some(script)
}

pub(super) async fn post_ota_trigger(
    State(state): State<SharedState>,
    payload: Option<Json<OtaTriggerReq>>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let req = payload.map(|j| j.0).unwrap_or_default();

    enum OtaSourcePlan {
        LegacySplit {
            svc_path: PathBuf,
            hlp_path: PathBuf,
        },
        SingleAgent {
            paths: Box<crate::config::ServerPaths>,
        },
    }

    let (source_plan, tls_port, targets) = {
        let guard = state.read().await;
        let legacy_pair = guard.paths.resolve_ota_binary("helper").and_then(|hlp| {
            guard
                .paths
                .resolve_ota_binary("service")
                .map(|svc| (svc, hlp))
        });

        let plan = if let Some((svc_path, hlp_path)) = legacy_pair {
            OtaSourcePlan::LegacySplit { svc_path, hlp_path }
        } else if guard.paths.has_student_agent_binary() {
            OtaSourcePlan::SingleAgent {
                paths: Box::new(guard.paths.clone()),
            }
        } else {
            return Err(err_json(
                StatusCode::NOT_FOUND,
                "Brak pliku TablicaUczen.exe (ani pary tablica-agent-service/helper) do aktualizacji OTA",
            ));
        };

        let select_all = req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);
        (plan, guard.config.tls_port, targets)
    };

    let (is_single, service_sha256, helper_sha256) =
        tokio::task::spawn_blocking(move || -> anyhow::Result<(bool, String, String)> {
            match source_plan {
                OtaSourcePlan::LegacySplit { svc_path, hlp_path } => {
                    let svc_bytes = std::fs::read(&svc_path)?;
                    let hlp_bytes = std::fs::read(&hlp_path)?;
                    Ok((false, sha256_hex(&svc_bytes), sha256_hex(&hlp_bytes)))
                }
                OtaSourcePlan::SingleAgent { paths } => {
                    let bytes = paths.load_student_agent_bytes().ok_or_else(|| {
                        anyhow::anyhow!("Brak bazowego obrazu TablicaUczen.exe dla OTA")
                    })?;
                    Ok((true, sha256_hex(&bytes), String::new()))
                }
            }
        })
        .await
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let net_info = tokio::task::spawn_blocking(detect_network_info)
        .await
        .unwrap_or_default();
    let lan_ip = net_info.lan_ips.first().map(String::as_str);
    let ts_ip = net_info.tailscale_ips.first().map(String::as_str);

    let version = req
        .version
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

    let mut outgoing = Vec::with_capacity(targets.len());
    let mut target_ids = Vec::with_capacity(targets.len());

    {
        let mut guard = state.write().await;
        for (station_id, _, _) in &targets {
            let conn_meta = guard.agents.get(station_id).map(|c| {
                (
                    c.conn_id,
                    is_single && c.summary.agent_version.trim() == "2.0.0",
                )
            });
            if let Some((conn_id, is_legacy_v200)) = conn_meta {
                guard.ota_pending.insert(
                    station_id.clone(),
                    PendingOta {
                        conn_id,
                        target_version: version.clone(),
                        expected_sha256: service_sha256.clone(),
                        is_legacy_v200,
                        rescue_dispatched: false,
                    },
                );
            }
        }
    }

    for (station_id, peer_ip, tx) in targets {
        let base_url =
            select_ota_base_url(req.base_url.as_deref(), &peer_ip, lan_ip, ts_ip, tls_port);
        target_ids.push(station_id);
        let (service_url, helper_url) = if is_single {
            (format!("{base_url}/api/ota/download/agent"), String::new())
        } else {
            (
                format!("{base_url}/api/ota/download/service"),
                format!("{base_url}/api/ota/download/helper"),
            )
        };
        outgoing.push((
            tx,
            ServerCommand::TriggerUpdate {
                version: version.clone(),
                service_url,
                service_sha256: service_sha256.clone(),
                helper_url,
                helper_sha256: helper_sha256.clone(),
            },
        ));
    }

    dispatch_commands(outgoing).await;
    Ok(Json(json!({
        "ok": true,
        "mode": if is_single { "single" } else { "split" },
        "version": version,
        "service_sha256": service_sha256,
        "helper_sha256": helper_sha256,
        "count": target_ids.len(),
        "sent_count": target_ids.len(),
        "stations": target_ids
    })))
}

pub(super) async fn get_ota_download(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(component): Path<String>,
) -> Result<Response, ApiErr> {
    let provided_psk = headers
        .get("X-Tablica-Psk")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or_default();

    let (expected_psk, bin_path) = {
        let guard = state.read().await;
        (
            guard.config.psk.clone(),
            guard.paths.resolve_ota_binary(&component),
        )
    };

    if provided_psk.is_empty()
        || !constant_time_eq(provided_psk.as_bytes(), expected_psk.as_bytes())
    {
        return Err(err_json(
            StatusCode::UNAUTHORIZED,
            "Nieprawidłowy X-Tablica-Psk",
        ));
    }

    let Some(file_name) = ota_component_filename(&component) else {
        return Err(err_json(StatusCode::NOT_FOUND, "Nieznany komponent OTA"));
    };

    let bytes = if let Some(path) = bin_path {
        tokio::fs::read(&path)
            .await
            .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    } else if matches!(component.as_str(), "agent" | "service") && !EMBEDDED_AGENT_BYTES.is_empty()
    {
        EMBEDDED_AGENT_BYTES.to_vec()
    } else {
        return Err(err_json(
            StatusCode::NOT_FOUND,
            format!("Brak pliku binarnego {file_name}"),
        ));
    };

    let digest = sha256_hex(&bytes);

    let mut resp = (StatusCode::OK, bytes).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{file_name}\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Ok(hash_hdr) = HeaderValue::from_str(&digest) {
        if let Ok(hdr_name) = header::HeaderName::from_lowercase(b"x-tablica-sha256") {
            resp.headers_mut().insert(hdr_name, hash_hdr);
        }
    }
    Ok(resp)
}

fn parse_semver_tuple(raw: &str) -> Option<(u32, u32, u32)> {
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

pub(super) fn should_auto_ota_agent(agent_version: &str, server_version: &str) -> bool {
    match (
        parse_semver_tuple(agent_version),
        parse_semver_tuple(server_version),
    ) {
        (Some(agent), Some(server)) => agent != server,
        _ => false,
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct SelfUpdateApplyReq {
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub use_backup: bool,
}

pub(super) async fn get_self_update_status(
    State(state): State<SharedState>,
) -> Json<crate::state::SelfUpdateStatus> {
    let cached = state.read().await.self_update_status.clone();
    if cached.checked {
        return Json(cached);
    }
    Json(crate::self_updater::refresh_self_update_status(&state).await)
}

pub(super) async fn post_self_update_apply(
    State(state): State<SharedState>,
    payload: Option<Json<SelfUpdateApplyReq>>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let req = payload.map(|j| j.0).unwrap_or_default();
    match crate::self_updater::apply_self_update_or_rollback(state, req.tag, req.use_backup).await {
        Ok(message) => Ok(Json(json!({ "ok": true, "message": message }))),
        Err(err) => Err(err_json(StatusCode::BAD_REQUEST, err.to_string())),
    }
}

pub(super) async fn maybe_auto_ota_station(
    state: SharedState,
    station_id: String,
    agent_version: String,
) {
    let server_version = env!("CARGO_PKG_VERSION");
    if !should_auto_ota_agent(&agent_version, server_version) {
        return;
    }

    tokio::time::sleep(std::time::Duration::from_secs(5)).await;

    let should_dispatch = {
        let mut guard = state.write().await;
        if guard.auto_ota_attempted.contains(&station_id)
            || guard.ota_pending.contains_key(&station_id)
        {
            false
        } else {
            let has_bin = guard.paths.has_student_agent_binary()
                || (guard.paths.resolve_ota_binary("helper").is_some()
                    && guard.paths.resolve_ota_binary("service").is_some());
            let still_outdated = guard
                .agents
                .get(&station_id)
                .map(|c| should_auto_ota_agent(&c.summary.agent_version, server_version))
                .unwrap_or(false);
            if has_bin && still_outdated {
                guard.auto_ota_attempted.insert(station_id.clone());
                true
            } else {
                false
            }
        }
    };

    if !should_dispatch {
        return;
    }

    let req = OtaTriggerReq {
        station_ids: vec![station_id.clone()],
        version: None,
        base_url: None,
    };
    match post_ota_trigger(State(state), Some(Json(req))).await {
        Ok(_) => tracing::info!(
            station_id = %station_id,
            agent_version = %agent_version,
            target_version = %server_version,
            "Automatycznie wysłano aktualizację OTA do ucznia"
        ),
        Err((_, body)) => tracing::warn!(
            station_id = %station_id,
            error = %body.0,
            "Nie udało się automatycznie wysłać OTA do ucznia"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::should_auto_ota_agent;

    #[test]
    fn should_auto_ota_agent_compares_semver_safely() {
        assert!(should_auto_ota_agent("4.0.0", "4.1.0"));
        assert!(should_auto_ota_agent("v3.9.2", "4.1.0"));
        assert!(!should_auto_ota_agent("4.1.0", "4.1.0"));
        assert!(should_auto_ota_agent("4.2.0", "4.1.0"));
        assert!(!should_auto_ota_agent("", "4.1.0"));
        assert!(!should_auto_ota_agent("dev", "4.1.0"));
    }
}

// ============================================================================
// WEBSOCKET: AGENT (/ws/agent)
// ============================================================================
