use super::*;
use std::collections::BTreeMap;

impl Store {
    /// Aggregate sessions whose latest activity falls inside the caller's
    /// rolling window. The canonical agent slug intentionally folds unresolved
    /// profile combinations back onto the profile they would launch.
    pub fn agent_usage_since(&self, since: u64) -> Result<Vec<AgentUsage>> {
        Ok(self.read_mem(|mem| {
            let mut by_slug: BTreeMap<String, (u64, u64)> = BTreeMap::new();
            for session in mem.sessions.values() {
                if session.agent_slug.is_empty() {
                    continue;
                }
                let latest = session.created_at.max(session.last_seen);
                let entry = by_slug.entry(session.agent_slug.clone()).or_insert((0, 0));
                if latest >= since {
                    entry.0 += 1;
                }
                entry.1 = entry.1.max(latest);
            }
            by_slug
                .into_iter()
                .map(|(agent_slug, (recent_uses, last_used))| AgentUsage {
                    agent_slug,
                    recent_uses,
                    last_used,
                })
                .collect()
        }))
    }
}
