use super::{caret, ACCENT, MUTED};
use crate::cli::agents::{AgentKind, AgentRow};
use crate::session::Harness;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

pub(super) fn header_spans(
    harness_label: &'static str,
    harness_filter: Option<Harness>,
    selected_count: usize,
) -> Vec<Span<'static>> {
    let harness_color = harness_filter
        .map(crate::console_style::harness_ratatui_color)
        .unwrap_or(ACCENT);
    let mut spans = vec![
        Span::raw("  Harness: "),
        Span::styled(harness_label, Style::default().fg(harness_color)),
    ];
    if selected_count > 0 {
        spans.push(Span::raw("  Selected: "));
        spans.push(Span::styled(
            selected_count.to_string(),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    }
    spans
}

pub(super) fn kind_label(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Configured => "configured",
        AgentKind::NativeProfile => "native profile",
        AgentKind::Generic => "generic",
    }
}

pub(super) fn lines(
    row: &AgentRow,
    width: usize,
    focused: bool,
    selected: bool,
) -> [Line<'static>; 2] {
    let label = crate::cli::agents::harness_name(row.harness);
    let name_width = row.slug.chars().count();
    let padding = width
        .saturating_sub(4 + name_width + label.chars().count())
        .max(2);
    let name_style = if focused {
        Style::default()
            .fg(super::ACCENT)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    };
    [
        Line::from(vec![
            caret(focused),
            Span::styled(
                if selected { "✓ " } else { "＋ " },
                Style::default().fg(crate::console_style::harness_ratatui_color(row.harness)),
            ),
            Span::styled(row.slug.clone(), name_style),
            Span::raw(" ".repeat(padding)),
            Span::styled(label, Style::default().fg(MUTED)),
        ]),
        Line::from(Span::styled(
            format!("    {}", row.summary(width.saturating_sub(4))),
            Style::default().fg(MUTED),
        )),
    ]
}
