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

struct SpawnSpec<'a> {
    slug: &'a str,
    root: &'a str,
    group: Option<&'a str>,
    joined_channels: &'a [String],
    dispatch_event: Option<&'a str>,
    client_cwd: Option<&'a std::path::Path>,
    session_name: Option<&'a str>,
    extra_args: &'a [String],
    ephemeral: bool,
    intent: LaunchIntent,
    expected_pubkey: Option<&'a str>,
}

impl<'a> SpawnSpec<'a> {
    fn ephemeral(slug: &'a str, root: &'a str) -> Self {
        Self {
            slug,
            root,
            group: None,
            joined_channels: &[],
            dispatch_event: None,
            client_cwd: None,
            session_name: None,
            extra_args: &[],
            ephemeral: true,
            intent: LaunchIntent::Managed,
            expected_pubkey: None,
        }
    }
}

/// Spawn and register a hosted harness in `root`'s directory. Returns the
/// transport metadata the caller needs to attach or report the endpoint.
pub(crate) async fn spawn_agent(
    state: &Arc<DaemonState>,
    slug: &str,
    root: &str,
    request: SpawnRequest<'_>,
) -> Result<HostedSpawn> {
    spawn_agent_inner(
        state,
        SpawnSpec {
            slug,
            root,
            group: request.group,
            joined_channels: &[],
            dispatch_event: None,
            client_cwd: request.client_cwd,
            session_name: request.session_name,
            extra_args: request.extra_args,
            ephemeral: false,
            intent: request.intent,
            expected_pubkey: None,
        },
    )
    .await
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
        SpawnSpec {
            group,
            client_cwd,
            ..SpawnSpec::ephemeral(slug, root)
        },
    )
    .await?
    .endpoint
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
    Ok(spawn_agent_inner(
        state,
        SpawnSpec {
            group,
            client_cwd,
            expected_pubkey: Some(expected_pubkey),
            ..SpawnSpec::ephemeral(slug, root)
        },
    )
    .await?
    .endpoint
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
    let spawned = spawn_agent_inner(
        state,
        SpawnSpec {
            group: Some(group),
            joined_channels: channels,
            dispatch_event: Some(dispatch_event),
            ..SpawnSpec::ephemeral(slug, root)
        },
    )
    .await?;
    Ok(DispatchedSpawn {
        endpoint: spawned.endpoint.endpoint_ref(),
        pubkey: spawned.pubkey,
    })
}

async fn spawn_agent_inner(state: &Arc<DaemonState>, spec: SpawnSpec<'_>) -> Result<HostedSpawn> {
    let SpawnSpec {
        slug,
        root,
        group,
        joined_channels,
        dispatch_event,
        client_cwd,
        session_name,
        extra_args,
        ephemeral,
        intent,
        expected_pubkey,
    } = spec;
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
    let target = admission::AdmissionTarget {
        harness: harness.as_str(),
        preset: preset.as_deref(),
        transport: resolved.transport.kind().as_str(),
        root,
        group,
    };
    let reservation = match expected_pubkey {
        Some(pubkey) => {
            admission::reserve_fresh_for_pubkey(state, &resolved.identity, target, pubkey)?
        }
        None => admission::reserve_fresh(state, &resolved.identity, target, session_name)?,
    };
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
                channels: joined_channels,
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
    Ok(HostedSpawn {
        endpoint: opened.endpoint,
        pubkey: opened.pubkey,
    })
}
