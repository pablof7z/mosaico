use super::super::DaemonState;
use super::TaggedRecipient;
use crate::fabric::nip29::view::Nip29View;
use crate::session_state::SessionState;
use crate::state::{Message, Store};
use anyhow::Result;
use serde::Serialize;
use std::sync::Arc;

#[cfg(test)]
#[path = "notice/recipient_tests.rs"]
mod recipient_tests;
#[cfg(test)]
#[path = "notice/tests.rs"]
mod tests;

const COORDINATION_GUIDE: &str = "~/.agents/skills/mosaico/references/coordination-guide.md";
const UNHOSTED_NOTICE_CODE: &str = "unhosted_return_path";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Notice {
    level: &'static str,
    pub(super) code: &'static str,
    pub(super) summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tagged_agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    typed_label: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    candidates: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_agent_state: Option<&'static str>,
}

pub(super) fn unhosted_no_return_path() -> Notice {
    Notice {
        level: "warn",
        code: "unhosted_no_return_path",
        summary: "WARN: This session is unhosted and has no active or requested wait for replies. \
                  A later response will queue but cannot resume you. Read \
                  `~/.agents/skills/mosaico/references/unhosted.md`."
            .to_string(),
        channel: None,
        tagged_agent: None,
        typed_label: None,
        candidates: Vec::new(),
        matched_agent: None,
        matched_agent_state: None,
    }
}

pub(super) fn redundant_prefix(label: String) -> Notice {
    Notice {
        level: "notice",
        code: "redundant_tag_prefix",
        summary: format!(
            "NOTICE: Removed a redundant leading agent label. \
             `--tag {label}` already adds the @{label} mention; \
             do not include it at the start of `--message`."
        ),
        channel: None,
        tagged_agent: Some(label),
        typed_label: None,
        candidates: Vec::new(),
        matched_agent: None,
        matched_agent_state: None,
    }
}

pub(super) fn recipient_suspension(label: Option<&str>, subject: String) -> Notice {
    Notice {
        level: "warn",
        code: "recipient_suspension",
        summary: format!(
            "Reminder: {subject} is suspended and will receive this message after manual resumption."
        ),
        channel: None,
        tagged_agent: label.map(str::to_string),
        typed_label: None,
        candidates: Vec::new(),
        matched_agent: None,
        matched_agent_state: None,
    }
}

pub(super) fn ack_like(message: &str) -> Option<Notice> {
    is_ack_like(message).then(|| Notice {
        level: "info",
        code: "ack_like_chat",
        summary: format!(
            "INFO: Was this simply an ACK? Next time use \
             `mosaico channel react <message-id> \"👍\"`. Read `{COORDINATION_GUIDE}`."
        ),
        channel: None,
        tagged_agent: None,
        typed_label: None,
        candidates: Vec::new(),
        matched_agent: None,
        matched_agent_state: None,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn untagged_agent_prefix(
    store: &Store,
    view: &Nip29View,
    message: &str,
    channel: &str,
    channel_ref: String,
    self_pubkey: &str,
    backend_pubkey: &str,
    liveness: &crate::session_presence::DeliveryLiveness,
) -> Result<Option<Notice>> {
    let Some(typed_label) = leading_label(message) else {
        return Ok(None);
    };
    let candidates =
        participant_candidates(store, view, channel, self_pubkey, backend_pubkey, liveness)?;
    let exact = matching_candidates(&typed_label, &candidates, true);
    let matched = if exact.is_empty() {
        matching_candidates(&typed_label, &candidates, false)
    } else {
        exact
    };
    if matched.is_empty() {
        return Ok(None);
    }
    if matched.len() > 1 {
        let names = matched
            .iter()
            .map(|candidate| candidate.handle.clone())
            .collect::<Vec<_>>();
        let shown = names
            .iter()
            .map(|name| format!("@{name}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(Some(Notice {
            level: "warn",
            code: "untagged_agent_prefix_ambiguous",
            summary: format!(
                "WARN: This message published but won't tag anyone. \
                 \"{typed_label}:\" matches multiple agents: {shown}. No recipient was inferred."
            ),
            channel: None,
            tagged_agent: None,
            typed_label: Some(typed_label),
            candidates: names,
            matched_agent: None,
            matched_agent_state: None,
        }));
    }

    let candidate = &matched[0];
    let idle = candidate.state == SessionState::Idle;
    let idle_note = idle.then(|| {
        format!(
            " @{} was idle when this message was sent. Ambient chat will not start its turn, \
             so tag it explicitly if it should see this now.",
            candidate.handle
        )
    });
    Ok(Some(Notice {
        level: "warn",
        code: "untagged_agent_prefix",
        summary: format!(
            "WARN: This message published but won't tag anyone. \
             \"{typed_label}:\" looks like @{}. It remains ambient channel context \
             and will be picked up whenever agents next run.{}",
            candidate.handle,
            idle_note.as_deref().unwrap_or_default()
        ),
        channel: Some(channel_ref),
        tagged_agent: None,
        typed_label: Some(typed_label),
        candidates: vec![candidate.handle.clone()],
        matched_agent: Some(candidate.handle.clone()),
        matched_agent_state: idle.then_some("idle"),
    }))
}

fn is_ack_like(message: &str) -> bool {
    let normalized = message
        .trim()
        .trim_end_matches(['.', '!', ','])
        .trim()
        .to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "ack"
            | "acknowledged"
            | "got it"
            | "gotcha"
            | "ok"
            | "okay"
            | "sounds good"
            | "thank you"
            | "thanks"
            | "will do"
            | "👍"
            | "✅"
            | "👀"
    )
}

fn leading_label(message: &str) -> Option<String> {
    let trimmed = message.trim_start();
    let (label, rest) = trimmed.split_once(':')?;
    if label.is_empty()
        || !label
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        || !rest.starts_with(char::is_whitespace)
    {
        return None;
    }
    Some(label.to_string())
}

#[derive(Clone, Debug)]
struct Candidate {
    handle: String,
    state: SessionState,
}

fn participant_candidates(
    store: &Store,
    view: &Nip29View,
    channel: &str,
    self_pubkey: &str,
    backend_pubkey: &str,
    liveness: &crate::session_presence::DeliveryLiveness,
) -> Result<Vec<Candidate>> {
    let mut candidates = Vec::new();
    for member in view.list_channel_members(channel) {
        if member.pubkey == self_pubkey || member.pubkey == backend_pubkey {
            continue;
        }
        let profile = view.get_profile(&member.pubkey);
        if profile
            .as_ref()
            .is_some_and(|profile| profile.kind.is_backend())
        {
            continue;
        }
        let session = store.get_session(&member.pubkey)?;
        let status = view.get_status(&member.pubkey, channel);
        if session.is_none() && status.is_none() {
            continue;
        }
        if session.is_none()
            && profile.as_ref().is_some_and(|profile| {
                profile.agent_slug.trim().is_empty() && !profile.kind.is_backend()
            })
        {
            continue;
        }
        let handle = if let Some(session) = session.as_ref() {
            store
                .session_identity(&session.pubkey)?
                .map(|identity| identity.display_slug())
        } else {
            status
                .as_ref()
                .map(|status| status.slug.trim().to_string())
                .filter(|slug| !slug.is_empty())
                .or_else(|| {
                    profile
                        .as_ref()
                        .map(|profile| profile.slug.trim().to_string())
                        .filter(|slug| !slug.is_empty())
                })
        };
        let Some(handle) = handle else {
            continue;
        };
        let state = match (session.as_ref(), status.as_ref()) {
            (Some(session), published) => {
                crate::session_presence::local(store, session, published, liveness).state
            }
            (None, Some(status)) => crate::session_presence::remote(status).state,
            (None, None) => SessionState::Offline,
        };
        candidates.push(Candidate { handle, state });
    }
    candidates.sort_by_key(|candidate| candidate.handle.to_ascii_lowercase());
    candidates.dedup_by(|left, right| left.handle.eq_ignore_ascii_case(&right.handle));
    Ok(candidates)
}

pub(super) fn unhosted_notices(
    state: &Arc<DaemonState>,
    session: &crate::state::Session,
    channel: &str,
    expected_authors: &[String],
    wait_intent: bool,
    shown_at: u64,
) -> Vec<Notice> {
    match maybe_warn_unhosted(
        state,
        session,
        channel,
        expected_authors,
        wait_intent,
        shown_at,
    ) {
        Ok(notice) => notice.into_iter().collect(),
        Err(error) => {
            tracing::error!(%error, "unhosted return-path notice unavailable");
            Vec::new()
        }
    }
}

pub(super) fn maybe_warn_unhosted(
    state: &Arc<DaemonState>,
    session: &crate::state::Session,
    channel: &str,
    expected_authors: &[String],
    wait_intent: bool,
    shown_at: u64,
) -> Result<Option<Notice>> {
    if !session.admitted_transport.is_empty()
        || super::super::session_delivery::extension_delivery_live(state, session)
        || expected_authors.is_empty()
        || wait_intent
        || state.has_matching_active_wait(session, channel, expected_authors)
    {
        return Ok(None);
    }
    let claimed = state.with_store(|store| {
        store.claim_session_notice(
            &session.pubkey,
            session.runtime_generation,
            UNHOSTED_NOTICE_CODE,
            shown_at,
        )
    })?;
    Ok(claimed.then(unhosted_no_return_path))
}

pub(super) fn suspension_notices(
    store: &Store,
    view: &Nip29View,
    recipients: &[TaggedRecipient],
    liveness: &crate::session_presence::DeliveryLiveness,
) -> Result<Vec<Notice>> {
    let notices = recipients
        .iter()
        .map(|recipient| {
            suspension_notice(
                store,
                view,
                &recipient.pubkey,
                &recipient.channel,
                Some(&recipient.label),
                liveness,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(notices.into_iter().flatten().collect())
}

pub(super) fn reply_suspension_notices(
    store: &Store,
    view: &Nip29View,
    original: &Message,
    liveness: &crate::session_presence::DeliveryLiveness,
) -> Result<Vec<Notice>> {
    suspension_notice(
        store,
        view,
        &original.author_pubkey,
        &original.channel_h,
        None,
        liveness,
    )
    .map(|n| n.into_iter().collect())
}

pub(super) fn suspension_notice(
    store: &Store,
    view: &Nip29View,
    pubkey: &str,
    channel: &str,
    target_label: Option<&str>,
    liveness: &crate::session_presence::DeliveryLiveness,
) -> Result<Option<Notice>> {
    let (state, observed_label) = recipient_presence(store, view, pubkey, channel, liveness)?;
    if state != SessionState::Suspended {
        return Ok(None);
    }
    let label = target_label
        .and_then(normalize_label)
        .or_else(|| observed_label.as_deref().and_then(normalize_label));
    let subject = label
        .map(|label| format!("@{label}"))
        .unwrap_or_else(|| "This recipient".to_string());
    Ok(Some(recipient_suspension(label, subject)))
}

fn recipient_presence(
    store: &Store,
    view: &Nip29View,
    pubkey: &str,
    channel: &str,
    liveness: &crate::session_presence::DeliveryLiveness,
) -> Result<(SessionState, Option<String>)> {
    let local = store.get_session(pubkey)?;
    if let Some(session) = local {
        let published = view.get_status(pubkey, channel);
        let state =
            crate::session_presence::local(store, &session, published.as_ref(), liveness).state;
        let label = store
            .session_identity(&session.pubkey)?
            .map(|identity| identity.display_slug())
            .or(Some(session.agent_slug));
        return Ok((state, label));
    }

    let status = view.get_status(pubkey, channel);
    Ok(match status {
        Some(status) => (
            crate::session_presence::remote(&status).state,
            Some(status.slug),
        ),
        None => (SessionState::Offline, None),
    })
}

fn normalize_label(label: &str) -> Option<&str> {
    let label = label.trim().trim_start_matches('@');
    (!label.is_empty()).then_some(label)
}

fn matching_candidates<'a>(
    typed: &str,
    candidates: &'a [Candidate],
    exact: bool,
) -> Vec<&'a Candidate> {
    candidates
        .iter()
        .filter(|candidate| {
            if exact {
                candidate.handle.eq_ignore_ascii_case(typed)
            } else {
                candidate
                    .handle
                    .to_ascii_lowercase()
                    .starts_with(&typed.to_ascii_lowercase())
            }
        })
        .collect()
}
