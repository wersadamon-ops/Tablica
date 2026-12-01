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

    let swap_body = concat!(
        "'$ProgressPreference = \"SilentlyContinue\"', ",
        "'$logDir = \"C:\\ProgramData\\TablicaLabAgent\\logs\"', ",
        "'$logFile = Join-Path $logDir \"ota-swap.log\"', ",
        "'function Write-OtaLog([string]$msg) { try { if (-not (Test-Path -LiteralPath $logDir)) { New-Item -Path $logDir -ItemType Directory -Force | Out-Null }; $ts = (Get-Date).ToString(\"yyyy-MM-dd HH:mm:ss\"); Add-Content -LiteralPath $logFile -Value \"[$ts] $msg\" -Encoding UTF8 -ErrorAction SilentlyContinue } catch {} }', ",
        "'Write-OtaLog \"Start OTA rescue swap for TablicaLabAgent\"', ",
        "'Start-Sleep -Seconds 1', ",
        "'try { Stop-Service -Name \"TablicaLabAgent\" -Force -ErrorAction SilentlyContinue } catch { Write-OtaLog (\"Stop-Service err: \" + $_.Exception.Message) }', ",
        "'for ($w = 0; $w -lt 24; $w++) { $svc = Get-Service -Name \"TablicaLabAgent\" -ErrorAction SilentlyContinue; if ($null -eq $svc -or $svc.Status -eq \"Stopped\") { break }; Start-Sleep -Milliseconds 500 }', ",
        "'Get-Process -Name \"TablicaUczen\",\"tablica-agent-helper\",\"tablica-agent-service\",\"StudentAgent\" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue', ",
        "'Start-Sleep -Milliseconds 600', ",
        "'$swapped = $false; for ($i = 0; $i -lt 20; $i++) { try { if (-not (Test-Path -LiteralPath $staged)) { throw \"Missing $staged\" }; if (Test-Path -LiteralPath $bak) { Remove-Item -LiteralPath $bak -Force -ErrorAction Stop }; if (Test-Path -LiteralPath $target) { Move-Item -LiteralPath $target -Destination $bak -Force -ErrorAction Stop }; try { Move-Item -LiteralPath $staged -Destination $target -Force -ErrorAction Stop } catch { if ((Test-Path -LiteralPath $bak) -and (-not (Test-Path -LiteralPath $target))) { try { Move-Item -LiteralPath $bak -Destination $target -Force -ErrorAction Stop; Write-OtaLog \"Rolled back $bak -> $target\" } catch {} }; throw }; $swapped = $true; Write-OtaLog (\"Rescue swapped -> $target (attempt \" + ($i + 1) + \")\"); break } catch { Write-OtaLog (\"Rescue attempt \" + ($i + 1) + \" failed: \" + $_.Exception.Message); Get-Process -Name \"TablicaUczen\",\"tablica-agent-helper\",\"tablica-agent-service\",\"StudentAgent\" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500 } }', ",
        "'try { Start-Service -Name \"TablicaLabAgent\" -ErrorAction Stop; Write-OtaLog \"Started service TablicaLabAgent after rescue\" } catch { Write-OtaLog (\"Start-Service error: \" + $_.Exception.Message); & sc.exe start \"TablicaLabAgent\" | Out-Null }'"
    );

    let script = format!(
        "$ProgressPreference = 'SilentlyContinue'; \
$rawImg = (Get-ItemProperty -LiteralPath 'HKLM:\\SYSTEM\\CurrentControlSet\\Services\\TablicaLabAgent' -Name 'ImagePath' -ErrorAction Stop).ImagePath; \
if ($rawImg -match '^\\s*\"([^\"]+?\\.exe)\"') {{ $t = $Matches[1] }} elseif ($rawImg -match '^(.*?\\.exe)(?:\\s|$)') {{ $t = $Matches[1].Trim('\" ') }} else {{ Write-Error \"Cannot parse ImagePath: $rawImg\"; exit 1 }}; \
$s = \"$t.new.exe\"; \
if (-not (Test-Path -LiteralPath $s)) {{ Write-Error \"Missing staged file: $s\"; exit 2 }}; \
$actualHash = (Get-FileHash -LiteralPath $s -Algorithm SHA256 -ErrorAction Stop).Hash.ToLowerInvariant(); \
if ($actualHash -ne '{sha_clean}') {{ Write-Error \"SHA-256 mismatch: $actualHash\"; exit 3 }}; \
$qs = $s.Replace(\"'\", \"''\"); $qt = $t.Replace(\"'\", \"''\"); $qbak = ($t + '.bak').Replace(\"'\", \"''\"); \
$swapLines = @(\"`$staged = '$qs'; `$target = '$qt'; `$bak = '$qbak'\", {swap_body}); \
$swapScript = $swapLines -join \"`n\"; \
$b64 = [Convert]::ToBase64String([System.Text.Encoding]::Unicode.GetBytes($swapScript)); \
Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoProfile','-NonInteractive','-OutputFormat','Text','-ExecutionPolicy','Bypass','-WindowStyle','Hidden','-EncodedCommand',$b64) -WindowStyle Hidden; \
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

// ============================================================================
// WEBSOCKET: AGENT (/ws/agent)
// ============================================================================
