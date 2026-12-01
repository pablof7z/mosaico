use super::*;

#[test]
fn initial_agents_tab_opens_on_agents_even_when_sessions_exist() {
    let mut picker = PickerState::new(
        vec![
            session("opal", "", true),
            agent("codex", AgentKind::Generic),
        ],
        None,
        Some(PickerTab::Agents),
    );
    assert_eq!(picker.tab, PickerTab::Agents);
    assert_eq!(picker.visible, vec![1]);
    assert_eq!(
        picker.handle_key(key(KeyCode::Enter), 10),
        Some(PickerExit::Launch(1))
    );

    picker.handle_key(key(KeyCode::Left), 10);
    assert_eq!(picker.tab, PickerTab::Sessions);
    assert_eq!(picker.visible, vec![0]);
}

#[test]
fn pending_delete_confirm_only_accepts_y_or_d_and_esc_cancels() {
    let mut picker = state(vec![agent("writer", AgentKind::Configured)]);
    picker.handle_key(ctrl(KeyCode::Char('d')), 10);
    assert!(picker.pending_delete.is_some());

    assert_eq!(picker.handle_key(key(KeyCode::Char('x')), 10), None);
    assert!(picker.pending_delete.is_some());

    assert_eq!(picker.handle_key(key(KeyCode::Esc), 10), None);
    assert!(picker.pending_delete.is_none());

    picker.handle_key(ctrl(KeyCode::Char('d')), 10);
    assert_eq!(
        picker.handle_key(key(KeyCode::Char('d')), 10),
        Some(PickerExit::Delete(vec![(0, DeleteScope::Agent)]))
    );
}
