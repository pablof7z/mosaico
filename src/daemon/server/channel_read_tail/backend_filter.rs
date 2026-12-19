use crate::fabric::nip29::view::Nip29View;
use crate::state::Message;

/// True when `row` is backend↔party traffic (mgmt-command request/response),
/// which must never leak into a shared channel read the way it's already kept
/// out of the hook-injected fabric snapshot (`fabric_context::is_backend_pubkey`,
/// `is_backend_traffic`).
pub(in crate::daemon::server) fn is_backend_row(
    view: &Nip29View,
    backend_pubkey: &str,
    row: &Message,
) -> bool {
    if crate::fabric_context::is_backend_pubkey(view, backend_pubkey, &row.author_pubkey) {
        return true;
    }
    view.message_recipients(&row.message_id).iter().any(|r| {
        crate::fabric_context::is_backend_pubkey(view, backend_pubkey, &r.recipient_pubkey)
    })
}
