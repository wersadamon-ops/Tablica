use super::*;
use crate::state::AppState;
use tablica_protocol::model::{
    default_thermometer_options, sanitize_student_name, ClassroomPoll, LessonTemplate,
    LessonTimerState, PollOption, PollPrompt, TimerFinishAction,
};

#[derive(Deserialize)]
pub(super) struct TimerReq {
    action: String,
    #[serde(default)]
    duration_secs: Option<u32>,
    #[serde(default)]
    delta_secs: Option<i32>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    on_finish: Option<TimerFinishAction>,
    #[serde(default)]
    collect_subpath: Option<String>,
}

fn spawn_timer_expiration_task(
    state: SharedState,
    duration_secs: u32,
    mut cancel_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let sleep_dur = Duration::from_secs(u64::from(duration_secs.max(1)));
        tokio::select! {
            _ = tokio::time::sleep(sleep_dur) => {}
            _ = cancel_rx.changed() => {
                return;
            }
        }
        if *cancel_rx.borrow() {
            return;
        }

        let (on_finish, collect_subpath, cmds) = {
            let mut guard = state.write().await;
            if !guard.lesson_timer.active || guard.lesson_timer.paused {
                return;
            }
            let on_finish = guard.lesson_timer.on_finish;
            let collect_subpath = guard.lesson_timer.collect_subpath.clone();
            guard.timer_cancel_tx = None;
            guard.lesson_timer = LessonTimerState::default();

            let mut outgoing = Vec::new();
            for conn in guard.agents.values() {
                if !conn.summary.online {
                    continue;
                }
                if let Some(tx) = &conn.cmd_tx {
                    if supports_v41_features(&conn.summary.agent_version) {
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
                    }
                    outgoing.push((
                        tx.clone(),
                        ServerCommand::ShowMessage {
                            message: "Czas na zadanie minął!".to_string(),
                            duration_secs: 6,
                        },
                    ));
                }
            }
            guard.emit_teacher_event(&TeacherWsEvent::LessonTimerUpdated {
                timer: LessonTimerState::default(),
            });
            (on_finish, collect_subpath, outgoing)
        };

        dispatch_commands(cmds).await;

        match on_finish {
            TimerFinishAction::None => {}
            TimerFinishAction::LockScreens => {
                let _ = super::policies::apply_classroom_mode_internal(
                    state,
                    ClassroomMode::Attention,
                    Some("Czas minął — zapisz pracę i spójrz na tablicę".to_string()),
                    true,
                    0,
                )
                .await;
            }
            TimerFinishAction::CollectFiles => {
                let batch = format!(
                    "Minutnik_{}",
                    chrono::Local::now().format("%Y-%m-%d_%H-%M-%S")
                );
                let subpath = if collect_subpath.trim().is_empty() {
                    None
                } else {
                    Some(collect_subpath)
                };
                let _ = super::files::trigger_collect_files_internal(
                    state,
                    vec!["all".to_string()],
                    true,
                    Some(batch),
                    subpath,
                )
                .await;
            }
        }
    });
}

fn collect_v41_timer_cmds(
    guard: &AppState,
    timer: &LessonTimerState,
) -> (
    Vec<(mpsc::Sender<ServerCommand>, ServerCommand)>,
    Vec<String>,
) {
    let remaining_secs = timer.remaining_secs_at(now_epoch_ms());
    let mut cmds = Vec::new();
    let mut outdated = Vec::new();
    for conn in guard.agents.values() {
        if !conn.summary.online {
            continue;
        }
        if let Some(tx) = &conn.cmd_tx {
            if supports_v41_features(&conn.summary.agent_version) {
                cmds.push((
                    tx.clone(),
                    ServerCommand::SetLessonTimer {
                        active: timer.active,
                        label: timer.label.clone(),
                        remaining_secs,
                        paused: timer.paused,
                        duration_secs: timer.duration_secs,
                    },
                ));
            } else {
                outdated.push(conn.summary.name.clone());
            }
        }
    }
    (cmds, outdated)
}

pub(super) async fn post_timer(
    State(state): State<SharedState>,
    Json(req): Json<TimerReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let action = req.action.trim().to_ascii_lowercase();
    let now_ms = now_epoch_ms();

    let (timer_snapshot, cmds, outdated_stations, spawn_secs_and_rx) = {
        let mut guard = state.write().await;
        let mut spawn_info: Option<(u32, watch::Receiver<bool>)> = None;

        match action.as_str() {
            "start" => {
                let dur = req.duration_secs.unwrap_or(300).clamp(10, 5400);
                if let Some(prev_cancel) = guard.timer_cancel_tx.take() {
                    let _ = prev_cancel.send(true);
                }
                let next = LessonTimerState {
                    active: true,
                    label: req.label.unwrap_or_default(),
                    duration_secs: dur,
                    remaining_secs: dur,
                    ends_at_ms: now_ms.saturating_add(i64::from(dur) * 1000),
                    paused: false,
                    on_finish: req.on_finish.unwrap_or_default(),
                    collect_subpath: req.collect_subpath.unwrap_or_default(),
                }
                .sanitized();
                guard.lesson_timer = next;
                let (cancel_tx, cancel_rx) = watch::channel(false);
                guard.timer_cancel_tx = Some(cancel_tx);
                spawn_info = Some((dur, cancel_rx));
            }
            "pause" => {
                if !guard.lesson_timer.active || guard.lesson_timer.paused {
                    return Err(err_json(
                        StatusCode::BAD_REQUEST,
                        "Minutnik nie jest aktywnie uruchomiony.",
                    ));
                }
                if let Some(prev_cancel) = guard.timer_cancel_tx.take() {
                    let _ = prev_cancel.send(true);
                }
                let rem = guard.lesson_timer.remaining_secs_at(now_ms);
                guard.lesson_timer.remaining_secs = rem;
                guard.lesson_timer.ends_at_ms = 0;
                guard.lesson_timer.paused = true;
            }
            "resume" => {
                if !guard.lesson_timer.active || !guard.lesson_timer.paused {
                    return Err(err_json(
                        StatusCode::BAD_REQUEST,
                        "Minutnik nie jest zapauzowany.",
                    ));
                }
                let rem = guard.lesson_timer.remaining_secs.clamp(1, 5400);
                if let Some(prev_cancel) = guard.timer_cancel_tx.take() {
                    let _ = prev_cancel.send(true);
                }
                guard.lesson_timer.paused = false;
                guard.lesson_timer.remaining_secs = rem;
                guard.lesson_timer.ends_at_ms = now_ms.saturating_add(i64::from(rem) * 1000);
                let (cancel_tx, cancel_rx) = watch::channel(false);
                guard.timer_cancel_tx = Some(cancel_tx);
                spawn_info = Some((rem, cancel_rx));
            }
            "add_seconds" => {
                if !guard.lesson_timer.active {
                    return Err(err_json(
                        StatusCode::BAD_REQUEST,
                        "Brak aktywnego minutnika.",
                    ));
                }
                let delta = req.delta_secs.unwrap_or(60);
                let current_rem = guard.lesson_timer.remaining_secs_at(now_ms) as i64;
                let next_rem = (current_rem + i64::from(delta)).clamp(5, 5400) as u32;
                if let Some(prev_cancel) = guard.timer_cancel_tx.take() {
                    let _ = prev_cancel.send(true);
                }
                guard.lesson_timer.remaining_secs = next_rem;
                guard.lesson_timer.duration_secs = guard.lesson_timer.duration_secs.max(next_rem);
                if !guard.lesson_timer.paused {
                    guard.lesson_timer.ends_at_ms =
                        now_ms.saturating_add(i64::from(next_rem) * 1000);
                    let (cancel_tx, cancel_rx) = watch::channel(false);
                    guard.timer_cancel_tx = Some(cancel_tx);
                    spawn_info = Some((next_rem, cancel_rx));
                }
            }
            "stop" => {
                if let Some(prev_cancel) = guard.timer_cancel_tx.take() {
                    let _ = prev_cancel.send(true);
                }
                guard.lesson_timer = LessonTimerState::default();
            }
            _ => {
                return Err(err_json(
                    StatusCode::BAD_REQUEST,
                    "Nieznana akcja minutnika (dozwolone: start, pause, resume, add_seconds, stop).",
                ));
            }
        }

        let snap = guard.current_timer_snapshot();
        guard.emit_teacher_event(&TeacherWsEvent::LessonTimerUpdated {
            timer: snap.clone(),
        });
        let (cmds, outdated) = collect_v41_timer_cmds(&guard, &snap);
        (snap, cmds, outdated, spawn_info)
    };

    if let Some((secs, rx)) = spawn_secs_and_rx {
        spawn_timer_expiration_task(state.clone(), secs, rx);
    }
    let sent_count = cmds.len();
    dispatch_commands(cmds).await;

    Ok(Json(json!({
        "ok": true,
        "timer": timer_snapshot,
        "sent_count": sent_count,
        "outdated_stations": outdated_stations,
    })))
}

#[derive(Deserialize)]
pub(super) struct PollStartReq {
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    question: String,
    #[serde(default)]
    options: Vec<PollOption>,
}

pub(super) async fn post_poll_start(
    State(state): State<SharedState>,
    Json(req): Json<PollStartReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let preset = req
        .preset
        .as_deref()
        .map(str::trim)
        .unwrap_or("custom")
        .to_ascii_lowercase();

    let (question, options) = match preset.as_str() {
        "thermometer" => (
            if req.question.trim().is_empty() {
                "Jak idzie zadanie?".to_string()
            } else {
                req.question
            },
            default_thermometer_options(),
        ),
        "yes_no" => (
            if req.question.trim().is_empty() {
                "Czy wszystko gotowe?".to_string()
            } else {
                req.question
            },
            vec![
                PollOption {
                    id: "yes".to_string(),
                    label: "Tak".to_string(),
                    color: "#16a34a".to_string(),
                },
                PollOption {
                    id: "no".to_string(),
                    label: "Nie".to_string(),
                    color: "#dc2626".to_string(),
                },
            ],
        ),
        "abcd" => (
            if req.question.trim().is_empty() {
                "Wybierz poprawną odpowiedź:".to_string()
            } else {
                req.question
            },
            vec![
                PollOption {
                    id: "a".to_string(),
                    label: "A".to_string(),
                    color: "#2563eb".to_string(),
                },
                PollOption {
                    id: "b".to_string(),
                    label: "B".to_string(),
                    color: "#16a34a".to_string(),
                },
                PollOption {
                    id: "c".to_string(),
                    label: "C".to_string(),
                    color: "#d97706".to_string(),
                },
                PollOption {
                    id: "d".to_string(),
                    label: "D".to_string(),
                    color: "#9333ea".to_string(),
                },
            ],
        ),
        _ => (req.question, req.options),
    };

    let poll = ClassroomPoll {
        id: Uuid::new_v4().to_string(),
        active: true,
        question,
        options,
        created_at_ms: now_epoch_ms(),
        responses: std::collections::BTreeMap::new(),
    }
    .sanitized();

    if !poll.active {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Ankieta musi mieć pytanie oraz od 2 do 4 opcji odpowiedzi.",
        ));
    }

    let prompt = poll.to_prompt();
    let (cmds, outdated_stations) = {
        let mut guard = state.write().await;
        guard.active_poll = Some(poll.clone());
        guard.emit_teacher_event(&TeacherWsEvent::PollUpdated {
            poll: Some(poll.clone()),
        });

        let mut outgoing = Vec::new();
        let mut outdated = Vec::new();
        for conn in guard.agents.values() {
            if !conn.summary.online {
                continue;
            }
            if let Some(tx) = &conn.cmd_tx {
                if supports_v41_features(&conn.summary.agent_version) {
                    outgoing.push((
                        tx.clone(),
                        ServerCommand::SetPoll {
                            poll: prompt.clone(),
                        },
                    ));
                } else {
                    outdated.push(conn.summary.name.clone());
                }
            }
        }
        (outgoing, outdated)
    };

    let sent_count = cmds.len();
    dispatch_commands(cmds).await;

    Ok(Json(json!({
        "ok": true,
        "poll": poll,
        "sent_count": sent_count,
        "outdated_stations": outdated_stations,
    })))
}

#[derive(Deserialize, Default)]
pub(super) struct PollStopReq {
    #[serde(default)]
    clear: bool,
}

pub(super) async fn post_poll_stop(
    State(state): State<SharedState>,
    body: Option<Json<PollStopReq>>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let clear = body.map(|b| b.clear).unwrap_or(false);
    let (poll_out, cmds) = {
        let mut guard = state.write().await;
        if clear {
            guard.active_poll = None;
        } else if let Some(ref mut p) = guard.active_poll {
            p.active = false;
        }
        let poll_out = guard.active_poll.clone();
        guard.emit_teacher_event(&TeacherWsEvent::PollUpdated {
            poll: poll_out.clone(),
        });

        let mut outgoing = Vec::new();
        for conn in guard.agents.values() {
            if !conn.summary.online {
                continue;
            }
            if let Some(tx) = &conn.cmd_tx {
                if supports_v41_features(&conn.summary.agent_version) {
                    outgoing.push((
                        tx.clone(),
                        ServerCommand::SetPoll {
                            poll: PollPrompt::default(),
                        },
                    ));
                }
            }
        }
        (poll_out, outgoing)
    };

    let sent_count = cmds.len();
    dispatch_commands(cmds).await;

    Ok(Json(json!({
        "ok": true,
        "poll": poll_out,
        "sent_count": sent_count,
    })))
}

pub(super) async fn get_lesson_templates(
    State(state): State<SharedState>,
) -> Json<serde_json::Value> {
    let guard = state.read().await;
    Json(json!({
        "ok": true,
        "templates": guard.lesson_templates,
    }))
}

#[derive(Deserialize)]
pub(super) struct UpsertTemplateReq {
    #[serde(default)]
    id: Option<String>,
    name: String,
    #[serde(default)]
    title: String,
    steps: Vec<String>,
    #[serde(default)]
    quick_urls: Vec<String>,
    #[serde(default)]
    timer_mins: Option<u32>,
}

pub(super) async fn post_lesson_template(
    State(state): State<SharedState>,
    Json(req): Json<UpsertTemplateReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let raw_id = req
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("tpl_{}", Uuid::new_v4().simple()));

    let tpl = LessonTemplate {
        id: raw_id,
        name: req.name,
        title: req.title,
        steps: req.steps,
        quick_urls: req.quick_urls,
        timer_mins: req.timer_mins,
        created_at_ms: now_epoch_ms(),
    }
    .sanitized();

    if tpl.id.is_empty() || tpl.steps.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Szablon lekcji wymaga nazwy oraz co najmniej jednego kroku.",
        ));
    }

    let templates = {
        let mut guard = state.write().await;
        if let Some(existing) = guard.lesson_templates.iter_mut().find(|t| t.id == tpl.id) {
            *existing = tpl.clone();
        } else {
            guard.lesson_templates.push(tpl.clone());
        }
        guard.save_lesson_templates();
        guard.emit_teacher_event(&TeacherWsEvent::LessonTemplatesUpdated {
            templates: guard.lesson_templates.clone(),
        });
        guard.lesson_templates.clone()
    };

    Ok(Json(json!({
        "ok": true,
        "template": tpl,
        "templates": templates,
    })))
}

pub(super) async fn delete_lesson_template(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let clean_id = id.trim();
    if clean_id.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "Brak identyfikatora szablonu.",
        ));
    }

    let templates = {
        let mut guard = state.write().await;
        let before = guard.lesson_templates.len();
        guard.lesson_templates.retain(|t| t.id != clean_id);
        if guard.lesson_templates.len() == before {
            return Err(err_json(StatusCode::NOT_FOUND, "Nie znaleziono szablonu."));
        }
        guard.save_lesson_templates();
        guard.emit_teacher_event(&TeacherWsEvent::LessonTemplatesUpdated {
            templates: guard.lesson_templates.clone(),
        });
        guard.lesson_templates.clone()
    };

    Ok(Json(json!({
        "ok": true,
        "templates": templates,
    })))
}

#[derive(Deserialize)]
pub(super) struct CheckinRequestReq {
    #[serde(default)]
    station_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    prompt: Option<String>,
}

pub(super) async fn post_checkin_request(
    State(state): State<SharedState>,
    Json(req): Json<CheckinRequestReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let clean_prompt: String = req
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Wpisz swoje imię i nazwisko na dzisiejszą lekcję:")
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .take(140)
        .collect();

    let (cmds, outdated_stations) = {
        let guard = state.read().await;
        let select_all = req.all || req.station_ids.is_empty();
        let targets = guard.collect_target_senders(&req.station_ids, select_all);
        let mut outgoing = Vec::with_capacity(targets.len());
        let mut outdated = Vec::new();
        for (id, _, tx) in targets {
            if let Some(conn) = guard.agents.get(&id) {
                if supports_v41_features(&conn.summary.agent_version) {
                    outgoing.push((
                        tx,
                        ServerCommand::RequestStudentCheckin {
                            prompt: clean_prompt.clone(),
                        },
                    ));
                } else {
                    outdated.push(conn.summary.name.clone());
                }
            }
        }
        (outgoing, outdated)
    };

    let sent_count = cmds.len();
    dispatch_commands(cmds).await;

    Ok(Json(json!({
        "ok": true,
        "sent_count": sent_count,
        "outdated_stations": outdated_stations,
    })))
}

#[derive(Deserialize)]
pub(super) struct CheckinSetReq {
    station_id: String,
    #[serde(default)]
    student_name: String,
}

pub(super) async fn post_checkin_set(
    State(state): State<SharedState>,
    Json(req): Json<CheckinSetReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let sid = sanitize_station_id(&req.station_id);
    let clean_name = sanitize_student_name(&req.student_name);

    let updated = {
        let mut guard = state.write().await;
        let target_key = if guard.agents.contains_key(&sid) {
            sid
        } else {
            req.station_id.clone()
        };
        let Some(conn) = guard.agents.get_mut(&target_key) else {
            return Err(err_json(
                StatusCode::NOT_FOUND,
                "Nie znaleziono stanowiska.",
            ));
        };
        conn.summary.student_name = clean_name.clone();
        let summary = conn.summary.clone();
        guard.emit_station_upsert(&summary);
        summary
    };

    Ok(Json(json!({
        "ok": true,
        "station": updated,
    })))
}
