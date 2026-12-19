//! Leaf store readers for [`super::capture_inputs`]. They resolve
//! now/cursor-independent data (names, refs, membership, raw rows) into owned
//! capture structs. No `now`/`cursor` filtering happens here.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::{EvCap, MsgBundle, SelfCap};
use crate::fabric::nip29::view::Nip29View;
use crate::fabric_context::messages::{is_backend_traffic, mentions_pubkey, p_tag_pubkeys};
pub(super) use crate::fabric_context::refs::profile_host;
use crate::fabric_context::refs::pubkey_ref;
use crate::fabric_context::{FabricContextInput, FabricMessageSeed};
use crate::state::{Session, Store};

/// Widest chat capture cap; assemble re-applies the real per-window limit.
const CHAT_CAPTURE_CAP: u32 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChannelReadiness {
    Ready,
    Archived,
    Missing,
}

#[derive(Default)]
pub(super) struct IdentityCaps {
    pub(super) refs: BTreeMap<String, String>,
    pub(super) agent_slugs: BTreeMap<String, String>,
    pub(super) backend: BTreeSet<String>,
    pub(super) has_handle: BTreeSet<String>,
    pub(super) known_profiles: BTreeSet<String>,
}

pub(super) fn self_cap(store: &Store, s: &Session, input: &FabricContextInput<'_>) -> SelfCap {
    let workspace = s.work_root.clone();
    let branch = crate::worktree_branch::for_root(store, &workspace);
    SelfCap {
        name: input.self_slug.to_string(),
        host: input.local_host.to_string(),
        headless: input.headless,
        unhosted: s.admitted_transport.is_empty() && !input.extension_delivery_live,
        title: s.title.clone(),
        workspace,
        branch,
        turn_count: s.turn_count,
    }
}

pub(super) fn joined_channels(
    store: &Store,
    view: &Nip29View,
    session: Option<&Session>,
) -> Vec<String> {
    session_channels(store, session)
        .into_iter()
        .filter(|channel| matches!(channel_readiness(view, channel), ChannelReadiness::Ready))
        .collect()
}

fn session_channels(store: &Store, session: Option<&Session>) -> Vec<String> {
    let Some(rec) = session else {
        return Vec::new();
    };
    let mut channels = store
        .list_session_routes(&rec.pubkey)
        .unwrap_or_default()
        .into_iter()
        .map(|(h, _)| h)
        .filter(|channel| !channel.is_empty())
        .collect::<Vec<_>>();
    channels.sort();
    channels.dedup();
    channels
}

/// The ordered, deduped, archived-pruned channel set: joined channels plus
/// forced-message channels, minus archived channels.
pub(super) fn selected_channels(
    store: &Store,
    view: &Nip29View,
    input: &FabricContextInput<'_>,
) -> Vec<String> {
    let mut channels = joined_channels(store, view, input.session);
    if input.session.is_none() && !input.scope.is_empty() {
        channels.push(input.scope.to_string());
    }
    if input.session.is_some()
        && !input.scope.is_empty()
        && !channels.iter().any(|channel| channel == input.scope)
    {
        channels.push(input.scope.to_string());
    }
    let forced_by_channel = group_forced(input.forced_messages, input.scope);
    for ch in forced_by_channel.keys() {
        if !channels.iter().any(|c| c == ch) {
            channels.push(ch.clone());
        }
    }
    channels.sort();
    channels.dedup();
    channels.retain(|channel| matches!(channel_readiness(view, channel), ChannelReadiness::Ready));
    channels
}

pub(super) fn missing_channels(
    store: &Store,
    view: &Nip29View,
    input: &FabricContextInput<'_>,
) -> Vec<String> {
    let mut channels = session_channels(store, input.session);
    if !input.scope.is_empty() && !channels.iter().any(|channel| channel == input.scope) {
        channels.push(input.scope.to_string());
    }
    let forced_by_channel = group_forced(input.forced_messages, input.scope);
    for ch in forced_by_channel.keys() {
        if !channels.iter().any(|c| c == ch) {
            channels.push(ch.clone());
        }
    }
    channels.sort();
    channels.dedup();
    channels
        .into_iter()
        .filter(|channel| matches!(channel_readiness(view, channel), ChannelReadiness::Missing))
        .collect()
}

pub(super) fn group_forced(
    rows: &[FabricMessageSeed],
    fallback_scope: &str,
) -> BTreeMap<String, Vec<FabricMessageSeed>> {
    let mut out: BTreeMap<String, Vec<FabricMessageSeed>> = BTreeMap::new();
    for row in rows {
        let channel = if row.channel.is_empty() {
            fallback_scope
        } else {
            &row.channel
        };
        out.entry(channel.to_string())
            .or_default()
            .push(row.clone());
    }
    out
}

pub(super) fn capture_messages(
    store: &Store,
    view: &Nip29View,
    input: &FabricContextInput<'_>,
    channel: &str,
    forced: &[FabricMessageSeed],
) -> MsgBundle {
    if input.session.is_none() {
        return MsgBundle::default();
    }
    let injected: HashSet<String> = input
        .session
        .and_then(|session| store.injected_for_pubkey(&session.pubkey).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|row| row.event_id)
        .collect();
    let events = view
        .chat_for_channel(channel, 0, CHAT_CAPTURE_CAP)
        .into_iter()
        .filter(|e| e.kind == crate::fabric::nip29::wire::KIND_CHAT as u32)
        .filter(|e| e.pubkey != input.self_pubkey)
        .filter(|e| {
            input.session.is_none_or(|session| {
                store
                    .session_membership_admits_event(session.pubkey.as_str(), channel, e)
                    .unwrap_or(false)
            })
        })
        .filter(|e| !injected.contains(&e.id))
        .filter(|e| !is_backend_traffic(view, input.backend_pubkey, &e.pubkey, &e.tags_json))
        .filter_map(|ev| {
            let channel_ref = crate::channel_ref::full_channel_ref(view, &ev.channel_h);
            if channel_ref.is_empty() {
                return None;
            }
            let resolved_body = crate::profile::rewrite_body_mentions(view, &ev.content);
            let stored = view
                .get_message(&ev.id)
                .and_then(|message| store.with_local_attachment(message).ok());
            let attachment_dir = stored
                .as_ref()
                .map(|message| message.attachment_dir.clone())
                .unwrap_or_default();
            let questions = stored
                .as_ref()
                .map(|message| message.questions.clone())
                .unwrap_or_default();
            let answers = stored
                .as_ref()
                .and_then(|message| message.answer.as_ref())
                .map(|a| a.answers().to_vec())
                .unwrap_or_default();
            Some(EvCap {
                id: ev.id.clone(),
                channel_ref,
                from_ref: pubkey_ref(store, view, &ev.pubkey, input.local_host),
                recipient_refs: p_tag_refs(store, view, &ev.tags_json, input.local_host),
                created_at: ev.created_at,
                body: resolved_body,
                attachment_dir,
                mentions_self: mentions_pubkey(&ev.tags_json, input.self_pubkey),
                forced_mention: false,
                needs_reply_nudge: reply_nudge_for_message(
                    view,
                    input.self_pubkey,
                    &ev.channel_h,
                    &ev.id,
                    ev.created_at,
                    mentions_pubkey(&ev.tags_json, input.self_pubkey),
                ),
                questions,
                answers,
            })
        })
        .collect();
    let forced = forced
        .iter()
        .filter_map(|row| {
            let channel_ref = crate::channel_ref::full_channel_ref(view, channel);
            if channel_ref.is_empty() {
                return None;
            }
            let stored = view.get_message(&row.id);
            let questions = stored
                .as_ref()
                .map(|message| message.questions.clone())
                .unwrap_or_default();
            let answers = stored
                .as_ref()
                .and_then(|message| message.answer.as_ref())
                .map(|a| a.answers().to_vec())
                .unwrap_or_default();
            Some(EvCap {
                id: row.id.clone(),
                channel_ref,
                from_ref: pubkey_ref(store, view, &row.from_pubkey, input.local_host),
                recipient_refs: forced_recipient_refs(store, view, input, row.mention),
                created_at: row.created_at,
                body: row.body.clone(),
                attachment_dir: row.attachment_dir.clone(),
                mentions_self: false,
                forced_mention: row.mention,
                needs_reply_nudge: reply_nudge_for_message(
                    view,
                    input.self_pubkey,
                    &row.channel,
                    &row.id,
                    row.created_at,
                    row.mention,
                ),
                questions,
                answers,
            })
        })
        .collect();
    MsgBundle { events, forced }
}

fn p_tag_refs(store: &Store, view: &Nip29View, tags_json: &str, local_host: &str) -> Vec<String> {
    p_tag_pubkeys(tags_json)
        .into_iter()
        .map(|pk| pubkey_ref(store, view, &pk, local_host))
        .collect()
}

fn forced_recipient_refs(
    store: &Store,
    view: &Nip29View,
    input: &FabricContextInput<'_>,
    mention: bool,
) -> Vec<String> {
    if !mention || input.self_pubkey.is_empty() {
        return Vec::new();
    }
    vec![pubkey_ref(store, view, input.self_pubkey, input.local_host)]
}

pub(super) fn resolve_pubkey(
    store: &Store,
    view: &Nip29View,
    pubkey: &str,
    local_host: &str,
    identities: &mut IdentityCaps,
) {
    if identities.refs.contains_key(pubkey) {
        return;
    }
    identities.refs.insert(
        pubkey.to_string(),
        pubkey_ref(store, view, pubkey, local_host),
    );
    if let Some(profile) = view.get_profile(pubkey) {
        identities.known_profiles.insert(pubkey.to_string());
        if !profile.slug.trim().is_empty() {
            identities.has_handle.insert(pubkey.to_string());
        }
        if !profile.agent_slug.is_empty() {
            identities
                .agent_slugs
                .insert(pubkey.to_string(), profile.agent_slug);
        }
        if profile.kind.is_backend() {
            identities.backend.insert(pubkey.to_string());
        }
    }
}

fn channel_readiness(view: &Nip29View, channel: &str) -> ChannelReadiness {
    match view.get_channel(channel) {
        Some(ch) if !ch.is_archived() => ChannelReadiness::Ready,
        Some(_) => ChannelReadiness::Archived,
        None => ChannelReadiness::Missing,
    }
}

fn reply_nudge_for_message(
    view: &Nip29View,
    self_pubkey: &str,
    channel_h: &str,
    message_id: &str,
    created_at: u64,
    mention: bool,
) -> bool {
    if !mention || self_pubkey.is_empty() {
        return false;
    }
    view.should_render_reply_nudge(channel_h, message_id, self_pubkey, created_at)
}
