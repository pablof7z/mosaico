use super::Page;
use crate::cli::interactive::session_picker::data::WorkspaceGroup;
use crate::console_style::{
    paint_bold, paint_indexed, paint_muted, paint_session_state, NameColors, CHANNEL_COLOR_INDEX,
};
use crate::session_state::SessionState;
use anyhow::Result;
use serde_json::{json, Value};
use std::fmt::Write as _;
use std::io::IsTerminal as _;
use unicode_width::UnicodeWidthStr as _;

#[derive(Clone, Copy, Debug)]
pub(super) struct TextOptions {
    pub(super) colors: NameColors,
    pub(super) width: Option<usize>,
}

impl TextOptions {
    pub(super) fn for_stdout() -> Self {
        let is_tty = std::io::stdout().is_terminal();
        Self {
            colors: NameColors::for_stdout(),
            width: is_tty
                .then(|| {
                    crossterm::terminal::size()
                        .ok()
                        .map(|(w, _)| usize::from(w))
                })
                .flatten(),
        }
    }

    #[cfg(test)]
    pub(super) fn plain() -> Self {
        Self {
            colors: NameColors::Plain,
            width: None,
        }
    }
}

pub(super) fn text(page: &Page, now: u64, opts: TextOptions) -> String {
    let mut out = String::new();
    let color = opts.colors.enabled();
    for (index, row) in page.sessions.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let handle = format!("@{}", row.handle);
        let (scope, scope_width) = render_scope(&row.workspaces, opts.colors);
        let status = state_status(row, now);
        let left_width = 2 + handle.width() + 3 + scope_width;
        let gap = match opts.width {
            Some(term_width) => term_width
                .saturating_sub(left_width + status.width())
                .max(2),
            None => 2,
        };

        let _ = writeln!(
            out,
            "{} {}   {}{}{}",
            paint_session_state("●", row.state, color),
            paint_bold(&handle, color),
            scope,
            " ".repeat(gap),
            paint_session_state(&status, row.state, color),
        );

        let work = work_summary(row);
        if !work.is_empty() {
            let _ = writeln!(out, "  {work}");
        }

        let busy = busy_hint(row.approximate_busy_seconds(now));
        let turns = format!(
            "{} turn{}",
            row.turn_count,
            if row.turn_count == 1 { "" } else { "s" }
        );
        let meta = format!("busy {busy} · {turns} · open: mosaico {}", row.handle);
        let _ = writeln!(out, "  {}", paint_muted(&meta, color));
    }

    if page.sessions.is_empty() {
        let _ = writeln!(out, "{}", paint_muted("No matching sessions.", color));
    } else {
        out.push('\n');
    }

    let shown_end = page.offset.saturating_add(page.sessions.len());
    let footer = format!(
        "Showing {}-{} of {}{}",
        if page.sessions.is_empty() {
            0
        } else {
            page.offset + 1
        },
        shown_end,
        page.total,
        page.next_offset()
            .map(|offset| format!("; continue with --offset {offset}"))
            .unwrap_or_default()
    );
    let _ = writeln!(out, "{}", paint_muted(&footer, color));
    out
}

pub(super) fn json(page: &Page, now: u64) -> Result<String> {
    let sessions = page
        .sessions
        .iter()
        .map(|row| {
            json!({
                "pubkey": row.pubkey,
                "npub": row.npub,
                "handle": row.handle,
                "agent": row.agent,
                "title": row.title,
                "activity": row.activity,
                "state": row.state,
                "created_at": row.created_at,
                "last_activity_at": row.last_activity(),
                "running": row.running,
                "resumable": row.resumable,
                "turn_count": row.turn_count,
                "busy_seconds": row.approximate_busy_seconds(now),
                "busy": busy_hint(row.approximate_busy_seconds(now)),
                "host": row.host,
                "harness": row.harness,
                "transport": row.transport,
                "cwd": row.cwd,
                "workspaces": row.workspaces.iter().map(|workspace| json!({
                    "id": workspace.id,
                    "name": workspace.name,
                    "path": workspace.path,
                    "channels": workspace.channels.iter().map(|channel| json!({
                        "id": channel.id,
                        "name": channel.name,
                    })).collect::<Vec<_>>(),
                })).collect::<Vec<Value>>(),
                "open_command": format!("mosaico {}", row.handle),
            })
        })
        .collect::<Vec<_>>();
    Ok(serde_json::to_string_pretty(&json!({
        "sessions": sessions,
        "page": {
            "total": page.total,
            "limit": page.limit,
            "offset": page.offset,
            "has_more": page.has_more(),
            "next_offset": page.next_offset(),
        },
        "scope": {
            "workspace": page.workspace,
        },
    }))?)
}

fn render_scope(workspaces: &[WorkspaceGroup], colors: NameColors) -> (String, usize) {
    let color = colors.enabled();
    if workspaces.is_empty() {
        let label = "(no workspace)";
        return (paint_muted(label, color), label.width());
    }
    let mut out = String::new();
    let mut width = 0;
    for (index, workspace) in workspaces.iter().enumerate() {
        if index > 0 {
            out.push_str(&paint_muted(" · ", color));
            width += " · ".width();
        }
        let label = if workspace.name.is_empty() {
            workspace.id.as_str()
        } else {
            workspace.name.as_str()
        };
        out.push_str(&colors.paint(label, &workspace.name, true));
        width += label.width();

        let channels = workspace
            .channels
            .iter()
            .filter(|channel| channel.id != workspace.id)
            .collect::<Vec<_>>();
        if !channels.is_empty() {
            out.push_str(": ");
            width += 2;
            for (channel_index, channel) in channels.iter().enumerate() {
                if channel_index > 0 {
                    out.push(' ');
                    width += 1;
                }
                let formatted = crate::channel_ref::format_channel_ref(
                    &workspace.id,
                    std::slice::from_ref(&channel.name),
                );
                width += formatted.width();
                out.push_str(&paint_indexed(&formatted, CHANNEL_COLOR_INDEX, color));
            }
        }
    }
    (out, width)
}

fn state_status(row: &super::SessionRow, now: u64) -> String {
    let since = if row.state_since > 0 {
        row.state_since
    } else {
        row.last_activity()
    };
    if row.state == SessionState::Working || since == 0 {
        row.state.to_string()
    } else {
        format!("{} · {}", row.state, crate::util::relative_time(since, now))
    }
}

fn work_summary(row: &super::SessionRow) -> String {
    let title = row.title.trim();
    let activity = row.activity.trim();
    let work = match (title.is_empty(), activity.is_empty() || activity == title) {
        (true, _) => activity.to_string(),
        (false, true) => title.to_string(),
        (false, false) => format!("{title} — {activity}"),
    };
    let Some(outcome) = row
        .native_outcome
        .as_ref()
        .filter(|outcome| outcome.is_failure())
    else {
        return work;
    };
    let detail = outcome.error_message.trim();
    let failure = if detail.is_empty() {
        format!("native {}", outcome.outcome.replace('_', " "))
    } else {
        format!("native {}: {detail}", outcome.outcome.replace('_', " "))
    };
    if work.is_empty() {
        failure
    } else {
        format!("{work} — {failure}")
    }
}

fn busy_hint(seconds: u64) -> String {
    let value = if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h", seconds / 3_600)
    } else {
        format!("{}d", seconds / 86_400)
    };
    format!("~{value}")
}
