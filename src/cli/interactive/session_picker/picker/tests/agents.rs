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

fn agent_with_harness(slug: &str, harness: Harness, kind: AgentKind) -> HomeChoice {
    HomeChoice::Agent(AgentRow {
        slug: slug.into(),
        description: format!("Use {slug} for work"),
        harness,
        profile: None,
        preset: None,
        per_session_key: None,
        kind,
        native_profile: None,
        native_harnesses: Vec::new(),
        require_native_profile: false,
    })
}

#[test]
fn ctrl_x_blacklists_focused_generic_or_selected_agents_and_computes_next_focus() {
    let mut picker = state(vec![
        agent_with_harness("claude", Harness::ClaudeCode, AgentKind::Generic),
        agent_with_harness("infra-pi", Harness::Pi, AgentKind::NativeProfile),
        agent_with_harness("writer", Harness::Codex, AgentKind::Configured),
    ]);
    assert_eq!(
        picker.handle_key(ctrl(KeyCode::Char('x')), 10),
        Some(PickerExit::Blacklist {
            slugs: vec!["claude".into()],
            next_focus: Some("agent:infra-pi".into()),
        })
    );

    // Multi-selected blacklist across native profile and configured rows.
    let mut picker = state(vec![
        agent_with_harness("claude", Harness::ClaudeCode, AgentKind::Generic),
        agent_with_harness("infra-pi", Harness::Pi, AgentKind::NativeProfile),
        agent_with_harness("writer", Harness::Codex, AgentKind::Configured),
    ]);
    picker.handle_key(key(KeyCode::Down), 10);
    picker.handle_key(ctrl(KeyCode::Char(' ')), 10);
    picker.handle_key(key(KeyCode::Down), 10);
    picker.handle_key(ctrl(KeyCode::Char(' ')), 10);
    assert_eq!(
        picker.handle_key(ctrl(KeyCode::Char('x')), 10),
        Some(PickerExit::Blacklist {
            slugs: vec!["infra-pi".into(), "writer".into()],
            next_focus: Some("agent:claude".into()),
        })
    );
    assert!(picker.selected_agents.is_empty());
}

#[test]
fn ctrl_x_on_sessions_tab_shows_notice_and_hyphen_types_into_search() {
    let mut picker = state(vec![
        session("opal", "", true),
        agent_with_harness("infra-pi", Harness::Pi, AgentKind::NativeProfile),
    ]);
    assert_eq!(picker.handle_key(ctrl(KeyCode::Char('x')), 10), None);
    assert!(picker.notice.as_deref().unwrap().contains("Blacklist"));

    picker.handle_key(key(KeyCode::Right), 10);
    for ch in "infra-pi".chars() {
        assert_eq!(picker.handle_key(key(KeyCode::Char(ch)), 10), None);
    }
    assert_eq!(picker.query, "infra-pi");
    assert_eq!(picker.visible, vec![1]);
}

#[test]
fn ctrl_h_cycles_present_harnesses_combines_with_search_and_resets_when_empty() {
    let mut picker = PickerState::new(
        vec![
            session("opal", "", true),
            agent_with_harness("infra-pi", Harness::Pi, AgentKind::NativeProfile),
            agent_with_harness("pi", Harness::Pi, AgentKind::Generic),
            agent_with_harness("claude", Harness::ClaudeCode, AgentKind::Generic),
            agent_with_harness("codex", Harness::Codex, AgentKind::Generic),
        ],
        None,
        Some(PickerTab::Sessions),
    );
    // No-op on Sessions tab.
    picker.handle_key(ctrl(KeyCode::Char('h')), 10);
    assert_eq!(picker.harness_filter, None);

    // Switch to Agents tab and cycle: All -> Claude -> Codex -> Pi -> All.
    picker.handle_key(key(KeyCode::Right), 10);
    assert_eq!(picker.harness_label(), "All");
    assert_eq!(picker.counts().1, 4);

    picker.handle_key(ctrl(KeyCode::Char('h')), 10);
    assert_eq!(picker.harness_filter, Some(Harness::ClaudeCode));
    assert_eq!(picker.counts().1, 1);
    assert_eq!(picker.visible, vec![3]);

    picker.handle_key(ctrl(KeyCode::Char('h')), 10);
    assert_eq!(picker.harness_filter, Some(Harness::Codex));
    assert_eq!(picker.counts().1, 1);
    assert_eq!(picker.visible, vec![4]);

    picker.handle_key(ctrl(KeyCode::Char('h')), 10);
    assert_eq!(picker.harness_filter, Some(Harness::Pi));
    assert_eq!(picker.counts().1, 2);
    assert_eq!(picker.visible, vec![1, 2]);

    // Combine with search query.
    for ch in "infra".chars() {
        picker.handle_key(key(KeyCode::Char(ch)), 10);
    }
    assert_eq!(picker.visible, vec![1]);
    picker.handle_key(key(KeyCode::Esc), 10);
    assert_eq!(picker.visible, vec![1, 2]);

    // Wrap back to All.
    picker.handle_key(ctrl(KeyCode::Char('h')), 10);
    assert_eq!(picker.harness_filter, None);
    assert_eq!(picker.counts().1, 4);

    // Reloading with a harness that no longer exists resets harness_filter to None.
    let reloaded = PickerState::new(
        vec![agent_with_harness(
            "codex",
            Harness::Codex,
            AgentKind::Generic,
        )],
        None,
        Some(PickerTab::Agents),
    )
    .with_harness_filter(Some(Harness::Pi));
    assert_eq!(reloaded.harness_filter, None);
    assert_eq!(reloaded.visible, vec![0]);
}

#[test]
fn ctrl_a_toggles_only_currently_visible_agents_and_feeds_ctrl_x() {
    let mut picker = PickerState::new(
        vec![
            session("opal", "", true),
            agent_with_harness("claude", Harness::ClaudeCode, AgentKind::Generic),
            agent_with_harness("infra-pi", Harness::Pi, AgentKind::NativeProfile),
            agent_with_harness("wiki-pi", Harness::Pi, AgentKind::NativeProfile),
        ],
        None,
        Some(PickerTab::Sessions),
    );
    // Sessions tab shows notice.
    picker.handle_key(ctrl(KeyCode::Char('a')), 10);
    assert!(picker.notice.as_deref().unwrap().contains("Selection"));

    // Switch to Agents tab, filter to Pi (All -> Claude -> Pi).
    picker.handle_key(key(KeyCode::Right), 10);
    picker.handle_key(ctrl(KeyCode::Char('h')), 10);
    picker.handle_key(ctrl(KeyCode::Char('h')), 10);
    assert_eq!(picker.harness_filter, Some(Harness::Pi));
    assert_eq!(picker.visible, vec![2, 3]);

    // Partial selection -> Ctrl+A selects all visible Pi agents only.
    picker.handle_key(ctrl(KeyCode::Char(' ')), 10);
    assert_eq!(picker.selected_agents.len(), 1);
    picker.handle_key(ctrl(KeyCode::Char('a')), 10);
    assert!(picker.selected_agents.contains("infra-pi"));
    assert!(picker.selected_agents.contains("wiki-pi"));
    assert!(!picker.selected_agents.contains("claude"));

    // All visible selected -> Ctrl+A deselects all visible.
    picker.handle_key(ctrl(KeyCode::Char('a')), 10);
    assert!(picker.selected_agents.is_empty());

    // Empty visible list -> Ctrl+A is a safe no-op.
    for ch in "zzzz".chars() {
        picker.handle_key(key(KeyCode::Char(ch)), 10);
    }
    assert!(picker.visible.is_empty());
    picker.handle_key(ctrl(KeyCode::Char('a')), 10);
    assert!(picker.selected_agents.is_empty());
    picker.handle_key(key(KeyCode::Esc), 10);

    // Ctrl+H -> Ctrl+A -> Ctrl+X bulk blacklists only the filtered Pi slice.
    picker.handle_key(ctrl(KeyCode::Char('a')), 10);
    assert_eq!(
        picker.handle_key(ctrl(KeyCode::Char('x')), 10),
        Some(PickerExit::Blacklist {
            slugs: vec!["infra-pi".into(), "wiki-pi".into()],
            next_focus: None,
        })
    );
    assert!(picker.selected_agents.is_empty());
}
