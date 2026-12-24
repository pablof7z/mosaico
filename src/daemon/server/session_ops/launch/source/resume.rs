use super::{desired_transport, finish_source, transport_from_str, ResolvedSource, SourceSpec};
use crate::daemon::server::session_ops::launch::LaunchIntent;
use anyhow::Result;

/// Resolve only the harness-owned resume policy. A resumed session's logical
/// agent and signer come from its persisted session row, not from the current
/// agent inventory, so stale or removed profile bindings cannot silently change
/// its identity.
#[allow(clippy::too_many_arguments)]
pub(in crate::daemon::server::session_ops::launch) fn resolve_harness_source_with_catalog(
    harness: crate::session::Harness,
    slug: &str,
    admitted_transport: Option<&str>,
    intent: LaunchIntent,
    catalog: Option<&crate::agent_catalog::AgentCatalog>,
    workspace: Option<&std::path::Path>,
    admitted_preset: Option<&str>,
    rpc_registry: &crate::session_host::transport::AcpRegistry,
    supervisor_reaper: &crate::pty::SupervisorReaper,
) -> Result<ResolvedSource> {
    let home = crate::config::mosaico_home();
    let (profile, preset) = if crate::identity::is_configured(&home, slug) {
        let config = crate::identity::agent_launch_config(&home, slug)?;
        if config.harness == harness.as_str() {
            (config.profile, config.preset)
        } else {
            (None, admitted_preset.map(str::to_string))
        }
    } else {
        (None, admitted_preset.map(str::to_string))
    };
    let native_profile = if profile.is_none() && slug != harness.agent_slug() {
        catalog.and_then(|cat| {
            let profile = cat.resolve(slug, workspace, Some(harness));
            if harness == crate::session::Harness::Pi {
                profile
                    .or_else(|_| cat.resolve(&format!("{slug}-pi"), workspace, Some(harness)))
                    .ok()
            } else {
                profile.ok()
            }
        })
    } else {
        None
    };
    let transport = match intent {
        LaunchIntent::Interactive => {
            desired_transport(harness, intent, profile.is_some(), native_profile.is_some())?
        }
        LaunchIntent::Managed => admitted_transport
            .and_then(transport_from_str)
            .filter(|transport| crate::harness::driver::lookup(harness, *transport).is_some())
            .map(Ok)
            .unwrap_or_else(|| {
                desired_transport(harness, intent, profile.is_some(), native_profile.is_some())
            })?,
    };
    let identity = crate::identity::AgentIdentity::per_session(slug, harness.as_str());
    finish_source(SourceSpec {
        home: &home,
        harness,
        selected_transport: transport,
        profile: profile.as_deref(),
        preset: preset.as_deref(),
        native_profile: native_profile.as_ref(),
        identity,
        selector: slug,
        rpc_registry,
        supervisor_reaper,
    })
}
