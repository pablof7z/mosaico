use super::{desired_transport, finish_source, transport_from_str, ResolvedSource};
use crate::session_host::launch::LaunchIntent;
use anyhow::Result;

/// Resolve only the harness-owned resume policy. A resumed session's logical
/// agent and signer come from its persisted session row, not from the current
/// agent inventory, so stale or removed profile bindings cannot silently change
/// its identity.
pub(in crate::session_host::launch) fn resolve_harness_source_with_catalog(
    harness: crate::session::Harness,
    slug: &str,
    admitted_transport: Option<&str>,
    intent: LaunchIntent,
    catalog: Option<&crate::agent_catalog::AgentCatalog>,
    workspace: Option<&std::path::Path>,
) -> Result<ResolvedSource> {
    let home = crate::config::mosaico_home();
    let (profile, preset) = if crate::identity::is_configured(&home, slug) {
        let config = crate::identity::agent_launch_config(&home, slug)?;
        anyhow::ensure!(
            config.harness == harness.as_str(),
            "agent {slug:?} is configured for harness {:?}, not {}",
            config.harness,
            harness.as_str()
        );
        (config.profile, config.preset)
    } else {
        (None, None)
    };
    let native_profile = if profile.is_none() && slug != harness.agent_slug() {
        catalog.and_then(|cat| cat.resolve(slug, workspace, Some(harness)).ok())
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
    finish_source(
        &home,
        harness,
        transport,
        profile.as_deref(),
        preset.as_deref(),
        native_profile.as_ref(),
        identity,
        slug,
    )
}
