#[path = "data_parse.rs"]
mod parse;

use crate::session_state::SessionState;
use anyhow::Result;
use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};

pub(in crate::cli) use parse::rows_from_value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::cli) struct WorkspaceGroup {
    pub(in crate::cli) id: String,
    pub(in crate::cli) name: String,
    pub(in crate::cli) path: Option<String>,
    pub(in crate::cli) channels: Vec<ChannelRef>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::cli) struct ChannelRef {
    pub(in crate::cli) id: String,
    pub(in crate::cli) name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::cli) struct SessionRow {
    pub(in crate::cli) pubkey: String,
    pub(in crate::cli) npub: String,
    pub(in crate::cli) handle: String,
    pub(in crate::cli) agent: String,
    pub(in crate::cli) workspaces: Vec<WorkspaceGroup>,
    pub(in crate::cli) title: String,
    pub(in crate::cli) activity: String,
    pub(in crate::cli) state: SessionState,
    pub(in crate::cli) state_since: u64,
    pub(in crate::cli) running: bool,
    pub(in crate::cli) resumable: bool,
    pub(in crate::cli) created_at: u64,
    pub(in crate::cli) last_seen: u64,
    pub(in crate::cli) busy_seconds: u64,
    pub(in crate::cli) turn_started_at: u64,
    pub(in crate::cli) host: String,
    pub(in crate::cli) harness: String,
    pub(in crate::cli) pty_id: Option<String>,
    pub(in crate::cli) endpoint_live: bool,
    pub(in crate::cli) endpoint_attachable: bool,
    pub(in crate::cli) cwd: Option<String>,
    pub(in crate::cli) transport: String,
    pub(in crate::cli) takeover_available: bool,
    pub(in crate::cli) turn_open: bool,
    pub(in crate::cli) turn_count: u64,
    pub(in crate::cli) native_outcome: Option<NativeOutcomeRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::cli) struct NativeOutcomeRow {
    pub(in crate::cli) outcome: String,
    pub(in crate::cli) error_message: String,
}

impl NativeOutcomeRow {
    pub(in crate::cli) fn is_failure(&self) -> bool {
        !matches!(self.outcome.as_str(), "completed" | "started")
    }
}

impl SessionRow {
    pub(in crate::cli) fn attachable(&self) -> bool {
        self.pty_id.is_some() && self.endpoint_live && self.endpoint_attachable
    }

    pub(in crate::cli) fn can_take_over(&self) -> bool {
        self.takeover_available && !self.attachable()
    }

    pub(in crate::cli) fn stable_id(&self) -> String {
        if self.pubkey.is_empty() {
            format!("pty:{}", self.pty_id.as_deref().unwrap_or(&self.handle))
        } else {
            self.pubkey.clone()
        }
    }

    pub(in crate::cli) fn belongs_to(&self, workspace_id: &str) -> bool {
        self.workspaces
            .iter()
            .any(|workspace| workspace.id == workspace_id)
    }

    pub(in crate::cli) fn matches_workspace(&self, query: &str) -> bool {
        self.workspaces.iter().any(|workspace| {
            workspace.id.eq_ignore_ascii_case(query)
                || workspace.name.eq_ignore_ascii_case(query)
                || workspace
                    .path
                    .as_deref()
                    .is_some_and(|path| path.eq_ignore_ascii_case(query))
        })
    }

    pub(in crate::cli) fn last_activity(&self) -> u64 {
        self.created_at.max(self.last_seen).max(self.state_since)
    }

    pub(in crate::cli) fn approximate_busy_seconds(&self, now: u64) -> u64 {
        let open = if self.state == SessionState::Working && self.turn_started_at > 0 {
            now.saturating_sub(self.turn_started_at)
        } else {
            0
        };
        self.busy_seconds.saturating_add(open)
    }

    pub(in crate::cli) fn fuzzy_score(&self, input: &str) -> Option<i64> {
        if input.is_empty() {
            return Some(0);
        }
        let matcher = SkimMatcherV2::default().ignore_case();
        let input_lower = input.to_lowercase();
        self.fuzzy_score_with(&matcher, input, &input_lower)
    }

    pub(in crate::cli) fn fuzzy_score_with(
        &self,
        matcher: &SkimMatcherV2,
        input: &str,
        input_lower: &str,
    ) -> Option<i64> {
        if input.is_empty() {
            return Some(0);
        }
        let direct = [
            (self.handle.as_str(), 4_000),
            (self.agent.as_str(), 3_000),
            (self.title.as_str(), 1_000),
            (self.activity.as_str(), 1_000),
            (self.host.as_str(), 500),
            (self.harness.as_str(), 500),
            (self.cwd.as_deref().unwrap_or_default(), 500),
            (self.npub.as_str(), 750),
            (self.pubkey.as_str(), 250),
        ]
        .into_iter()
        .filter_map(|(field, priority)| score_field(matcher, input, input_lower, field, priority))
        .max();
        let workspace = self
            .workspaces
            .iter()
            .flat_map(|workspace| {
                std::iter::once(workspace.id.as_str())
                    .chain(std::iter::once(workspace.name.as_str()))
                    .chain(workspace.path.as_deref())
                    .chain(
                        workspace
                            .channels
                            .iter()
                            .flat_map(|channel| [channel.id.as_str(), channel.name.as_str()]),
                    )
            })
            .filter_map(|field| score_field(matcher, input, input_lower, field, 2_000))
            .max();
        direct.max(workspace)
    }
}

fn score_field(
    matcher: &SkimMatcherV2,
    input: &str,
    input_lower: &str,
    field: &str,
    priority: i64,
) -> Option<i64> {
    if field.is_empty() {
        return None;
    }
    let score = matcher.fuzzy_match(field, input)?;
    let exact_bonus =
        i64::from(crate::cli::agents::contains_ignore_case(field, input_lower)) * 10_000;
    Some(score + exact_bonus + priority)
}

pub(in crate::cli) async fn fetch_sessions() -> Result<Vec<SessionRow>> {
    let value = crate::cli::daemon_call_async("operator_sessions", serde_json::json!({})).await?;
    Ok(rows_from_value(&value))
}

pub(in crate::cli) async fn fetch_live_sessions() -> Result<Vec<SessionRow>> {
    let value = crate::cli::daemon_call_async(
        "operator_sessions",
        serde_json::json!({ "running_only": true }),
    )
    .await?;
    Ok(rows_from_value(&value))
}

pub(in crate::cli) async fn fetch_sessions_with(
    client: &mut crate::daemon::client::Client,
    running_only: bool,
) -> Result<Vec<SessionRow>> {
    let value = client
        .call(
            "operator_sessions",
            serde_json::json!({ "running_only": running_only }),
        )
        .await?;
    Ok(rows_from_value(&value))
}

#[cfg(test)]
#[path = "data_tests.rs"]
mod tests;
