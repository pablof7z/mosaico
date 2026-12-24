//! Transport-owned output presentation, derived separately from message delivery.

use crate::session_host::transport::{EndpointRef, PtyTransport, SessionTransport, TransportKind};

/// Whether ordinary session output has no current presentation surface. An ACP
/// session is steerable yet headless; a direct non-PTY harness is headed even
/// though the daemon cannot steer it while idle.
pub(crate) fn session_is_headless(
    store: &crate::state::Store,
    session: &crate::state::Session,
) -> bool {
    let Some(kind) = TransportKind::parse(&session.admitted_transport) else {
        return false;
    };
    let locator = match store.runtime_locator_for_session(
        &session.pubkey,
        session.runtime_generation,
        kind.locator_kind(),
    ) {
        Ok(locator) => locator,
        Err(e) => {
            tracing::error!(
                pubkey = %session.pubkey,
                error = %e,
                "output-mode check: locator lookup failed; assuming headed"
            );
            return false;
        }
    };
    let Some(locator) = locator else {
        return true;
    };
    match kind {
        TransportKind::Pty => !PtyTransport::default().output_is_visible(&EndpointRef {
            kind,
            endpoint_id: locator.locator_value,
        }),
        TransportKind::Acp | TransportKind::AppServer | TransportKind::PiRpc => true,
    }
}
