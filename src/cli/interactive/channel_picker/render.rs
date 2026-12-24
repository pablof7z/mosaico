use super::state::{Pending, PickerState};
use crate::cli::interactive::status_bar::{self, StatusItem};
use ratatui::{
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, List, ListItem, Paragraph},
    Frame,
};

const ACCENT: Color = Color::Indexed(45);
const SELECTED_BG: Color = Color::Indexed(236);
const MUTED: Color = Color::Indexed(245);
const ERROR: Color = Color::Indexed(203);
const WARNING: Color = Color::Indexed(214);

pub(super) fn draw(frame: &mut Frame<'_>, state: &PickerState) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    if area.height < 1 + status_bar::HEIGHT + 1 {
        frame.render_widget(Paragraph::new("Channels"), area);
        return;
    }

    let [title_area, options_area, help_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(status_bar::HEIGHT),
    ])
    .areas(area);

    let query = if state.query().is_empty() {
        Span::styled("type to search", Style::default().fg(MUTED))
    } else {
        Span::styled(state.query(), Style::default().fg(ACCENT))
    };
    let title = Line::from(vec![
        Span::styled("Channels", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        Span::styled(
            format!("{} channels", state.row_count()),
            Style::default().fg(MUTED),
        ),
        Span::styled(
            "  Search: ",
            if state.query().is_empty() {
                Style::default().fg(MUTED)
            } else {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            },
        ),
        query,
    ]);
    frame.render_widget(Paragraph::new(title), title_area);

    let width = usize::from(options_area.width.saturating_sub(4));
    let items = state
        .window(usize::from(options_area.height))
        .map(|(position, row)| {
            let focused = position == state.cursor_index();
            let tree = if row.has_children {
                if row.expanded {
                    "▾ "
                } else {
                    "▸ "
                }
            } else if row.depth > 0 {
                "· "
            } else {
                "  "
            };
            let indent = "  ".repeat(row.depth);
            let mut details = Vec::new();
            if !row.about.is_empty() {
                details.push(row.about.clone());
            }
            if let Some(agents) = row.agents {
                details.push(format!(
                    "{agents} agent{}",
                    if agents == 1 { "" } else { "s" }
                ));
            }
            if let Some(activity) = row.last_activity.as_deref() {
                details.push(format!("active {activity}"));
            }
            let detail = if details.is_empty() {
                String::new()
            } else {
                format!("  — {}", details.join(" · "))
            };
            let line = format!("{indent}{tree}{}{detail}", row.path);
            ListItem::new(Line::from(vec![
                caret(focused),
                Span::styled(
                    truncate(&line, width),
                    if focused {
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    },
                ),
            ]))
            .style(if focused {
                Style::default().bg(SELECTED_BG)
            } else {
                Style::default()
            })
        })
        .collect::<Vec<_>>();

    if items.is_empty() {
        frame.render_widget(
            Paragraph::new("  No matching channels").style(Style::default().fg(MUTED)),
            options_area,
        );
    } else {
        frame.render_widget(List::new(items), options_area);
    }

    if let Some(Pending::ConfirmDelete { path }) = state.pending() {
        status_bar::render_message(
            frame,
            help_area,
            &format!("Delete {path}? This sends kind:9008 · y confirm · n/esc cancel"),
            ERROR,
        );
    } else if let Some(notice) = state.notice() {
        status_bar::render_message(frame, help_area, notice, WARNING);
    } else {
        status_bar::render_actions(frame, help_area, status_items(state));
    }
}

fn status_items(state: &PickerState) -> Vec<StatusItem<'static>> {
    let mut items = Vec::new();
    if state.current().is_some() {
        items.push(StatusItem::action("Edit About", "e"));
        items.push(StatusItem::action("Delete", "d"));
        items.push(StatusItem::action("Tree", "←/→"));
    }
    items.push(StatusItem::action("Refresh", "ctrl-r"));
    items.push(StatusItem::action("Quit", "q"));
    items
}

fn caret(focused: bool) -> Span<'static> {
    Span::styled(
        if focused { "❯ " } else { "  " },
        Style::default().fg(if focused { ACCENT } else { MUTED }),
    )
}

fn truncate(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= width {
        return text.to_string();
    }
    if width <= 1 {
        return "…".to_string();
    }
    let kept: String = text.chars().take(width - 1).collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::interactive::channel_picker::data::ChannelNode;
    use ratatui::{backend::TestBackend, layout::Rect, Terminal, TerminalOptions, Viewport};

    #[test]
    fn renders_two_row_status_bar_without_position_or_nav_hints() {
        let state = PickerState::new(vec![ChannelNode {
            path: "#mosaico".into(),
            about: "main".into(),
            agents: Some(2),
            last_activity: None,
            children: vec![],
        }]);
        let mut terminal = Terminal::with_options(
            TestBackend::new(80, 10),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 80, 10)),
            },
        )
        .unwrap();
        let completed = terminal.draw(|frame| draw(frame, &state)).unwrap();
        let rows = completed
            .buffer
            .content()
            .chunks(80)
            .map(|cells| cells.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>();

        assert!(
            rows[8].starts_with("Edit About  Delete  Tree  Refresh  Quit"),
            "{}",
            rows[8]
        );
        assert!(
            rows[9].starts_with("e           d       ←/→   ctrl-r   q"),
            "{}",
            rows[9]
        );
        assert!(!rows[8].contains("type search"));
        assert!(!rows[8].contains("↑↓"));
        assert!(!rows[8].contains("esc"));
        assert!(!rows[8].contains("1/1"));
        assert_ne!(
            completed.buffer.content()[8 * 80].fg,
            completed.buffer.content()[9 * 80].fg
        );
    }
}
