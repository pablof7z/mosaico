use super::{PickerState, PickerTab};
use crate::cli::interactive::session_picker::picker::project::ProjectPicker;
use crate::cli::interactive::session_picker::{HomeChoice, SessionChoice};
use crate::session::Harness;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::cli::interactive::session_picker::picker) struct LiveMergeOutcome {
    pub(in crate::cli::interactive::session_picker::picker) changed: bool,
    pub(in crate::cli::interactive::session_picker::picker) stopped_any: bool,
}

impl PickerState {
    pub(in crate::cli::interactive::session_picker::picker) fn with_harness_filter(
        mut self,
        harness_filter: Option<Harness>,
    ) -> Self {
        self.harness_filter = harness_filter.filter(|harness| {
            self.choices
                .iter()
                .any(|choice| matches!(choice, HomeChoice::Agent(row) if row.harness == *harness))
        });
        self.refilter();
        self
    }

    pub(in crate::cli::interactive::session_picker::picker) fn cycle_harness_filter(&mut self) {
        let mut harnesses = Vec::new();
        for choice in &self.choices {
            if let HomeChoice::Agent(row) = choice {
                if !harnesses.contains(&row.harness) {
                    harnesses.push(row.harness);
                }
            }
        }
        harnesses.sort_by_key(|harness| crate::cli::agents::harness_name(*harness));
        self.harness_filter = match self.harness_filter {
            None => harnesses.first().copied(),
            Some(current) => harnesses
                .iter()
                .position(|harness| *harness == current)
                .and_then(|position| harnesses.get(position + 1).copied()),
        };
        self.refilter();
    }

    pub(in crate::cli::interactive::session_picker::picker) fn harness_label(
        &self,
    ) -> &'static str {
        self.harness_filter
            .map(crate::cli::agents::harness_name)
            .unwrap_or("All")
    }
    pub(in crate::cli::interactive::session_picker::picker) fn with_project_filter(
        mut self,
        project_filter: Option<String>,
    ) -> Self {
        self.project_toggle = project_filter.clone();
        self.project_filter = project_filter;
        self.refilter();
        self
    }

    pub(in crate::cli::interactive::session_picker::picker) fn toggle_project_filter(&mut self) {
        self.project_filter = match self.project_filter.take() {
            Some(project) => {
                self.project_toggle = Some(project);
                None
            }
            None => self.project_toggle.clone(),
        };
        self.refilter();
    }

    pub(in crate::cli::interactive::session_picker::picker) fn set_project_filter(
        &mut self,
        project_filter: Option<String>,
    ) {
        if let Some(project) = project_filter.as_ref() {
            self.project_toggle = Some(project.clone());
        }
        self.project_filter = project_filter;
        self.refilter();
    }

    pub(in crate::cli::interactive::session_picker::picker) fn refilter(&mut self) {
        let now = crate::util::now_secs();
        if self.query.is_empty() {
            self.visible = self
                .choices
                .iter()
                .enumerate()
                .filter(|(_, choice)| self.matches_tab_filters(choice, now))
                .map(|(index, _)| index)
                .collect();
        } else {
            let matcher = fuzzy_matcher::skim::SkimMatcherV2::default().ignore_case();
            let query_lower = self.query.to_lowercase();
            let mut scored = self
                .choices
                .iter()
                .enumerate()
                .filter(|(_, choice)| self.matches_tab_filters(choice, now))
                .filter_map(|(index, choice)| {
                    choice
                        .fuzzy_score_with(&matcher, &self.query, &query_lower)
                        .map(|score| (index, score))
                })
                .collect::<Vec<_>>();
            scored.sort_by(|(left_index, left_score), (right_index, right_score)| {
                right_score
                    .cmp(left_score)
                    .then_with(|| left_index.cmp(right_index))
            });
            self.visible = scored.into_iter().map(|(index, _)| index).collect();
        }
        self.cursor = 0;
        self.offset = 0;
    }

    fn matches_tab_filters(&self, choice: &HomeChoice, now: u64) -> bool {
        match choice {
            HomeChoice::Session(choice) if self.tab == PickerTab::Sessions => {
                (!self.query.is_empty() || self.range.includes(&choice.row, now))
                    && self
                        .project_filter
                        .as_deref()
                        .is_none_or(|project| choice.row.belongs_to(project))
            }
            HomeChoice::Agent(row) => {
                self.tab == PickerTab::Agents
                    && self
                        .harness_filter
                        .is_none_or(|harness| row.harness == harness)
            }
            _ => false,
        }
    }

    pub(in crate::cli::interactive::session_picker::picker) fn merge_live_sessions(
        &mut self,
        live: Vec<SessionChoice>,
    ) -> LiveMergeOutcome {
        let current_live = self.choices.iter().filter_map(|choice| match choice {
            HomeChoice::Session(session) if session.row.running => Some(&session.row),
            _ => None,
        });
        if current_live.eq(live.iter().map(|session| &session.row)) {
            return LiveMergeOutcome {
                changed: false,
                stopped_any: false,
            };
        }
        let selected = self
            .current_choice()
            .map(|index| self.choices[index].stable_id());
        let previous_offset = self.offset;
        let live_ids = live
            .iter()
            .map(|session| session.row.stable_id())
            .collect::<std::collections::HashSet<_>>();
        let mut stopped = Vec::new();
        let mut agents = Vec::new();
        let mut stopped_any = false;
        for choice in self.choices.drain(..) {
            match choice {
                HomeChoice::Agent(row) => agents.push(HomeChoice::Agent(row)),
                HomeChoice::Session(mut session) => {
                    if live_ids.contains(&session.row.stable_id()) {
                        continue;
                    }
                    if session.row.running {
                        stopped_any = true;
                        session.row.running = false;
                        session.row.state = crate::session_state::SessionState::Offline;
                        session.row.endpoint_live = false;
                        session.row.endpoint_attachable = false;
                    }
                    stopped.push(HomeChoice::Session(session));
                }
            }
        }
        self.choices = live
            .into_iter()
            .map(HomeChoice::Session)
            .chain(stopped)
            .chain(agents)
            .collect();
        self.refilter();
        if let Some(selected) = selected {
            self.cursor = self
                .visible
                .iter()
                .position(|&index| self.choices[index].stable_id() == selected)
                .unwrap_or(0);
            self.offset = previous_offset.min(self.cursor);
        }
        self.refresh_project_picker();
        LiveMergeOutcome {
            changed: true,
            stopped_any,
        }
    }

    pub(in crate::cli::interactive::session_picker::picker) fn replace_sessions(
        &mut self,
        sessions: Vec<SessionChoice>,
    ) {
        let selected = self
            .current_choice()
            .map(|index| self.choices[index].stable_id());
        let previous_offset = self.offset;
        let agents = self
            .choices
            .drain(..)
            .filter(|choice| matches!(choice, HomeChoice::Agent(_)))
            .collect::<Vec<_>>();
        self.choices = sessions
            .into_iter()
            .map(HomeChoice::Session)
            .chain(agents)
            .collect();
        self.refilter();
        if let Some(selected) = selected {
            self.cursor = self
                .visible
                .iter()
                .position(|&index| self.choices[index].stable_id() == selected)
                .unwrap_or(0);
            self.offset = previous_offset.min(self.cursor);
        }
        self.refresh_project_picker();
    }

    fn refresh_project_picker(&mut self) {
        let Some(projects) = self.project_picker.take() else {
            return;
        };
        let focused = projects
            .visible
            .get(projects.cursor)
            .and_then(|&index| projects.options[index].id.clone());
        let mut refreshed = ProjectPicker::new(&self.choices, self.project_filter.as_deref());
        refreshed.query = projects.query;
        refreshed.refilter();
        if let Some(focused) = focused {
            refreshed.cursor = refreshed
                .visible
                .iter()
                .position(|&index| refreshed.options[index].id.as_deref() == Some(&focused))
                .unwrap_or(0);
        }
        self.project_picker = Some(refreshed);
    }

    pub(in crate::cli::interactive::session_picker::picker) fn project_label(&self) -> &str {
        let Some(id) = self.project_filter.as_deref() else {
            return "All";
        };
        self.choices
            .iter()
            .filter_map(|choice| match choice {
                HomeChoice::Session(choice) => Some(&choice.row),
                HomeChoice::Agent(_) => None,
            })
            .flat_map(|row| row.workspaces.iter())
            .find(|workspace| workspace.id == id)
            .map(|workspace| workspace.name.as_str())
            .unwrap_or(id)
    }
}
