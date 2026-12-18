//! Daemon-owned session orchestration: admission, launch/resume, and inbox
//! doorbell delivery. Transport primitives live in `crate::session_host`.

mod admission;
mod delivery;
mod launch;

pub(crate) use delivery::{
    deliver_spawn_prompt, inject_pending_messages_pty, render_inbox_rows, ring_doorbells,
};
pub(crate) use launch::{
    adopt_native_session, resume_agent, resume_agent_in_channel, spawn_agent,
    spawn_dispatched_ephemeral_agent, spawn_ephemeral_agent, spawn_ephemeral_agent_for_pubkey,
    LaunchIntent, ResumeRequest, SpawnRequest, UnknownAgent,
};

#[cfg(test)]
#[path = "session_ops/tests.rs"]
mod session_ops_tests;
