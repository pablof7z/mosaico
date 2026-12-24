//! Humble SQLite applier for [`super::ops::PersistOp`].
//!
//! Contains zero domain branching: every op is an exact row-level upsert or
//! delete computed by [`crate::state::memory::MemoryState`].

use super::ops::PersistOp;
use anyhow::Result;
use rusqlite::{params, Transaction};

pub(super) fn apply_op(tx: &Transaction<'_>, op: &PersistOp) -> Result<()> {
    match op {
        PersistOp::UpsertSession(s) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO sessions (
                    pubkey, runtime_generation, agent_slug, work_root, readiness_parent,
                    observed_harness, claimed_harness, admitted_preset, admitted_transport,
                    endpoint_provenance, child_pid, runtime_state, presentation_state,
                    work_state, recovery_state, lifecycle_epoch, attachment_epoch,
                    idle_since, idle_deadline, stopped_at, stop_reason, sleep_armed, turn_count,
                    busy_seconds, created_at, last_seen, turn_started_at, seen_cursor,
                    title, state_changed_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                    ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30
                ) ON CONFLICT(pubkey) DO UPDATE SET
                    runtime_generation=excluded.runtime_generation,
                    agent_slug=excluded.agent_slug,
                    work_root=excluded.work_root,
                    readiness_parent=excluded.readiness_parent,
                    observed_harness=excluded.observed_harness,
                    claimed_harness=excluded.claimed_harness,
                    admitted_preset=excluded.admitted_preset,
                    admitted_transport=excluded.admitted_transport,
                    endpoint_provenance=excluded.endpoint_provenance,
                    child_pid=excluded.child_pid,
                    runtime_state=excluded.runtime_state,
                    presentation_state=excluded.presentation_state,
                    work_state=excluded.work_state,
                    recovery_state=excluded.recovery_state,
                    lifecycle_epoch=excluded.lifecycle_epoch,
                    attachment_epoch=excluded.attachment_epoch,
                    idle_since=excluded.idle_since,
                    idle_deadline=excluded.idle_deadline,
                    stopped_at=excluded.stopped_at,
                    stop_reason=excluded.stop_reason,
                    sleep_armed=excluded.sleep_armed,
                    turn_count=excluded.turn_count,
                    busy_seconds=excluded.busy_seconds,
                    created_at=excluded.created_at,
                    last_seen=excluded.last_seen,
                    turn_started_at=excluded.turn_started_at,
                    seen_cursor=excluded.seen_cursor,
                    title=excluded.title,
                    state_changed_at=excluded.state_changed_at",
            )?;
            stmt.execute(params![
                s.pubkey,
                s.runtime_generation,
                s.agent_slug,
                s.work_root,
                s.readiness_parent,
                s.observed_harness,
                s.claimed_harness,
                s.admitted_preset,
                s.admitted_transport,
                s.endpoint_provenance,
                s.child_pid,
                s.runtime_state.as_str(),
                s.presentation_state.as_str(),
                s.work_state.as_str(),
                s.recovery_state.as_str(),
                s.lifecycle_epoch,
                s.attachment_epoch,
                s.idle_since,
                s.idle_deadline,
                s.stopped_at,
                s.stop_reason.map(|r| r.as_str()),
                i64::from(s.sleep_armed),
                s.turn_count,
                s.busy_seconds,
                s.created_at,
                s.last_seen,
                s.turn_started_at,
                s.seen_cursor,
                s.title,
                s.state_changed_at,
            ])?;
        }
        PersistOp::UpsertSessionWakeup(w) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO session_wakeups
                     (pubkey, armed_generation, wake_at, message, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(pubkey) DO UPDATE SET
                     armed_generation=excluded.armed_generation,
                     wake_at=excluded.wake_at,
                     message=excluded.message,
                     created_at=excluded.created_at",
            )?;
            stmt.execute(params![
                w.pubkey,
                w.armed_generation,
                w.wake_at,
                w.message,
                w.created_at
            ])?;
        }
        PersistOp::DeleteSessionWakeup(pubkey) => {
            let mut stmt = tx.prepare_cached("DELETE FROM session_wakeups WHERE pubkey=?1")?;
            stmt.execute(params![pubkey])?;
        }
        PersistOp::TouchSessions(deltas) => {
            let mut touch_sess =
                tx.prepare_cached("UPDATE sessions SET last_seen=?2 WHERE pubkey=?1")?;
            let mut touch_lease = tx.prepare_cached(
                "UPDATE handle_leases SET last_active_at=?2 WHERE handle=?1 AND live=1",
            )?;
            for delta in deltas {
                touch_sess.execute(params![delta.pubkey, delta.last_seen])?;
                if let Some(handle) = &delta.live_handle {
                    touch_lease.execute(params![handle, delta.last_seen])?;
                }
            }
        }
        PersistOp::InsertSessionNotice {
            pubkey,
            runtime_generation,
            code,
            shown_at,
        } => {
            let mut stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO session_notice (pubkey, runtime_generation, code, shown_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            stmt.execute(params![pubkey, runtime_generation, code, shown_at])?;
        }
        PersistOp::UpsertProfileRetirement(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO profile_retirements (pubkey, due_at, attempts)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(pubkey) DO UPDATE SET
                     due_at=excluded.due_at,
                     attempts=excluded.attempts",
            )?;
            stmt.execute(params![r.pubkey, r.due_at, r.attempts])?;
        }
        PersistOp::DeleteProfileRetirement(pubkey) => {
            let mut stmt = tx.prepare_cached("DELETE FROM profile_retirements WHERE pubkey=?1")?;
            stmt.execute(params![pubkey])?;
        }
        PersistOp::ResetProfileRetirementBackoff => {
            let mut stmt =
                tx.prepare_cached("UPDATE profile_retirements SET due_at=0, attempts=0")?;
            stmt.execute([])?;
        }
        PersistOp::UpsertMcpActorAlias(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO mcp_actor_aliases (actor_key, actor_kind, pubkey, created_at, last_seen)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(actor_key) DO UPDATE SET
                     actor_kind=excluded.actor_kind,
                     pubkey=excluded.pubkey,
                     created_at=excluded.created_at,
                     last_seen=excluded.last_seen",
            )?;
            stmt.execute(params![
                r.actor_key,
                r.actor_kind,
                r.pubkey,
                r.created_at,
                r.last_seen
            ])?;
        }
        PersistOp::UpsertSessionChannel(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO session_channels (pubkey, channel_h, joined_at, joined_event_seq)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(pubkey, channel_h) DO UPDATE SET
                     joined_at=excluded.joined_at,
                     joined_event_seq=excluded.joined_event_seq",
            )?;
            stmt.execute(params![
                r.pubkey,
                r.channel_h,
                r.joined_at,
                r.joined_event_seq
            ])?;
        }
        PersistOp::DeleteSessionChannel { pubkey, channel_h } => {
            let mut stmt =
                tx.prepare_cached("DELETE FROM session_channels WHERE pubkey=?1 AND channel_h=?2")?;
            stmt.execute(params![pubkey, channel_h])?;
        }
        PersistOp::DeleteSessionChannelsForPubkey(pubkey) => {
            let mut stmt = tx.prepare_cached("DELETE FROM session_channels WHERE pubkey=?1")?;
            stmt.execute(params![pubkey])?;
        }
        PersistOp::DeleteSessionChannelsForChannel(channel_h) => {
            let mut stmt = tx.prepare_cached("DELETE FROM session_channels WHERE channel_h=?1")?;
            stmt.execute(params![channel_h])?;
        }
        PersistOp::InsertEventArrival { sequence, event_id } => {
            let mut stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO event_arrivals (sequence, event_id) VALUES (?1, ?2)",
            )?;
            stmt.execute(params![sequence, event_id])?;
        }
        PersistOp::DeleteEventArrivals(seqs) => {
            let mut stmt = tx.prepare_cached("DELETE FROM event_arrivals WHERE sequence=?1")?;
            for seq in seqs {
                stmt.execute(params![seq])?;
            }
        }
        PersistOp::InsertMessageAttachment {
            event_id,
            directory,
        } => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO message_attachments (event_id, directory)
                 VALUES (?1, ?2)
                 ON CONFLICT(event_id) DO NOTHING",
            )?;
            stmt.execute(params![event_id, directory])?;
        }
        PersistOp::UpsertSessionStanding(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO session_standing (
                    pubkey, channel_h, state, standing_epoch, session_lifecycle_epoch, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT(pubkey, channel_h) DO UPDATE SET
                    state=excluded.state,
                    standing_epoch=excluded.standing_epoch,
                    session_lifecycle_epoch=excluded.session_lifecycle_epoch,
                    updated_at=excluded.updated_at",
            )?;
            stmt.execute(params![
                r.pubkey,
                r.channel_h,
                r.state.as_str(),
                r.standing_epoch,
                r.session_lifecycle_epoch,
                r.updated_at
            ])?;
        }
        PersistOp::DeleteSessionStandingForChannel(channel_h) => {
            let mut stmt = tx.prepare_cached("DELETE FROM session_standing WHERE channel_h=?1")?;
            stmt.execute(params![channel_h])?;
        }
        PersistOp::UpsertSessionLocator(l) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO session_locators (
                    harness, locator_kind, locator_value, pubkey, runtime_generation, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT(harness, locator_kind, locator_value) DO UPDATE SET
                    pubkey=excluded.pubkey,
                    runtime_generation=excluded.runtime_generation,
                    created_at=excluded.created_at",
            )?;
            stmt.execute(params![
                l.harness,
                l.locator_kind,
                l.locator_value,
                l.pubkey,
                l.runtime_generation,
                l.created_at
            ])?;
        }
        PersistOp::DeleteSessionLocator {
            harness,
            locator_kind,
            locator_value,
        } => {
            let mut stmt = tx.prepare_cached(
                "DELETE FROM session_locators
                 WHERE harness=?1 AND locator_kind=?2 AND locator_value=?3",
            )?;
            stmt.execute(params![harness, locator_kind, locator_value])?;
        }
        PersistOp::DeleteSessionLocatorsForPubkey(pubkey) => {
            let mut stmt = tx.prepare_cached("DELETE FROM session_locators WHERE pubkey=?1")?;
            stmt.execute(params![pubkey])?;
        }
        PersistOp::InsertSessionSigner {
            pubkey,
            signer_salt,
        } => {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO session_signers (pubkey, signer_salt) VALUES (?1, ?2)",
            )?;
            stmt.execute(params![pubkey, signer_salt])?;
        }
        PersistOp::DeleteSessionSigner(pubkey) => {
            let mut stmt = tx.prepare_cached("DELETE FROM session_signers WHERE pubkey=?1")?;
            stmt.execute(params![pubkey])?;
        }
        PersistOp::UpsertHandleLease(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO handle_leases (
                    handle, pubkey, agent_slug, leased_at, last_active_at, live
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT(handle) DO UPDATE SET
                    pubkey=excluded.pubkey,
                    agent_slug=excluded.agent_slug,
                    leased_at=excluded.leased_at,
                    last_active_at=excluded.last_active_at,
                    live=excluded.live",
            )?;
            stmt.execute(params![
                r.handle,
                r.pubkey,
                r.agent_slug,
                r.leased_at,
                r.last_active_at,
                i64::from(r.live)
            ])?;
        }
        PersistOp::DeleteHandleLease(handle) => {
            let mut stmt = tx.prepare_cached("DELETE FROM handle_leases WHERE handle=?1")?;
            stmt.execute(params![handle])?;
        }
        PersistOp::UpsertInbox(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO inbox (
                    event_id, target_pubkey, state, from_pubkey, channel_h,
                    body, created_at, delivered_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                ON CONFLICT(event_id, target_pubkey) DO UPDATE SET
                    state=excluded.state,
                    from_pubkey=excluded.from_pubkey,
                    channel_h=excluded.channel_h,
                    body=excluded.body,
                    created_at=excluded.created_at,
                    delivered_at=excluded.delivered_at",
            )?;
            stmt.execute(params![
                r.event_id,
                r.target_pubkey,
                r.state,
                r.from_pubkey,
                r.channel_h,
                r.body,
                r.created_at,
                r.delivered_at
            ])?;
        }
        PersistOp::DeleteInbox {
            event_id,
            target_pubkey,
        } => {
            let mut stmt =
                tx.prepare_cached("DELETE FROM inbox WHERE event_id=?1 AND target_pubkey=?2")?;
            stmt.execute(params![event_id, target_pubkey])?;
        }
        PersistOp::UpsertEventClaim(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO event_claims (
                    event_id, claim_key, state, from_pubkey, channel_h, body,
                    created_at, updated_at, attempts, retry_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                ON CONFLICT(event_id, claim_key) DO UPDATE SET
                    state=excluded.state,
                    from_pubkey=excluded.from_pubkey,
                    channel_h=excluded.channel_h,
                    body=excluded.body,
                    created_at=excluded.created_at,
                    updated_at=excluded.updated_at,
                    attempts=excluded.attempts,
                    retry_at=excluded.retry_at",
            )?;
            stmt.execute(params![
                r.event_id,
                r.claim_key,
                r.state,
                r.from_pubkey,
                r.channel_h,
                r.body,
                r.created_at,
                r.updated_at,
                r.attempts,
                r.retry_at
            ])?;
        }
        PersistOp::DeleteEventClaim {
            event_id,
            claim_key,
        } => {
            let mut stmt =
                tx.prepare_cached("DELETE FROM event_claims WHERE event_id=?1 AND claim_key=?2")?;
            stmt.execute(params![event_id, claim_key])?;
        }
        PersistOp::UpsertWorkspaceRoot(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO workspace_roots (channel_h, abs_path, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(channel_h) DO UPDATE SET
                     abs_path=excluded.abs_path,
                     updated_at=excluded.updated_at",
            )?;
            stmt.execute(params![r.channel_h, r.abs_path, r.updated_at])?;
        }
        PersistOp::DeleteWorkspaceRoot(channel_h) => {
            let mut stmt = tx.prepare_cached("DELETE FROM workspace_roots WHERE channel_h=?1")?;
            stmt.execute(params![channel_h])?;
        }
        PersistOp::UpsertChannelResolutionIntent(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO channel_resolution_intents (parent, name, channel_h, created_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(parent, name) DO UPDATE SET
                     channel_h=excluded.channel_h,
                     created_at=excluded.created_at",
            )?;
            stmt.execute(params![r.parent, r.name, r.channel_h, r.created_at])?;
        }
        PersistOp::DeleteChannelResolutionIntentsForChannel(channel_h) => {
            let mut stmt =
                tx.prepare_cached("DELETE FROM channel_resolution_intents WHERE channel_h=?1")?;
            stmt.execute(params![channel_h])?;
        }
        PersistOp::InsertChannelReadinessAttempt(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO channel_readiness_attempts (
                    id, channel_h, expect_member, parent_hint, name,
                    source, outcome, reason, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            stmt.execute(params![
                r.id,
                r.channel_h,
                r.expect_member,
                r.parent_hint,
                r.name,
                r.source,
                r.outcome,
                r.reason,
                r.created_at
            ])?;
        }
        PersistOp::DeleteChannelReadinessAttempts(ids) => {
            let mut stmt =
                tx.prepare_cached("DELETE FROM channel_readiness_attempts WHERE id=?1")?;
            for id in ids {
                stmt.execute(params![id])?;
            }
        }
        PersistOp::UpsertNativeTurnAttempt(r) => {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO native_turn_attempts (
                    id, pubkey, runtime_generation, delivery_kind, delivery_event_id,
                    native_thread_id, native_turn_id, outcome, error_message, error_details,
                    started_at, finished_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                ON CONFLICT(id) DO UPDATE SET
                    native_turn_id=excluded.native_turn_id,
                    outcome=excluded.outcome,
                    error_message=excluded.error_message,
                    error_details=excluded.error_details,
                    finished_at=excluded.finished_at",
            )?;
            stmt.execute(params![
                r.id,
                r.pubkey,
                r.runtime_generation,
                r.delivery_kind.as_str(),
                r.delivery_event_id,
                r.native_thread_id,
                r.native_turn_id,
                r.outcome.as_str(),
                r.error_message,
                r.error_details,
                r.started_at,
                r.finished_at
            ])?;
        }
        PersistOp::DeleteNativeTurnAttempts(ids) => {
            let mut stmt = tx.prepare_cached("DELETE FROM native_turn_attempts WHERE id=?1")?;
            for id in ids {
                stmt.execute(params![id])?;
            }
        }
    }
    Ok(())
}
