//! Durable correlation between redacted remote MCP callers and local sessions.

use super::memory::{McpActorAliasRow, SessionChannelRow};
use super::persist::ops::PersistOp;
use super::*;

impl Store {
    pub(crate) fn is_mcp_actor_pubkey(&self, pubkey: &str) -> Result<bool> {
        Ok(self.read_mem(|mem| mem.mcp_actor_by_pubkey.contains_key(pubkey)))
    }

    pub(crate) fn mcp_actor_pubkey(&self, actor_key: &str) -> Result<Option<String>> {
        Ok(self.read_mem(|mem| {
            mem.mcp_actor_aliases
                .get(actor_key)
                .map(|row| row.pubkey.clone())
        }))
    }

    pub(crate) fn bind_mcp_actor(
        &self,
        actor_key: &str,
        actor_kind: &str,
        pubkey: &str,
        now: u64,
    ) -> Result<()> {
        anyhow::ensure!(
            matches!(actor_kind, "openai" | "grok"),
            "invalid MCP actor kind {actor_kind:?}"
        );
        self.write_mem(|mem, ops| {
            if let Some(existing) = mem.mcp_actor_aliases.get_mut(actor_key) {
                anyhow::ensure!(
                    existing.actor_kind == actor_kind && existing.pubkey == pubkey,
                    "MCP actor identity changed for {actor_key}"
                );
                existing.last_seen = now;
                ops.push(PersistOp::UpsertMcpActorAlias(existing.clone()));
                return Ok(());
            }
            if let Some(existing_key) = mem.mcp_actor_by_pubkey.get(pubkey) {
                anyhow::bail!("MCP actor pubkey {pubkey} is already bound to {existing_key}");
            }
            let row = McpActorAliasRow {
                actor_key: actor_key.to_string(),
                actor_kind: actor_kind.to_string(),
                pubkey: pubkey.to_string(),
                created_at: now,
                last_seen: now,
            };
            mem.mcp_actor_by_pubkey
                .insert(pubkey.to_string(), actor_key.to_string());
            mem.mcp_actor_aliases
                .insert(actor_key.to_string(), row.clone());
            ops.push(PersistOp::UpsertMcpActorAlias(row));
            Ok(())
        })
    }

    pub(crate) fn reserve_mcp_actor_session(
        &self,
        pubkey: &str,
        agent_slug: &str,
        channel: &str,
        now: u64,
    ) -> Result<()> {
        let idle_deadline = now.saturating_add(HEADLESS_IDLE_TIMEOUT_SECS);
        self.write_mem(|mem, ops| {
            anyhow::ensure!(
                !mem.sessions.contains_key(pubkey),
                "MCP actor session {pubkey} already exists"
            );
            let session = Session {
                pubkey: pubkey.to_string(),
                runtime_generation: 1,
                agent_slug: agent_slug.to_string(),
                work_root: channel.to_string(),
                readiness_parent: String::new(),
                observed_harness: String::new(),
                claimed_harness: String::new(),
                admitted_preset: String::new(),
                admitted_transport: String::new(),
                endpoint_provenance: String::new(),
                child_pid: None,
                runtime_state: RuntimeState::Running,
                presentation_state: PresentationState::Headless,
                work_state: WorkState::Idle,
                recovery_state: RecoveryState::Ready,
                lifecycle_epoch: 1,
                attachment_epoch: 0,
                idle_since: now,
                idle_deadline,
                stopped_at: 0,
                stop_reason: None,
                sleep_armed: false,
                turn_count: 0,
                busy_seconds: 0,
                created_at: now,
                last_seen: now,
                turn_started_at: 0,
                seen_cursor: 0,
                title: String::new(),
                state_changed_at: 0,
            };
            mem.sessions.insert(pubkey.to_string(), session.clone());
            ops.push(PersistOp::UpsertSession(session));

            let key = (pubkey.to_string(), channel.to_string());
            if !mem.session_channels.contains_key(&key) {
                let row = SessionChannelRow {
                    pubkey: pubkey.to_string(),
                    channel_h: channel.to_string(),
                    joined_at: now,
                    joined_event_seq: mem.latest_arrival_sequence(),
                };
                mem.insert_session_channel(row.clone());
                ops.push(PersistOp::UpsertSessionChannel(row));
            }
            Ok(())
        })
    }

    pub(crate) fn activate_mcp_actor(&self, actor_key: &str, pubkey: &str, now: u64) -> Result<()> {
        let idle_deadline = now.saturating_add(HEADLESS_IDLE_TIMEOUT_SECS);
        self.write_mem(|mem, ops| {
            let session = mem
                .sessions
                .get_mut(pubkey)
                .ok_or_else(|| anyhow::anyhow!("MCP actor session {pubkey} not found"))?;
            anyhow::ensure!(
                session.runtime_state != RuntimeState::Stopping,
                "MCP actor is currently stopping; retry the call"
            );
            anyhow::ensure!(
                session.recovery_state != RecoveryState::Revoked,
                "MCP actor recovery is revoked"
            );
            if session.runtime_state == RuntimeState::Stopped {
                session.runtime_generation = session.runtime_generation.saturating_add(1);
                session.lifecycle_epoch = session.lifecycle_epoch.saturating_add(1);
            }
            session.runtime_state = RuntimeState::Running;
            session.presentation_state = PresentationState::Headless;
            session.work_state = WorkState::Idle;
            session.idle_since = now;
            session.idle_deadline = idle_deadline;
            session.stopped_at = 0;
            session.stop_reason = None;
            session.last_seen = now;
            session.state_changed_at = now;
            let updated_session = session.clone();
            mem.dirty_last_seen.remove(pubkey);
            ops.push(PersistOp::UpsertSession(updated_session));

            if let Some(alias) = mem.mcp_actor_aliases.get_mut(actor_key) {
                alias.last_seen = now;
                ops.push(PersistOp::UpsertMcpActorAlias(alias.clone()));
            }
            if let Some(handle) = mem.handle_by_pubkey.get(pubkey).cloned() {
                if let Some(lease) = mem.handle_leases.get_mut(&handle) {
                    lease.live = true;
                    lease.last_active_at = now;
                    ops.push(PersistOp::UpsertHandleLease(lease.clone()));
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_alias_is_stable_and_never_rebinds() {
        let store = Store::open_memory().unwrap();
        store
            .reserve_handle_for_pubkey("pk-one", "mcp-openai", None, 1)
            .unwrap();
        store
            .reserve_mcp_actor_session("pk-one", "mcp-openai", "mosaico", 1)
            .unwrap();
        store
            .bind_mcp_actor("mcp1_redacted", "openai", "pk-one", 1)
            .unwrap();
        store
            .bind_mcp_actor("mcp1_redacted", "openai", "pk-one", 2)
            .unwrap();
        assert_eq!(
            store.mcp_actor_pubkey("mcp1_redacted").unwrap().as_deref(),
            Some("pk-one")
        );
        assert!(store.is_mcp_actor_pubkey("pk-one").unwrap());
        let session = store.get_session("pk-one").unwrap().unwrap();
        assert_eq!(session.idle_deadline, 1 + HEADLESS_IDLE_TIMEOUT_SECS);
        assert!(store
            .mark_runtime_stopped("pk-one", StopReason::IdleEvicted, 3)
            .unwrap());
        store
            .activate_mcp_actor("mcp1_redacted", "pk-one", 4)
            .unwrap();
        let reactivated = store.get_session("pk-one").unwrap().unwrap();
        assert_eq!(reactivated.runtime_state, RuntimeState::Running);
        assert_eq!(reactivated.runtime_generation, 2);
        assert_eq!(reactivated.idle_deadline, 4 + HEADLESS_IDLE_TIMEOUT_SECS);
        assert!(store
            .mark_runtime_stopped("pk-one", StopReason::IdleEvicted, 5)
            .unwrap());
        assert!(store
            .revoke_session_recovery_if_generation("pk-one", 2)
            .unwrap());
        assert!(store
            .activate_mcp_actor("mcp1_redacted", "pk-one", 6)
            .is_err());
        assert!(store
            .bind_mcp_actor("mcp1_redacted", "openai", "pk-two", 3)
            .is_err());
    }
}
