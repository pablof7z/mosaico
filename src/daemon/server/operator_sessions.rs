//! Canonical local-session projection for the unified operator home.

mod format;

use super::*;
use crate::state::OperatorSessionAux;
use std::collections::{HashMap, HashSet};

#[derive(Clone)]
struct OperatorEndpoint {
    metadata: crate::pty::LaunchMetadata,
    live: bool,
}

#[derive(Debug, Default, serde::Deserialize)]
struct OperatorSessionsParams {
    #[serde(default)]
    running_only: bool,
}

const TRANSPORT_PROCESS: &str = "process";
const TRANSPORT_HARNESS: &str = "harness";

pub(super) fn rpc_operator_sessions(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let params: OperatorSessionsParams = if params.is_null() {
        OperatorSessionsParams::default()
    } else {
        serde::Deserialize::deserialize(params).context("operator_sessions params")?
    };
    let endpoints = crate::pty::read_all_metadata()
        .into_iter()
        .map(|metadata| {
            let live = crate::pty::is_live(&metadata.id);
            (metadata.id.clone(), OperatorEndpoint { metadata, live })
        })
        .collect::<HashMap<_, _>>();
    let view = state.view();
    let sessions = state.with_store(|store| {
        project_sessions_filtered(
            store,
            &view,
            &state.host(),
            &endpoints,
            state.rpc_registry(),
            params.running_only,
        )
    })?;
    Ok(serde_json::json!({ "sessions": sessions }))
}

#[cfg(test)]
fn project_sessions(
    store: &Store,
    view: &crate::fabric::nip29::view::Nip29View,
    host: &str,
    endpoints: &HashMap<String, OperatorEndpoint>,
) -> Result<Vec<serde_json::Value>> {
    project_sessions_filtered(
        store,
        view,
        host,
        endpoints,
        &crate::session_host::transport::AcpRegistry::default(),
        false,
    )
}

fn project_sessions_filtered(
    store: &Store,
    view: &crate::fabric::nip29::view::Nip29View,
    host: &str,
    endpoints: &HashMap<String, OperatorEndpoint>,
    rpc_registry: &crate::session_host::transport::AcpRegistry,
    running_only: bool,
) -> Result<Vec<serde_json::Value>> {
    let channels = view
        .list_channels()
        .into_iter()
        .map(|channel| (channel.channel_h.clone(), channel))
        .collect::<HashMap<_, _>>();
    let sessions = if running_only {
        store.list_running_sessions()?
    } else {
        store.list_sessions()?
    };
    let aux = (!running_only && sessions.len() > 64)
        .then(|| store.load_operator_session_aux())
        .transpose()?;
    let workspace_paths = match &aux {
        Some(aux) => aux.workspace_paths.clone(),
        None => store
            .list_workspace_bindings()?
            .into_iter()
            .map(|binding| (binding.channel_h, binding.abs_path))
            .collect(),
    };
    let mut channel_roots = HashMap::<String, String>::new();
    let mut rows = Vec::with_capacity(sessions.len());
    let mut projected_endpoints = HashSet::new();
    let statuses = latest_statuses(view);
    for rec in sessions {
        let route_ids = match &aux {
            Some(aux) => aux.routes.get(&rec.pubkey).cloned().unwrap_or_default(),
            None => store
                .list_session_routes(&rec.pubkey)?
                .into_iter()
                .map(|(channel_id, _)| channel_id)
                .collect(),
        };
        let workspaces = format::session_workspaces(
            store,
            view,
            &route_ids,
            &channels,
            &workspace_paths,
            &mut channel_roots,
        )?;
        let (endpoint, transport, takeover) = if rec.is_running() {
            match crate::session_host::transport::hosted_endpoint_for(store, &rec, rpc_registry)? {
                crate::session_host::transport::HostedEndpoint::Resolved {
                    transport,
                    endpoint,
                } => {
                    projected_endpoints.insert(endpoint.endpoint_id.clone());
                    let descriptor =
                        if endpoint.kind == crate::session_host::transport::TransportKind::Pty {
                            match endpoints.get(&endpoint.endpoint_id) {
                                Some(op_ep) => crate::session_host::transport::EndpointDescriptor {
                                    id: endpoint.endpoint_id.clone(),
                                    kind: crate::session_host::transport::TransportKind::Pty,
                                    live: op_ep.live,
                                    attachable: op_ep.live,
                                    cwd: Some(op_ep.metadata.cwd.clone()),
                                    command: op_ep.metadata.command.clone(),
                                },
                                None => crate::session_host::transport::EndpointDescriptor {
                                    id: endpoint.endpoint_id.clone(),
                                    kind: crate::session_host::transport::TransportKind::Pty,
                                    live: crate::pty::is_live(&endpoint.endpoint_id),
                                    attachable: false,
                                    cwd: None,
                                    command: Vec::new(),
                                },
                            }
                        } else {
                            transport.describe(&endpoint)
                        };
                    let kind = descriptor.kind.as_str();
                    (Some(descriptor), kind, None)
                }
                crate::session_host::transport::HostedEndpoint::Unavailable { kind } => {
                    (None, kind.as_str(), None)
                }
                crate::session_host::transport::HostedEndpoint::Unhosted => {
                    let resumable = rec.child_pid.is_some()
                        && has_native_resume(
                            store,
                            aux.as_ref(),
                            &rec.pubkey,
                            &rec.observed_harness,
                        )?;
                    (
                        None,
                        if rec.child_pid.is_some() {
                            TRANSPORT_PROCESS
                        } else {
                            TRANSPORT_HARNESS
                        },
                        resumable.then(|| {
                            serde_json::json!({
                                "turn_open": rec.is_working(),
                                "turn_count": rec.turn_count,
                            })
                        }),
                    )
                }
            }
        } else {
            (
                None,
                if rec.admitted_transport.is_empty() {
                    TRANSPORT_HARNESS
                } else {
                    rec.admitted_transport.as_str()
                },
                None,
            )
        };
        let npub = crate::idref::npub(&rec.pubkey)
            .with_context(|| format!("invalid session pubkey {}", rec.pubkey))?;
        let handle = match &aux {
            Some(aux) => aux.handles.get(&rec.pubkey).cloned(),
            None => store.handle_for_pubkey(&rec.pubkey)?,
        }
        .unwrap_or_else(|| rec.agent_slug.clone());
        let resumable = !rec.is_running()
            && rec.recovery_state != crate::state::RecoveryState::Revoked
            && has_native_resume(store, aux.as_ref(), &rec.pubkey, &rec.observed_harness)?;
        let latest_status = statuses.get(&rec.pubkey);
        let presence = crate::session_presence::local(store, &rec, latest_status, rpc_registry);
        let native_outcome = match &aux {
            Some(aux) => aux
                .latest_attempts
                .get(&rec.pubkey)
                .cloned()
                .map(format::native_outcome_value),
            None => store
                .latest_native_turn_attempt(&rec.pubkey, rec.runtime_generation)?
                .map(format::native_outcome_value),
        };
        rows.push(serde_json::json!({
            "pubkey": rec.pubkey,
            "npub": npub,
            "handle": handle,
            "agent": rec.agent_slug,
            "title": presence.title,
            "activity": presence.activity,
            "state": presence.state,
            "state_since": presence.state_since,
            "running": rec.is_running(),
            "resumable": resumable,
            "created_at": rec.created_at,
            "last_seen": rec.last_seen,
            "turn_count": rec.turn_count,
            "busy_seconds": rec.busy_seconds,
            "turn_started_at": rec.turn_started_at,
            "host": host,
            "harness": rec.observed_harness,
            "transport": transport,
            "child_pid": rec.child_pid,
            "workspaces": workspaces,
            "endpoint": endpoint,
            "takeover": takeover,
            "native_outcome": native_outcome,
        }));
    }
    let mut unbound = endpoints
        .values()
        .filter(|endpoint| endpoint.live && !projected_endpoints.contains(&endpoint.metadata.id))
        .collect::<Vec<_>>();
    unbound.sort_by(|left, right| left.metadata.id.cmp(&right.metadata.id));
    for endpoint in unbound {
        rows.push(format::unbound_endpoint_value(
            store,
            view,
            host,
            endpoint,
            &channels,
            &workspace_paths,
            &mut channel_roots,
        )?);
    }
    Ok(rows)
}

fn has_native_resume(
    store: &Store,
    aux: Option<&OperatorSessionAux>,
    pubkey: &str,
    harness: &str,
) -> Result<bool> {
    match aux {
        Some(aux) => Ok(aux
            .native_resumes
            .get(pubkey)
            .is_some_and(|recorded| recorded == harness)),
        None => Ok(store.native_resume_locator(pubkey, harness)?.is_some()),
    }
}

fn latest_statuses(
    view: &crate::fabric::nip29::view::Nip29View,
) -> HashMap<String, crate::state::Status> {
    let mut latest = HashMap::<String, crate::state::Status>::new();
    for status in view.list_status_sessions(None, None) {
        let entry = latest
            .entry(status.pubkey.clone())
            .or_insert_with(|| status.clone());
        if status.last_seen > entry.last_seen {
            *entry = status;
        }
    }
    latest
}

#[cfg(test)]
#[path = "operator_sessions/tests.rs"]
mod tests;
