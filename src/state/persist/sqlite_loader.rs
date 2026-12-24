//! One-shot startup hydration from SQLite into [`crate::state::memory::MemoryState`].

use crate::state::memory::{
    ChannelResolutionIntentRow, EventClaimRow, HandleLeaseRow, InboxEntry, McpActorAliasRow,
    MemoryState, ProfileRetirementRow, SessionChannelRow,
};
use crate::state::{
    ChannelReadinessAttempt, NativeTurnAttempt, NativeTurnDeliveryKind, NativeTurnOutcome,
    PresentationState, RecoveryState, RuntimeState, Session, SessionLocator, SessionStanding,
    SessionWakeup, StandingState, StopReason, WorkState, WorkspaceBinding,
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};

pub(in crate::state) fn load_all(conn: &Connection) -> Result<MemoryState> {
    let mut state = MemoryState::new();
    load_sessions(conn, &mut state)?;
    load_session_wakeups(conn, &mut state)?;
    load_session_notices(conn, &mut state)?;
    load_profile_retirements(conn, &mut state)?;
    load_mcp_actor_aliases(conn, &mut state)?;
    load_session_channels(conn, &mut state)?;
    load_event_arrivals(conn, &mut state)?;
    load_message_attachments(conn, &mut state)?;
    load_session_standing(conn, &mut state)?;
    load_session_locators(conn, &mut state)?;
    load_session_signers(conn, &mut state)?;
    load_handle_leases(conn, &mut state)?;
    load_inbox(conn, &mut state)?;
    load_event_claims(conn, &mut state)?;
    load_workspace_roots(conn, &mut state)?;
    load_channel_resolution_intents(conn, &mut state)?;
    load_channel_readiness_attempts(conn, &mut state)?;
    load_native_turn_attempts(conn, &mut state)?;
    Ok(state)
}

fn sqlite_sequence_high_water(conn: &Connection, table: &str) -> Result<i64> {
    let seq: Option<i64> = conn
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name=?1",
            [table],
            |r| r.get(0),
        )
        .optional()
        .unwrap_or(None);
    Ok(seq.unwrap_or(0))
}

fn load_sessions(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT pubkey, runtime_generation, agent_slug, work_root, readiness_parent,
                observed_harness, claimed_harness, admitted_preset, admitted_transport,
                endpoint_provenance, child_pid, runtime_state, presentation_state,
                work_state, recovery_state, lifecycle_epoch, attachment_epoch,
                idle_since, idle_deadline, stopped_at, stop_reason, sleep_armed, turn_count,
                busy_seconds, created_at, last_seen, turn_started_at, seen_cursor,
                title, state_changed_at
         FROM sessions",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let runtime_raw: String = row.get(11)?;
        let pres_raw: String = row.get(12)?;
        let work_raw: String = row.get(13)?;
        let rec_raw: String = row.get(14)?;
        let stop_raw: Option<String> = row.get(20)?;
        let session = Session {
            pubkey: row.get(0)?,
            runtime_generation: row.get(1)?,
            agent_slug: row.get(2)?,
            work_root: row.get(3)?,
            readiness_parent: row.get(4)?,
            observed_harness: row.get(5)?,
            claimed_harness: row.get(6)?,
            admitted_preset: row.get(7)?,
            admitted_transport: row.get(8)?,
            endpoint_provenance: row.get(9)?,
            child_pid: row.get(10)?,
            runtime_state: RuntimeState::parse(&runtime_raw)?,
            presentation_state: PresentationState::parse(&pres_raw)?,
            work_state: WorkState::parse(&work_raw)?,
            recovery_state: RecoveryState::parse(&rec_raw)?,
            lifecycle_epoch: row.get(15)?,
            attachment_epoch: row.get(16)?,
            idle_since: row.get(17)?,
            idle_deadline: row.get(18)?,
            stopped_at: row.get(19)?,
            stop_reason: stop_raw.as_deref().map(StopReason::parse).transpose()?,
            sleep_armed: row.get::<_, i64>(21)? != 0,
            turn_count: row.get(22)?,
            busy_seconds: row.get(23)?,
            created_at: row.get(24)?,
            last_seen: row.get(25)?,
            turn_started_at: row.get(26)?,
            seen_cursor: row.get(27)?,
            title: row.get(28)?,
            state_changed_at: row.get(29)?,
        };
        state.sessions.insert(session.pubkey.clone(), session);
    }
    Ok(())
}

fn load_session_wakeups(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT pubkey, armed_generation, wake_at, message, created_at FROM session_wakeups",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let wakeup = SessionWakeup {
            pubkey: row.get(0)?,
            armed_generation: row.get(1)?,
            wake_at: row.get(2)?,
            message: row.get(3)?,
            created_at: row.get(4)?,
        };
        state.session_wakeups.insert(wakeup.pubkey.clone(), wakeup);
    }
    Ok(())
}

fn load_session_notices(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt =
        conn.prepare("SELECT pubkey, runtime_generation, code, shown_at FROM session_notice")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        state
            .session_notices
            .insert((row.get(0)?, row.get(1)?, row.get(2)?), row.get(3)?);
    }
    Ok(())
}

fn load_profile_retirements(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare("SELECT pubkey, due_at, attempts FROM profile_retirements")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let entry = ProfileRetirementRow {
            pubkey: row.get(0)?,
            due_at: row.get(1)?,
            attempts: row.get(2)?,
        };
        state
            .profile_retirements
            .insert(entry.pubkey.clone(), entry);
    }
    Ok(())
}

fn load_mcp_actor_aliases(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT actor_key, actor_kind, pubkey, created_at, last_seen FROM mcp_actor_aliases",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let entry = McpActorAliasRow {
            actor_key: row.get(0)?,
            actor_kind: row.get(1)?,
            pubkey: row.get(2)?,
            created_at: row.get(3)?,
            last_seen: row.get(4)?,
        };
        state
            .mcp_actor_by_pubkey
            .insert(entry.pubkey.clone(), entry.actor_key.clone());
        state
            .mcp_actor_aliases
            .insert(entry.actor_key.clone(), entry);
    }
    Ok(())
}

fn load_session_channels(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn
        .prepare("SELECT pubkey, channel_h, joined_at, joined_event_seq FROM session_channels")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        state.insert_session_channel(SessionChannelRow {
            pubkey: row.get(0)?,
            channel_h: row.get(1)?,
            joined_at: row.get(2)?,
            joined_event_seq: row.get(3)?,
        });
    }
    Ok(())
}

fn load_event_arrivals(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare("SELECT sequence, event_id FROM event_arrivals")?;
    let mut rows = stmt.query([])?;
    let mut max_seq = 0i64;
    while let Some(row) = rows.next()? {
        let seq: i64 = row.get(0)?;
        let event_id: String = row.get(1)?;
        max_seq = max_seq.max(seq);
        state.arrival_by_event.insert(event_id.clone(), seq);
        state.arrival_by_seq.insert(seq, event_id);
    }
    let hw = max_seq.max(sqlite_sequence_high_water(conn, "event_arrivals")?);
    state.next_arrival_seq = hw + 1;
    Ok(())
}

fn load_message_attachments(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare("SELECT event_id, directory FROM message_attachments")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        state.message_attachments.insert(row.get(0)?, row.get(1)?);
    }
    Ok(())
}

fn load_session_standing(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT pubkey, channel_h, state, standing_epoch, session_lifecycle_epoch, updated_at
         FROM session_standing",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let raw_state: String = row.get(2)?;
        let entry = SessionStanding {
            pubkey: row.get(0)?,
            channel_h: row.get(1)?,
            state: StandingState::parse(&raw_state)?,
            standing_epoch: row.get(3)?,
            session_lifecycle_epoch: row.get(4)?,
            updated_at: row.get(5)?,
        };
        state
            .session_standing
            .insert((entry.pubkey.clone(), entry.channel_h.clone()), entry);
    }
    Ok(())
}

fn load_session_locators(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT harness, locator_kind, locator_value, pubkey, runtime_generation, created_at
         FROM session_locators",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        state.insert_locator(SessionLocator {
            harness: row.get(0)?,
            locator_kind: row.get(1)?,
            locator_value: row.get(2)?,
            pubkey: row.get(3)?,
            runtime_generation: row.get(4)?,
            created_at: row.get(5)?,
        });
    }
    Ok(())
}

fn load_session_signers(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare("SELECT pubkey, signer_salt FROM session_signers")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        state.session_signers.insert(row.get(0)?, row.get(1)?);
    }
    Ok(())
}

fn load_handle_leases(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT handle, pubkey, agent_slug, leased_at, last_active_at, live FROM handle_leases",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let live_int: i64 = row.get(5)?;
        state.insert_handle_lease(HandleLeaseRow {
            handle: row.get(0)?,
            pubkey: row.get(1)?,
            agent_slug: row.get(2)?,
            leased_at: row.get(3)?,
            last_active_at: row.get(4)?,
            live: live_int != 0,
        });
    }
    Ok(())
}

fn load_inbox(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT event_id, target_pubkey, state, from_pubkey, channel_h, body, created_at, delivered_at
         FROM inbox",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        state.insert_inbox(InboxEntry {
            event_id: row.get(0)?,
            target_pubkey: row.get(1)?,
            state: row.get(2)?,
            from_pubkey: row.get(3)?,
            channel_h: row.get(4)?,
            body: row.get(5)?,
            created_at: row.get(6)?,
            delivered_at: row.get(7)?,
        });
    }
    Ok(())
}

fn load_event_claims(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT event_id, claim_key, state, from_pubkey, channel_h, body,
                created_at, updated_at, attempts, retry_at
         FROM event_claims",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let entry = EventClaimRow {
            event_id: row.get(0)?,
            claim_key: row.get(1)?,
            state: row.get(2)?,
            from_pubkey: row.get(3)?,
            channel_h: row.get(4)?,
            body: row.get(5)?,
            created_at: row.get(6)?,
            updated_at: row.get(7)?,
            attempts: row.get(8)?,
            retry_at: row.get(9)?,
        };
        state
            .event_claims
            .insert((entry.event_id.clone(), entry.claim_key.clone()), entry);
    }
    Ok(())
}

fn load_workspace_roots(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare("SELECT channel_h, abs_path, updated_at FROM workspace_roots")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let entry = WorkspaceBinding {
            channel_h: row.get(0)?,
            abs_path: row.get(1)?,
            updated_at: row.get(2)?,
        };
        state.workspace_roots.insert(entry.channel_h.clone(), entry);
    }
    Ok(())
}

fn load_channel_resolution_intents(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt =
        conn.prepare("SELECT parent, name, channel_h, created_at FROM channel_resolution_intents")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let entry = ChannelResolutionIntentRow {
            parent: row.get(0)?,
            name: row.get(1)?,
            channel_h: row.get(2)?,
            created_at: row.get(3)?,
        };
        state
            .channel_resolution_intents
            .insert((entry.parent.clone(), entry.name.clone()), entry);
    }
    Ok(())
}

fn load_channel_readiness_attempts(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id, channel_h, expect_member, parent_hint, name, source, outcome, reason, created_at
         FROM channel_readiness_attempts",
    )?;
    let mut rows = stmt.query([])?;
    let mut max_id = 0i64;
    while let Some(row) = rows.next()? {
        let entry = ChannelReadinessAttempt {
            id: row.get(0)?,
            channel_h: row.get(1)?,
            expect_member: row.get(2)?,
            parent_hint: row.get(3)?,
            name: row.get(4)?,
            source: row.get(5)?,
            outcome: row.get(6)?,
            reason: row.get(7)?,
            created_at: row.get(8)?,
        };
        max_id = max_id.max(entry.id);
        state.channel_readiness_attempts.insert(entry.id, entry);
    }
    let hw = max_id.max(sqlite_sequence_high_water(
        conn,
        "channel_readiness_attempts",
    )?);
    state.next_readiness_attempt_id = hw + 1;
    Ok(())
}

fn load_native_turn_attempts(conn: &Connection, state: &mut MemoryState) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id, pubkey, runtime_generation, delivery_kind, delivery_event_id,
                native_thread_id, native_turn_id, outcome, error_message, error_details,
                started_at, finished_at
         FROM native_turn_attempts",
    )?;
    let mut rows = stmt.query([])?;
    let mut max_id = 0i64;
    while let Some(row) = rows.next()? {
        let kind_raw: String = row.get(3)?;
        let outcome_raw: String = row.get(7)?;
        let entry = NativeTurnAttempt {
            id: row.get(0)?,
            pubkey: row.get(1)?,
            runtime_generation: row.get(2)?,
            delivery_kind: NativeTurnDeliveryKind::parse(&kind_raw)
                .context("loading native_turn_attempts.delivery_kind")?,
            delivery_event_id: row.get(4)?,
            native_thread_id: row.get(5)?,
            native_turn_id: row.get(6)?,
            outcome: NativeTurnOutcome::parse(&outcome_raw)
                .context("loading native_turn_attempts.outcome")?,
            error_message: row.get(8)?,
            error_details: row.get(9)?,
            started_at: row.get(10)?,
            finished_at: row.get(11)?,
        };
        max_id = max_id.max(entry.id);
        state.native_turn_attempts.insert(entry.id, entry);
    }
    let hw = max_id.max(sqlite_sequence_high_water(conn, "native_turn_attempts")?);
    state.next_native_turn_attempt_id = hw + 1;
    Ok(())
}
