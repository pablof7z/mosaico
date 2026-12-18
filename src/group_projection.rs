//! Stateless product projection of one complete Nostr runtime group subscription level.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;

use crate::group_snapshot::GroupSnapshot;
use crate::state::{Channel, ChannelMember};

const MAX_CHANNEL_PARENT_DEPTH: usize = 16;

/// Groups keyed by id, so per-channel reads are lookups.
#[derive(Default)]
pub(crate) struct GroupProjection {
    groups: BTreeMap<String, ProjectedGroup>,
}

#[derive(Clone)]
struct ProjectedGroup {
    id: String,
    channel: Option<Channel>,
    admins: BTreeSet<String>,
    /// Non-admin titled roles from `kind:39001` (e.g. `"moderator"`).
    titled_members: BTreeMap<String, String>,
    members: BTreeSet<String>,
    admins_observed: bool,
    members_observed: bool,
}

impl GroupProjection {
    pub(crate) fn new(snapshots: &[GroupSnapshot]) -> Self {
        Self {
            groups: snapshots
                .iter()
                .map(|snapshot| (snapshot.id.clone(), ProjectedGroup::from(snapshot)))
                .collect(),
        }
    }

    pub(crate) fn get_channel(&self, channel_h: &str) -> Option<Channel> {
        self.channel(channel_h).cloned()
    }

    pub(crate) fn list_channels(&self) -> Vec<Channel> {
        self.channels().cloned().collect()
    }

    pub(crate) fn channel_id_for_name(&self, parent: &str, name: &str) -> Option<String> {
        if parent.is_empty() || name.is_empty() {
            return None;
        }
        self.channels()
            .find(|channel| channel.parent == parent && channel.name == name)
            .map(|channel| channel.channel_h.clone())
    }

    pub(crate) fn channel_parent(&self, channel_h: &str) -> crate::domain::ObservedParent {
        match self.channel(channel_h) {
            None => crate::domain::ObservedParent::Unknown,
            Some(channel) => {
                crate::domain::ObservedParent::from_parent_field(channel.parent.clone())
            }
        }
    }

    pub(crate) fn root_channel_of(&self, channel_h: &str) -> Result<Option<String>> {
        if self.channel(channel_h).is_none() {
            return Ok(None);
        }
        let mut current = channel_h.to_string();
        let mut seen = BTreeSet::new();
        for _ in 0..MAX_CHANNEL_PARENT_DEPTH {
            if !seen.insert(current.clone()) {
                anyhow::bail!("channel parent cycle detected at {current}");
            }
            match self.channel_parent(&current) {
                crate::domain::ObservedParent::Unknown => return Ok(None),
                crate::domain::ObservedParent::Root => return Ok(Some(current)),
                crate::domain::ObservedParent::Child(parent) => current = parent,
            }
        }
        anyhow::bail!(
            "channel parent chain exceeds {MAX_CHANNEL_PARENT_DEPTH} links at {channel_h}"
        )
    }

    pub(crate) fn is_root_channel(&self, channel_h: &str) -> Result<bool> {
        Ok(self
            .root_channel_of(channel_h)?
            .is_some_and(|root| root == channel_h))
    }

    pub(crate) fn is_subchannel(&self, channel_h: &str) -> Result<bool> {
        Ok(self
            .root_channel_of(channel_h)?
            .is_some_and(|root| root != channel_h))
    }

    pub(crate) fn list_root_channels(&self) -> Vec<Channel> {
        self.channels()
            .filter(|channel| channel.parent.is_empty())
            .cloned()
            .collect()
    }

    pub(crate) fn list_child_channels(&self, parent: &str) -> Vec<Channel> {
        self.channels()
            .filter(|channel| channel.parent == parent)
            .cloned()
            .collect()
    }

    pub(crate) fn list_channel_members(&self, channel_h: &str) -> Vec<ChannelMember> {
        let Some(group) = self.group(channel_h) else {
            return Vec::new();
        };
        group
            .admins
            .iter()
            .map(|pubkey| member(channel_h, pubkey, "admin"))
            .chain(
                group
                    .titled_members
                    .iter()
                    .filter(|(pubkey, _)| !group.admins.contains(pubkey.as_str()))
                    .map(|(pubkey, role)| member(channel_h, pubkey, role)),
            )
            .chain(
                group
                    .members
                    .iter()
                    .filter(|pubkey| {
                        !group.admins.contains(pubkey.as_str())
                            && !group.titled_members.contains_key(pubkey.as_str())
                    })
                    .map(|pubkey| member(channel_h, pubkey, "member")),
            )
            .collect()
    }

    pub(crate) fn is_channel_admin(&self, channel_h: &str, pubkey: &str) -> bool {
        self.group(channel_h)
            .is_some_and(|group| group.admins.contains(pubkey))
    }

    pub(crate) fn is_channel_member(&self, channel_h: &str, pubkey: &str) -> bool {
        self.group(channel_h).is_some_and(|group| {
            group.admins.contains(pubkey)
                || group.titled_members.contains_key(pubkey)
                || group.members.contains(pubkey)
        })
    }

    pub(crate) fn list_channels_where_admin(&self, pubkey: &str) -> Vec<String> {
        self.groups
            .values()
            .filter(|group| group.admins.contains(pubkey))
            .map(|group| group.id.clone())
            .collect()
    }

    /// Every group any of `pubkeys` is an admin or member of, in one scan.
    pub(crate) fn channels_involving(&self, pubkeys: &BTreeSet<String>) -> BTreeSet<String> {
        self.groups
            .values()
            .filter(|group| {
                !group.admins.is_disjoint(pubkeys)
                    || group
                        .titled_members
                        .keys()
                        .any(|pubkey| pubkeys.contains(pubkey))
                    || !group.members.is_disjoint(pubkeys)
            })
            .map(|group| group.id.clone())
            .collect()
    }

    pub(crate) fn count_channel_members(&self, channel_h: &str) -> u64 {
        self.list_channel_members(channel_h).len() as u64
    }

    pub(crate) fn group_state_available(&self, channel_h: &str) -> bool {
        self.group(channel_h)
            .is_some_and(|group| group.admins_observed && group.members_observed)
    }

    fn group(&self, id: &str) -> Option<&ProjectedGroup> {
        self.groups.get(id)
    }

    fn channel(&self, id: &str) -> Option<&Channel> {
        self.group(id).and_then(|group| group.channel.as_ref())
    }

    fn channels(&self) -> impl Iterator<Item = &Channel> {
        self.groups
            .values()
            .filter_map(|group| group.channel.as_ref())
    }
}

impl From<&GroupSnapshot> for ProjectedGroup {
    fn from(snapshot: &GroupSnapshot) -> Self {
        let channel = snapshot.metadata.as_ref().map(|metadata| {
            let parent = metadata
                .tags
                .iter()
                .find(|row| row.first().map(String::as_str) == Some("parent"))
                .and_then(|row| row.get(1))
                .cloned()
                .unwrap_or_default();
            let as_of = metadata.as_of.as_secs();
            Channel {
                channel_h: snapshot.id.clone(),
                name: metadata.name.clone().unwrap_or_default(),
                about: metadata.about.clone().unwrap_or_default(),
                parent,
                created_at: as_of,
                updated_at: as_of,
            }
        });
        let mut admins = BTreeSet::new();
        let mut titled_members = BTreeMap::new();
        for subject in &snapshot.admins {
            let pubkey = subject.pubkey.to_hex();
            if subject.is_admin() {
                admins.insert(pubkey);
            } else {
                let role = subject
                    .roles
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "member".to_string());
                titled_members.insert(pubkey, role);
            }
        }
        Self {
            id: snapshot.id.clone(),
            channel,
            admins,
            titled_members,
            members: snapshot
                .members
                .iter()
                .map(|subject| subject.pubkey.to_hex())
                .collect(),
            admins_observed: snapshot.admins_observed,
            members_observed: snapshot.members_observed,
        }
    }
}

fn member(channel_h: &str, pubkey: &str, role: &str) -> ChannelMember {
    ChannelMember {
        channel_h: channel_h.to_string(),
        pubkey: pubkey.to_string(),
        role: role.to_string(),
    }
}

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct TestGroupDelivery {
    groups: BTreeMap<String, ProjectedGroup>,
}

#[cfg(test)]
pub(crate) struct TestGroup {
    projected: ProjectedGroup,
}

#[cfg(test)]
impl TestGroupDelivery {
    pub(crate) fn new(groups: impl IntoIterator<Item = TestGroup>) -> Self {
        Self {
            groups: groups
                .into_iter()
                .map(|group| (group.projected.id.clone(), group.projected))
                .collect(),
        }
    }

    pub(crate) fn projection(&self) -> GroupProjection {
        GroupProjection {
            groups: self.groups.clone(),
        }
    }
}

#[cfg(test)]
impl TestGroup {
    pub(crate) fn new(id: &str) -> Self {
        Self {
            projected: ProjectedGroup {
                id: id.to_string(),
                channel: None,
                admins: BTreeSet::new(),
                titled_members: BTreeMap::new(),
                members: BTreeSet::new(),
                admins_observed: true,
                members_observed: true,
            },
        }
    }

    pub(crate) fn metadata(mut self, name: &str, about: &str, parent: &str, as_of: u64) -> Self {
        self.projected.channel = Some(Channel {
            channel_h: self.projected.id.clone(),
            name: name.to_string(),
            about: about.to_string(),
            parent: parent.to_string(),
            created_at: as_of,
            updated_at: as_of,
        });
        self
    }

    pub(crate) fn admins(mut self, admins: impl IntoIterator<Item = String>) -> Self {
        self.projected.admins = admins.into_iter().collect();
        self
    }

    pub(crate) fn members(mut self, members: impl IntoIterator<Item = String>) -> Self {
        self.projected.members = members.into_iter().collect();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::group_snapshot::{GroupAvailability, GroupMetadata, ListedSubject};
    use nostr::key::Keys;

    #[test]
    fn metadata_only_group_is_not_state_available_until_roster_arrives() {
        let snapshot = GroupSnapshot {
            id: "room".into(),
            metadata: Some(GroupMetadata {
                name: Some("room".into()),
                about: None,
                tags: Vec::new(),
                as_of: std::time::Duration::from_secs(1),
            }),
            admins: Vec::new(),
            members: Vec::new(),
            admins_observed: false,
            members_observed: false,
            availability: GroupAvailability::Ready,
        };
        let projection = GroupProjection::new(&[snapshot]);
        assert!(projection.get_channel("room").is_some());
        assert!(
            !projection.group_state_available("room"),
            "39000 metadata alone must not claim roster state is available"
        );
    }

    #[test]
    fn moderator_role_in_39001_is_member_not_admin() {
        let admin = Keys::generate().public_key();
        let moderator = Keys::generate().public_key();
        let plain = Keys::generate().public_key();
        let snapshot = GroupSnapshot {
            id: "room".into(),
            metadata: None,
            admins: vec![
                ListedSubject::new(admin, vec!["admin".into()]),
                ListedSubject::new(moderator, vec!["moderator".into()]),
            ],
            members: vec![
                ListedSubject::new(admin, Vec::new()),
                ListedSubject::new(moderator, Vec::new()),
                ListedSubject::new(plain, Vec::new()),
            ],
            admins_observed: true,
            members_observed: true,
            availability: GroupAvailability::Ready,
        };
        let projection = GroupProjection::new(&[snapshot]);
        assert!(projection.group_state_available("room"));
        assert!(projection.is_channel_admin("room", &admin.to_hex()));
        assert!(!projection.is_channel_admin("room", &moderator.to_hex()));
        assert!(projection.is_channel_member("room", &moderator.to_hex()));
        assert_eq!(
            projection.list_channels_where_admin(&moderator.to_hex()),
            Vec::<String>::new()
        );
        let roles: BTreeMap<String, String> = projection
            .list_channel_members("room")
            .into_iter()
            .map(|m| (m.pubkey, m.role))
            .collect();
        assert_eq!(
            roles.get(&admin.to_hex()).map(String::as_str),
            Some("admin")
        );
        assert_eq!(
            roles.get(&moderator.to_hex()).map(String::as_str),
            Some("moderator")
        );
        assert_eq!(
            roles.get(&plain.to_hex()).map(String::as_str),
            Some("member")
        );
    }
}
