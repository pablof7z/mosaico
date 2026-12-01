use super::{state::PickerTab, PickerExit, PickerState};
use crate::cli::agents::DeleteScope;
use crate::cli::interactive::session_picker::HomeChoice;
use crossterm::event::{KeyCode, KeyEvent};
use std::collections::BTreeSet;

#[derive(Debug)]
pub(super) enum PendingDelete {
    Nothing { slug: String },
    ChooseScope { index: usize },
    Confirm { plan: Vec<(usize, DeleteScope)> },
}

impl PickerState {
    pub(super) fn toggle_agent_selection(&mut self) {
        let Some(index) = self.current_agent_index() else {
            self.notice = Some("Selection is available on launchable agent rows".into());
            return;
        };
        let slug = self.agent(index).slug.clone();
        if !self.selected_agents.remove(&slug) {
            self.selected_agents.insert(slug);
        }
    }

    pub(super) fn toggle_select_all_visible(&mut self) {
        if self.tab != PickerTab::Agents {
            self.notice = Some("Selection is available on launchable agent rows".into());
            return;
        }
        let visible_slugs = self
            .visible
            .iter()
            .filter_map(|&index| match &self.choices[index] {
                HomeChoice::Agent(row) => Some(row.slug.clone()),
                HomeChoice::Session(_) => None,
            })
            .collect::<Vec<_>>();
        if visible_slugs.is_empty() {
            return;
        }
        let all_selected = visible_slugs
            .iter()
            .all(|slug| self.selected_agents.contains(slug));
        if all_selected {
            for slug in visible_slugs {
                self.selected_agents.remove(&slug);
            }
        } else {
            self.selected_agents.extend(visible_slugs);
        }
    }

    pub(super) fn blacklist_agents(&mut self) -> Option<PickerExit> {
        if self.tab != PickerTab::Agents {
            self.notice = Some("Blacklist is available on launchable agent rows".into());
            return None;
        }
        let slugs = if !self.selected_agents.is_empty() {
            self.choices
                .iter()
                .filter_map(|choice| match choice {
                    HomeChoice::Agent(row) if self.selected_agents.contains(&row.slug) => {
                        Some(row.slug.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        } else {
            let index = self.current_agent_index()?;
            vec![self.agent(index).slug.clone()]
        };
        if slugs.is_empty() {
            return None;
        }
        let removed: BTreeSet<&str> = slugs.iter().map(String::as_str).collect();
        let next_focus = self
            .visible
            .iter()
            .skip(self.cursor.saturating_add(1))
            .chain(self.visible.iter().take(self.cursor).rev())
            .find_map(|&index| match &self.choices[index] {
                HomeChoice::Agent(row) if !removed.contains(row.slug.as_str()) => {
                    Some(self.choices[index].stable_id())
                }
                _ => None,
            });
        self.selected_agents.clear();
        Some(PickerExit::Blacklist { slugs, next_focus })
    }

    pub(super) fn begin_delete(&mut self) {
        if self.selected_agents.is_empty() {
            let Some(index) = self.current_agent_index() else {
                self.notice = Some("Use Ctrl+K to kill a session".into());
                return;
            };
            let row = self.agent(index);
            self.pending_delete = Some(match (row.has_configured(), row.has_native_profile()) {
                (false, false) => PendingDelete::Nothing {
                    slug: row.slug.clone(),
                },
                (true, false) => PendingDelete::Confirm {
                    plan: vec![(index, DeleteScope::Agent)],
                },
                (false, true) => PendingDelete::Confirm {
                    plan: vec![(index, DeleteScope::Profile)],
                },
                (true, true) => PendingDelete::ChooseScope { index },
            });
            return;
        }
        let plan = self
            .choices
            .iter()
            .enumerate()
            .filter_map(|(index, choice)| match choice {
                HomeChoice::Agent(row)
                    if self.selected_agents.contains(&row.slug)
                        && (row.has_configured() || row.has_native_profile()) =>
                {
                    Some((index, DeleteScope::Both))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        self.pending_delete = Some(if plan.is_empty() {
            PendingDelete::Nothing {
                slug: self
                    .selected_agents
                    .first()
                    .expect("checked non-empty above")
                    .clone(),
            }
        } else {
            PendingDelete::Confirm { plan }
        });
    }

    pub(super) fn handle_delete_key(&mut self, key: KeyEvent) -> Option<PickerExit> {
        let pending = self.pending_delete.take().expect("checked by caller");
        match pending {
            PendingDelete::Nothing { .. } => {}
            PendingDelete::ChooseScope { index } => match key.code {
                KeyCode::Char('a') => {
                    self.pending_delete = Some(PendingDelete::Confirm {
                        plan: vec![(index, DeleteScope::Agent)],
                    });
                }
                KeyCode::Char('p') => {
                    self.pending_delete = Some(PendingDelete::Confirm {
                        plan: vec![(index, DeleteScope::Profile)],
                    });
                }
                KeyCode::Char('b') => {
                    self.pending_delete = Some(PendingDelete::Confirm {
                        plan: vec![(index, DeleteScope::Both)],
                    });
                }
                KeyCode::Esc => {}
                _ => self.pending_delete = Some(PendingDelete::ChooseScope { index }),
            },
            PendingDelete::Confirm { plan } => match key.code {
                KeyCode::Char('y' | 'Y' | 'd' | 'D') => {
                    self.selected_agents.clear();
                    return Some(PickerExit::Delete(plan));
                }
                KeyCode::Esc => {}
                _ => self.pending_delete = Some(PendingDelete::Confirm { plan }),
            },
        }
        None
    }
}
