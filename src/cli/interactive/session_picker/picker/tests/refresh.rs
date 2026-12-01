use super::*;
use crate::session_state::SessionState;

#[test]
fn merge_live_sessions_skips_work_when_live_rows_are_unchanged() {
    let mut stopped = session_choice("old", "done", false);
    stopped.row.running = false;
    stopped.row.state = SessionState::Offline;

    let mut picker = state(vec![
        session("live-a", "working", true),
        HomeChoice::Session(stopped),
        agent("codex", AgentKind::Generic),
    ]);

    let outcome = picker.merge_live_sessions(vec![session_choice("live-a", "working", true)]);
    assert!(!outcome.changed);
    assert!(!outcome.stopped_any);
    assert_eq!(picker.choices.len(), 3);
}

#[test]
fn merge_live_sessions_preserves_history_and_flags_stopped_transition() {
    let mut stopped = session_choice("old", "done", false);
    stopped.row.running = false;
    stopped.row.state = SessionState::Offline;

    let mut picker = state(vec![
        session("live-a", "working", true),
        session("live-b", "idle", true),
        HomeChoice::Session(stopped),
        agent("codex", AgentKind::Generic),
    ]);
    // Move cursor to live-b before live-a exits.
    picker.handle_key(key(KeyCode::Down), 10);
    assert_eq!(
        picker.session(picker.visible[picker.cursor]).row.handle,
        "live-b"
    );

    let outcome = picker.merge_live_sessions(vec![session_choice("live-b", "updated", true)]);
    assert!(outcome.changed);
    assert!(outcome.stopped_any);
    assert_eq!(picker.visible.len(), 1);
    assert_eq!(
        picker.session(picker.visible[picker.cursor]).row.handle,
        "live-b"
    );
    assert_eq!(
        picker.session(picker.visible[picker.cursor]).row.activity,
        "updated"
    );

    // Stopped history (both previously stopped and newly stopped live-a) is preserved.
    let stopped_handles = picker
        .choices
        .iter()
        .filter_map(|choice| match choice {
            HomeChoice::Session(s) if !s.row.running => Some(s.row.handle.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(stopped_handles, vec!["live-a", "old"]);
}
