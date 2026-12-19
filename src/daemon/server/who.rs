use super::*;
use crate::console_style::NameColors;
use std::collections::BTreeSet;

#[path = "who/human.rs"]
mod human_view;

#[derive(serde::Deserialize, Default)]
pub(in crate::daemon::server) struct WhoParams {
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    all_workspaces: bool,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    human_color: NameColors,
    /// `who --expired`: list this machine's stopped sessions by public handle so a
    /// user can pick one to resume, instead of the live fabric snapshot.
    #[serde(default)]
    expired: bool,
}

/// Cap on the expired-session listing — the resume-candidate window.
const EXPIRED_SESSION_LIMIT: u32 = 100;

/// Operator-oriented fabric overview. The command stays hidden from default
/// agent help, but an explicit invocation returns the same read-only view.
pub(in crate::daemon::server) fn rpc_who(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let p: WhoParams = serde::Deserialize::deserialize(params).context("parsing who params")?;
    if p.expired {
        let host = state.host().clone();
        let view = state.view();
        let rows = state.with_store(|s| {
            crate::expired_sessions::load_expired_sessions(s, &view, &host, EXPIRED_SESSION_LIMIT)
        });
        return Ok(serde_json::json!({ "expired": rows }));
    }
    let current_root = if p.all_workspaces {
        None
    } else {
        Some(if let Some(channel) = p.channel.as_deref() {
            super::channel_membership_rpc::resolve_target_channel(state, channel)?
        } else {
            match p.workspace.clone() {
                Some(workspace) => workspace,
                None => {
                    let cwd = p
                        .cwd
                        .clone()
                        .map(std::path::PathBuf::from)
                        .map(Ok)
                        .unwrap_or_else(std::env::current_dir)?;
                    crate::workspace::channel_for_path(&cwd)?
                }
            }
        })
    };
    let now = now_secs();
    let host = state.host().clone();
    // This daemon's own management pubkey, excluded from every rendered roster so
    // the backend key never appears as a channel member (its kind:0 may be absent,
    // so identity — not profile-row availability — is the reliable signal).
    let backend_pk = state.backend_pubkey();
    let view = state.view();
    let (snapshot, human) = state.with_store(|s| -> Result<_> {
        let mut snapshot = crate::who_snapshot::load_who_snapshot(
            s,
            &view,
            state.rpc_registry(),
            current_root.as_deref(),
            now,
            &host,
        )?;
        publicize_snapshot(&view, &mut snapshot);
        let human = if let Some(scope) = current_root.as_deref() {
            crate::fabric_context::render_fabric_context_human_scoped(
                s,
                &view,
                crate::fabric_context::FabricContextInput {
                    session: None,
                    scope,
                    cursor: 0,
                    now,
                    self_slug: "",
                    self_pubkey: "",
                    backend_pubkey: &backend_pk,
                    local_host: &host,
                    forced_messages: &[],
                    warnings: &[],
                    headless: false,
                    extension_delivery_live: false,
                    liveness: state.rpc_registry().clone(),
                    force: true,
                },
                p.human_color,
            )?
            .map(|mut human| {
                human_view::append_other_roots(
                    &view,
                    &mut human,
                    &snapshot.other_roots,
                    p.human_color,
                );
                human
            })
        } else if p.all_workspaces {
            let roots = all_known_roots(s, &view)?;
            Some(crate::fabric_context::render_fabric_all_workspaces_human(
                s,
                &view,
                &roots,
                now,
                &host,
                &backend_pk,
                state.rpc_registry(),
                p.human_color,
            )?)
        } else {
            None
        };
        Ok((snapshot, human))
    })?;
    let mut out = serde_json::to_value(&snapshot)?;
    if let Some(human) = human {
        out["fabric_human"] = serde_json::Value::String(human);
    }
    Ok(out)
}

fn publicize_snapshot(
    view: &crate::fabric::nip29::view::Nip29View,
    snapshot: &mut crate::who_snapshot::WhoSnapshot,
) {
    let public = |channel: &str| {
        if channel == "*" {
            "*".to_string()
        } else {
            crate::channel_ref::full_channel_ref(view, channel)
        }
    };
    snapshot.rows.retain_mut(|row| {
        row.channel = public(&row.channel);
        row.work_root = public(&row.work_root);
        row.work_root_display = row.work_root.clone();
        !row.channel.is_empty() && !row.work_root.is_empty()
    });
    snapshot.other_roots.retain_mut(|root| {
        root.root = public(&root.root);
        !root.root.is_empty()
    });
    snapshot.channel_parent = snapshot
        .channel_parent
        .take()
        .map(|parent| public(&parent))
        .filter(|parent| !parent.is_empty());
    snapshot.root = public(&snapshot.root);
    snapshot.root_display = snapshot.root.clone();
}

/// Every non-archived top-level root this daemon knows of, plus every locally
/// bound workspace — the set `who --all-workspaces` fans its unified fabric
/// render across.
///
/// Deliberately every currently projected root, because that is what the
/// operator asked to see. It is NOT the set this backend manages, and must not
/// be reused as one: that question is answered by the relay-signed admin lists
/// (`backend_profile::managed_roots`), not by current projection availability.
fn all_known_roots(
    store: &crate::state::Store,
    view: &crate::fabric::nip29::view::Nip29View,
) -> Result<Vec<String>> {
    let mut roots = view
        .list_channels()
        .into_iter()
        .filter(|c| c.parent.is_empty() && !c.is_archived())
        .map(|c| c.channel_h)
        .collect::<BTreeSet<_>>();
    roots.extend(
        crate::workspace::WorkspacePathResolver::new(store, view)
            .bindings()?
            .into_iter()
            .map(|binding| binding.channel_h),
    );
    Ok(roots.into_iter().collect())
}

#[cfg(test)]
mod tests;
