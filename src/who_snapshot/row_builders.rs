use super::{scope::work_root_for, WhoRow, WhoSource};
use crate::state::{Session, Status};
use anyhow::Result;

/// Build a local-session row. Relay-confirmed agent-supplied status wins when present.
pub(super) fn local_row(
    aggregation: &crate::who_aggregation::WhoAggregation,
    s: &Session,
    channel: &str,
    local_host: &str,
    now: u64,
) -> Result<WhoRow> {
    let instance = local_instance(aggregation, s);
    let presence = aggregation.local_session_presence(s);
    let work_root = s.work_root.clone();
    Ok(WhoRow {
        source: WhoSource::Local,
        state: presence.state,
        slug: instance.display_slug(),
        channel: channel.to_string(),
        status: presence.title,
        activity: presence.activity,
        host: local_host.to_string(),
        age_secs: Some(now.saturating_sub(presence.observed_at)),
        rel_cwd: String::new(),
        remote: false,
        work_root_display: work_root.clone(),
        work_root,
    })
}

pub(super) fn local_instance(
    aggregation: &crate::who_aggregation::WhoAggregation,
    s: &Session,
) -> crate::identity::SessionIdentity {
    aggregation
        .session_identity(&s.pubkey)
        .cloned()
        .expect("live session is missing its identity projection")
}

/// Build a peer row from relay-confirmed status.
///
/// A peer whose `kind:0` profile has not arrived yet has an unknown host and
/// must not be mislabeled as running on `local_host`.
pub(super) fn peer_row(
    aggregation: &crate::who_aggregation::WhoAggregation,
    st: &Status,
    local_host: &str,
    now: u64,
) -> Result<WhoRow> {
    let host = aggregation
        .profile(&st.pubkey)
        .map(|p| p.host.clone())
        .filter(|h| !h.is_empty())
        .unwrap_or_default();
    let work_root = work_root_for(aggregation, &st.channel_h)?;
    let presence = crate::session_presence::remote(st);
    Ok(WhoRow {
        source: WhoSource::Peer,
        state: presence.state,
        slug: peer_slug(aggregation, st),
        channel: st.channel_h.clone(),
        status: presence.title,
        activity: presence.activity,
        remote: host.trim().is_empty() || host.trim() != local_host,
        host,
        age_secs: Some(now.saturating_sub(presence.observed_at)),
        rel_cwd: String::new(),
        work_root_display: work_root.clone(),
        work_root,
    })
}

pub(super) fn peer_slug(
    aggregation: &crate::who_aggregation::WhoAggregation,
    st: &Status,
) -> String {
    if !st.slug.is_empty() {
        return st.slug.clone();
    }
    aggregation
        .display_slug(&st.pubkey)
        .unwrap_or_else(|| crate::util::pubkey_short(&st.pubkey))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fabric::nip29::view::{Nip29ViewStore, TestGroup, TestGroupDelivery};

    #[test]
    fn current_peer_row_preserves_reported_working_state_and_activity() {
        let store = crate::state::Store::open_memory().unwrap();
        let view_store = Nip29ViewStore::default();
        view_store.install_test_group_delivery(TestGroupDelivery::new([
            TestGroup::new("root").metadata("root", "", "", 1)
        ]));
        let status = Status {
            pubkey: "peer".into(),
            channel_h: "root".into(),
            slug: "reviewer".into(),
            title: "Reviewing".into(),
            activity: "stale live activity".into(),
            workspace: "mosaico".into(),
            branch: "feat/context".into(),
            state: crate::session_state::SessionState::Working,
            state_since: 90,
            last_seen: 90,
            updated_at: 90,
            expiration: 100,
        };
        let aggregation = crate::who_aggregation::WhoAggregation::load(
            &store,
            &view_store.current(),
            &Default::default(),
        )
        .unwrap();
        let row = peer_row(&aggregation, &status, "laptop", 101).unwrap();
        assert_eq!(row.state, crate::session_state::SessionState::Working);
        assert_eq!(row.activity, "stale live activity");
        assert!(row.host.is_empty());
        assert!(
            row.remote,
            "peer without kind:0 profile must not claim local_host"
        );
    }
}
