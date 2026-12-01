//! Canonical logical agent inventory shared by every local consumer.
//!
//! This module answers which agents exist. It deliberately does not choose a
//! transport for native profiles or generic installed harnesses; hosted
//! launch intent owns that later realization step.

use crate::agent_catalog::{AgentCatalog, NativeAgentProfile};
use crate::session::Harness;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum AgentSource {
    Durable {
        pubkey: Option<String>,
        profile: Option<String>,
        preset: Option<String>,
        per_session_key: bool,
        native_profile: Option<NativeAgentProfile>,
        require_native_profile: bool,
    },
    DetectedProfile {
        profile: NativeAgentProfile,
    },
    DetectedHarness,
}

/// The canonical daemon-owned representation of a launchable agent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Agent {
    /// Public selector for the logical agent.
    pub(crate) slug: String,

    pub(crate) harness: Harness,
    pub(crate) use_criteria: String,
    pub(crate) available_since: u64,
    pub(crate) source: AgentSource,
    pub(crate) native_harnesses: Vec<Harness>,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct AgentInventory {
    pub(crate) agents: Vec<Agent>,
    pub(crate) failures: Vec<String>,
}

impl AgentInventory {
    pub(crate) fn build(
        mosaico_home: &Path,
        installed_harnesses: &[Harness],
        catalog: &AgentCatalog,
        workspace: Option<&Path>,
        blacklist: &BTreeSet<String>,
        harness_order: &[Harness],
    ) -> Self {
        let mut inventory = Self::default();
        let mut capabilities = catalog
            .capabilities(workspace)
            .into_iter()
            .map(|capability| {
                let mut profiles = capability.profiles;
                profiles.retain(|profile| installed_harnesses.contains(&profile.harness));
                profiles.sort_by_key(|profile| {
                    let harness = profile.harness;
                    let priority = harness_order.iter().position(|choice| *choice == harness);
                    (priority.unwrap_or(harness_order.len()), harness.as_str())
                });
                (capability.slug, profiles)
            })
            .collect::<BTreeMap<_, _>>();

        for agent in crate::identity::keystore_entries(mosaico_home) {
            let harness = Harness::from_str(&agent.harness);
            let profiles = capabilities
                .remove(&agent.slug)
                .or_else(|| {
                    let native_slug = capabilities
                        .keys()
                        .find(|slug| crate::slug::slugify(slug) == agent.slug)?
                        .clone();
                    capabilities.remove(&native_slug)
                })
                .unwrap_or_default();
            let mut profiles = profiles;
            if profiles.is_empty() && agent.require_native_profile {
                let pi_slug = format!("{}-pi", agent.slug);
                if capabilities.get(&pi_slug).is_some_and(|profiles| {
                    profiles
                        .iter()
                        .all(|profile| profile.harness == Harness::Pi)
                }) {
                    profiles = capabilities.remove(&pi_slug).unwrap_or_default();
                }
            }
            let native_harnesses = profiles.iter().map(|profile| profile.harness).collect();
            let native_profile = profiles
                .into_iter()
                .find(|profile| profile.harness == harness);
            let use_criteria = agent
                .byline
                .or_else(|| {
                    native_profile
                        .as_ref()
                        .map(|profile| profile.use_criteria.clone())
                })
                .unwrap_or_default();
            inventory.agents.push(Agent {
                slug: agent.slug,

                harness,
                use_criteria,
                available_since: agent.created_at,
                source: AgentSource::Durable {
                    pubkey: agent.pubkey,
                    profile: agent.profile,
                    preset: agent.preset,
                    per_session_key: agent.per_session_key,
                    native_profile,
                    require_native_profile: agent.require_native_profile,
                },
                native_harnesses,
            });
        }

        for (slug, profiles) in capabilities {
            let native_harnesses = profiles.iter().map(|profile| profile.harness).collect();
            let available_since = profiles
                .iter()
                .map(|profile| profile.modified_at)
                .min()
                .unwrap_or(0);
            let Some(profile) = profiles.into_iter().next() else {
                continue;
            };
            inventory.agents.push(Agent {
                slug,

                harness: profile.harness,
                use_criteria: profile.use_criteria.clone(),
                available_since,
                source: AgentSource::DetectedProfile { profile },
                native_harnesses,
            });
        }
        inventory.add_generic_agents(installed_harnesses);
        if !blacklist.is_empty() {
            inventory
                .agents
                .retain(|agent| !blacklist.contains(&agent.slug));
        }
        inventory.agents.sort_by(|a, b| a.slug.cmp(&b.slug));
        inventory.failures.sort();
        inventory.failures.dedup();
        inventory
    }

    pub(crate) fn find(&self, slug: &str) -> Option<&Agent> {
        self.agents.iter().find(|agent| agent.slug == slug)
    }

    pub(crate) fn durable_agent_for_pubkey(&self, pubkey: &str) -> Option<&Agent> {
        self.agents.iter().find(|agent| {
            matches!(
                &agent.source,
                AgentSource::Durable {
                    pubkey: Some(configured),
                    ..
                } if configured == pubkey
            )
        })
    }

    fn add_generic_agents(&mut self, installed: &[Harness]) {
        for harness in installed {
            let slug = harness.agent_slug();
            if self.agents.iter().any(|agent| agent.slug == slug) {
                continue;
            }
            self.agents.push(Agent {
                slug: slug.to_string(),

                harness: *harness,
                use_criteria: String::new(),
                available_since: 0,
                source: AgentSource::DetectedHarness,
                native_harnesses: Vec::new(),
            });
        }
    }
}

#[cfg(test)]
#[path = "agent_inventory/tests.rs"]
mod tests;
