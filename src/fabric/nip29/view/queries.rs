//! Pure read queries over a single decoded `Nip29View` snapshot.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;

use crate::domain::read_model::{
    Channel, ChannelMember, Message, MessageRecipient, Profile, ReactionRow, RelayEvent, Status,
};
use crate::idref;

use super::{Nip29View, ReactionProjection};

impl Nip29View {
    // -- Channels -------------------------------------------------------------

    pub(crate) fn channel_id_for_name(&self, parent: &str, name: &str) -> Option<String> {
        self.groups().channel_id_for_name(parent, name)
    }

    pub(crate) fn get_channel(&self, channel_h: &str) -> Option<Channel> {
        self.groups().get_channel(channel_h)
    }

    pub(crate) fn list_channels(&self) -> Vec<Channel> {
        self.groups().list_channels()
    }

    pub(crate) fn is_archived_channel(&self, channel_h: &str) -> bool {
        self.get_channel(channel_h)
            .is_some_and(|channel| channel.is_archived())
    }

    pub(crate) fn list_root_channels(&self) -> Vec<Channel> {
        self.groups().list_root_channels()
    }

    pub(crate) fn channel_parent(&self, channel_h: &str) -> crate::domain::ObservedParent {
        self.groups().channel_parent(channel_h)
    }

    // -- Members --------------------------------------------------------------

    pub(crate) fn is_channel_admin(&self, channel_h: &str, pubkey: &str) -> bool {
        self.groups().is_channel_admin(channel_h, pubkey)
    }

    pub(crate) fn is_channel_member(&self, channel_h: &str, pubkey: &str) -> bool {
        self.groups().is_channel_member(channel_h, pubkey)
    }

    pub(crate) fn list_channel_members(&self, channel_h: &str) -> Vec<ChannelMember> {
        self.groups().list_channel_members(channel_h)
    }

    // -- Profiles -------------------------------------------------------------

    pub(crate) fn get_profile(&self, pubkey: &str) -> Option<Profile> {
        self.profile(pubkey).cloned()
    }

    pub(crate) fn list_backend_profiles(&self) -> Vec<Profile> {
        let mut profiles = self
            .profiles()
            .iter()
            .filter(|profile| profile.kind.is_backend())
            .cloned()
            .collect::<Vec<_>>();
        profiles
            .sort_by(|left, right| (&left.host, &left.pubkey).cmp(&(&right.host, &right.pubkey)));
        profiles
    }

    pub(crate) fn resolve_agent_pubkey(&self, slug: &str, host: &str) -> Option<String> {
        let name = idref::agent_label(slug, host);
        let mut matches = self
            .profiles()
            .iter()
            .filter(|profile| {
                !profile.kind.is_backend()
                    && profile.host == host
                    && (profile.slug == slug || profile.name == name)
            })
            .map(|profile| profile.pubkey.clone())
            .collect::<Vec<_>>();
        matches.sort();
        matches.into_iter().next()
    }

    pub(crate) fn resolve_channel_member_handle_pubkey(
        &self,
        channel: &str,
        handle: &str,
    ) -> Result<Option<String>> {
        let handle = handle.trim();
        let mut matches = self
            .profiles()
            .iter()
            .filter(|profile| {
                !profile.kind.is_backend()
                    && !profile.agent_slug.is_empty()
                    && self.is_channel_member(channel, &profile.pubkey)
                    && (profile.name == handle || profile.slug == handle)
            })
            .map(|profile| profile.pubkey.clone())
            .collect::<Vec<_>>();
        matches.sort();
        matches.dedup();
        match matches.as_slice() {
            [] => Ok(None),
            [pubkey] => Ok(Some(pubkey.clone())),
            _ => anyhow::bail!(
                "handle {handle:?} is ambiguous in #{channel} (disambiguate with handle@host or pubkey)"
            ),
        }
    }

    pub(crate) fn resolve_profile_handle_pubkey(&self, handle: &str) -> Result<Option<String>> {
        let handle = handle.trim();
        let mut matches = self
            .profiles()
            .iter()
            .filter(|profile| {
                !profile.kind.is_backend()
                    && !profile.agent_slug.is_empty()
                    && (profile.name == handle || profile.slug == handle)
            })
            .map(|profile| profile.pubkey.clone())
            .collect::<Vec<_>>();
        matches.sort();
        matches.dedup();
        match matches.as_slice() {
            [] => Ok(None),
            [pubkey] => Ok(Some(pubkey.clone())),
            _ => anyhow::bail!("remote handle {handle:?} is ambiguous"),
        }
    }

    pub(crate) fn pubkey_for_backend_label(&self, label: &str) -> Option<String> {
        let mut matches = self
            .profiles()
            .iter()
            .filter(|profile| profile.kind.is_backend() && profile.host == label)
            .map(|profile| profile.pubkey.clone())
            .collect::<Vec<_>>();
        matches.sort();
        matches.into_iter().next()
    }

    pub(crate) fn resolve_slug_for_pubkey(&self, pubkey: &str) -> Option<String> {
        self.profile(pubkey)
            .map(|profile| {
                idref::session_handle_from_profile_name(&profile.slug, &profile.agent_slug)
            })
            .filter(|slug| !slug.is_empty())
    }

    // -- Status ---------------------------------------------------------------

    pub(crate) fn get_status(&self, pubkey: &str, channel_h: &str) -> Option<Status> {
        self.statuses()
            .iter()
            .find(|status| status.pubkey == pubkey && status.channel_h == channel_h)
            .cloned()
    }

    pub(crate) fn statuses_in_channel(&self, channel_h: &str) -> Vec<Status> {
        self.statuses()
            .iter()
            .filter(|status| status.channel_h == channel_h)
            .cloned()
            .collect()
    }

    pub(crate) fn list_status_sessions(
        &self,
        agent: Option<&str>,
        since: Option<u64>,
    ) -> Vec<Status> {
        self.statuses()
            .iter()
            .filter(|status| agent.is_none_or(|agent| status.slug == agent))
            .filter(|status| since.is_none_or(|since| status.updated_at >= since))
            .cloned()
            .collect()
    }

    // -- Messages -------------------------------------------------------------

    pub(crate) fn get_message_by_prefix(&self, prefix: &str) -> Result<Option<Message>> {
        if prefix.len() >= 64 {
            return Ok(self.get_message(prefix));
        }
        let mut matches = self
            .messages()
            .iter()
            .filter(|row| row.message.message_id.starts_with(prefix));
        let first = matches.next();
        if matches.next().is_some() {
            anyhow::bail!("ambiguous id prefix {prefix:?}: matches more than one message");
        }
        Ok(first.map(|row| row.message.clone()))
    }

    pub(crate) fn get_message(&self, message_id: &str) -> Option<Message> {
        self.message(message_id).map(|row| row.message.clone())
    }

    pub(crate) fn chat_messages_for_channel(
        &self,
        channel_h: &str,
        since: u64,
        limit: u32,
    ) -> Vec<Message> {
        self.messages_matching(limit, |message| {
            message.channel_h == channel_h && message.created_at > since
        })
    }

    pub(crate) fn recent_chat_messages_for_channel(
        &self,
        channel_h: &str,
        since: u64,
        limit: u32,
    ) -> Vec<Message> {
        let mut messages = self
            .messages()
            .iter()
            .map(|row| &row.message)
            .filter(|message| message.channel_h == channel_h && message.created_at > since)
            .cloned()
            .collect::<Vec<_>>();
        messages.sort_by(|left, right| {
            (&right.created_at, &right.message_id).cmp(&(&left.created_at, &left.message_id))
        });
        messages.truncate(limit as usize);
        messages
    }

    pub(crate) fn chat_messages_for_channel_after(
        &self,
        channel_h: &str,
        after_created_at: u64,
        after_id: &str,
        limit: u32,
    ) -> Vec<Message> {
        self.messages_matching(limit, |message| {
            message.channel_h == channel_h
                && (message.created_at > after_created_at
                    || (message.created_at == after_created_at
                        && message.message_id.as_str() > after_id))
        })
    }

    pub(crate) fn recent_chat_messages(&self, since: u64, limit: u32) -> Vec<Message> {
        let mut messages = self
            .messages()
            .iter()
            .map(|row| &row.message)
            .filter(|message| message.created_at >= since)
            .cloned()
            .collect::<Vec<_>>();
        messages.sort_by(|left, right| {
            (&right.created_at, &right.message_id).cmp(&(&left.created_at, &left.message_id))
        });
        messages.truncate(limit as usize);
        messages
    }

    pub(crate) fn latest_message_at_by_channel(&self) -> BTreeMap<String, u64> {
        let mut latest = BTreeMap::new();
        for row in self.messages() {
            latest
                .entry(row.message.channel_h.clone())
                .and_modify(|at: &mut u64| *at = (*at).max(row.message.created_at))
                .or_insert(row.message.created_at);
        }
        latest
    }

    pub(crate) fn pubkey_has_own_message_after_in_channel(
        &self,
        pubkey: &str,
        channel_h: &str,
        since: u64,
    ) -> bool {
        self.messages().iter().any(|row| {
            row.message.author_pubkey == pubkey
                && row.message.channel_h == channel_h
                && row.message.created_at > since
        })
    }

    pub(crate) fn should_render_reply_nudge(
        &self,
        channel_h: &str,
        message_id: &str,
        author_pubkey: &str,
        since: u64,
    ) -> bool {
        if self.has_reaction_from_pubkey_on_message(message_id, author_pubkey) {
            return false;
        }
        !self.pubkey_has_own_message_after_in_channel(author_pubkey, channel_h, since)
    }

    pub(crate) fn message_recipients(&self, message_id: &str) -> Vec<MessageRecipient> {
        self.message(message_id)
            .map(|row| row.recipients.clone())
            .unwrap_or_default()
    }

    fn messages_matching(&self, limit: u32, include: impl Fn(&Message) -> bool) -> Vec<Message> {
        let mut messages = self
            .messages()
            .iter()
            .map(|row| &row.message)
            .filter(|message| include(message))
            .cloned()
            .collect::<Vec<_>>();
        messages.sort_by(|left, right| {
            (&left.created_at, &left.message_id).cmp(&(&right.created_at, &right.message_id))
        });
        messages.truncate(limit as usize);
        messages
    }

    // -- Reactions ------------------------------------------------------------

    pub(crate) fn reactions_on_authored_after(
        &self,
        author_pubkey: &str,
        since: u64,
        limit: u32,
    ) -> Vec<ReactionRow> {
        let mut reactions = self
            .reactions()
            .iter()
            .filter_map(|reaction| {
                let message = &self.message(&reaction.target_message_id)?.message;
                (message.author_pubkey == author_pubkey
                    && reaction.created_at > since
                    && reaction.reactor_pubkey != author_pubkey)
                    .then(|| reaction_row(reaction, message.body.clone()))
            })
            .collect::<Vec<_>>();
        reactions.sort_by(|left, right| {
            (&left.created_at, &left.reaction_id).cmp(&(&right.created_at, &right.reaction_id))
        });
        reactions.truncate(limit as usize);
        reactions
    }

    pub(crate) fn recent_reactions_for_channel(
        &self,
        channel_h: &str,
        since: u64,
        limit: u32,
    ) -> Vec<ReactionRow> {
        let mut reactions = self
            .reactions()
            .iter()
            .filter(|reaction| reaction.channel_h == channel_h && reaction.created_at > since)
            .filter_map(|reaction| {
                let body = self
                    .message(&reaction.target_message_id)?
                    .message
                    .body
                    .clone();
                Some(reaction_row(reaction, body))
            })
            .collect::<Vec<_>>();
        reactions.sort_by(|left, right| {
            (&right.created_at, &right.reaction_id).cmp(&(&left.created_at, &left.reaction_id))
        });
        reactions.truncate(limit as usize);
        reactions
    }

    pub(crate) fn has_reaction_from_pubkey_on_message(
        &self,
        target_message_id: &str,
        reactor_pubkey: &str,
    ) -> bool {
        self.reactions().iter().any(|reaction| {
            reaction.target_message_id == target_message_id
                && reaction.reactor_pubkey == reactor_pubkey
        })
    }

    // -- Raw events -----------------------------------------------------------

    pub(crate) fn chat_for_channel(
        &self,
        channel_h: &str,
        since: u64,
        limit: u32,
    ) -> Vec<RelayEvent> {
        let mut events = self
            .events()
            .iter()
            .filter(|event| event.channel_h == channel_h && event.created_at >= since)
            .cloned()
            .collect::<Vec<_>>();
        events.sort_by(|left, right| {
            (&left.created_at, &left.id).cmp(&(&right.created_at, &right.id))
        });
        events.truncate(limit as usize);
        events
    }

    pub(crate) fn latest_message_at_by_pubkey(&self, channel_h: &str) -> HashMap<String, u64> {
        self.events()
            .iter()
            .filter(|event| {
                event.channel_h == channel_h
                    && event.kind == crate::fabric::nip29::wire::KIND_CHAT as u32
            })
            .fold(HashMap::new(), |mut latest, event| {
                latest
                    .entry(event.pubkey.clone())
                    .and_modify(|current| *current = (*current).max(event.created_at))
                    .or_insert(event.created_at);
                latest
            })
    }
}

fn reaction_row(reaction: &ReactionProjection, target_body: String) -> ReactionRow {
    ReactionRow {
        reaction_id: reaction.reaction_id.clone(),
        target_message_id: reaction.target_message_id.clone(),
        channel_h: reaction.channel_h.clone(),
        reactor_pubkey: reaction.reactor_pubkey.clone(),
        emoji: reaction.emoji.clone(),
        created_at: reaction.created_at,
        target_body,
    }
}
