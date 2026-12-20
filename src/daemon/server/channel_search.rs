//! Read-only local-cache channel message search RPC.

use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod cursor;
use cursor::{decode_cursor, encode_cursor};

#[derive(Debug, Default, Deserialize)]
struct SearchParams {
    #[serde(default)]
    from: Vec<String>,
    #[serde(default)]
    to: Vec<String>,
    #[serde(default)]
    contains: Vec<String>,
    #[serde(default)]
    channels: Vec<String>,
    since: Option<u64>,
    until: Option<u64>,
    limit: Option<u32>,
    cursor: Option<String>,
    /// Deliberately rejected. Channel `/` is the all-cache scope.
    workspace: Option<serde_json::Value>,
}

#[derive(Debug, Serialize)]
struct SearchResponse {
    channels: Vec<SearchChannel>,
    next_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
struct SearchChannel {
    r#ref: String,
    messages: Vec<SearchMessage>,
}

#[derive(Debug, Serialize)]
struct SearchMessage {
    id: String,
    from: String,
    recipients: Vec<String>,
    body: String,
    created_at: u64,
    attachment_dir: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    questions: Vec<nip29_questions::Question>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    answers: Vec<nip29_questions::QuestionAnswer>,
}

pub(in crate::daemon::server) fn rpc_channel_search(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let params: SearchParams =
        serde::Deserialize::deserialize(params).context("invalid channel_search parameters")?;
    validate_params(&params)?;
    let query = if let Some(cursor) = params.cursor.as_deref() {
        decode_cursor(cursor)?
    } else {
        query_from_params(state, &params)?
    };
    let view = state.view();
    let page =
        state.with_store(|store| crate::message_search::search_messages(&view, store, &query))?;
    let next_cursor = page
        .next
        .as_ref()
        .map(|position| encode_cursor(&query, position))
        .transpose()?;
    let channels = render_groups(state, page.hits)?;
    Ok(serde_json::to_value(SearchResponse {
        channels,
        next_cursor,
    })?)
}
fn query_from_params(
    state: &Arc<DaemonState>,
    params: &SearchParams,
) -> Result<crate::message_search::MessageSearchQuery> {
    let limit = params
        .limit
        .unwrap_or(crate::message_search::MESSAGE_SEARCH_DEFAULT_LIMIT);
    anyhow::ensure!(
        (1..=crate::message_search::MESSAGE_SEARCH_MAX_LIMIT).contains(&limit),
        "limit must be between 1 and {}",
        crate::message_search::MESSAGE_SEARCH_MAX_LIMIT
    );

    let view = state.view();
    let (from_pubkeys, to_pubkeys, channels) = state.with_store(|store| {
        Ok::<_, anyhow::Error>((
            resolve_identities(&view, store, &params.from)?,
            resolve_identities(&view, store, &params.to)?,
            resolve_channel_scopes(&view, &params.channels)?,
        ))
    })?;
    let mut contains = params
        .contains
        .iter()
        .map(|value| value.to_lowercase())
        .collect::<Vec<_>>();
    contains.sort();
    contains.dedup();
    Ok(crate::message_search::MessageSearchQuery {
        channels,
        from_pubkeys,
        to_pubkeys,
        contains,
        since: params.since,
        until: params.until,
        limit,
        before: None,
        backend_pubkey: Some(state.backend_pubkey()),
    })
}

fn validate_params(params: &SearchParams) -> Result<()> {
    anyhow::ensure!(
        params.workspace.is_none(),
        "--workspace is not supported; omit channels or use --channel '#'"
    );
    if params.cursor.is_some() {
        anyhow::ensure!(
            params.from.is_empty()
                && params.to.is_empty()
                && params.contains.is_empty()
                && params.channels.is_empty()
                && params.since.is_none()
                && params.until.is_none()
                && params.limit.is_none(),
            "--cursor resumes its bound query and cannot be combined with search filters"
        );
        return Ok(());
    }
    if let (Some(since), Some(until)) = (params.since, params.until) {
        anyhow::ensure!(since <= until, "--since must not be later than --until");
    }
    for (label, values) in [
        ("from", &params.from),
        ("to", &params.to),
        ("contains", &params.contains),
        ("channel", &params.channels),
    ] {
        anyhow::ensure!(
            values.iter().all(|value| !value.is_empty()),
            "{label} filter must not be empty"
        );
    }
    Ok(())
}

fn resolve_identities(
    view: &crate::fabric::nip29::view::Nip29View,
    store: &Store,
    selectors: &[String],
) -> Result<Vec<String>> {
    let mut pubkeys = selectors
        .iter()
        .map(|selector| {
            crate::message_search::resolve_message_search_identity(view, store, selector)
        })
        .collect::<Result<Vec<_>>>()?;
    pubkeys.sort();
    pubkeys.dedup();
    Ok(pubkeys)
}

fn resolve_channel_scopes(
    view: &crate::fabric::nip29::view::Nip29View,
    selectors: &[String],
) -> Result<Vec<String>> {
    // Bare `#` means every channel in the current current NIP-29 view.
    if selectors.is_empty() || selectors.iter().any(|selector| selector.trim() == "#") {
        return Ok(Vec::new());
    }
    let channels = view.list_channels();
    let mut by_parent: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for channel in &channels {
        by_parent
            .entry(channel.parent.as_str())
            .or_default()
            .push(channel.channel_h.as_str());
    }
    let mut selected = BTreeSet::new();
    for selector in selectors {
        absolute::require_full_path("--channel", selector)?;
        let root = match absolute::resolve_absolute_channel_ref(view, selector) {
            ChannelResolution::Unique(channel) => channel,
            ChannelResolution::NotFound => {
                anyhow::bail!("{}", absolute::describe_missing_channel(view, selector))
            }
        };
        let mut stack = vec![root];
        let mut visited = 0usize;
        while let Some(channel) = stack.pop() {
            visited += 1;
            anyhow::ensure!(
                visited <= 10_000,
                "channel subtree exceeds 10000 locally cached rows"
            );
            if !selected.insert(channel.clone()) {
                continue;
            }
            if let Some(children) = by_parent.get(channel.as_str()) {
                stack.extend(children.iter().map(|child| (*child).to_string()));
            }
        }
    }
    Ok(selected.into_iter().collect())
}

fn render_groups(
    state: &Arc<DaemonState>,
    hits: Vec<crate::message_search::MessageSearchHit>,
) -> Result<Vec<SearchChannel>> {
    let view = state.view();
    state.with_store(|store| {
        let mut groups = Vec::<SearchChannel>::new();
        let mut indices = HashMap::<String, usize>::new();
        for hit in hits {
            let channel_h = hit.message.channel_h.clone();
            let index = match indices.get(&channel_h) {
                Some(index) => *index,
                None => {
                    let reference = crate::channel_ref::full_channel_ref(&view, &channel_h);
                    anyhow::ensure!(
                        !reference.is_empty(),
                        "cached message {} has no complete public channel path",
                        hit.message.message_id
                    );
                    let index = groups.len();
                    groups.push(SearchChannel {
                        r#ref: reference,
                        messages: Vec::new(),
                    });
                    indices.insert(channel_h, index);
                    index
                }
            };
            let from = crate::fabric_context::refs::pubkey_ref(
                store,
                &view,
                &hit.message.author_pubkey,
                &state.host(),
            );
            let recipients = hit
                .recipients
                .iter()
                .map(|edge| {
                    crate::fabric_context::refs::pubkey_ref(
                        store,
                        &view,
                        &edge.recipient_pubkey,
                        &state.host(),
                    )
                })
                .collect();
            groups[index].messages.push(SearchMessage {
                id: crate::util::short_id(&hit.message.message_id),
                from,
                recipients,
                body: crate::profile::rewrite_body_mentions(&view, &hit.message.body),
                created_at: hit.message.created_at,
                attachment_dir: hit.message.attachment_dir,
                questions: hit.message.questions,
                answers: hit
                    .message
                    .answer
                    .map(|a| a.answers().to_vec())
                    .unwrap_or_default(),
            });
        }
        Ok(groups)
    })
}

#[cfg(test)]
#[path = "channel_search/tests.rs"]
mod tests;
