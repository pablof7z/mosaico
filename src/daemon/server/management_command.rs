use super::channel_resolve::{absolute, ChannelResolution};
use super::resolution::work_root_for;
use super::*;
use crate::domain::{AgentRef, ChatMessage};
use anyhow::{Context, Result};
use nostr::event::Event;

mod list_agents;
mod parse;
mod reaction;
mod sessions;

use parse::parse_command;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ManagementCommand {
    Add { spec: String },
    ListAgents,
    ListSessions { all_channels: bool },
    Kill { selector: String },
    Archive { channel_ref: String },
}

pub(super) fn is_management_command_for_backend(state: &Arc<DaemonState>, event: &Event) -> bool {
    if event.kind.as_u16() != crate::fabric::nip29::wire::KIND_CHAT {
        return false;
    }
    let backend_pk = state.backend_pubkey();
    event.pubkey.to_hex() != backend_pk
        && p_tags(event).iter().any(|pk| pk == &backend_pk)
        && parse::is_command_shaped(&event.content) // #375: prose is not a command
}

pub(super) async fn handle_management_command(state: &Arc<DaemonState>, event: &Event) {
    let event_id = event.id.to_hex();
    let signer = event.pubkey.to_hex();
    let Some(channel_h) = first_tag(event, "h").map(str::to_string) else {
        tracing::warn!(
            event_id = %short(&event_id),
            "management command ignored: missing h tag"
        );
        return;
    };
    let claimed = match state.with_store(|s| {
        s.claim_management_command(&event_id, &signer, &channel_h, &event.content, now_secs())
    }) {
        Ok(claimed) => claimed,
        Err(e) => {
            tracing::error!(
                event_id = %short(&event_id),
                error = %e,
                "management command claim failed"
            );
            return;
        }
    };
    if !claimed {
        tracing::debug!(event_id = %short(&event_id), "mgmt command already claimed");
        return;
    }
    tracing::info!(
        event_id = %short(&event_id),
        channel = %channel_label(state, &channel_h),
        "management command claimed"
    );

    let reply = match accept_command(state, event, &channel_h).await {
        Ok(command) => {
            // The command is now parsed, authorized, and durably claimed. React
            // before executing it so a potentially slow add/kill/archive gives
            // the requester immediate, truthful acknowledgement from mgmt.
            reaction::publish_thumbs_up(state, event, &channel_h).await;
            match execute_command(state, command, &channel_h, &signer).await {
                Ok(reply) => reply,
                Err(e) => {
                    tracing::warn!(event_id = %short(&event_id), error = %format!("{e:#}"), "management command execution failed");
                    format!("mgmt error: {e:#}")
                }
            }
        }
        Err(e) => {
            tracing::warn!(event_id = %short(&event_id), error = %format!("{e:#}"), "management command rejected");
            format!("mgmt error: {e:#}")
        }
    };
    if let Err(e) = state.with_store(|s| s.complete_management_command(&event_id, now_secs())) {
        tracing::error!(
            event_id = %short(&event_id),
            error = %e,
            "management command completion mark failed"
        );
    }
    if let Err(e) = publish_reply(state, &channel_h, &signer, &reply).await {
        tracing::warn!(
            event_id = %short(&event_id),
            error = %format!("{e:#}"),
            "management command reply publish failed"
        );
    }
}

async fn accept_command(
    state: &Arc<DaemonState>,
    event: &Event,
    channel_h: &str,
) -> Result<ManagementCommand> {
    let command = parse_command(&event.content)?;
    let signer = event.pubkey.to_hex();
    if !is_admin(state, channel_h, &signer)? {
        anyhow::bail!(
            "signer {} is not an admin of channel {}",
            crate::util::pubkey_short(&signer),
            channel_label(state, channel_h)
        );
    }
    Ok(command)
}

async fn execute_command(
    state: &Arc<DaemonState>,
    command: ManagementCommand,
    channel_h: &str,
    signer: &str,
) -> Result<String> {
    match command {
        ManagementCommand::Add { spec } => add_agent(state, channel_h, &spec).await,
        ManagementCommand::ListAgents => list_agents::list_agents(state),
        ManagementCommand::ListSessions { all_channels } => {
            sessions::list_sessions(state, (!all_channels).then_some(channel_h), signer)
        }
        ManagementCommand::Kill { selector } => kill_session(state, signer, &selector).await,
        ManagementCommand::Archive { channel_ref } => {
            archive_named_channel(state, signer, &channel_ref).await
        }
    }
}

async fn add_agent(state: &Arc<DaemonState>, channel_h: &str, spec: &str) -> Result<String> {
    let work_root = state.with_store(|s| work_root_for(s, channel_h))?;
    let out = super::invite_rpc::invite_agent(state, channel_h, &work_root, spec, None).await?;
    let who = out
        .get("online_agent")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| format!("@{s}"))
        .unwrap_or_else(|| spec.to_string());
    Ok(format!(
        "mgmt ok: added {who} to {}.",
        channel_label(state, channel_h)
    ))
}

async fn kill_session(state: &Arc<DaemonState>, signer: &str, selector: &str) -> Result<String> {
    let rec = state
        .with_store(|s| super::resolution::resolve_public_session(s, selector))?
        .with_context(|| {
            format!("no local session matching {selector:?}; use its npub or current handle")
        })?;
    if !rec.is_running() {
        anyhow::bail!("session {selector:?} is not running");
    }
    let session_channels = state.with_store(|s| s.list_session_routes(&rec.pubkey))?;
    let authorized = session_channels
        .iter()
        .any(|(channel_h, _)| is_admin(state, channel_h, signer).unwrap_or(false));
    if !authorized {
        anyhow::bail!(
            "signer {} is not an admin of any channel joined by session {selector:?}",
            crate::util::pubkey_short(signer)
        );
    }
    let public_label = state
        .with_store(|s| s.handle_for_pubkey(&rec.pubkey))?
        .or_else(|| crate::idref::npub(&rec.pubkey))
        .unwrap_or_else(|| rec.pubkey.clone());
    let stop_note = stop_local_process(state, &rec).await;
    let _ = super::session_end::end_runtime_generation(
        state,
        &rec.pubkey,
        rec.runtime_generation,
        crate::state::StopReason::OperatorKill,
    )
    .await?;
    match stop_note {
        Ok(note) => Ok(format!("mgmt ok: killed @{public_label}{note}")),
        Err(e) => Ok(format!(
            "mgmt ok: ended @{public_label}, but process stop failed: {e:#}",
        )),
    }
}

async fn archive_named_channel(
    state: &Arc<DaemonState>,
    signer: &str,
    channel_ref: &str,
) -> Result<String> {
    absolute::require_full_path("channel", channel_ref)?;
    let target =
        state.with_store(
            |s| match absolute::resolve_absolute_channel_ref(s, channel_ref) {
                ChannelResolution::Unique(h) => Ok(h),
                ChannelResolution::NotFound => {
                    anyhow::bail!("{}", absolute::describe_missing_channel(s, channel_ref))
                }
            },
        )?;
    if !is_admin(state, &target, signer)? {
        anyhow::bail!(
            "signer {} is not an admin of channel {}",
            crate::util::pubkey_short(signer),
            channel_label(state, &target)
        );
    }
    let label = channel_label(state, &target);
    let out = super::channels_rpc::archive_channel(state, &target).await?;
    let removed = out
        .get("removed_members")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    Ok(format!(
        "mgmt ok: archived {label}; removed {removed} non-admin member(s)"
    ))
}

/// Whether `signer` is named by the channel's relay-signed kind:39001.
///
/// One read of the complete group view kept current by the stable product demand.
/// The relay fallback this used to carry was the same question asked twice —
/// the second time over the wire, and with the extra defect that it demanded
/// the literal role string "admin" that NIP-29 does not require a relay to
/// write.
fn is_admin(state: &Arc<DaemonState>, channel_h: &str, signer: &str) -> Result<bool> {
    state.with_store(|s| s.is_channel_admin(channel_h, signer))
}

async fn publish_reply(
    state: &Arc<DaemonState>,
    channel_h: &str,
    requester: &str,
    body: &str,
) -> Result<()> {
    let keys = state.backend_keys();
    let pubkey = keys.public_key().to_hex();
    let chat = ChatMessage {
        from: AgentRef::new(pubkey, format!("{} (mosaico)", state.host())),
        channel: channel_h.to_string(),
        body: body.to_string(),
        mentioned_pubkeys: vec![requester.to_string()],
        attachments: Vec::new(),
    };
    state.provider().publish_chat_checked(&chat, &keys).await?;
    Ok(())
}

async fn stop_local_process(
    state: &Arc<DaemonState>,
    rec: &crate::state::Session,
) -> Result<String> {
    let note = super::session_termination::terminate_explicit(state, rec).await?;
    Ok(if note.is_empty() {
        String::new()
    } else {
        format!(" {note}")
    })
}

fn channel_label(state: &Arc<DaemonState>, channel_h: &str) -> String {
    let path = state.with_store(|store| crate::channel_ref::full_channel_ref(store, channel_h));
    if !path.is_empty() {
        return path;
    }
    tracing::debug!(
        channel = %channel_h,
        "management command withheld a channel with no complete public path"
    );
    "a channel with unavailable public path".to_string()
}
fn first_tag<'a>(event: &'a Event, name: &str) -> Option<&'a str> {
    event.tags.iter().find_map(|tag| {
        let s = tag.as_slice();
        if s.first().map(String::as_str) == Some(name) {
            s.get(1).map(String::as_str)
        } else {
            None
        }
    })
}
fn p_tags(event: &Event) -> Vec<String> {
    event
        .tags
        .iter()
        .filter_map(|tag| {
            let s = tag.as_slice();
            if s.first().map(String::as_str) == Some("p") {
                s.get(1).cloned()
            } else {
                None
            }
        })
        .collect()
}
fn short(s: &str) -> String {
    s.chars().take(12).collect()
}
#[cfg(test)]
#[path = "management_command/tests.rs"]
mod tests;
