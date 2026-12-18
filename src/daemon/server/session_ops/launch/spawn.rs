use super::*;
use crate::daemon::server::session_ops::launch::hosted::{
    ConversationOpen, HostedOpenRequest, HostedPlacement, HostedPresentation,
};

pub struct DispatchedSpawn {
    pub endpoint: crate::session_host::transport::EndpointRef,
    pub pubkey: String,
}

pub(crate) struct HostedSpawn {
    pub(crate) endpoint: crate::session_host::transport::SessionEndpoint,
    pub(crate) pubkey: String,
}

pub(crate) struct SpawnRequest<'a> {
    pub(crate) group: Option<&'a str>,
    pub(crate) client_cwd: Option<&'a std::path::Path>,
    pub(crate) session_name: Option<&'a str>,
    pub(crate) extra_args: &'a [String],
    pub(crate) intent: LaunchIntent,
}

/// Spawn and register a hosted harness in `root`'s directory. Returns the
/// transport metadata the caller needs to attach or report the endpoint.
pub(crate) async fn spawn_agent(
    state: &Arc<DaemonState>,
    slug: &str,
    root: &str,
    request: SpawnRequest<'_>,
) -> Result<HostedSpawn> {
    let (endpoint, pubkey) = spawn_agent_inner(
        state,
        slug,
        root,
        request.group,
        request.client_cwd,
        request.session_name,
        request.extra_args,
        false,
        request.intent,
    )
    .await?;
    Ok(HostedSpawn { endpoint, pubkey })
}

pub async fn spawn_ephemeral_agent(
    state: &Arc<DaemonState>,
    slug: &str,
    root: &str,
    group: Option<&str>,
    client_cwd: Option<&std::path::Path>,
) -> Result<crate::session_host::transport::EndpointRef> {
    Ok(spawn_agent_inner(
        state,
        slug,
        root,
        group,
        client_cwd,
        None,
        &[],
        true,
        LaunchIntent::Managed,
    )
    .await?
    .0
    .endpoint_ref())
}

pub(crate) async fn spawn_ephemeral_agent_for_pubkey(
    state: &Arc<DaemonState>,
    slug: &str,
    root: &str,
    group: Option<&str>,
    client_cwd: Option<&std::path::Path>,
    expected_pubkey: &str,
) -> Result<crate::session_host::transport::EndpointRef> {
    Ok(spawn_agent_inner_full(
        state,
        slug,
        root,
        group,
        None,
        None,
        client_cwd,
        None,
        &[],
        true,
        LaunchIntent::Managed,
        Some(expected_pubkey),
    )
    .await?
    .0
    .endpoint_ref())
}

pub async fn spawn_dispatched_ephemeral_agent(
    state: &Arc<DaemonState>,
    slug: &str,
    root: &str,
    channels: &[String],
    dispatch_event: &str,
) -> Result<DispatchedSpawn> {
    let group = channels
        .first()
        .context("dispatch spawn requires at least one channel")?;
    let (endpoint, pubkey) = spawn_agent_inner_full(
        state,
        slug,
        root,
        Some(group),
        Some(channels),
        Some(dispatch_event),
        None,
        None,
        &[],
        true,
        LaunchIntent::Managed,
        None,
    )
    .await?;
    Ok(DispatchedSpawn {
        endpoint: endpoint.endpoint_ref(),
        pubkey,
    })
}

#[allow(clippy::too_many_arguments)]
async fn spawn_agent_inner(
    state: &Arc<DaemonState>,
    slug: &str,
    root: &str,
    group: Option<&str>,
    client_cwd: Option<&std::path::Path>,
    session_name: Option<&str>,
    extra_args: &[String],
    ephemeral: bool,
    intent: LaunchIntent,
) -> Result<(crate::session_host::transport::SessionEndpoint, String)> {
    spawn_agent_inner_full(
        state,
        slug,
        root,
        group,
        None,
        None,
        client_cwd,
        session_name,
        extra_args,
        ephemeral,
        intent,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn spawn_agent_inner_full(
    state: &Arc<DaemonState>,
    slug: &str,
    root: &str,
    group: Option<&str>,
    joined_channels: Option<&[String]>,
    dispatch_event: Option<&str>,
    client_cwd: Option<&std::path::Path>,
    session_name: Option<&str>,
    extra_args: &[String],
    ephemeral: bool,
    intent: LaunchIntent,
    expected_pubkey: Option<&str>,
) -> Result<(crate::session_host::transport::SessionEndpoint, String)> {
    let abs_path = workspace_abs_path(state, root, client_cwd)?;
    let admitted_transport = expected_pubkey
        .map(|pubkey| state.with_store(|store| store.get_session(pubkey)))
        .transpose()?
        .flatten()
        .map(|session| session.admitted_transport);
    let resolved = resolve_agent_source(
        state,
        slug,
        std::path::Path::new(&abs_path),
        intent,
        admitted_transport.as_deref(),
    )?;
    let harness = resolved.harness;
    let preset = resolved.preset.clone();
    let reservation = match expected_pubkey {
        Some(pubkey) => admission::reserve_fresh_for_pubkey(
            state,
            &resolved.identity,
            harness.as_str(),
            preset.as_deref(),
            resolved.transport.kind().as_str(),
            root,
            group,
            pubkey,
        )?,
        None => admission::reserve_fresh(
            state,
            &resolved.identity,
            harness.as_str(),
            preset.as_deref(),
            resolved.transport.kind().as_str(),
            root,
            group,
            session_name,
        )?,
    };
    let channels = joined_channels.unwrap_or(&[]);
    let opened = super::hosted::open(
        state,
        HostedOpenRequest {
            source: resolved,
            reservation,
            conversation: ConversationOpen::Fresh,
            placement: HostedPlacement {
                root,
                abs_path: &abs_path,
                group,
                channels,
            },
            presentation: HostedPresentation {
                ephemeral,
                session_name,
                dispatch_event,
            },
            extra_args,
        },
    )
    .await?;
    state.schedule_backend_profile_refresh();
    Ok((opened.endpoint, opened.pubkey))
}
