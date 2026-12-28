use super::super::*;
use crate::state::Store;

pub(in crate::daemon::server) struct ResolvedRecipient {
    pub(in crate::daemon::server) pubkey: String,
    pub(in crate::daemon::server) channel: String,
}

pub(super) struct TaggedRecipient {
    pub(super) label: String,
    pub(super) pubkey: String,
    pub(super) channel: String,
}

/// Resolve a recipient to a wire pubkey under the canonical scheme:
///   - `agent@backend-label` resolves through current backend profile rows.
///   - 64-hex / npub selects the permanent session identity directly.
///   - an exact current local handle resolves through the lease authority.
///   - an exact remote handle resolves through a current session profile row.
///   - a bare local agent label may resolve through current local profile rows.
///
/// Runtime locators and prefixes are never accepted as chat targets.
pub(in crate::daemon::server) fn resolve_recipient(
    store: &Store,
    view: &crate::fabric::nip29::view::Nip29View,
    my_channel: &str,
    local_host: &str,
    target: &str,
) -> Result<ResolvedRecipient> {
    use crate::idref::{parse_ref, Ref};

    match parse_ref(target) {
        Ref::Agent { slug, host } => {
            let pk = view.resolve_agent_pubkey(&slug, &host).with_context(|| {
                format!(
                    "can't resolve {slug}@{host} (no profile seen yet — try `mosaico my session`)"
                )
            })?;
            Ok(ResolvedRecipient {
                pubkey: pk,
                channel: my_channel.to_string(),
            })
        }
        Ref::Pubkey(raw) => {
            let pubkey = nostr::key::PublicKey::parse(&raw)
                .map(|pk| pk.to_hex())
                .unwrap_or(raw);
            Ok(ResolvedRecipient {
                pubkey,
                channel: my_channel.to_string(),
            })
        }
        Ref::Token(tok) => {
            if let Some(pubkey) = view.resolve_channel_member_handle_pubkey(my_channel, &tok)? {
                return Ok(ResolvedRecipient {
                    pubkey,
                    channel: my_channel.to_string(),
                });
            }
            if let Some(pubkey) = store.pubkey_for_handle(&tok)? {
                if let Some(identity) = store.session_identity(&pubkey)? {
                    return Ok(ResolvedRecipient {
                        pubkey: identity.pubkey,
                        channel: my_channel.to_string(),
                    });
                }
            }
            if let Some(pubkey) = view.resolve_profile_handle_pubkey(&tok)? {
                return Ok(ResolvedRecipient {
                    pubkey,
                    channel: my_channel.to_string(),
                });
            }
            // Bare local agent label: profile fallback for local peers.
            if let Some(pk) = view.resolve_agent_pubkey(&tok, local_host.trim()) {
                return Ok(ResolvedRecipient {
                    pubkey: pk,
                    channel: my_channel.to_string(),
                });
            }
            anyhow::bail!("can't resolve recipient {target:?} (try `mosaico my session`)")
        }
    }
}
