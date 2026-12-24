use super::{delete::PendingDelete, state::PickerTab, PickerState};
use crate::cli::interactive::{
    session_picker::HomeChoice,
    status_bar::{self, StatusItem},
};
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

mod agent;

pub(super) fn draw(frame: &mut Frame<'_>, state: &PickerState) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    if area.height < 1 + status_bar::HEIGHT + 1 {
        frame.render_widget(Paragraph::new("Mosaico"), area);
        return;
    }
    if let Some(projects) = state.project_picker.as_ref() {
        draw_projects(frame, projects);
        return;
    }

    let [title_area, options_area, help_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(status_bar::HEIGHT),
    ])
    .areas(area);
    let (sessions, agents) = state.counts();
    let query = if state.query.is_empty() {
        Span::styled("type to search", Style::default().fg(MUTED))
    } else {
        Span::styled(state.query.as_str(), Style::default().fg(ACCENT))
    };
    let mut title = vec![
        Span::styled("Mosaico", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        tab("Sessions", sessions, state.tab == PickerTab::Sessions),
        Span::raw(" "),
        tab("Start a session", agents, state.tab == PickerTab::Agents),
    ];
    title.extend([
        Span::styled(
            "  Search: ",
            if !state.query.is_empty() {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(MUTED)
            },
        ),
        query,
    ]);
    if state.tab == PickerTab::Sessions {
        title.extend([
            Span::raw("  History: "),
            Span::styled(state.range.label(), Style::default().fg(ACCENT)),
            Span::raw("  Project: "),
            Span::styled(state.project_label(), Style::default().fg(ACCENT)),
        ]);
    } else {
        title.extend(agent::header_spans(state.selected_agents.len()));
    }
    frame.render_widget(Paragraph::new(Line::from(title)), title_area);

    let width = usize::from(options_area.width.saturating_sub(4));
    let now = crate::util::now_secs();
    let items = state
        .window(usize::from(options_area.height))
        .into_iter()
        .map(|entry| {
            let focused = entry.position == state.cursor;
            let mut lines = Vec::with_capacity(2);
            match entry.choice {
                HomeChoice::Session(choice) => {
                    let [mut first, mut second] =
                        super::super::layout::lines(&choice.row, now, width, focused);
                    first.spans.insert(0, caret(focused));
                    second.spans.insert(0, Span::raw("    "));
                    lines.extend([first, second]);
                }
                HomeChoice::Agent(row) => lines.extend(agent::lines(
                    row,
                    width,
                    focused,
                    state.selected_agents.contains(&row.slug),
                )),
            }
            ListItem::new(lines).style(if focused {
                Style::default().bg(SELECTED_BG)
            } else {
                Style::default()
            })
        })
        .collect::<Vec<_>>();
    if items.is_empty() {
        let empty = match state.tab {
            PickerTab::Sessions => "  No matching sessions",
            PickerTab::Agents => "  No matching launchable agents",
        };
        frame.render_widget(
            Paragraph::new(empty).style(Style::default().fg(MUTED)),
            options_area,
        );
    } else {
        frame.render_widget(List::new(items), options_area);
    }

    let confirmation = state.confirmation_text();
    let deletion = delete_notice(state);
    if let Some((message, color)) = confirmation
        .as_deref()
        .map(|prompt| (prompt, WARNING))
        .or_else(|| deletion.as_deref().map(|prompt| (prompt, ERROR)))
        .or_else(|| state.notice.as_ref().map(|notice| (notice.as_str(), ERROR)))
    {
        status_bar::render_message(frame, help_area, message, color);
    } else {
        status_bar::render_actions(frame, help_area, status_items(state));
    }
}

fn tab(label: &str, count: usize, active: bool) -> Span<'static> {
    Span::styled(
        format!(" {label} {count} "),
        if active {
            Style::default()
                .fg(Color::White)
                .bg(SELECTED_BG)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(MUTED)
        },
    )
}

fn caret(focused: bool) -> Span<'static> {
    Span::styled(
        if focused { "❯ " } else { "  " },
        Style::default().fg(if focused { ACCENT } else { MUTED }),
    )
}

fn delete_notice(state: &PickerState) -> Option<String> {
    match state.pending_delete.as_ref()? {
        PendingDelete::Nothing { slug } => Some(format!(
            "{} is a generic agent — nothing to delete · any key cancels",
            slug
        )),
        PendingDelete::ChooseScope { index } => Some(format!(
            "Delete {}: a) agent config · p) native profile · b) both · esc cancel",
            state.agent(*index).slug
        )),
        PendingDelete::Confirm { plan } => {
            let what = if let [(index, scope)] = plan.as_slice() {
                let target = match scope {
                    crate::cli::agents::DeleteScope::Agent => "agent config",
                    crate::cli::agents::DeleteScope::Profile => "native profile",
                    crate::cli::agents::DeleteScope::Both => "agent and profile",
                };
                format!("{target} for {}", state.agent(*index).slug)
            } else {
                format!("{} selected agents", plan.len())
            };
            Some(format!("Delete {what}? y/d confirm · esc cancel"))
        }
    }
}

fn status_items(state: &PickerState) -> Vec<StatusItem<'static>> {
    match state.tab {
        PickerTab::Sessions => {
            let mut items = Vec::new();
            if state.current_choice().is_some() {
                items.push(StatusItem::action("Attach/Restart", "Enter"));
                items.push(StatusItem::action("Kill", "ctrl-k"));
            }
            items.push(StatusItem::action("Older", "ctrl-o"));
            items.push(StatusItem::action("Newer", "ctrl-u"));
            items.push(StatusItem::action("Project", "ctrl-p"));
            if state.project_filter.is_some() {
                items.push(StatusItem::action("All Projects", "Tab"));
            } else if state.project_toggle.is_some() {
                items.push(StatusItem::action("Filter Project", "Tab"));
            }
            items.push(StatusItem::action("Start", "←/→"));
            items
        }
        PickerTab::Agents => {
            let harness_color = state
                .harness_filter
                .map(crate::console_style::harness_ratatui_color)
                .unwrap_or(ACCENT);
            let harness = StatusItem::styled_action(
                vec![
                    Span::styled("Harness: ", Style::default().fg(status_bar::ACTION)),
                    Span::styled(state.harness_label(), Style::default().fg(harness_color)),
                ],
                "ctrl-h",
            );
            let Some(index) = state.current_agent_index() else {
                return vec![harness, StatusItem::action("Sessions", "←/→")];
            };
            vec![
                StatusItem::badge(agent::kind_label(state.agent(index).kind), ACCENT),
                StatusItem::action("Launch", "Enter"),
                harness,
                StatusItem::action("Select All", "ctrl-a"),
                StatusItem::action("Select", "ctrl-space"),
                StatusItem::action("Blacklist", "ctrl-x"),
                StatusItem::action("Edit", "ctrl-e"),
                StatusItem::action("Delete", "ctrl-d"),
                StatusItem::action("Sessions", "←/→"),
            ]
        }
    }
}

fn draw_projects(frame: &mut Frame<'_>, projects: &super::project::ProjectPicker) {
    let area = frame.area();
    let [title_area, options_area, help_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(status_bar::HEIGHT),
    ])
    .areas(area);
    let query = if projects.query.is_empty() {
        Span::styled("type to filter", Style::default().fg(MUTED))
    } else {
        Span::styled(projects.query.as_str(), Style::default().fg(ACCENT))
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Projects", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("  Filter: "),
            query,
        ])),
        title_area,
    );
    let items = projects
        .window(usize::from(options_area.height))
        .map(|(position, option)| {
            let focused = position == projects.cursor;
            let mut spans = vec![
                caret(focused),
                Span::styled(
                    option.name.clone(),
                    if focused {
                        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    },
                ),
            ];
            if let Some(path) = option.path.as_deref() {
                spans.push(Span::styled(
                    format!("  {path}"),
                    Style::default().fg(MUTED),
                ));
            }
            ListItem::new(Line::from(spans))
        })
        .collect::<Vec<_>>();
    if items.is_empty() {
        frame.render_widget(
            Paragraph::new("  No matching projects").style(Style::default().fg(MUTED)),
            options_area,
        );
    } else {
        frame.render_widget(List::new(items), options_area);
    }
    status_bar::render_actions(
        frame,
        help_area,
        vec![StatusItem::action("Select", "Enter")],
    );
}
