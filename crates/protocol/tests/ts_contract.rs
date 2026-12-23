use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;
use tablica_protocol::model::{
    ChatMessage, ChatSenderRole, ClassroomLayout, ClassroomMode, ClassroomPoll, DeskSlot,
    LessonStepsConfig, LessonTemplate, LessonTimerState, PollOption, ScreenArrow,
    TimerFinishAction,
};
use tablica_protocol::protocol::{ExecContext, PowerKind, ShellKind, StreamMode};

fn load_ts_protocol() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/src/types/protocol.ts");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("Nie można odczytać {}: {e}", path.display()))
}

fn extract_ts_interface_fields(ts_src: &str, name: &str) -> BTreeSet<String> {
    let marker = format!("export interface {name} {{");
    let start = ts_src
        .find(&marker)
        .unwrap_or_else(|| panic!("Brak interfejsu TS: {name}"))
        + marker.len();
    let rest = &ts_src[start..];
    let end = rest
        .find("\n}")
        .unwrap_or_else(|| panic!("Niedomknięty interfejs TS: {name}"));
    let body = &rest[..end];

    let mut fields = BTreeSet::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("/*") {
            continue;
        }
        if let Some((raw_key, _)) = trimmed.split_once(':') {
            let key = raw_key.trim().trim_end_matches('?').to_string();
            if !key.is_empty() {
                fields.insert(key);
            }
        }
    }
    fields
}

fn extract_ts_union_literals(ts_src: &str, name: &str) -> BTreeSet<String> {
    let marker = format!("export type {name} =");
    let start = ts_src
        .find(&marker)
        .unwrap_or_else(|| panic!("Brak typu unii TS: {name}"))
        + marker.len();
    let rest = &ts_src[start..];
    let end = rest
        .find(';')
        .unwrap_or_else(|| panic!("Brak średnika dla typu TS: {name}"));
    let expr = &rest[..end];

    let mut out = BTreeSet::new();
    let mut chars = expr.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            let mut lit = String::new();
            for nc in chars.by_ref() {
                if nc == '\'' {
                    break;
                }
                lit.push(nc);
            }
            out.insert(lit);
        }
    }
    out
}

fn serde_object_keys<T: Serialize>(val: &T) -> BTreeSet<String> {
    let json = serde_json::to_value(val).expect("serde_json::to_value");
    let obj = json.as_object().expect("expected JSON object");
    obj.keys().cloned().collect()
}

fn serde_enum_strings<T: Serialize>(variants: &[T]) -> BTreeSet<String> {
    variants
        .iter()
        .map(|v| {
            let json = serde_json::to_value(v).expect("serde_json::to_value");
            json.as_str().expect("expected JSON string").to_string()
        })
        .collect()
}

#[test]
fn ts_interfaces_match_rust_serde_keys() {
    let ts = load_ts_protocol();

    assert_eq!(
        serde_object_keys(&DeskSlot { row: 1, col: 2 }),
        extract_ts_interface_fields(&ts, "DeskSlot")
    );
    assert_eq!(
        serde_object_keys(&ClassroomLayout {
            rows: 3,
            cols: 4,
            placements: BTreeMap::new(),
        }),
        extract_ts_interface_fields(&ts, "ClassroomLayout")
    );
    assert_eq!(
        serde_object_keys(&LessonStepsConfig {
            active: true,
            title: "T".into(),
            steps: vec!["K1".into()],
            current_step: Some(0),
        }),
        extract_ts_interface_fields(&ts, "LessonStepsConfig")
    );
    assert_eq!(
        serde_object_keys(&LessonTimerState {
            active: true,
            label: "Z1".into(),
            duration_secs: 60,
            remaining_secs: 30,
            ends_at_ms: 1000,
            paused: false,
            on_finish: TimerFinishAction::None,
            collect_subpath: String::new(),
        }),
        extract_ts_interface_fields(&ts, "LessonTimerState")
    );
    assert_eq!(
        serde_object_keys(&PollOption {
            id: "a".into(),
            label: "Tak".into(),
            color: "#10b981".into(),
        }),
        extract_ts_interface_fields(&ts, "PollOption")
    );
    assert_eq!(
        serde_object_keys(&ClassroomPoll {
            id: "p1".into(),
            active: true,
            question: "Q?".into(),
            options: vec![],
            created_at_ms: 1,
            responses: BTreeMap::new(),
        }),
        extract_ts_interface_fields(&ts, "ClassroomPoll")
    );
    assert_eq!(
        serde_object_keys(&LessonTemplate {
            id: "t1".into(),
            name: "N".into(),
            title: "T".into(),
            steps: vec![],
            quick_urls: vec![],
            timer_mins: Some(5),
            created_at_ms: 1,
        }),
        extract_ts_interface_fields(&ts, "LessonTemplate")
    );
    assert_eq!(
        serde_object_keys(&ChatMessage {
            id: "m1".into(),
            station_id: "s1".into(),
            sender_role: ChatSenderRole::Teacher,
            sender_id: "u1".into(),
            sender_name: "N".into(),
            text: "Hi".into(),
            timestamp_ms: 1,
        }),
        extract_ts_interface_fields(&ts, "ChatMessage")
    );
    assert_eq!(
        serde_object_keys(&ScreenArrow {
            id: "a1".into(),
            from_x: 0.1,
            from_y: 0.2,
            to_x: 0.3,
            to_y: 0.4,
            label: "Tu".into(),
            color: "#ff0000".into(),
            sender_name: "N".into(),
            duration_secs: 5,
        }),
        extract_ts_interface_fields(&ts, "ScreenArrow")
    );
}

#[test]
fn ts_enum_unions_match_rust_serde_variants() {
    let ts = load_ts_protocol();

    assert_eq!(
        serde_enum_strings(&[
            ClassroomMode::Work,
            ClassroomMode::Attention,
            ClassroomMode::Demo,
            ClassroomMode::Exam,
        ]),
        extract_ts_union_literals(&ts, "ClassroomMode")
    );
    assert_eq!(
        serde_enum_strings(&[
            ChatSenderRole::Teacher,
            ChatSenderRole::Moderator,
            ChatSenderRole::Student,
        ]),
        extract_ts_union_literals(&ts, "ChatSenderRole")
    );
    assert_eq!(
        serde_enum_strings(&[
            TimerFinishAction::None,
            TimerFinishAction::LockScreens,
            TimerFinishAction::CollectFiles,
        ]),
        extract_ts_union_literals(&ts, "TimerFinishAction")
    );
    assert_eq!(
        serde_enum_strings(&[StreamMode::Off, StreamMode::Grid, StreamMode::Focus]),
        extract_ts_union_literals(&ts, "StreamMode")
    );
    assert_eq!(
        serde_enum_strings(&[ExecContext::System, ExecContext::User]),
        extract_ts_union_literals(&ts, "ExecContext")
    );
    assert_eq!(
        serde_enum_strings(&[ShellKind::PowerShell, ShellKind::Cmd]),
        extract_ts_union_literals(&ts, "ShellKind")
    );
    assert_eq!(
        serde_enum_strings(&[PowerKind::Shutdown, PowerKind::Restart, PowerKind::Logoff]),
        extract_ts_union_literals(&ts, "PowerKind")
    );
}
