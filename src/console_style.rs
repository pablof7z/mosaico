//! Shared semantic console colors.

use crate::session::Harness;
use crate::session_state::SessionState;
use std::ffi::OsStr;

pub(crate) const CHANNEL_COLOR_INDEX: u8 = 75;
pub(crate) const MUTED_COLOR_INDEX: u8 = 245;

/// Semantic ANSI-256 color for a session lifecycle state, shared by the
/// interactive picker and `mosaico session list/find`.
pub(crate) fn session_state_color_index(state: SessionState) -> u8 {
    match state {
        SessionState::Working => 78,
        SessionState::Idle => 45,
        SessionState::Suspended => 214,
        SessionState::Offline => MUTED_COLOR_INDEX,
    }
}

pub(crate) fn session_state_ratatui_color(state: SessionState) -> ratatui::style::Color {
    ratatui::style::Color::Indexed(session_state_color_index(state))
}

/// Stable colors for harness-owned surfaces. Unlike workspace colors these are
/// semantic, not hashed: a Claude label should look identical in every picker.
pub(crate) fn harness_color_index(harness: Harness) -> u8 {
    match harness {
        Harness::ClaudeCode => 208,
        Harness::Codex => 45,
        Harness::Opencode => 141,
        Harness::Grok => 75,
        Harness::Goose => 204,
        Harness::Hermes => 214,
        Harness::Kimi => 135,
        Harness::Pi => 220,
        Harness::Agy => 39,
        Harness::Unknown => 245,
    }
}

pub(crate) fn harness_ratatui_color(harness: Harness) -> ratatui::style::Color {
    ratatui::style::Color::Indexed(harness_color_index(harness))
}

/// Bright, readable hues that do not overlap busy/success green, warning
/// yellow, or failure red. The workspace root id, not its display name, owns
/// the color so renames do not make a project visually jump.
const WORKSPACE_PALETTE: [u8; 16] = [
    33, 39, 45, 69, 75, 81, 99, 105, 111, 135, 141, 147, 171, 177, 183, 207,
];

pub(crate) fn workspace_color_index(workspace_id: &str) -> u8 {
    let hash = workspace_id
        .as_bytes()
        .iter()
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
    WORKSPACE_PALETTE[(hash as usize) % WORKSPACE_PALETTE.len()]
}

pub(crate) fn workspace_ratatui_color(workspace_id: &str) -> ratatui::style::Color {
    ratatui::style::Color::Indexed(workspace_color_index(workspace_id))
}

pub(crate) fn stdout_color_enabled() -> bool {
    use std::io::IsTerminal as _;
    stdout_color_enabled_for(
        std::io::stdout().is_terminal(),
        std::env::var_os("NO_COLOR").as_deref(),
        std::env::var_os("TERM").as_deref(),
    )
}

fn stdout_color_enabled_for(is_tty: bool, no_color: Option<&OsStr>, term: Option<&OsStr>) -> bool {
    if !is_tty {
        return false;
    }
    if no_color.is_some_and(|value| !value.is_empty()) {
        return false;
    }
    if term.is_some_and(|value| value == "dumb") {
        return false;
    }
    true
}

pub(crate) fn paint_indexed(text: &str, index: u8, color: bool) -> String {
    if !color {
        return text.to_string();
    }
    format!("\u{1b}[38;5;{index}m{text}\u{1b}[0m")
}

pub(crate) fn paint_indexed_bold(text: &str, index: u8, color: bool) -> String {
    if !color {
        return text.to_string();
    }
    format!("\u{1b}[1;38;5;{index}m{text}\u{1b}[0m")
}

pub(crate) fn paint_bold(text: &str, color: bool) -> String {
    if !color {
        return text.to_string();
    }
    format!("\u{1b}[1m{text}\u{1b}[0m")
}

pub(crate) fn paint_muted(text: &str, color: bool) -> String {
    paint_indexed(text, MUTED_COLOR_INDEX, color)
}

pub(crate) fn paint_session_state(text: &str, state: SessionState, color: bool) -> String {
    paint_indexed(text, session_state_color_index(state), color)
}

pub(crate) fn paint_workspace(text: &str, workspace_id: &str, color: bool) -> String {
    paint_indexed(text, workspace_color_index(workspace_id), color)
}

pub(crate) fn paint_workspace_bold(text: &str, workspace_id: &str, color: bool) -> String {
    paint_indexed_bold(text, workspace_color_index(workspace_id), color)
}

pub(crate) fn paint_stdout_workspace(text: &str, workspace_id: &str) -> String {
    paint_workspace(text, workspace_id, stdout_color_enabled())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_color_is_stable_and_comes_from_the_semantic_palette() {
        let first = workspace_color_index("root-event-id");
        assert_eq!(first, workspace_color_index("root-event-id"));
        assert!(WORKSPACE_PALETTE.contains(&first));
        assert_ne!(first, workspace_color_index("another-root"));
    }

    #[test]
    fn plain_render_does_not_emit_terminal_escapes() {
        assert_eq!(paint_workspace("mosaico", "root", false), "mosaico");
        assert!(paint_workspace("mosaico", "root", true).contains("\u{1b}[38;5;"));
        assert_eq!(paint_workspace_bold("mosaico", "root", false), "mosaico");
        assert!(paint_workspace_bold("mosaico", "root", true).contains("\u{1b}[1;38;5;"));
        assert_eq!(
            paint_session_state("working", SessionState::Working, false),
            "working"
        );
        assert_eq!(
            paint_session_state("working", SessionState::Working, true),
            "\u{1b}[38;5;78mworking\u{1b}[0m"
        );
        assert_eq!(paint_bold("@handle", false), "@handle");
        assert_eq!(paint_bold("@handle", true), "\u{1b}[1m@handle\u{1b}[0m");
        assert_eq!(paint_muted("note", false), "note");
        assert_eq!(paint_muted("note", true), "\u{1b}[38;5;245mnote\u{1b}[0m");
    }

    #[test]
    fn stdout_color_respects_tty_no_color_and_dumb_term() {
        assert!(stdout_color_enabled_for(
            true,
            None,
            Some(OsStr::new("xterm-256color"))
        ));
        assert!(stdout_color_enabled_for(true, Some(OsStr::new("")), None));
        assert!(!stdout_color_enabled_for(false, None, None));
        assert!(!stdout_color_enabled_for(true, Some(OsStr::new("1")), None));
        assert!(!stdout_color_enabled_for(
            true,
            None,
            Some(OsStr::new("dumb"))
        ));
    }

    #[test]
    fn harness_colors_are_fixed_semantic_colors() {
        assert_eq!(harness_color_index(Harness::Codex), 45);
        assert_eq!(harness_color_index(Harness::Goose), 204);
        assert_ne!(
            harness_color_index(Harness::Codex),
            harness_color_index(Harness::ClaudeCode)
        );
        assert_eq!(harness_color_index(Harness::Hermes), 214);
    }

    #[test]
    fn session_state_colors_match_semantic_palette() {
        assert_eq!(session_state_color_index(SessionState::Working), 78);
        assert_eq!(session_state_color_index(SessionState::Idle), 45);
        assert_eq!(session_state_color_index(SessionState::Suspended), 214);
        assert_eq!(session_state_color_index(SessionState::Offline), 245);
    }
}
