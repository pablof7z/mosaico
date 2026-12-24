use super::*;
use crate::agent_catalog::NativeAgentActivation;
use crate::agent_inventory::AgentSource;
use crate::harness::{PresetsConfig, ResumeMechanism, Transport};
use crate::session_host::transport::TransportImpl;

pub(super) struct ResolvedSource {
    pub(super) transport: TransportImpl,
    pub(super) command: Vec<String>,
    pub(super) harness: crate::session::Harness,
    pub(super) resume: ResumeMechanism,
    pub(super) preset: Option<String>,
    pub(super) native_agent: Option<NativeAgentActivation>,
    pub(super) identity: crate::identity::AgentIdentity,
    pub(super) prepared_launch: crate::session_host::transport::PreparedLaunch,
}

/// The launch selector names no agent or harness this backend can run.
/// Permanent until local agent configuration changes, so callers that retry
/// on failure can treat it as terminal.
#[derive(Debug)]
pub(crate) struct UnknownAgent {
    selector: String,
}

impl std::fmt::Display for UnknownAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no available agent or harness named {:?}", self.selector)
    }
}

impl std::error::Error for UnknownAgent {}

impl UnknownAgent {
    /// Whether `error`, or anything it wraps, is an unknown-agent selector.
    pub(crate) fn is_cause_of(error: &anyhow::Error) -> bool {
        error.chain().any(|cause| cause.is::<UnknownAgent>())
    }
}

pub(super) fn resolve_agent_source(
    state: &Arc<DaemonState>,
    selector: &str,
    workspace: &std::path::Path,
    intent: LaunchIntent,
    admitted_transport: Option<&str>,
) -> Result<ResolvedSource> {
    let home = crate::config::mosaico_home();
    let catalog = state.agent_catalog();
    let installed = state.installed_harnesses();
    let config = state.config();
    let inventory = crate::agent_inventory::AgentInventory::build(
        &home,
        &installed,
        &catalog,
        Some(workspace),
        &config.blacklisted_agents,
        &config.harness_order,
    );
    let selected = inventory
        .find(selector)
        .cloned()
        .ok_or_else(|| UnknownAgent {
            selector: selector.to_string(),
        })?;

    let (identity, profile, preset, native_profile) = match selected.source {
        AgentSource::Durable {
            profile,
            preset,
            native_profile,
            require_native_profile,
            ..
        } => {
            anyhow::ensure!(
                !require_native_profile || native_profile.is_some(),
                "configured harness {} no longer provides the native profile for {selector:?}",
                selected.harness.as_str()
            );
            let identity = crate::identity::load(&home, &selected.slug)?;
            let native_profile = profile.is_none().then_some(native_profile).flatten();
            (identity, profile, preset, native_profile)
        }
        AgentSource::DetectedHarness => (
            crate::identity::AgentIdentity::per_session(&selected.slug, selected.harness.as_str()),
            None,
            None,
            None,
        ),
        AgentSource::DetectedProfile { profile } => (
            crate::identity::AgentIdentity::per_session(&selected.slug, selected.harness.as_str()),
            None,
            None,
            Some(profile),
        ),
    };

    let transport = admitted_transport
        .and_then(transport_from_str)
        .filter(|transport| crate::harness::driver::lookup(selected.harness, *transport).is_some())
        .map(Ok)
        .unwrap_or_else(|| {
            desired_transport(
                selected.harness,
                intent,
                profile.is_some(),
                native_profile.is_some(),
            )
        })?;

    finish_source(SourceSpec {
        home: &home,
        harness: selected.harness,
        selected_transport: transport,
        profile: profile.as_deref(),
        preset: preset.as_deref(),
        native_profile: native_profile.as_ref(),
        identity,
        selector,
        rpc_registry: state.rpc_registry(),
        supervisor_reaper: state.supervisor_reaper(),
    })
}

#[path = "source/resume.rs"]
mod resume;
pub(super) use resume::resolve_harness_source_with_catalog;

pub(super) fn resolve_harness_source(
    harness: crate::session::Harness,
    slug: &str,
    admitted_transport: Option<&str>,
    intent: LaunchIntent,
    rpc_registry: &crate::session_host::transport::AcpRegistry,
    supervisor_reaper: &crate::pty::SupervisorReaper,
) -> Result<ResolvedSource> {
    resolve_harness_source_with_catalog(
        harness,
        slug,
        admitted_transport,
        intent,
        None,
        None,
        None,
        rpc_registry,
        supervisor_reaper,
    )
}

struct SourceSpec<'a> {
    home: &'a std::path::Path,
    harness: crate::session::Harness,
    selected_transport: Transport,
    profile: Option<&'a str>,
    preset: Option<&'a str>,
    native_profile: Option<&'a crate::agent_catalog::NativeAgentProfile>,
    identity: crate::identity::AgentIdentity,
    selector: &'a str,
    rpc_registry: &'a crate::session_host::transport::AcpRegistry,
    supervisor_reaper: &'a crate::pty::SupervisorReaper,
}

fn finish_source(spec: SourceSpec<'_>) -> Result<ResolvedSource> {
    let SourceSpec {
        home,
        harness,
        selected_transport,
        profile,
        preset,
        native_profile,
        identity,
        selector,
        rpc_registry,
        supervisor_reaper,
    } = spec;
    let native_agent = native_profile
        .map(|native| native.activation())
        .transpose()?;
    let id = crate::pty::new_endpoint_id(&identity.slug);
    let scratch = home.join("harness-profiles").join(&id);
    let presets = PresetsConfig::load()?;
    let mut resolved = crate::harness::resolve_with(
        &presets,
        harness,
        selected_transport,
        profile,
        preset,
        &scratch,
    )
    .with_context(|| {
        format!(
            "resolving {} launch for agent {selector:?}",
            harness.as_str()
        )
    })?;
    if let Some(native_agent) = &native_agent {
        crate::harness::apply_native_agent(&mut resolved, native_agent, &scratch)
            .with_context(|| format!("applying native agent {selector:?}"))?;
    }
    let transport = crate::session_host::transport::select_transport(
        selected_transport,
        rpc_registry,
        supervisor_reaper,
    );
    let prepared_launch = transport.prepare_launch(&mut resolved, id)?;
    Ok(ResolvedSource {
        transport,
        command: resolved.base_argv,
        harness: resolved.harness,
        resume: resolved.driver.resume,
        preset: preset.map(str::to_string),
        native_agent,
        identity,
        prepared_launch,
    })
}

fn desired_transport(
    harness: crate::session::Harness,
    intent: LaunchIntent,
    profile: bool,
    native_profile: bool,
) -> Result<Transport> {
    let preferred = match intent {
        LaunchIntent::Interactive => [Some(Transport::Pty), None],
        LaunchIntent::Managed => match harness {
            crate::session::Harness::Codex => [Some(Transport::AppServer), Some(Transport::Pty)],
            crate::session::Harness::ClaudeCode
            | crate::session::Harness::Opencode
            | crate::session::Harness::Hermes
            | crate::session::Harness::Kimi
            | crate::session::Harness::Agy => [Some(Transport::Acp), Some(Transport::Pty)],
            crate::session::Harness::Grok => [Some(Transport::Pty), None],
            crate::session::Harness::Goose => [Some(Transport::Acp), None],
            crate::session::Harness::Pi => [Some(Transport::PiRpc), Some(Transport::Pty)],
            crate::session::Harness::Unknown => [None, None],
        },
    };
    preferred
        .into_iter()
        .flatten()
        .find(|transport| {
            crate::harness::driver::lookup(harness, *transport).is_some_and(|driver| {
                (!profile || driver.profile != crate::harness::ProfileMechanism::Unsupported)
                    && (!native_profile
                        || crate::harness::supports_native_agent(harness, *transport))
            })
        })
        .with_context(|| {
            format!(
                "{} has no {} hosted transport{}",
                harness.as_str(),
                match intent {
                    LaunchIntent::Interactive => "interactive",
                    LaunchIntent::Managed => "managed",
                },
                if native_profile || profile {
                    " that can activate the selected profile"
                } else {
                    ""
                }
            )
        })
}

fn transport_from_str(value: &str) -> Option<Transport> {
    match value {
        "pty" => Some(Transport::Pty),
        "acp" => Some(Transport::Acp),
        "app-server" => Some(Transport::AppServer),
        "pi-rpc" => Some(Transport::PiRpc),
        _ => None,
    }
}

#[cfg(test)]
#[path = "source/tests.rs"]
mod tests;
