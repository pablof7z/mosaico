//! Portable PTY supervisor and client surface for reattachable agent sessions.

mod client;
mod diagnostic;
mod exit_record;
mod launch;
mod meta;
mod presentation;
mod reap;
mod rpc;
mod supervisor;

pub use client::{
    attach, attach_stream, inject, is_live, kill, list, resize, AttachStream, InjectOutcome,
};
pub(crate) use exit_record::{
    persist as persist_exit_report, read_all as read_exit_reports, read_one as read_exit_report,
    remove as remove_exit_report, SupervisorExitReport,
};
pub(crate) use launch::new_endpoint_id;
pub use launch::{spawn_session, SpawnSessionArgs, SupervisorReaper};
pub use meta::{
    endpoint_socket, read_all_metadata, read_metadata, resolve_socket, session_dir, session_socket,
    write_metadata, LaunchMetadata,
};
pub(crate) use meta::{owned_supervisor_state, remove_metadata_if_instance, OwnedSupervisorState};
pub(crate) use presentation::{
    kill_if_headless_at, presentation_observation, ConditionalKillOutcome, PresentationSnapshot,
    PresentationUnavailable, SupervisorWatchEvent,
};
pub use reap::{
    reap_home_supervisors, reap_sessions_on_stop_enabled, ReapReport, REAP_SESSIONS_ON_STOP_ENV,
};
pub use supervisor::{run_supervisor, SupervisorArgs};

/// Explicit destructive executor used only by the daemon's termination
/// authority after it has classified the caller's intent.
pub(crate) fn terminate_explicit_owned_supervisor(endpoint_id: &str) -> anyhow::Result<bool> {
    meta::terminate_owned_supervisor(endpoint_id)
}

/// Destructive executor for a tracked runtime generation. Refuse to act when
/// endpoint reuse has replaced the supervisor process bound to that generation.
pub(crate) fn terminate_explicit_owned_supervisor_instance(
    endpoint_id: &str,
    expected_supervisor_pid: u32,
) -> anyhow::Result<bool> {
    meta::terminate_owned_supervisor_instance(endpoint_id, expected_supervisor_pid)
}
