mod confirmation;
mod delete;
mod project;
mod range;
mod refresh;
mod render;
mod state;
#[cfg(test)]
mod tests;

use super::{HomeChoice, SessionChoice};
use crate::cli::agents::DeleteScope;
use anyhow::{Context, Result};
use crossterm::{
    cursor::Show,
    event::{self, Event},
    execute, terminal,
};
use ratatui::{backend::CrosstermBackend, layout::Rect, Terminal, TerminalOptions, Viewport};
use std::{io, time::Duration};

use self::state::PickerState;
pub(super) use self::state::PickerTab;

const CHROME_ROWS: u16 = 1 + crate::cli::interactive::status_bar::HEIGHT;
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const INPUT_POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub(super) enum PickerAction {
    Attach(SessionChoice),
    Resume(SessionChoice),
    TakeOver(SessionChoice, Option<u64>),
    Kill(SessionChoice),
    Launch(crate::cli::agents::AgentRow),
    Edit(crate::cli::agents::AgentRow),
    Delete(Vec<(crate::cli::agents::AgentRow, DeleteScope)>),
    Blacklist {
        slugs: Vec<String>,
        next_focus: Option<String>,
    },
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PickerExit {
    Attach(usize),
    Resume(usize),
    TakeOver(usize, Option<u64>),
    Kill(usize),
    Launch(usize),
    Edit(usize),
    Delete(Vec<(usize, DeleteScope)>),
    Blacklist {
        slugs: Vec<String>,
        next_focus: Option<String>,
    },
    Cancel,
}

struct RawMode;

impl RawMode {
    fn enter() -> Result<Self> {
        terminal::enable_raw_mode().context("enabling raw terminal mode")?;
        Ok(Self)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let _ = execute!(io::stdout(), Show);
    }
}

pub(super) async fn select(
    choices: Vec<HomeChoice>,
    terminal_height: u16,
    initial_focus: Option<&str>,
    initial_tab: Option<PickerTab>,
    initial_project_filter: Option<&str>,
    harness_filter: &mut Option<crate::session::Harness>,
) -> Result<PickerAction> {
    let height = viewport_height(terminal_height);
    let _raw_mode = RawMode::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(height),
        },
    )
    .context("creating inline operator home")?;
    terminal.hide_cursor()?;

    let mut state = PickerState::new(choices, initial_focus, initial_tab)
        .with_project_filter(initial_project_filter.map(str::to_owned))
        .with_harness_filter(*harness_filter);
    state.focus(initial_focus);
    let mut last_area = Rect::new(0, 0, 0, height);
    let interaction = interaction_loop(&mut terminal, &mut state, &mut last_area).await;
    let cleanup = cleanup_terminal(&mut terminal, last_area);
    drop(terminal);
    cleanup?;

    *harness_filter = state.harness_filter;
    Ok(match interaction? {
        PickerExit::Attach(index) => PickerAction::Attach(take_session(&mut state, index)),
        PickerExit::Resume(index) => PickerAction::Resume(take_session(&mut state, index)),
        PickerExit::TakeOver(index, interrupt_turn) => {
            PickerAction::TakeOver(take_session(&mut state, index), interrupt_turn)
        }
        PickerExit::Kill(index) => PickerAction::Kill(take_session(&mut state, index)),
        PickerExit::Launch(index) => PickerAction::Launch(take_agent(&mut state, index)),
        PickerExit::Edit(index) => PickerAction::Edit(take_agent(&mut state, index)),
        PickerExit::Delete(plan) => PickerAction::Delete(
            plan.into_iter()
                .map(|(index, scope)| (state.agent(index).clone(), scope))
                .collect(),
        ),
        PickerExit::Blacklist { slugs, next_focus } => {
            PickerAction::Blacklist { slugs, next_focus }
        }
        PickerExit::Cancel => PickerAction::Cancel,
    })
}

fn take_session(state: &mut PickerState, index: usize) -> SessionChoice {
    match state.choices.swap_remove(index) {
        HomeChoice::Session(choice) => choice,
        HomeChoice::Agent(_) => unreachable!("session action targeted an agent"),
    }
}

fn take_agent(state: &mut PickerState, index: usize) -> crate::cli::agents::AgentRow {
    match state.choices.swap_remove(index) {
        HomeChoice::Agent(row) => row,
        HomeChoice::Session(_) => unreachable!("agent action targeted a session"),
    }
}

async fn interaction_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    state: &mut PickerState,
    last_area: &mut Rect,
) -> Result<PickerExit> {
    let mut refresher = refresh::SessionRefresher::start(REFRESH_INTERVAL);
    let mut pending_full: Option<Vec<super::data::SessionRow>> = None;
    let mut pending_live: Option<Vec<super::data::SessionRow>> = None;
    let mut pending_error: Option<String> = None;
    let mut dirty = true;
    let mut last_clock_draw = std::time::Instant::now();

    loop {
        if dirty {
            let lines = option_lines(last_area.height);
            state.ensure_visible(lines);
            *last_area = terminal
                .draw(|frame| render::draw(frame, state))
                .context("drawing operator home")?
                .area;
            dirty = false;
            last_clock_draw = std::time::Instant::now();
        }

        if event::poll(INPUT_POLL_INTERVAL).context("polling operator home input")? {
            loop {
                match event::read().context("reading operator home input")? {
                    Event::Key(key) => {
                        dirty = true;
                        if let Some(exit) = state.handle_key(key, option_lines(last_area.height)) {
                            return Ok(exit);
                        }
                    }
                    Event::Resize(_, _) => {
                        dirty = true;
                    }
                    _ => {}
                }
                if !event::poll(Duration::ZERO).context("polling queued operator home input")? {
                    break;
                }
            }
        }

        while let Some(update) = refresher.try_recv() {
            match update {
                refresh::RefreshUpdate::Full(rows) => {
                    pending_full = Some(rows);
                    pending_live = None;
                    pending_error = None;
                }
                refresh::RefreshUpdate::Live(rows) => {
                    pending_live = Some(rows);
                    pending_error = None;
                }
                refresh::RefreshUpdate::Error(message) => {
                    pending_error = Some(message);
                }
            }
        }

        if state.can_refresh() {
            if let Some(rows) = pending_full.take() {
                clear_refresh_notice(state);
                state.replace_sessions(rows.into_iter().map(|row| SessionChoice { row }).collect());
                dirty = true;
            }
            if let Some(rows) = pending_live.take() {
                dirty |= clear_refresh_notice(state);
                let outcome = state.merge_live_sessions(
                    rows.into_iter().map(|row| SessionChoice { row }).collect(),
                );
                if outcome.stopped_any {
                    refresher.request_full();
                }
                if outcome.changed {
                    dirty = true;
                }
            }
            if let Some(message) = pending_error.take() {
                if state.notice.as_deref() != Some(message.as_str()) {
                    state.notice = Some(message);
                    dirty = true;
                }
            }
        }

        if state.tab == PickerTab::Sessions
            && !state.visible.is_empty()
            && last_clock_draw.elapsed() >= REFRESH_INTERVAL
        {
            dirty = true;
        }
    }
}

fn clear_refresh_notice(state: &mut PickerState) -> bool {
    if state
        .notice
        .as_deref()
        .is_some_and(|notice| notice.starts_with("Live refresh failed:"))
    {
        state.notice = None;
        return true;
    }
    false
}

fn cleanup_terminal(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    area: Rect,
) -> Result<()> {
    let clear = (area.width > 0).then(|| terminal.clear()).transpose();
    let position = terminal.set_cursor_position((0, area.y));
    let cursor = terminal.show_cursor();
    clear.context("clearing operator home")?;
    position.context("restoring terminal cursor position")?;
    cursor.context("showing terminal cursor")?;
    Ok(())
}

fn option_lines(viewport_height: u16) -> usize {
    usize::from(viewport_height.saturating_sub(CHROME_ROWS))
}

fn viewport_height(terminal_height: u16) -> u16 {
    terminal_height.max(1)
}
