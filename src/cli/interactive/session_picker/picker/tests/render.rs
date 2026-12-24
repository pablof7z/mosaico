use super::*;
use ratatui::{
    backend::TestBackend, layout::Rect, style::Color, Terminal, TerminalOptions, Viewport,
};

fn terminal() -> Terminal<TestBackend> {
    Terminal::with_options(
        TestBackend::new(100, 12),
        TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 0, 100, 12)),
        },
    )
    .unwrap()
}

#[test]
fn presents_sessions_and_agents_in_separate_tabs_with_a_highlighted_row() {
    let mut picker = state(vec![
        session("one", "current activity", true),
        agent("codex", AgentKind::Generic),
    ]);
    let mut terminal = terminal();
    let completed = terminal
        .draw(|frame| crate::cli::interactive::session_picker::picker::render::draw(frame, &picker))
        .unwrap();
    let rows = completed
        .buffer
        .content()
        .chunks(100)
        .map(|cells| cells.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>();

    assert!(rows[0].starts_with("Mosaico   Sessions 1   Start a session 1"));
    assert!(rows[1].starts_with("❯ ● @one"));
    assert!(!rows.iter().any(|row| row.contains("codex")));
    assert_eq!(completed.buffer.content()[100].bg, Color::Indexed(236));
    assert!(rows[10].starts_with("Attach/Restart"), "{}", rows[10]);
    assert!(rows[11].starts_with("Enter"), "{}", rows[11]);
    assert_ne!(
        completed.buffer.content()[1000].fg,
        completed.buffer.content()[1100].fg
    );
    assert!(!rows[10].contains("type search"));
    assert!(!rows[10].contains("↑↓"));
    assert!(!rows[10].contains("esc"));
    assert!(!rows[10].contains("1/1"));
    assert!(!rows[11].contains("esc"));

    picker.handle_key(key(KeyCode::Right), 10);
    let completed = terminal
        .draw(|frame| crate::cli::interactive::session_picker::picker::render::draw(frame, &picker))
        .unwrap();
    let rows = completed
        .buffer
        .content()
        .chunks(100)
        .map(|cells| cells.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>();
    assert!(rows[1].contains('＋'));
    assert!(rows[1].contains("codex"));
    assert!(rows[1].contains("Codex"));
    assert!(!rows[1].contains("generic"));
    assert!(!rows.iter().any(|row| row.contains("@one")));
    assert!(
        rows[10].starts_with(
            "generic  Launch  Harness: All  Select All  Select      Blacklist  Edit    Delete  Sessions"
        ),
        "{}",
        rows[10]
    );
    assert!(
        rows[11].starts_with(
            "         Enter   ctrl-h        ctrl-a      ctrl-space  ctrl-x     ctrl-e  ctrl-d  ←/→"
        ),
        "{}",
        rows[11]
    );
    assert!(!rows[10].contains("type search"));
    assert!(!rows[10].contains("↑↓"));
    assert!(!rows[10].contains("esc"));
    assert!(!rows[10].contains("1/1"));
    let launch_col = rows[10].find("Launch").expect("launch column");
    assert_eq!(
        completed.buffer.content()[1000 + launch_col].fg,
        Color::White
    );
    assert_eq!(
        completed.buffer.content()[1100 + launch_col].fg,
        Color::Indexed(245)
    );
}

#[test]
fn focused_agent_kind_moves_through_the_footer_not_the_rows() {
    let mut picker = state(vec![
        agent("generic-agent", AgentKind::Generic),
        agent("configured-agent", AgentKind::Configured),
        agent("profile-agent", AgentKind::NativeProfile),
    ]);
    let mut terminal = terminal();

    for expected in ["generic", "configured", "native profile"] {
        let completed = terminal
            .draw(|frame| {
                crate::cli::interactive::session_picker::picker::render::draw(frame, &picker)
            })
            .unwrap();
        let rows = completed
            .buffer
            .content()
            .chunks(100)
            .map(|cells| cells.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>();
        assert!(rows[10].starts_with(expected), "{}", rows[10]);
        assert!(!rows[1..7]
            .iter()
            .any(|row| row.contains(&format!("Codex · {expected}"))));
        picker.handle_key(key(KeyCode::Down), 10);
    }
}

#[test]
fn active_search_label_is_white() {
    let mut picker = state(vec![session("one", "current activity", true)]);
    picker.handle_key(key(KeyCode::Char('o')), 10);
    let mut terminal = terminal();
    let completed = terminal
        .draw(|frame| crate::cli::interactive::session_picker::picker::render::draw(frame, &picker))
        .unwrap();
    let title = completed.buffer.content()[..100]
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    let search = title.find("Search:").expect("search label");

    assert_eq!(completed.buffer.content()[search].fg, Color::White);
}

#[test]
fn keeps_takeover_confirmation_visible() {
    let mut picker = state(vec![takeover("echo-codex", false)]);
    picker.handle_key(key(KeyCode::Enter), 10);
    let mut terminal = terminal();
    let completed = terminal
        .draw(|frame| crate::cli::interactive::session_picker::picker::render::draw(frame, &picker))
        .unwrap();
    let footer = completed.buffer.content()[1000..1100]
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(footer.starts_with("[y] take over  [n] cancel"), "{footer}");
}

#[test]
fn agents_status_bar_shows_active_harness_filter_and_header_omits_it() {
    let mut picker = state(vec![
        agent("codex", AgentKind::Generic),
        HomeChoice::Agent(AgentRow {
            slug: "infra-pi".into(),
            description: "Pi infra profile".into(),
            harness: Harness::Pi,
            profile: None,
            preset: None,
            per_session_key: None,
            kind: AgentKind::NativeProfile,
            native_profile: None,
            native_harnesses: vec![Harness::Pi],
            require_native_profile: true,
        }),
    ]);
    let mut terminal = terminal();
    let completed = terminal
        .draw(|frame| crate::cli::interactive::session_picker::picker::render::draw(frame, &picker))
        .unwrap();
    let title: String = completed.buffer.content()[..100]
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    let actions: String = completed.buffer.content()[1000..1100]
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    let hotkeys: String = completed.buffer.content()[1100..1200]
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(!title.contains("Harness:"), "{title}");
    assert!(actions.contains("Harness: All"), "{actions}");
    assert!(actions.contains("Select All"), "{actions}");
    assert!(actions.contains("Blacklist"), "{actions}");
    assert!(hotkeys.contains("ctrl-h"), "{hotkeys}");
    assert!(hotkeys.contains("ctrl-a"), "{hotkeys}");
    assert!(hotkeys.contains("ctrl-x"), "{hotkeys}");

    picker.handle_key(ctrl(KeyCode::Char('h')), 10);
    picker.handle_key(ctrl(KeyCode::Char('a')), 10);
    let completed = terminal
        .draw(|frame| crate::cli::interactive::session_picker::picker::render::draw(frame, &picker))
        .unwrap();
    let title: String = completed.buffer.content()[..100]
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    let actions: String = completed.buffer.content()[1000..1100]
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(!title.contains("Harness:"), "{title}");
    assert!(title.contains("Selected: 1"), "{title}");
    assert!(actions.contains("Harness: Codex"), "{actions}");
}
