use crate::agent_catalog::NativeAgentProfile;
use crate::agent_inventory::AgentSource;
use crate::session::Harness;
use anyhow::Result;
use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::cli) enum AgentKind {
    Configured,
    NativeProfile,
    Generic,
}

#[derive(Clone, Debug)]
pub(in crate::cli) struct AgentRow {
    pub(in crate::cli) slug: String,

    pub(in crate::cli) description: String,
    pub(in crate::cli) harness: Harness,
    pub(in crate::cli) profile: Option<String>,
    pub(in crate::cli) preset: Option<String>,
    pub(in crate::cli) per_session_key: Option<bool>,
    pub(in crate::cli) kind: AgentKind,
    pub(in crate::cli) native_profile: Option<NativeAgentProfile>,
    pub(in crate::cli) native_harnesses: Vec<Harness>,
    pub(in crate::cli) require_native_profile: bool,
}

impl AgentRow {
    pub(in crate::cli) fn fuzzy_score_with(
        &self,
        matcher: &SkimMatcherV2,
        input: &str,
        input_lower: &str,
    ) -> Option<i64> {
        if input.is_empty() {
            return Some(0);
        }
        [
            (self.slug.as_str(), 4_000),
            (self.description.as_str(), 2_000),
            (harness_name(self.harness), 750),
        ]
        .into_iter()
        .filter_map(|(field, priority)| {
            let score = matcher.fuzzy_match(field, input)?;
            let exact = i64::from(contains_ignore_case(field, input_lower)) * 10_000;
            Some(score + exact + priority)
        })
        .max()
    }

    pub(in crate::cli) fn has_configured(&self) -> bool {
        self.kind == AgentKind::Configured
    }

    pub(in crate::cli) fn has_native_profile(&self) -> bool {
        self.native_profile.is_some()
    }

    pub(in crate::cli) fn summary(&self, max_chars: usize) -> String {
        crate::agent_about::compact(&self.description, max_chars)
    }
}

pub(super) async fn load() -> Result<Vec<AgentRow>> {
    let cwd = std::env::current_dir()?;
    let inventory: crate::agent_inventory::AgentInventory = serde_json::from_value(
        crate::cli::daemon_call_async("agent_inventory", serde_json::json!({ "cwd": cwd })).await?,
    )?;
    Ok(inventory.agents.into_iter().map(project).collect())
}

pub(in crate::cli) fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let needle = needle_lower.as_bytes();
        haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

fn project(agent: crate::agent_inventory::Agent) -> AgentRow {
    let fallback = match &agent.source {
        AgentSource::Durable { .. } => "Configured agent".to_string(),
        AgentSource::DetectedProfile { .. } => "Native agent profile".to_string(),
        AgentSource::DetectedHarness => format!("Generic {} agent", harness_name(agent.harness)),
    };
    let description = if agent.use_criteria.trim().is_empty() {
        fallback
    } else {
        agent.use_criteria
    };
    let (kind, profile, preset, per_session_key, native_profile, require_native_profile) =
        match agent.source {
            AgentSource::Durable {
                pubkey: _,
                profile,
                preset,
                per_session_key,
                native_profile,
                require_native_profile,
            } => (
                AgentKind::Configured,
                profile,
                preset,
                Some(per_session_key),
                native_profile,
                require_native_profile,
            ),
            AgentSource::DetectedProfile { profile, .. } => (
                AgentKind::NativeProfile,
                None,
                None,
                None,
                Some(profile),
                true,
            ),
            AgentSource::DetectedHarness => (AgentKind::Generic, None, None, None, None, false),
        };
    AgentRow {
        slug: agent.slug,

        description,
        harness: agent.harness,
        profile,
        preset,
        per_session_key,
        kind,
        native_profile,
        native_harnesses: agent.native_harnesses,
        require_native_profile,
    }
}

pub(in crate::cli) fn harness_name(harness: Harness) -> &'static str {
    match harness {
        Harness::ClaudeCode => "Claude",
        Harness::Codex => "Codex",
        Harness::Opencode => "OpenCode",
        Harness::Grok => "Grok",
        Harness::Goose => "Goose",
        Harness::Hermes => "Hermes",
        Harness::Kimi => "Kimi",
        Harness::Pi => "Pi",
        Harness::Agy => "AGY",
        Harness::Unknown => "Unknown",
    }
}

#[cfg(test)]
#[path = "data/tests.rs"]
mod tests;
