use super::*;

#[test]
fn pane_title_uses_session_workspace_and_joined_channels() {
    let pane = SessionPane {
        short: "6a4ddbe6".into(),
        root: "aaa".into(),
        agent: "pearl-cliff-395-haiku".into(),
        channels: vec!["aaa".into(), "dev".into()],
        ..SessionPane::default()
    };

    let title = pane_title(&pane, Color::Reset)
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>();
    assert_eq!(title, "pearl-cliff-395-haiku / aaa / aaa, dev");
}

#[test]
fn workspace_color_uses_names_and_ignores_the_channel_sigil() {
    let snapshot = HookTailSnapshot {
        root_names: [("#opaque".into(), "mosaico".into())].into(),
        ..HookTailSnapshot::default()
    };
    for root in ["#opaque", "#mosaico", "mosaico"] {
        assert_eq!(
            workspace_color(&snapshot, root, NameColors::Truecolor),
            Color::Rgb(135, 189, 40),
        );
    }
}
