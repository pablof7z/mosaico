use crate::session_host::transport::{hosted_endpoint_for, AcpRegistry, HostedEndpoint};

#[path = "delivery/output_mode.rs"]
mod output_mode;

pub(crate) use output_mode::session_is_headless;

#[cfg(test)]
#[path = "delivery/tests.rs"]
mod delivery_tests;

/// Whether `session` has a live daemon-owned delivery endpoint.
pub(crate) fn session_has_live_delivery_path(
    store: &crate::state::Store,
    session: &crate::state::Session,
    rpc_registry: &AcpRegistry,
) -> bool {
    let endpoint = match hosted_endpoint_for(store, session, rpc_registry) {
        Ok(endpoint) => endpoint,
        Err(e) => {
            tracing::error!(
                pubkey = %session.pubkey,
                error = %e,
                "delivery endpoint check: locator lookup failed; assuming unavailable"
            );
            return false;
        }
    };
    match endpoint {
        HostedEndpoint::Resolved {
            transport,
            endpoint,
        } => transport.is_live(&endpoint),
        HostedEndpoint::Unhosted | HostedEndpoint::Unavailable { .. } => false,
    }
}
