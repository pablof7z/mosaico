//! NIP-29 admin/member reads through the daemon's live Nostr runtime group view.
//!
//! `role='admin'` is the only management authority over a channel. No roster is
//! persisted or optimistically changed in Mosaico's SQLite store.

use super::*;

impl Store {
    /// Can this pubkey manage the channel? (role='admin')
    pub fn is_channel_admin(&self, channel_h: &str, pubkey: &str) -> Result<bool> {
        Ok(self.view().groups().is_channel_admin(channel_h, pubkey))
    }

    /// Is this pubkey a member of the channel? (admin OR member)
    pub fn is_channel_member(&self, channel_h: &str, pubkey: &str) -> Result<bool> {
        Ok(self.view().groups().is_channel_member(channel_h, pubkey))
    }

    /// All members (admins and members) of a channel.
    pub fn list_channel_members(&self, channel_h: &str) -> Result<Vec<ChannelMember>> {
        Ok(self.view().groups().list_channel_members(channel_h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{TestGroup, TestGroupDelivery};

    fn two_channel_store() -> Store {
        let store = Store::open_memory().unwrap();
        store.install_test_group_delivery(TestGroupDelivery::new([
            TestGroup::new("root")
                .metadata("general", "", "", 1)
                .admins(["A".to_string()])
                .members(["A".to_string(), "B".to_string()]),
            TestGroup::new("root/task")
                .metadata("task", "", "root", 2)
                .admins(["B".to_string()])
                .members(["B".to_string(), "C".to_string()]),
        ]));
        store
    }

    #[test]
    fn admin_and_member_predicates_route_through_group_projection() {
        let store = two_channel_store();
        assert!(store.is_channel_admin("root", "A").unwrap());
        assert!(
            !store.is_channel_admin("root", "B").unwrap(),
            "B is a member, not an admin"
        );
        assert!(store.is_channel_member("root", "B").unwrap());
        assert!(
            store.is_channel_member("root/task", "B").unwrap(),
            "an admin is a member"
        );
        assert!(!store.is_channel_member("root", "Z").unwrap());
        assert!(!store.is_channel_member("missing", "A").unwrap());
    }

    #[test]
    fn list_channel_members_emits_admins_then_plain_members() {
        let store = two_channel_store();
        let members = store.list_channel_members("root").unwrap();
        let roles: Vec<_> = members
            .iter()
            .map(|m| (m.pubkey.as_str(), m.role.as_str()))
            .collect();
        assert_eq!(roles, vec![("A", "admin"), ("B", "member")]);
        assert!(store.list_channel_members("missing").unwrap().is_empty());
    }

    #[test]
    fn channel_membership_queries_cover_both_roles() {
        use std::collections::BTreeSet;
        let store = two_channel_store();
        let view = store.view();
        let groups = view.groups();
        // B is an admin of root/task and a plain member of root.
        assert_eq!(
            groups.channels_involving(&BTreeSet::from(["B".to_string()])),
            BTreeSet::from(["root".to_string(), "root/task".to_string()])
        );
        assert_eq!(
            groups.channels_involving(&BTreeSet::from(["C".to_string(), "X".to_string()])),
            BTreeSet::from(["root/task".to_string()])
        );
        let mut where_admin = groups.list_channels_where_admin("B");
        where_admin.sort();
        assert_eq!(where_admin, vec!["root/task"]);
        let mut a_admin = groups.list_channels_where_admin("A");
        a_admin.sort();
        assert_eq!(a_admin, vec!["root"]);
        // A plain member with no admin role anywhere.
        assert!(groups.list_channels_where_admin("C").is_empty());
    }

    #[test]
    fn group_state_available_reflects_projection_presence() {
        let store = two_channel_store();
        let view = store.view();
        let groups = view.groups();
        assert!(groups.group_state_available("root"));
        assert!(groups.group_state_available("root/task"));
        assert!(!groups.group_state_available("never-seen"));
    }
}
