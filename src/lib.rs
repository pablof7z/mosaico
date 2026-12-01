//! mosaico — citizenship for your agents.
//!
//! Durable agent identity, awareness, and messaging on a NIP-29 Nostr fabric.

mod agent_about;
pub(crate) mod agent_catalog;
mod agent_count;
pub(crate) mod agent_inventory;
pub(crate) mod agent_xml;
mod asset_hash;
mod attachment;
mod attachment_contract;
mod attachment_receive;
mod channel_about;
mod channel_name;
mod channel_nudge;
mod channel_ref;
pub(crate) mod channel_render;
pub mod command_forensics;
pub mod config;
pub(crate) mod console_style;
mod cross_project_boundary;
pub(crate) mod delivery_seam;
pub mod domain;
mod explain;
mod fabric_context;
mod goose_integration;
mod group_projection;
mod group_snapshot;
pub(crate) mod harness;
pub(crate) mod host_env;
pub mod identity;
pub mod idref;
mod injection;
mod instrument;
pub(crate) mod liveness;
mod logging;
mod nostr_runtime;
mod profile;
mod secret_scrub;
pub(crate) mod session;
pub(crate) mod session_presence;
pub mod session_state;
mod slug;
pub mod util;
pub(crate) mod workspace;

pub mod cli;
pub mod daemon;
pub mod fabric;
pub(crate) mod fabric_provider;
mod presence_publisher;
pub mod pty;
mod reconcile;
mod rpc_harness;
mod runtime;
mod session_host;
pub(crate) mod session_title;
pub mod state;

mod expired_sessions;
mod turn_context;
mod who_aggregation;
mod who_snapshot;
mod worktree_branch;

#[cfg(test)]
mod architecture_tests;
#[cfg(test)]
pub(crate) mod test_env;
