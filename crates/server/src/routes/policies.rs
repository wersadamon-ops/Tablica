use super::*;

#[derive(Deserialize)]
pub(super) struct LockReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    active: bool,
    message: Option<String>,
    #[serde(default)]
    soft_pause: Option<bool>,
    #[serde(default)]
    grace_secs: Option<u8>,
}

pub(super) async fn post_lock(
    State(state): State<SharedState>,
    Json(req): Json<LockReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let targets = {
        let mut guard = state.write().await;
        if let Some(ref msg) = req.message {
            let trimmed = msg.trim();
            if !trimmed.is_empty() {
                guard.classroom_lock_message = trimmed.to_string();
            }
        }
        guard.collect_target_senders(&req.station_ids, req.all)
    };

    let message = req
        .message
        .unwrap_or_else(|| "Pauza na chwilę — spójrz na tablicę".to_string());
    let soft_pause = req.soft_pause.unwrap_or(true);
    let grace_secs = req.grace_secs.unwrap_or(0).min(15);
    let outgoing: Vec<_> = targets
        .into_iter()
        .map(|(_, _, tx)| {
            (
                tx,
                ServerCommand::SetLockScreen {
                    active: req.active,
                    message: message.clone(),
                    soft_pause,
                    grace_secs,
                },
            )
        })
        .collect();

    let count = outgoing.len();
    dispatch_commands(outgoing).await;
    Ok(Json(json!({
        "ok": true,
        "count": count,
        "sent_count": count
    })))
}

#[derive(Deserialize)]
pub(super) struct ContentBlockReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    active: bool,
}

pub(super) fn build_exam_mode_system_script(active: bool) -> String {
    if active {
        concat!(
            "$flagDir = 'C:\\ProgramData\\TablicaLabAgent'; ",
            "New-Item -Path $flagDir -ItemType Directory -Force | Out-Null; ",
            "Set-Content -Path (Join-Path $flagDir 'exam-mode.flag') -Value '1' -Encoding ASCII -Force; ",
            "$pol = 'HKLM:\\SOFTWARE\\Policies\\TablicaLabAgent'; ",
            "New-Item -Path $pol -Force | Out-Null; ",
            "Set-ItemProperty -Path $pol -Name 'ExamModeLocked' -Value 1 -Type DWord -Force; ",
            "$domains = @('chatgpt.com','chat.openai.com','openai.com','claude.ai','anthropic.com','gemini.google.com','aistudio.google.com','copilot.microsoft.com','perplexity.ai','deepseek.com','chat.deepseek.com','grok.com','poe.com','phind.com','you.com','character.ai','huggingface.co','blackbox.ai','codeium.com','cursor.com','v0.dev','bolt.new','lovable.dev','brainly.pl','brainly.com','zadane.pl','odrabiamy.pl','zapytaj.onet.pl','bryk.pl','sciaga.pl','klp.pl','pastebin.com','gist.github.com','chegg.com','coursehero.com','discordapp.com','web.whatsapp.com','whatsapp.com','messenger.com','facebook.com','web.telegram.org','telegram.org','reddit.com','x.com','twitter.com','snapchat.com'); ",
            "$nrpt = 'HKLM:\\SYSTEM\\CurrentControlSet\\Services\\Dnscache\\Parameters\\DnsPolicyConfig\\TablicaExamBlock'; ",
            "New-Item -Path $nrpt -Force | Out-Null; ",
            "$patterns = @(); foreach ($d in $domains) { $patterns += \".$d\"; $patterns += $d }; ",
            "Set-ItemProperty -Path $nrpt -Name 'Version' -Value 2 -Type DWord -Force; ",
            "Set-ItemProperty -Path $nrpt -Name 'ConfigOptions' -Value 8 -Type DWord -Force; ",
            "Set-ItemProperty -Path $nrpt -Name 'GenericDNSServers' -Value '0.0.0.0' -Type String -Force; ",
            "Set-ItemProperty -Path $nrpt -Name 'Comment' -Value 'TABLICA_EXAM_BLOCK' -Type String -Force; ",
            "Set-ItemProperty -Path $nrpt -Name 'Name' -Value ([string[]]$patterns) -Type MultiString -Force; ",
            "$hosts = \"$env:SystemRoot\\System32\\drivers\\etc\\hosts\"; ",
            "$existing = @(Get-Content -Path $hosts -ErrorAction SilentlyContinue | Where-Object { $_ -notmatch '# TABLICA_EXAM_BLOCK' }); ",
            "$add = @(); foreach ($d in $domains) { $add += \"0.0.0.0 $d # TABLICA_EXAM_BLOCK\"; $add += \":: $d # TABLICA_EXAM_BLOCK\"; if ($d -notmatch '^(chat\\.|web\\.|gist\\.)') { $add += \"0.0.0.0 www.$d # TABLICA_EXAM_BLOCK\"; $add += \":: www.$d # TABLICA_EXAM_BLOCK\" } }; ",
            "($existing + $add) | Set-Content -Path $hosts -Encoding ASCII -Force; ",
            "ipconfig /flushdns | Out-Null; ",
            "Get-Process -Name Discord,Telegram,WhatsApp,Signal,ChatGPT,Claude -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue; ",
            "Get-CimInstance Win32_Process -Filter \"CommandLine LIKE '%network.mojom.NetworkService%'\" -ErrorAction SilentlyContinue | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }"
        )
        .to_string()
    } else {
        concat!(
            "Remove-Item -Path 'C:\\ProgramData\\TablicaLabAgent\\exam-mode.flag' -Force -ErrorAction SilentlyContinue; ",
            "$pol = 'HKLM:\\SOFTWARE\\Policies\\TablicaLabAgent'; ",
            "New-Item -Path $pol -Force | Out-Null; ",
            "Set-ItemProperty -Path $pol -Name 'ExamModeLocked' -Value 0 -Type DWord -Force; ",
            "$nrpt = 'HKLM:\\SYSTEM\\CurrentControlSet\\Services\\Dnscache\\Parameters\\DnsPolicyConfig\\TablicaExamBlock'; ",
            "if (Test-Path $nrpt) { Remove-Item -Path $nrpt -Recurse -Force -ErrorAction SilentlyContinue }; ",
            "$hosts = \"$env:SystemRoot\\System32\\drivers\\etc\\hosts\"; ",
            "if (Test-Path $hosts) { $kept = @(Get-Content -Path $hosts -ErrorAction SilentlyContinue | Where-Object { $_ -notmatch '# TABLICA_EXAM_BLOCK' }); $kept | Set-Content -Path $hosts -Encoding ASCII -Force }; ",
            "ipconfig /flushdns | Out-Null; ",
            "Get-CimInstance Win32_Process -Filter \"CommandLine LIKE '%network.mojom.NetworkService%'\" -ErrorAction SilentlyContinue | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }"
        )
        .to_string()
    }
}

pub(super) fn build_exam_mode_user_script() -> String {
    "Set-Clipboard -Value $null -ErrorAction SilentlyContinue; $wsh = New-Object -ComObject WScript.Shell; $wsh.SendKeys([char]173)".to_string()
}

pub(super) async fn post_content_block(
    State(state): State<SharedState>,
    Json(req): Json<ContentBlockReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let outgoing = {
        let mut guard = state.write().await;
        let select_all = req.all || req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);

        let mut outgoing = Vec::with_capacity(targets.len());
        let mut upserts = Vec::new();
        let mut outdated_stations = Vec::new();

        for (id, _, tx) in targets {
            if let Some(conn) = guard.agents.get_mut(&id) {
                if supports_native_content_block(&conn.summary.agent_version) {
                    let was_exam = conn.summary.exam_mode;
                    conn.summary.content_blocked = req.active;
                    if !req.active {
                        conn.summary.exam_mode = false;
                    }
                    outgoing.push((
                        tx.clone(),
                        ServerCommand::SetContentBlock { active: req.active },
                    ));
                    if !req.active && was_exam {
                        outgoing.push((
                            tx,
                            ServerCommand::RunShell {
                                request_id: Uuid::new_v4().to_string(),
                                context: ExecContext::System,
                                shell: ShellKind::PowerShell,
                                script: build_exam_mode_system_script(false),
                                timeout_secs: 25,
                            },
                        ));
                    }
                    upserts.push(conn.summary.clone());
                } else {
                    outdated_stations.push(conn.summary.name.clone());
                }
            }
        }

        for summary in upserts {
            guard.emit_station_upsert(&summary);
        }

        (outgoing, outdated_stations)
    };

    let (cmds, outdated_stations) = outgoing;
    let count = cmds
        .iter()
        .filter(|(_, cmd)| matches!(cmd, ServerCommand::SetContentBlock { .. }))
        .count();
    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "active": req.active,
        "count": count,
        "sent_count": count,
        "outdated_stations": outdated_stations
    })))
}

pub(super) async fn post_exam_mode(
    State(state): State<SharedState>,
    Json(req): Json<ContentBlockReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let (cmds, count) = {
        let mut guard = state.write().await;
        let select_all = req.all || req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);

        let mut outgoing = Vec::with_capacity(targets.len() * 3);
        let mut upserts = Vec::new();
        let mut affected_stations = 0usize;
        let sys_script = build_exam_mode_system_script(req.active);
        let user_script = if req.active {
            Some(build_exam_mode_user_script())
        } else {
            None
        };

        for (id, _, tx) in targets {
            if let Some(conn) = guard.agents.get_mut(&id) {
                affected_stations += 1;
                conn.summary.exam_mode = req.active;
                conn.summary.content_blocked = req.active;
                if supports_v30_cockpit(&conn.summary.agent_version) {
                    outgoing.push((tx, ServerCommand::SetExamMode { active: req.active }));
                } else {
                    if supports_native_content_block(&conn.summary.agent_version) {
                        outgoing.push((
                            tx.clone(),
                            ServerCommand::SetContentBlock { active: req.active },
                        ));
                    }
                    outgoing.push((
                        tx.clone(),
                        ServerCommand::RunShell {
                            request_id: Uuid::new_v4().to_string(),
                            context: ExecContext::System,
                            shell: ShellKind::PowerShell,
                            script: sys_script.clone(),
                            timeout_secs: 25,
                        },
                    ));
                    if let Some(ref us) = user_script {
                        outgoing.push((
                            tx,
                            ServerCommand::RunShell {
                                request_id: Uuid::new_v4().to_string(),
                                context: ExecContext::User,
                                shell: ShellKind::PowerShell,
                                script: us.clone(),
                                timeout_secs: 15,
                            },
                        ));
                    }
                }
                upserts.push(conn.summary.clone());
            }
        }

        for summary in upserts {
            guard.emit_station_upsert(&summary);
        }

        (outgoing, affected_stations)
    };

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "active": req.active,
        "count": count,
        "sent_count": count
    })))
}

#[derive(Deserialize)]
pub(super) struct FileLockReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    active: bool,
}

pub(super) fn build_legacy_file_lock_script(active: bool) -> String {
    let op = if active {
        "& icacls.exe $d /deny '*S-1-5-4:(OI)(CI)(DE,DC,WD,AD,WEA)' /C /Q | Out-Null"
    } else {
        "& icacls.exe $d /remove:d '*S-1-5-4' /C /Q | Out-Null"
    };
    let pol_val = if active { 1 } else { 0 };
    format!(
        concat!(
            "$dirs = @(); ",
            "$pub = 'C:\\Users\\Public'; ",
            "if (Test-Path $pub) {{ foreach ($sub in @('Desktop','Documents','Downloads','Pictures','Music','Videos')) {{ $p = Join-Path $pub $sub; if (Test-Path $p) {{ $dirs += $p }} }} }}; ",
            "$skip = @('Public','Default','Default User','All Users','desktop.ini'); ",
            "Get-ChildItem 'C:\\Users' -Directory -ErrorAction SilentlyContinue | Where-Object {{ $skip -notcontains $_.Name }} | ForEach-Object {{ ",
            "$u = $_.FullName; ",
            "foreach ($sub in @('Desktop','Pulpit','Documents','Dokumenty','Downloads','Pobrane','Pictures','Obrazy','Music','Muzyka','Videos','Wideo','Favorites','Links')) {{ $p = Join-Path $u $sub; if (Test-Path $p) {{ $dirs += $p }} }}; ",
            "Get-ChildItem $u -Directory -Filter 'OneDrive*' -ErrorAction SilentlyContinue | ForEach-Object {{ $dirs += $_.FullName }} ",
            "}}; ",
            "$dirs = @($dirs | Sort-Object -Unique); ",
            "foreach ($d in $dirs) {{ {op} }}; ",
            "$pol = 'HKLM:\\SOFTWARE\\Policies\\TablicaLabAgent'; ",
            "New-Item -Path $pol -Force | Out-Null; ",
            "Set-ItemProperty -Path $pol -Name 'FileOpsLocked' -Value {pol_val} -Type DWord -Force"
        ),
        op = op,
        pol_val = pol_val
    )
}

pub(super) async fn post_file_lock(
    State(state): State<SharedState>,
    Json(req): Json<FileLockReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let (cmds, count) = {
        let mut guard = state.write().await;
        let select_all = req.all || req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);
        let fallback_script = build_legacy_file_lock_script(req.active);

        let mut outgoing = Vec::with_capacity(targets.len());
        let mut upserts = Vec::with_capacity(targets.len());
        let mut affected = 0usize;

        for (id, _, tx) in targets {
            if let Some(conn) = guard.agents.get_mut(&id) {
                affected += 1;
                conn.summary.file_lock_active = req.active;
                if supports_v27_system_lockdown(&conn.summary.agent_version) {
                    outgoing.push((tx, ServerCommand::SetFileLock { active: req.active }));
                } else {
                    outgoing.push((
                        tx,
                        ServerCommand::RunShell {
                            request_id: Uuid::new_v4().to_string(),
                            context: ExecContext::System,
                            shell: ShellKind::PowerShell,
                            script: fallback_script.clone(),
                            timeout_secs: 30,
                        },
                    ));
                }
                upserts.push(conn.summary.clone());
            }
        }

        for summary in upserts {
            guard.emit_station_upsert(&summary);
        }

        (outgoing, affected)
    };

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "active": req.active,
        "count": count,
        "sent_count": count
    })))
}

#[derive(Deserialize)]
pub(super) struct PersonalizationPolicyReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    locked: bool,
}

pub(super) async fn post_personalization_policy(
    State(state): State<SharedState>,
    Json(req): Json<PersonalizationPolicyReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let (cmds, count) = {
        let mut guard = state.write().await;
        let select_all = req.all || req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);
        let legacy_macro_id = if req.locked {
            "enforce_light_navy_theme"
        } else {
            "unlock_personalization"
        };
        let legacy_macro = guard
            .macros
            .iter()
            .find(|m| m.id == legacy_macro_id)
            .cloned()
            .or_else(|| {
                default_macros()
                    .into_iter()
                    .find(|m| m.id == legacy_macro_id)
            });

        let mut outgoing = Vec::with_capacity(targets.len());
        let mut upserts = Vec::with_capacity(targets.len());
        let mut affected = 0usize;

        for (id, _, tx) in targets {
            if let Some(conn) = guard.agents.get_mut(&id) {
                affected += 1;
                conn.summary.personalization_locked = req.locked;
                if supports_v26_classroom_features(&conn.summary.agent_version) {
                    outgoing.push((
                        tx,
                        ServerCommand::SetPersonalizationPolicy { locked: req.locked },
                    ));
                } else if let Some(ref macro_def) = legacy_macro {
                    outgoing.push((
                        tx,
                        ServerCommand::RunShell {
                            request_id: Uuid::new_v4().to_string(),
                            context: macro_def.context,
                            shell: macro_def.shell,
                            script: macro_def.script.clone(),
                            timeout_secs: 30,
                        },
                    ));
                }
                upserts.push(conn.summary.clone());
            }
        }

        for summary in upserts {
            guard.emit_station_upsert(&summary);
        }

        (outgoing, affected)
    };

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "locked": req.locked,
        "count": count,
        "sent_count": count
    })))
}

#[derive(Deserialize)]
pub(super) struct LessonStepsReq {
    active: bool,
    #[serde(default)]
    title: String,
    #[serde(default)]
    steps: Vec<String>,
    #[serde(default)]
    current_step: Option<usize>,
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
}

pub(super) async fn post_lesson_steps(
    State(state): State<SharedState>,
    Json(req): Json<LessonStepsReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let clean = LessonStepsConfig {
        active: req.active,
        title: req.title,
        steps: req.steps,
        current_step: req.current_step,
    }
    .sanitized();

    let (cmds, sent_count, outdated_stations) = {
        let mut guard = state.write().await;
        guard.lesson_steps = clean.clone();
        guard.save_lesson_steps();
        guard.emit_teacher_event(&TeacherWsEvent::LessonStepsUpdated {
            lesson_steps: clean.clone(),
        });

        let select_all = req.all || req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);
        let mut outgoing = Vec::with_capacity(targets.len());
        let mut outdated = Vec::new();
        for (id, _, tx) in targets {
            if let Some(conn) = guard.agents.get(&id) {
                if supports_v26_classroom_features(&conn.summary.agent_version) {
                    outgoing.push((
                        tx,
                        ServerCommand::SetLessonSteps {
                            config: clean.clone(),
                        },
                    ));
                } else {
                    outdated.push(conn.summary.name.clone());
                }
            }
        }
        let sent_count = outgoing.len();
        (outgoing, sent_count, outdated)
    };

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "lesson_steps": clean,
        "count": sent_count,
        "sent_count": sent_count,
        "outdated_stations": outdated_stations
    })))
}

#[derive(Deserialize)]
pub(super) struct VoiceReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    active: bool,
}

pub(super) async fn post_voice(
    State(state): State<SharedState>,
    Json(req): Json<VoiceReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let (cmds, active_after, count, outdated_stations) = {
        let mut guard = state.write().await;
        let mut outgoing = Vec::new();
        let mut upserts = Vec::new();
        let mut outdated = Vec::new();
        let mut target_count = 0usize;

        if !req.active {
            guard.voice_active = false;
            guard.voice_target_ids.clear();
            for conn in guard.agents.values_mut() {
                if conn.summary.voice_receiving {
                    conn.summary.voice_receiving = false;
                    if conn.summary.online {
                        if let Some(tx) = &conn.cmd_tx {
                            outgoing.push((
                                tx.clone(),
                                ServerCommand::SetVoiceActive { active: false },
                            ));
                        }
                    }
                    upserts.push(conn.summary.clone());
                }
            }
        } else {
            let select_all = req.all || req.station_ids.is_empty();
            let targets = guard.collect_target_senders(&req.station_ids, select_all);
            let mut desired_ids: HashSet<String> = HashSet::new();
            for (id, _, _) in targets {
                if let Some(conn) = guard.agents.get(&id) {
                    if supports_v26_classroom_features(&conn.summary.agent_version) {
                        desired_ids.insert(id);
                    } else {
                        outdated.push(conn.summary.name.clone());
                    }
                }
            }

            let mut next_voice_targets = HashSet::new();
            for (id, conn) in &mut guard.agents {
                if !conn.summary.online {
                    if conn.summary.voice_receiving {
                        conn.summary.voice_receiving = false;
                        upserts.push(conn.summary.clone());
                    }
                    continue;
                }
                let should_receive = desired_ids.contains(id);
                if should_receive {
                    next_voice_targets.insert(id.clone());
                    target_count += 1;
                }
                if conn.summary.voice_receiving != should_receive {
                    conn.summary.voice_receiving = should_receive;
                    if let Some(tx) = &conn.cmd_tx {
                        outgoing.push((
                            tx.clone(),
                            ServerCommand::SetVoiceActive {
                                active: should_receive,
                            },
                        ));
                    }
                    upserts.push(conn.summary.clone());
                }
            }
            guard.voice_target_ids = next_voice_targets;
            guard.voice_active = !guard.voice_target_ids.is_empty();
        }

        let active_after = guard.voice_active;
        for summary in upserts {
            guard.emit_station_upsert(&summary);
        }
        (outgoing, active_after, target_count, outdated)
    };

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "active": active_after,
        "count": count,
        "sent_count": count,
        "outdated_stations": outdated_stations
    })))
}

#[derive(Deserialize)]
pub(super) struct AudioMuteReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    muted: bool,
}

pub(super) async fn post_audio_mute(
    State(state): State<SharedState>,
    Json(req): Json<AudioMuteReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let (cmds, count, outdated_stations) = {
        let guard = state.read().await;
        let select_all = req.all || req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);
        let mut outgoing = Vec::with_capacity(targets.len());
        let mut outdated = Vec::new();
        for (id, _, tx) in targets {
            if let Some(conn) = guard.agents.get(&id) {
                if supports_v30_cockpit(&conn.summary.agent_version) {
                    outgoing.push((tx, ServerCommand::SetAudioMute { muted: req.muted }));
                } else {
                    outdated.push(conn.summary.name.clone());
                }
            }
        }
        let sent_count = outgoing.len();
        (outgoing, sent_count, outdated)
    };

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "muted": req.muted,
        "count": count,
        "sent_count": count,
        "outdated_stations": outdated_stations
    })))
}

#[derive(Deserialize)]
pub(super) struct ClassroomModeReq {
    mode: ClassroomMode,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    soft_pause: Option<bool>,
    #[serde(default)]
    grace_secs: Option<u8>,
}

pub(super) async fn post_classroom_mode(
    State(state): State<SharedState>,
    Json(req): Json<ClassroomModeReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let payload = apply_classroom_mode_internal(
        state,
        req.mode,
        req.message,
        req.soft_pause.unwrap_or(true),
        req.grace_secs.unwrap_or(0).min(15),
    )
    .await?;
    Ok(Json(payload))
}

pub(super) async fn apply_classroom_mode_internal(
    state: SharedState,
    mode: ClassroomMode,
    message: Option<String>,
    soft_pause: bool,
    grace_secs: u8,
) -> Result<serde_json::Value, ApiErr> {
    let needs_stop_demo = mode != ClassroomMode::Demo;
    if needs_stop_demo {
        let _ =
            super::demo::apply_demo_internal(state.clone(), vec!["all".into()], true, false).await;
    }

    let (cmds, lock_msg, count, outdated_stations) = {
        let mut guard = state.write().await;
        guard.classroom_mode = mode;
        if let Some(ref raw_msg) = message {
            let clean = raw_msg.trim();
            if !clean.is_empty() {
                guard.classroom_lock_message = clean.to_string();
            }
        }
        let lock_msg = guard.classroom_lock_message.clone();

        if mode == ClassroomMode::Exam {
            guard.voice_active = false;
            guard.voice_target_ids.clear();
        }

        let mut outgoing = Vec::new();
        let mut upserts = Vec::new();
        let mut outdated = Vec::new();
        let mut affected = 0usize;

        let legacy_exam_on = build_exam_mode_system_script(true);
        let legacy_exam_off = build_exam_mode_system_script(false);
        let legacy_exam_user = build_exam_mode_user_script();

        for conn in guard.agents.values_mut() {
            if !conn.summary.online {
                continue;
            }
            let Some(tx) = conn.cmd_tx.clone() else {
                continue;
            };
            affected += 1;
            let ver = conn.summary.agent_version.clone();
            let is_v30 = supports_v30_cockpit(&ver);
            if !is_v30 {
                outdated.push(conn.summary.name.clone());
            }

            match mode {
                ClassroomMode::Work => {
                    if conn.summary.locked {
                        conn.summary.locked = false;
                        conn.summary.lock_message.clear();
                        outgoing.push((
                            tx.clone(),
                            ServerCommand::SetLockScreen {
                                active: false,
                                message: String::new(),
                                soft_pause: false,
                                grace_secs: 0,
                            },
                        ));
                    }
                    if conn.summary.exam_mode {
                        conn.summary.exam_mode = false;
                        if is_v30 {
                            outgoing
                                .push((tx.clone(), ServerCommand::SetExamMode { active: false }));
                        } else {
                            outgoing.push((
                                tx.clone(),
                                ServerCommand::RunShell {
                                    request_id: Uuid::new_v4().to_string(),
                                    context: ExecContext::System,
                                    shell: ShellKind::PowerShell,
                                    script: legacy_exam_off.clone(),
                                    timeout_secs: 25,
                                },
                            ));
                        }
                    }
                    if is_v30 {
                        outgoing.push((tx, ServerCommand::SetAudioMute { muted: false }));
                    }
                }
                ClassroomMode::Attention => {
                    conn.summary.locked = true;
                    conn.summary.lock_message = lock_msg.clone();
                    outgoing.push((
                        tx.clone(),
                        ServerCommand::SetLockScreen {
                            active: true,
                            message: lock_msg.clone(),
                            soft_pause,
                            grace_secs,
                        },
                    ));
                    if is_v30 {
                        outgoing.push((tx, ServerCommand::SetAudioMute { muted: true }));
                    }
                }
                ClassroomMode::Demo => {
                    if conn.summary.locked {
                        conn.summary.locked = false;
                        conn.summary.lock_message.clear();
                        outgoing.push((
                            tx.clone(),
                            ServerCommand::SetLockScreen {
                                active: false,
                                message: String::new(),
                                soft_pause: false,
                                grace_secs: 0,
                            },
                        ));
                    }
                    if conn.summary.exam_mode {
                        conn.summary.exam_mode = false;
                        if is_v30 {
                            outgoing
                                .push((tx.clone(), ServerCommand::SetExamMode { active: false }));
                        } else {
                            outgoing.push((
                                tx.clone(),
                                ServerCommand::RunShell {
                                    request_id: Uuid::new_v4().to_string(),
                                    context: ExecContext::System,
                                    shell: ShellKind::PowerShell,
                                    script: legacy_exam_off.clone(),
                                    timeout_secs: 25,
                                },
                            ));
                        }
                    }
                    if is_v30 {
                        outgoing.push((tx, ServerCommand::SetAudioMute { muted: false }));
                    }
                }
                ClassroomMode::Exam => {
                    if conn.summary.locked {
                        conn.summary.locked = false;
                        conn.summary.lock_message.clear();
                        outgoing.push((
                            tx.clone(),
                            ServerCommand::SetLockScreen {
                                active: false,
                                message: String::new(),
                                soft_pause: false,
                                grace_secs: 0,
                            },
                        ));
                    }
                    if conn.summary.voice_receiving {
                        conn.summary.voice_receiving = false;
                        outgoing
                            .push((tx.clone(), ServerCommand::SetVoiceActive { active: false }));
                    }
                    if conn.summary.hand_raised {
                        conn.summary.hand_raised = false;
                        conn.summary.hand_note.clear();
                        conn.summary.hand_queue_pos = None;
                        conn.summary.hand_raised_at_ms = 0;
                        outgoing.push((tx.clone(), ServerCommand::SetHandRaised { raised: false }));
                    }
                    conn.summary.exam_mode = true;
                    conn.summary.content_blocked = true;
                    if is_v30 {
                        outgoing.push((tx.clone(), ServerCommand::SetExamMode { active: true }));
                        outgoing.push((tx, ServerCommand::SetAudioMute { muted: true }));
                    } else {
                        if supports_native_content_block(&ver) {
                            outgoing.push((
                                tx.clone(),
                                ServerCommand::SetContentBlock { active: true },
                            ));
                        }
                        outgoing.push((
                            tx.clone(),
                            ServerCommand::RunShell {
                                request_id: Uuid::new_v4().to_string(),
                                context: ExecContext::System,
                                shell: ShellKind::PowerShell,
                                script: legacy_exam_on.clone(),
                                timeout_secs: 25,
                            },
                        ));
                        outgoing.push((
                            tx,
                            ServerCommand::RunShell {
                                request_id: Uuid::new_v4().to_string(),
                                context: ExecContext::User,
                                shell: ShellKind::PowerShell,
                                script: legacy_exam_user.clone(),
                                timeout_secs: 15,
                            },
                        ));
                    }
                }
            }

            upserts.push(conn.summary.clone());
        }

        guard.emit_teacher_event(&TeacherWsEvent::ClassroomModeUpdated { mode });
        for summary in upserts {
            guard.emit_station_upsert(&summary);
        }

        (outgoing, lock_msg, affected, outdated)
    };

    dispatch_commands(cmds).await;

    if mode == ClassroomMode::Demo {
        let demo_res =
            super::demo::apply_demo_internal(state.clone(), vec!["all".into()], true, true).await?;
        let demo_sent = demo_res
            .get("sent_count")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        return Ok(json!({
            "ok": true,
            "mode": mode,
            "count": demo_sent,
            "sent_count": demo_sent,
            "demo": demo_res,
            "outdated_stations": outdated_stations
        }));
    }

    tracing::info!(
        mode = ?mode,
        count,
        message = %lock_msg,
        "Przełączono tryb sali"
    );

    Ok(json!({
        "ok": true,
        "mode": mode,
        "count": count,
        "sent_count": count,
        "outdated_stations": outdated_stations
    }))
}

#[derive(Deserialize, Default)]
pub(super) struct ResetRoomReq {
    #[serde(default)]
    close_browsers: bool,
}

pub(super) async fn post_reset_room(
    State(state): State<SharedState>,
    body: Option<Json<ResetRoomReq>>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let close_browsers = body.map(|b| b.close_browsers).unwrap_or(false);
    let _ = super::demo::apply_demo_internal(state.clone(), vec!["all".into()], true, false).await;

    let (cmds, count, lesson_steps) = {
        let mut guard = state.write().await;
        guard.classroom_mode = ClassroomMode::Work;
        guard.voice_active = false;
        guard.voice_target_ids.clear();
        if let Some(cancel_tx) = guard.timer_cancel_tx.take() {
            let _ = cancel_tx.send(true);
        }
        guard.lesson_timer = tablica_protocol::model::LessonTimerState::default();
        guard.active_poll = None;
        guard.chat_threads.clear();

        let mut cleared_steps = guard.lesson_steps.clone();
        cleared_steps.active = false;
        cleared_steps.current_step = None;
        guard.lesson_steps = cleared_steps.clone();
        guard.save_lesson_steps();

        let legacy_exam_off = build_exam_mode_system_script(false);
        let mut outgoing = Vec::new();
        let mut upserts = Vec::new();
        let mut affected = 0usize;

        for conn in guard.agents.values_mut() {
            conn.summary.steps_mask = 0;
            conn.summary.student_name.clear();
            conn.summary.work_submitted_count = 0;
            conn.summary.unread_chat_count = 0;

            if !conn.summary.online {
                continue;
            }
            let Some(tx) = conn.cmd_tx.clone() else {
                continue;
            };
            affected += 1;
            let ver = conn.summary.agent_version.clone();
            let is_v30 = supports_v30_cockpit(&ver);

            if conn.summary.voice_receiving {
                conn.summary.voice_receiving = false;
                outgoing.push((tx.clone(), ServerCommand::SetVoiceActive { active: false }));
            }
            if conn.summary.locked {
                conn.summary.locked = false;
                conn.summary.lock_message.clear();
                outgoing.push((
                    tx.clone(),
                    ServerCommand::SetLockScreen {
                        active: false,
                        message: String::new(),
                        soft_pause: false,
                        grace_secs: 0,
                    },
                ));
            }
            if conn.summary.hand_raised {
                conn.summary.hand_raised = false;
                conn.summary.hand_note.clear();
                conn.summary.hand_queue_pos = None;
                conn.summary.hand_raised_at_ms = 0;
                outgoing.push((tx.clone(), ServerCommand::SetHandRaised { raised: false }));
            }
            if conn.summary.exam_mode {
                conn.summary.exam_mode = false;
                if is_v30 {
                    outgoing.push((tx.clone(), ServerCommand::SetExamMode { active: false }));
                } else {
                    outgoing.push((
                        tx.clone(),
                        ServerCommand::RunShell {
                            request_id: Uuid::new_v4().to_string(),
                            context: ExecContext::System,
                            shell: ShellKind::PowerShell,
                            script: legacy_exam_off.clone(),
                            timeout_secs: 25,
                        },
                    ));
                }
            }

            if supports_v26_classroom_features(&ver) {
                conn.summary.steps_done = 0;
                conn.summary.steps_total = 0;
                outgoing.push((
                    tx.clone(),
                    ServerCommand::SetLessonSteps {
                        config: cleared_steps.clone(),
                    },
                ));
                conn.summary.personalization_locked = true;
                outgoing.push((
                    tx.clone(),
                    ServerCommand::SetPersonalizationPolicy { locked: true },
                ));
            }
            if supports_native_content_block(&ver) {
                conn.summary.content_blocked = false;
                outgoing.push((tx.clone(), ServerCommand::SetContentBlock { active: false }));
            }
            if supports_v27_system_lockdown(&ver) {
                conn.summary.file_lock_active = false;
                outgoing.push((tx.clone(), ServerCommand::SetFileLock { active: false }));
            }
            if is_v30 {
                outgoing.push((tx.clone(), ServerCommand::SetAudioMute { muted: false }));
            }
            if supports_v41_features(&ver) {
                outgoing.push((
                    tx.clone(),
                    ServerCommand::SetLessonTimer {
                        active: false,
                        label: String::new(),
                        remaining_secs: 0,
                        paused: false,
                        duration_secs: 0,
                    },
                ));
                outgoing.push((
                    tx.clone(),
                    ServerCommand::SetPoll {
                        poll: tablica_protocol::model::PollPrompt::default(),
                    },
                ));
                outgoing.push((tx.clone(), ServerCommand::ClearStudentSession));
            }
            if close_browsers {
                outgoing.push((
                    tx,
                    ServerCommand::RunShell {
                        request_id: Uuid::new_v4().to_string(),
                        context: ExecContext::User,
                        shell: ShellKind::PowerShell,
                        script: "Get-Process -Name msedge,chrome,firefox,opera,brave -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue".to_string(),
                        timeout_secs: 15,
                    },
                ));
            }

            upserts.push(conn.summary.clone());
        }

        guard.emit_teacher_event(&TeacherWsEvent::ClassroomModeUpdated {
            mode: ClassroomMode::Work,
        });
        guard.emit_teacher_event(&TeacherWsEvent::LessonStepsUpdated {
            lesson_steps: cleared_steps.clone(),
        });
        guard.emit_teacher_event(&TeacherWsEvent::LessonTimerUpdated {
            timer: tablica_protocol::model::LessonTimerState::default(),
        });
        guard.emit_teacher_event(&TeacherWsEvent::PollUpdated { poll: None });
        for summary in upserts {
            guard.emit_station_upsert(&summary);
        }

        (outgoing, affected, cleared_steps)
    };

    dispatch_commands(cmds).await;
    Ok(Json(json!({
        "ok": true,
        "mode": ClassroomMode::Work,
        "lesson_steps": lesson_steps,
        "count": count,
        "sent_count": count
    })))
}
