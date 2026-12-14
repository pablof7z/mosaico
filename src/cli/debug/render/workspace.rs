use super::*;

pub(super) fn workspace_color(
    snapshot: &HookTailSnapshot,
    root: &str,
    colors: NameColors,
) -> Color {
    let name = snapshot
        .root_names
        .get(root)
        .map(String::as_str)
        .unwrap_or_else(|| root.trim_start_matches(crate::channel_ref::CHANNEL_PATH_PREFIX));
    colors.ratatui(name)
}

pub(super) fn pane_title(pane: &SessionPane, color: Color) -> Line<'static> {
    let session = if pane.agent.is_empty() {
        pane.short.as_str()
    } else {
        pane.agent.as_str()
    };
    let channels = if pane.channels.is_empty() {
        pane.root.clone()
    } else {
        pane.channels.join(", ")
    };
    Line::from(vec![
        Span::raw(format!("{session} / ")),
        Span::styled(pane.root.clone(), Style::default().fg(color)),
        Span::raw(format!(" / {channels}")),
    ])
}
