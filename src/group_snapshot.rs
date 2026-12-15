//! Mosaico's local projection of relay-authoritative group records.
//!
//! These product-facing values are decoded from a complete current Nostr level.

use std::collections::BTreeSet;

use nostr::event::Event;
use nostr::key::PublicKey;

// ---------------------------------------------------------------- availability

/// Whether relay-authoritative group records are currently available.
///
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupAvailability {
    /// Relay-live records arrived; the snapshot reflects current relay state.
    Ready,
}

// ------------------------------------------------------------------ subjects

/// One relay-signed admin or member entry.
///
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedSubject {
    pub pubkey: PublicKey,
    pub roles: Vec<String>,
}

impl ListedSubject {
    pub fn new(pubkey: PublicKey, roles: Vec<String>) -> Self {
        Self { pubkey, roles }
    }

    /// Whether this `kind:39001` entry holds primary `admin` authority.
    ///
    /// Croissant includes any member with `len(roles) > 0` (such as
    /// `"moderator"`) in `kind:39001`, but reserves subgroup creation and group
    /// deletion for `"admin"`. An empty role list from legacy/synthetic records
    /// keeps the historical `admin` default.
    pub fn is_admin(&self) -> bool {
        self.roles.is_empty() || self.roles.iter().any(|role| role == "admin")
    }
}

// ------------------------------------------------------------------ metadata

/// Relay-signed kind:39000 metadata for one group.
///
#[derive(Clone, Debug, PartialEq)]
pub struct GroupMetadata {
    pub name: Option<String>,
    pub about: Option<String>,
    /// Raw tag arrays from the kind:39000 event (for "parent", "picture", etc.)
    pub tags: Vec<Vec<String>>,
    /// Creation/update time of the metadata event (seconds since epoch).
    pub as_of: std::time::Duration,
}

impl GroupMetadata {
    fn from_metadata_event(event: &Event) -> Self {
        let name = tag_value(event, "name").map(str::to_owned);
        let about = tag_value(event, "about").map(str::to_owned);
        let tags: Vec<Vec<String>> = event
            .tags
            .iter()
            .map(|tag| tag.as_slice().to_vec())
            .collect();
        let as_of = std::time::Duration::from_secs(event.created_at.as_secs());
        Self {
            name,
            about,
            tags,
            as_of,
        }
    }

    /// Whether the relay-signed `kind:39000` metadata marks the group `closed`.
    pub fn is_closed(&self) -> bool {
        self.tags
            .iter()
            .any(|row| row.first().map(String::as_str) == Some("closed"))
    }

    /// Direct child group ids declared by relay-signed `["child", <id>]` tags.
    pub fn child_ids(&self) -> Vec<String> {
        self.tags
            .iter()
            .filter_map(|row| {
                (row.first().map(String::as_str) == Some("child"))
                    .then(|| row.get(1).filter(|id| !id.is_empty()).cloned())
                    .flatten()
            })
            .collect()
    }
}

fn tag_value<'a>(event: &'a Event, name: &str) -> Option<&'a str> {
    event.tags.iter().find_map(|t| {
        let s = t.as_slice();
        if s.first().map(String::as_str) == Some(name) {
            s.get(1).map(String::as_str)
        } else {
            None
        }
    })
}

// ------------------------------------------------------------------ snapshot

/// Complete relay-signed state for one group at one instant.
///
/// The `id` is the `d` tag value.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupSnapshot {
    pub id: String,
    pub metadata: Option<GroupMetadata>,
    pub admins: Vec<ListedSubject>,
    pub members: Vec<ListedSubject>,
    /// True only when a relay-authored `kind:39001` record was actually observed.
    pub admins_observed: bool,
    /// True only when a relay-authored `kind:39002` record was actually observed.
    pub members_observed: bool,
    pub availability: GroupAvailability,
}

impl GroupSnapshot {
    /// Whether both relay-authored roster records (`39001` and `39002`) arrived.
    pub fn has_complete_roster(&self) -> bool {
        self.admins_observed && self.members_observed
    }

    /// Whether metadata (`39000`) and both roster records (`39001`, `39002`) arrived.
    pub fn is_complete(&self) -> bool {
        self.metadata.is_some() && self.has_complete_roster()
    }
}

// ------------------------------------------------------------ decode helpers

/// Decode one complete relay-authored group-record level into product values.
///
/// `group_ids` restricts which `d` values are included (empty = all).
/// `default_av` is used when relay EOSE is not yet complete.
pub(crate) fn decode_snapshots(
    events: &[Event],
    group_ids: &BTreeSet<String>,
    default_av: GroupAvailability,
) -> Vec<GroupSnapshot> {
    use std::collections::BTreeMap;

    let mut metadata_map: BTreeMap<String, Event> = BTreeMap::new();
    let mut admins_map: BTreeMap<String, Event> = BTreeMap::new();
    let mut members_map: BTreeMap<String, Event> = BTreeMap::new();

    for event in events {
        let kind = event.kind.as_u16();
        let d = match d_tag(event) {
            Some(d) => d.to_string(),
            None => continue,
        };
        if !group_ids.is_empty() && !group_ids.contains(&d) {
            continue;
        }
        match kind {
            39_000 => insert_latest(&mut metadata_map, d, event.clone()),
            39_001 => insert_latest(&mut admins_map, d, event.clone()),
            39_002 => insert_latest(&mut members_map, d, event.clone()),
            _ => {}
        }
    }

    let mut all_ids: BTreeSet<String> = BTreeSet::new();
    all_ids.extend(metadata_map.keys().cloned());
    all_ids.extend(admins_map.keys().cloned());
    all_ids.extend(members_map.keys().cloned());
    if !group_ids.is_empty() {
        all_ids.retain(|id| group_ids.contains(id));
    }

    let av = default_av;

    all_ids
        .into_iter()
        .map(|id| {
            let metadata = metadata_map
                .get(&id)
                .map(GroupMetadata::from_metadata_event);
            let admins_event = admins_map.get(&id);
            let members_event = members_map.get(&id);
            let admins = decode_admins(admins_event);
            let members = decode_members(members_event);
            GroupSnapshot {
                id,
                metadata,
                admins,
                members,
                admins_observed: admins_event.is_some(),
                members_observed: members_event.is_some(),
                availability: av,
            }
        })
        .collect()
}

fn insert_latest(map: &mut std::collections::BTreeMap<String, Event>, key: String, event: Event) {
    map.entry(key)
        .and_modify(|existing| {
            // NIP-01: on a `created_at` tie the lowest event id wins.
            if event.created_at > existing.created_at
                || (event.created_at == existing.created_at && event.id < existing.id)
            {
                *existing = event.clone();
            }
        })
        .or_insert(event);
}

fn decode_admins(event: Option<&Event>) -> Vec<ListedSubject> {
    let event = match event {
        Some(e) => e,
        None => return Vec::new(),
    };
    event
        .tags
        .iter()
        .filter_map(|tag| {
            let tag = tag.as_slice();
            (tag.first().map(String::as_str) == Some("p"))
                .then(|| {
                    nostr::key::PublicKey::from_hex(tag.get(1)?)
                        .ok()
                        .map(|pubkey| {
                            ListedSubject::new(pubkey, tag.iter().skip(2).cloned().collect())
                        })
                })
                .flatten()
        })
        .collect()
}

fn decode_members(event: Option<&Event>) -> Vec<ListedSubject> {
    let event = match event {
        Some(e) => e,
        None => return Vec::new(),
    };
    event
        .tags
        .iter()
        .filter_map(|tag| {
            let tag = tag.as_slice();
            (tag.first().map(String::as_str) == Some("p"))
                .then(|| {
                    nostr::key::PublicKey::from_hex(tag.get(1)?)
                        .ok()
                        .map(|pubkey| ListedSubject::new(pubkey, Vec::new()))
                })
                .flatten()
        })
        .collect()
}

fn d_tag(event: &Event) -> Option<&str> {
    event.tags.iter().find_map(|t| {
        let s = t.as_slice();
        if s.first().map(String::as_str) == Some("d") {
            s.get(1).map(String::as_str)
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nostr::prelude::{EventBuilder, FinalizeEvent, Keys, Kind, Tag, Timestamp};

    fn metadata(keys: &Keys, name: &str) -> Event {
        EventBuilder::new(Kind::Custom(39_000), "")
            .tags([Tag::custom("d", ["group"]), Tag::custom("name", [name])])
            .custom_created_at(Timestamp::from_secs(100))
            .finalize(keys)
            .unwrap()
    }

    #[test]
    fn same_timestamp_records_keep_the_lowest_event_id() {
        let keys = Keys::generate();
        let first = metadata(&keys, "first");
        let second = metadata(&keys, "second");
        let expected = if first.id < second.id {
            "first"
        } else {
            "second"
        };
        let forward = decode_snapshots(
            &[first.clone(), second.clone()],
            &BTreeSet::new(),
            GroupAvailability::Ready,
        );
        let reverse =
            decode_snapshots(&[second, first], &BTreeSet::new(), GroupAvailability::Ready);

        assert_eq!(forward, reverse);
        let name = forward[0].metadata.as_ref().unwrap().name.as_deref();
        assert_eq!(name, Some(expected));
    }

    #[test]
    fn metadata_only_snapshot_is_not_roster_complete() {
        let keys = Keys::generate();
        let meta = EventBuilder::new(Kind::Custom(39_000), "")
            .tags([
                Tag::custom("d", ["room"]),
                Tag::custom("name", ["room"]),
                Tag::custom("closed", Vec::<String>::new()),
                Tag::custom("child", ["sub-1"]),
            ])
            .custom_created_at(Timestamp::from_secs(100))
            .finalize(&keys)
            .unwrap();

        let snapshots = decode_snapshots(&[meta], &BTreeSet::new(), GroupAvailability::Ready);
        assert_eq!(snapshots.len(), 1);
        let snap = &snapshots[0];
        assert!(snap.metadata.is_some());
        assert!(!snap.admins_observed);
        assert!(!snap.members_observed);
        assert!(!snap.has_complete_roster());
        assert!(!snap.is_complete());
        assert!(snap.metadata.as_ref().unwrap().is_closed());
        assert_eq!(
            snap.metadata.as_ref().unwrap().child_ids(),
            vec!["sub-1".to_string()]
        );
    }
}
