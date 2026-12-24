//! Bulk auxiliary read-model snapshot for `operator_sessions` projection.

use super::*;
use std::collections::HashMap;

pub(crate) struct OperatorSessionAux {
    pub(crate) routes: HashMap<String, Vec<String>>,
    pub(crate) handles: HashMap<String, String>,
    pub(crate) native_resumes: HashMap<String, String>,
    pub(crate) latest_attempts: HashMap<String, NativeTurnAttempt>,
    pub(crate) workspace_paths: HashMap<String, String>,
}

impl Store {
    pub(crate) fn load_operator_session_aux(&self) -> Result<OperatorSessionAux> {
        Ok(self.read_mem(|mem| {
            let mut route_rows: Vec<(&str, u64, &str)> = mem
                .session_channels
                .values()
                .map(|r| (r.pubkey.as_str(), r.joined_at, r.channel_h.as_str()))
                .collect();
            route_rows.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(b.2)));
            let mut routes = HashMap::<String, Vec<String>>::new();
            for (pubkey, _, channel_h) in route_rows {
                routes
                    .entry(pubkey.to_string())
                    .or_default()
                    .push(channel_h.to_string());
            }

            let handles = mem
                .handle_by_pubkey
                .iter()
                .map(|(pk, handle)| (pk.clone(), handle.clone()))
                .collect();

            let mut native_resumes = HashMap::<String, String>::new();
            for locator in mem.session_locators.values() {
                if locator.locator_kind == LOCATOR_NATIVE_RESUME {
                    native_resumes.insert(locator.pubkey.clone(), locator.harness.clone());
                }
            }

            let mut latest_attempts = HashMap::<String, NativeTurnAttempt>::new();
            for attempt in mem.native_turn_attempts.values().rev() {
                if attempt.outcome == NativeTurnOutcome::Started {
                    continue;
                }
                if latest_attempts.contains_key(&attempt.pubkey) {
                    continue;
                }
                if mem
                    .sessions
                    .get(&attempt.pubkey)
                    .is_some_and(|s| s.runtime_generation == attempt.runtime_generation)
                {
                    latest_attempts.insert(attempt.pubkey.clone(), attempt.clone());
                }
            }

            let workspace_paths = mem
                .workspace_roots
                .values()
                .map(|binding| (binding.channel_h.clone(), binding.abs_path.clone()))
                .collect();

            OperatorSessionAux {
                routes,
                handles,
                native_resumes,
                latest_attempts,
                workspace_paths,
            }
        }))
    }
}
