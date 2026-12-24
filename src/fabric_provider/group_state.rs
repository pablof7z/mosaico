use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::Result;

use super::Nip29Provider;
use crate::group_snapshot::{decode_snapshots, GroupAvailability, GroupSnapshot};

impl Nip29Provider {
    pub(crate) fn current_group_snapshot(&self, group: &str) -> Option<GroupSnapshot> {
        self.view
            .current()
            .group_snapshots()
            .iter()
            .find(|snapshot| {
                snapshot.id == group
                    && (snapshot.metadata.is_some()
                        || snapshot.admins_observed
                        || snapshot.members_observed
                        || !snapshot.admins.is_empty()
                        || !snapshot.members.is_empty())
            })
            .cloned()
    }

    pub(crate) async fn try_fetch_group_parent(&self, group: &str) -> Result<Option<String>> {
        let metadata = match self
            .current_group_snapshot(group)
            .and_then(|snapshot| snapshot.metadata)
        {
            Some(metadata) => metadata,
            None => match self.relay_group_snapshot(group).await?.metadata {
                Some(metadata) => metadata,
                None => return Ok(None),
            },
        };
        Ok(metadata.tags.iter().find_map(|row| {
            if row.first().map(String::as_str) == Some("parent") {
                row.get(1).filter(|parent| !parent.is_empty()).cloned()
            } else {
                None
            }
        }))
    }

    pub(crate) async fn group_snapshot(&self, group: &str) -> Result<GroupSnapshot> {
        if let Some(snapshot) = self
            .current_group_snapshot(group)
            .filter(GroupSnapshot::is_complete)
        {
            return Ok(snapshot);
        }
        self.relay_group_snapshot(group).await
    }

    /// Read `group`'s records directly from the relay itself, bypassing the
    /// decoded view and local `MemoryDatabase` cache so recent mutations and
    /// `kind:9008` deletions are reflected faithfully.
    pub(crate) async fn relay_group_snapshot(&self, group: &str) -> Result<GroupSnapshot> {
        let _serial = self.group_read.lock().await;
        let events = self
            .runtime
            .fetch_group_events(group, Duration::from_secs(5))
            .await?;
        Ok(decode_snapshots(
            &events,
            &BTreeSet::from([group.to_string()]),
            GroupAvailability::Ready,
        )
        .into_iter()
        .next()
        .unwrap_or_else(|| empty_snapshot(group)))
    }

    pub async fn fetch_channel(&self, group: &str) -> Result<Option<crate::state::Channel>> {
        let metadata = match self
            .current_group_snapshot(group)
            .and_then(|snapshot| snapshot.metadata)
        {
            Some(metadata) => metadata,
            None => match self.relay_group_snapshot(group).await?.metadata {
                Some(metadata) => metadata,
                None => return Ok(None),
            },
        };
        let parent = metadata
            .tags
            .iter()
            .find(|row| row.first().map(String::as_str) == Some("parent"))
            .and_then(|row| row.get(1))
            .cloned()
            .unwrap_or_default();
        let as_of = metadata.as_of.as_secs();
        Ok(Some(crate::state::Channel {
            channel_h: group.to_string(),
            name: metadata.name.unwrap_or_default(),
            about: metadata.about.unwrap_or_default(),
            parent,
            created_at: as_of,
            updated_at: as_of,
        }))
    }
}

fn empty_snapshot(group: &str) -> GroupSnapshot {
    GroupSnapshot {
        id: group.to_string(),
        metadata: None,
        admins: Vec::new(),
        members: Vec::new(),
        admins_observed: false,
        members_observed: false,
        availability: GroupAvailability::Ready,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fabric::nip29::view::Nip29ViewStore;
    use crate::nostr_runtime::tests::relay::{AckMode, TestRelay};
    use nostr::prelude::{Event, EventBuilder, FinalizeEvent, Keys, Kind, Tag};
    use std::sync::Arc;

    fn group_records(relay_keys: &Keys, group: &str, admin: &Keys) -> Vec<Event> {
        let pk = admin.public_key().to_hex();
        vec![
            EventBuilder::new(Kind::Custom(39_000), "")
                .tags([Tag::custom("d", [group]), Tag::custom("name", [group])])
                .finalize(relay_keys)
                .unwrap(),
            EventBuilder::new(Kind::Custom(39_001), "")
                .tags([
                    Tag::custom("d", [group]),
                    Tag::custom("p", [pk.as_str(), "admin"]),
                ])
                .finalize(relay_keys)
                .unwrap(),
            EventBuilder::new(Kind::Custom(39_002), "")
                .tags([Tag::custom("d", [group]), Tag::custom("p", [pk.as_str()])])
                .finalize(relay_keys)
                .unwrap(),
        ]
    }

    #[tokio::test]
    async fn relay_group_snapshot_evicts_deleted_group_instead_of_returning_cached_ghost() {
        let relay_keys = Keys::generate();
        let admin = Keys::generate();
        let records = group_records(&relay_keys, "ghost-room", &admin);
        let relay = TestRelay::new(AckMode::Accept, records);
        let runtime =
            crate::nostr_runtime::tests::runtime(&relay, Duration::from_millis(500)).await;
        let view = Arc::new(Nip29ViewStore::default());
        let provider = Nip29Provider::new(
            Arc::clone(&runtime),
            Arc::clone(&view),
            Arc::new(crate::state::StoreLock::new(
                crate::state::Store::open_memory().unwrap(),
            )),
            admin.public_key(),
            None,
            Vec::new(),
        );

        let before = provider.relay_group_snapshot("ghost-room").await.unwrap();
        assert!(before.metadata.is_some());
        assert_eq!(before.admins.len(), 1);

        // Simulate Croissant kind:9008 deletion: group disappears with no tombstone.
        relay.replace_events(Vec::new());

        let after = provider.relay_group_snapshot("ghost-room").await.unwrap();
        assert!(
            after.metadata.is_none() && after.admins.is_empty() && after.members.is_empty(),
            "deleted group must not ghost back from MemoryDatabase: {after:?}"
        );
    }

    #[tokio::test]
    async fn partial_metadata_only_view_falls_back_to_relay_for_complete_roster() {
        let relay_keys = Keys::generate();
        let admin = Keys::generate();
        let records = group_records(&relay_keys, "partial-room", &admin);
        let meta_only = vec![records[0].clone()];
        let relay = TestRelay::new(AckMode::Accept, records);
        let runtime =
            crate::nostr_runtime::tests::runtime(&relay, Duration::from_millis(500)).await;
        let view = Arc::new(Nip29ViewStore::default());
        view.replace_group_scope(BTreeSet::from(["partial-room".into()]), BTreeSet::new());
        view.replace(meta_only);
        let provider = Nip29Provider::new(
            Arc::clone(&runtime),
            Arc::clone(&view),
            Arc::new(crate::state::StoreLock::new(
                crate::state::Store::open_memory().unwrap(),
            )),
            admin.public_key(),
            None,
            Vec::new(),
        );

        let cached = provider.current_group_snapshot("partial-room").unwrap();
        assert!(cached.metadata.is_some());
        assert!(!cached.is_complete());

        let resolved = provider.group_snapshot("partial-room").await.unwrap();
        assert!(resolved.is_complete());
        assert_eq!(resolved.admins.len(), 1);
        assert_eq!(resolved.admins[0].pubkey, admin.public_key());
    }

    #[tokio::test]
    async fn relay_group_snapshot_fails_closed_on_closed_and_timeout_without_evicting_cache() {
        use crate::nostr_runtime::tests::relay::ReqMode;
        use nostr::prelude::Filter;

        let relay_keys = Keys::generate();
        let admin = Keys::generate();
        let records = group_records(&relay_keys, "closed-room", &admin);
        let relay = TestRelay::new(AckMode::Accept, records);
        let runtime =
            crate::nostr_runtime::tests::runtime(&relay, Duration::from_millis(500)).await;
        // Populate MemoryDatabase via a normal demand.
        let filter = Filter::new()
            .kinds([
                Kind::Custom(39_000),
                Kind::Custom(39_001),
                Kind::Custom(39_002),
            ])
            .identifier("closed-room");
        runtime.replace_demand("seed", vec![filter]).await.unwrap();
        runtime
            .wait_for_eose("seed", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(runtime.snapshot().await.unwrap().events.len(), 3);

        // Relay sends CLOSED: must return Err and preserve MemoryDatabase.
        relay.set_req_mode(ReqMode::Close("auth-required: test".into()));
        let closed_err = runtime
            .fetch_group_events("closed-room", Duration::from_millis(300))
            .await;
        assert!(
            closed_err.is_err(),
            "CLOSED must fail closed, not return Ok(empty)"
        );
        assert_eq!(
            runtime.snapshot().await.unwrap().events.len(),
            3,
            "CLOSED must not evict cached records"
        );

        // Relay goes silent (timeout): must return Err and preserve MemoryDatabase.
        relay.set_req_mode(ReqMode::Silent);
        let timeout_err = runtime
            .fetch_group_events("closed-room", Duration::from_millis(150))
            .await;
        assert!(
            timeout_err.is_err(),
            "timeout must fail closed, not return Ok(empty)"
        );
        assert_eq!(
            runtime.snapshot().await.unwrap().events.len(),
            3,
            "timeout must not evict cached records"
        );
    }
}
