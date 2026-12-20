use super::{Nip29ViewStore, TestGroup, TestGroupDelivery, TestRelayDelivery};
use crate::domain::read_model::{Profile, RelayEvent, Status};
use crate::domain::{ObservedParent, ProfileKind};

fn hierarchy_view() -> Nip29ViewStore {
    let store = Nip29ViewStore::default();
    store.install_test_group_delivery(TestGroupDelivery::new([
        TestGroup::new("root").metadata("general", "", "", 1),
        TestGroup::new("root/task").metadata("task", "", "root", 2),
        TestGroup::new("root/task/sub").metadata("sub", "", "root/task", 3),
    ]));
    store
}

#[test]
fn rootness_and_subchannel_predicates_route_through_group_projection() {
    let view = hierarchy_view().current();
    let groups = view.groups();
    assert!(groups.is_root_channel("root").unwrap());
    assert!(!groups.is_root_channel("root/task").unwrap());
    assert!(
        !groups.is_root_channel("never").unwrap(),
        "unknown is not root"
    );
}

#[test]
fn root_channel_of_walks_parent_links_to_the_top() {
    let view = hierarchy_view().current();
    let groups = view.groups();
    assert_eq!(
        groups.root_channel_of("root/task/sub").unwrap(),
        Some("root".to_string())
    );
    assert_eq!(
        groups.root_channel_of("root/task").unwrap(),
        Some("root".to_string())
    );
    assert_eq!(
        groups.root_channel_of("root").unwrap(),
        Some("root".to_string())
    );
    assert_eq!(
        groups.root_channel_of("never").unwrap(),
        None,
        "unknown ancestry is not root"
    );
}

#[test]
fn parent_children_and_named_lookup_reflect_projection() {
    let view = hierarchy_view().current();
    assert_eq!(
        view.channel_parent("root/task"),
        ObservedParent::Child("root".to_string())
    );
    assert_eq!(view.channel_parent("root"), ObservedParent::Root);
    assert_eq!(view.channel_parent("never"), ObservedParent::Unknown);

    let roots: Vec<_> = view
        .list_root_channels()
        .into_iter()
        .map(|c| c.channel_h)
        .collect();
    assert_eq!(roots, vec!["root"]);

    let children: Vec<_> = view
        .groups()
        .list_child_channels("root")
        .into_iter()
        .map(|c| c.channel_h)
        .collect();
    assert_eq!(children, vec!["root/task"]);

    assert_eq!(
        view.channel_id_for_name("root", "task").as_deref(),
        Some("root/task")
    );
    assert!(view.channel_id_for_name("root", "missing").is_none());

    let all: Vec<_> = view
        .list_channels()
        .into_iter()
        .map(|c| c.channel_h)
        .collect();
    assert_eq!(all.len(), 3);
    assert!(view.get_channel("root/task").is_some());
    assert!(view.get_channel("never").is_none());
}

#[test]
fn reactions_join_to_authored_messages_and_dedup_by_event_id() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        RelayEvent {
            id: "msg-1".into(),
            kind: 9,
            pubkey: "author".into(),
            created_at: 10,
            channel_h: "room".into(),
            d_tag: String::new(),
            content: "shipped".into(),
            tags_json: "[]".into(),
        },
        RelayEvent {
            id: "rx-1".into(),
            kind: 7,
            pubkey: "peer".into(),
            created_at: 20,
            channel_h: "room".into(),
            d_tag: String::new(),
            content: "👍".into(),
            tags_json: r#"[["e","msg-1"]]"#.into(),
        },
    ]));
    let view = store.current();
    let rows = view.reactions_on_authored_after("author", 0, 10);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].emoji, "👍");
    assert_eq!(rows[0].target_body, "shipped");
    assert!(view
        .reactions_on_authored_after("author", 20, 10)
        .is_empty());
}

#[test]
fn profile_and_status_queries_preserve_latest_state() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(
        TestRelayDelivery::new()
            .profiles([Profile {
                pubkey: "pk-1".into(),
                name: "coder".into(),
                slug: "coder".into(),
                agent_slug: "coder".into(),
                host: "laptop".into(),
                kind: ProfileKind::Agent,
                agents: Vec::new(),
                workspaces: Vec::new(),
                updated_at: 5,
            }])
            .statuses([Status {
                pubkey: "pk-1".into(),
                channel_h: "root".into(),
                slug: "coder".into(),
                title: "Working".into(),
                activity: "coding".into(),
                workspace: "root".into(),
                branch: "main".into(),
                state: crate::session_state::SessionState::Working,
                state_since: 5,
                last_seen: 10,
                updated_at: 10,
                expiration: 100,
            }]),
    );
    let view = store.current();
    assert_eq!(
        view.resolve_profile_handle_pubkey("coder")
            .unwrap()
            .as_deref(),
        Some("pk-1")
    );
    assert_eq!(view.get_status("pk-1", "root").unwrap().title, "Working");
    assert_eq!(view.statuses_in_channel("root").len(), 1);
    assert!(view.statuses_in_channel("other").is_empty());
}

fn chat_event(id: &str, author: &str, channel: &str, body: &str, at: u64) -> RelayEvent {
    RelayEvent {
        id: id.into(),
        kind: crate::fabric::nip29::wire::KIND_CHAT as u32,
        pubkey: author.into(),
        created_at: at,
        channel_h: channel.into(),
        d_tag: String::new(),
        content: body.into(),
        tags_json: "[]".into(),
    }
}

fn reaction_event(
    id: &str,
    author: &str,
    channel: &str,
    content: &str,
    at: u64,
    tags: &str,
) -> RelayEvent {
    RelayEvent {
        id: id.into(),
        kind: crate::fabric::nip29::wire::KIND_REACTION as u32,
        pubkey: author.into(),
        created_at: at,
        channel_h: channel.into(),
        d_tag: String::new(),
        content: content.into(),
        tags_json: tags.into(),
    }
}

fn two_channel_view() -> Nip29ViewStore {
    let store = Nip29ViewStore::default();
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
fn retracting_an_event_removes_exactly_that_row() {
    let store = Nip29ViewStore::default();
    let a = chat_event("a", "pk", "h1", "", 10);
    let b = chat_event("b", "pk", "h1", "", 11);
    store.install_test_relay_delivery(TestRelayDelivery::new().events([a, b.clone()]));

    store.install_test_relay_delivery(TestRelayDelivery::new().events([b]));
    let view = store.current();
    assert!(!view.events().iter().any(|e| e.id == "a"));
    assert!(view.events().iter().any(|e| e.id == "b"));
}

#[test]
fn latest_message_at_by_pubkey_groups_by_author_max() {
    let store = Nip29ViewStore::default();
    let other_kind = reaction_event("k", "pk-a", "h1", "+", 99, "[]");
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("a1", "pk-a", "h1", "", 10),
        chat_event("a2", "pk-a", "h1", "", 30),
        chat_event("b1", "pk-b", "h1", "", 20),
        other_kind,
    ]));

    let view = store.current();
    let latest = view.latest_message_at_by_pubkey("h1");
    assert_eq!(latest.get("pk-a").copied(), Some(30));
    assert_eq!(latest.get("pk-b").copied(), Some(20));
    assert_eq!(latest.len(), 2);
    assert!(view.latest_message_at_by_pubkey("other").is_empty());
}

#[test]
fn chat_for_channel_filters_by_channel_since_and_limit() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("c1", "pk", "h1", "", 10),
        chat_event("c2", "pk", "h1", "", 20),
        chat_event("c3", "pk", "h2", "", 15),
    ]));
    let view = store.current();
    let ids = |events: Vec<RelayEvent>| events.into_iter().map(|e| e.id).collect::<Vec<_>>();
    assert_eq!(
        ids(view.chat_for_channel("h1", 0, u32::MAX)),
        vec!["c1", "c2"]
    );
    assert_eq!(ids(view.chat_for_channel("h1", 15, u32::MAX)), vec!["c2"]);
    assert_eq!(ids(view.chat_for_channel("h1", 0, 1)), vec!["c1"]);
    assert_eq!(ids(view.chat_for_channel("h2", 0, u32::MAX)), vec!["c3"]);
    assert!(view.chat_for_channel("never", 0, u32::MAX).is_empty());
}

#[test]
fn admin_and_member_predicates_route_through_group_projection() {
    let view = two_channel_view().current();
    assert!(view.is_channel_admin("root", "A"));
    assert!(
        !view.is_channel_admin("root", "B"),
        "B is a member, not an admin"
    );
    assert!(view.is_channel_member("root", "B"));
    assert!(
        view.is_channel_member("root/task", "B"),
        "an admin is a member"
    );
    assert!(!view.is_channel_member("root", "Z"));
    assert!(!view.is_channel_member("missing", "A"));
}

#[test]
fn list_channel_members_emits_admins_then_plain_members() {
    let view = two_channel_view().current();
    let members = view.list_channel_members("root");
    let roles: Vec<_> = members
        .iter()
        .map(|m| (m.pubkey.as_str(), m.role.as_str()))
        .collect();
    assert_eq!(roles, vec![("A", "admin"), ("B", "member")]);
    assert!(view.list_channel_members("missing").is_empty());
}

#[test]
fn channel_membership_queries_cover_both_roles() {
    use std::collections::BTreeSet;
    let view = two_channel_view().current();
    let groups = view.groups();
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
    assert!(groups.list_channels_where_admin("C").is_empty());
}

#[test]
fn group_state_available_reflects_projection_presence() {
    let view = two_channel_view().current();
    let groups = view.groups();
    assert!(groups.group_state_available("root"));
    assert!(groups.group_state_available("root/task"));
    assert!(!groups.group_state_available("never-seen"));
}

#[test]
fn message_reads_and_channel_activity_follow_the_current_nip29_delivery() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("old", "author", "chan", "old", 10),
        chat_event("middle", "author", "chan", "middle", 20),
        chat_event("new", "author", "chan", "new", 30),
    ]));

    let view = store.current();
    let rows = view.recent_chat_messages_for_channel("chan", 0, 2);
    assert_eq!(
        rows.iter()
            .map(|message| message.message_id.as_str())
            .collect::<Vec<_>>(),
        ["new", "middle"]
    );
    assert_eq!(view.latest_message_at_by_channel()["chan"], 30);

    store.install_test_relay_delivery(TestRelayDelivery::new());
    let cleared = store.current();
    assert!(cleared.get_message("new").is_none());
    assert!(cleared.latest_message_at_by_channel().is_empty());
}

#[test]
fn p_tags_are_the_recipient_projection() {
    let store = Nip29ViewStore::default();
    let mut mentioned = chat_event("event", "author", "chan", "hello", 10);
    mentioned.tags_json = r#"[["p","z"],["p","a"],["p","z"]]"#.to_string();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([mentioned]));

    let recipients = store.current().message_recipients("event");
    assert_eq!(
        recipients
            .iter()
            .map(|recipient| recipient.recipient_pubkey.as_str())
            .collect::<Vec<_>>(),
        ["a", "z"]
    );
}

#[test]
fn reply_check_uses_only_observed_authorship() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("other", "other", "chan", "other", 101),
        chat_event("old", "author", "chan", "old", 99),
    ]));
    assert!(!store
        .current()
        .pubkey_has_own_message_after_in_channel("author", "chan", 100));

    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("other", "other", "chan", "other", 101),
        chat_event("mine", "author", "chan", "mine", 101),
    ]));
    assert!(store
        .current()
        .pubkey_has_own_message_after_in_channel("author", "chan", 100));
}

#[test]
fn get_message_by_prefix_resolves_unique_and_rejects_ambiguous() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("mine", "author", "chan", "m", 10),
        chat_event("middle", "author", "chan", "m", 20),
    ]));
    let view = store.current();
    assert_eq!(
        view.get_message_by_prefix("min")
            .unwrap()
            .unwrap()
            .message_id,
        "mine"
    );
    assert!(view
        .get_message_by_prefix("mi")
        .unwrap_err()
        .to_string()
        .contains("ambiguous"));
    assert!(view.get_message_by_prefix("zzz").unwrap().is_none());
}

#[test]
fn chat_messages_for_channel_filters_and_orders_ascending() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("m1", "a", "chan", "x", 10),
        chat_event("m2", "a", "chan", "x", 20),
        chat_event("o", "a", "other", "x", 15),
    ]));
    let view = store.current();
    let ids = |v: Vec<crate::domain::read_model::Message>| {
        v.into_iter().map(|m| m.message_id).collect::<Vec<_>>()
    };
    assert_eq!(
        ids(view.chat_messages_for_channel("chan", 5, u32::MAX)),
        vec!["m1", "m2"]
    );
    assert_eq!(
        ids(view.chat_messages_for_channel("chan", 15, u32::MAX)),
        vec!["m2"]
    );
    assert_eq!(
        ids(view.chat_messages_for_channel("chan", 5, 1)),
        vec!["m1"]
    );
    assert_eq!(
        ids(view.chat_messages_for_channel("other", 0, u32::MAX)),
        vec!["o"]
    );
    assert!(view
        .chat_messages_for_channel("nope", 0, u32::MAX)
        .is_empty());
}

#[test]
fn chat_messages_for_channel_after_uses_created_at_then_id_cursor() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("a", "x", "chan", "x", 10),
        chat_event("b", "x", "chan", "x", 20),
        chat_event("c", "x", "chan", "x", 20),
        chat_event("d", "x", "chan", "x", 30),
    ]));
    let view = store.current();
    let ids = |v: Vec<crate::domain::read_model::Message>| {
        v.into_iter().map(|m| m.message_id).collect::<Vec<_>>()
    };
    assert_eq!(
        ids(view.chat_messages_for_channel_after("chan", 20, "b", u32::MAX)),
        vec!["c", "d"]
    );
    assert_eq!(
        ids(view.chat_messages_for_channel_after("chan", 10, "a", u32::MAX)),
        vec!["b", "c", "d"]
    );
}

#[test]
fn recent_chat_messages_is_global_recent_first() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("a", "x", "chan1", "x", 10),
        chat_event("b", "x", "chan2", "x", 20),
    ]));
    let view = store.current();
    let ids = |v: Vec<crate::domain::read_model::Message>| {
        v.into_iter().map(|m| m.message_id).collect::<Vec<_>>()
    };
    assert_eq!(ids(view.recent_chat_messages(0, u32::MAX)), vec!["b", "a"]);
    assert_eq!(ids(view.recent_chat_messages(15, u32::MAX)), vec!["b"]);
    assert_eq!(ids(view.recent_chat_messages(0, 1)), vec!["b"]);
}

#[test]
fn should_render_reply_nudge_requires_no_self_reaction_and_no_followup() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("msg", "A", "chan", "q", 10),
        chat_event("later", "A", "chan", "followup", 20),
    ]));
    assert!(!store
        .current()
        .should_render_reply_nudge("chan", "msg", "A", 15));

    let store2 = Nip29ViewStore::default();
    store2.install_test_relay_delivery(
        TestRelayDelivery::new().events([chat_event("msg", "A", "chan", "q", 10)]),
    );
    assert!(store2
        .current()
        .should_render_reply_nudge("chan", "msg", "A", 15));

    let store3 = Nip29ViewStore::default();
    store3.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("msg", "A", "chan", "q", 10),
        reaction_event("react", "A", "chan", "👍", 12, r#"[["e","msg"]]"#),
    ]));
    assert!(
        !store3
            .current()
            .should_render_reply_nudge("chan", "msg", "A", 15),
        "a self-reaction suppresses the nudge even with no follow-up"
    );
}

#[test]
fn authored_reactions_join_only_current_nip29_messages() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("mine", "me", "chan", "pushed the fix", 5),
        chat_event("theirs", "other", "chan", "unrelated", 5),
        reaction_event("visible", "peer", "chan", "👍", 20, r#"[["e","mine"]]"#),
        reaction_event("old", "peer", "chan", "🎉", 8, r#"[["e","mine"]]"#),
        reaction_event("self", "me", "chan", "✅", 20, r#"[["e","mine"]]"#),
        reaction_event("foreign", "peer", "chan", "👀", 20, r#"[["e","theirs"]]"#),
    ]));

    let rows = store.current().reactions_on_authored_after("me", 10, 50);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].reaction_id, "visible");
    assert_eq!(rows[0].target_body, "pushed the fix");

    store.install_test_relay_delivery(TestRelayDelivery::new());
    assert!(store
        .current()
        .reactions_on_authored_after("me", 0, 50)
        .is_empty());
}

#[test]
fn recent_channel_reactions_keep_newest_valid_rows() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("target", "author", "chan", "decision", 1),
        reaction_event("old", "peer", "chan", "👍", 10, r#"[["e","target"]]"#),
        reaction_event(
            "invalid",
            "peer",
            "chan",
            "not an emoji",
            40,
            r#"[["e","target"]]"#,
        ),
        reaction_event("middle", "peer", "chan", "👍", 20, r#"[["e","target"]]"#),
        reaction_event("new", "peer", "chan", "👍", 30, r#"[["e","target"]]"#),
    ]));

    let rows = store.current().recent_reactions_for_channel("chan", 0, 2);
    assert_eq!(
        rows.iter()
            .map(|reaction| reaction.reaction_id.as_str())
            .collect::<Vec<_>>(),
        ["new", "middle"]
    );
}

#[test]
fn has_reaction_from_pubkey_on_message_matches_target_and_reactor() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(TestRelayDelivery::new().events([
        chat_event("target", "author", "chan", "msg", 1),
        reaction_event("r1", "peer", "chan", "👍", 10, r#"[["e","target"]]"#),
        reaction_event("r2", "other", "chan", "🎉", 11, r#"[["e","target"]]"#),
        reaction_event("r3", "peer", "chan", "👀", 12, r#"[["e","unrelated"]]"#),
    ]));
    let view = store.current();
    assert!(view.has_reaction_from_pubkey_on_message("target", "peer"));
    assert!(view.has_reaction_from_pubkey_on_message("target", "other"));
    assert!(!view.has_reaction_from_pubkey_on_message("target", "nobody"));
    assert!(!view.has_reaction_from_pubkey_on_message("missing", "peer"));
}

#[test]
fn a_status_without_a_slug_takes_the_slug_of_its_profile() {
    let store = Nip29ViewStore::default();
    store.install_test_relay_delivery(
        TestRelayDelivery::new()
            .profiles([Profile {
                pubkey: "pk".into(),
                name: "reviewer".into(),
                slug: "reviewer".into(),
                agent_slug: "reviewer".into(),
                host: "laptop".into(),
                kind: ProfileKind::Agent,
                agents: Vec::new(),
                workspaces: Vec::new(),
                updated_at: 1,
            }])
            .statuses([Status {
                pubkey: "pk".into(),
                channel_h: "chan".into(),
                slug: String::new(),
                title: String::new(),
                activity: String::new(),
                workspace: String::new(),
                branch: String::new(),
                state: crate::session_state::SessionState::Idle,
                state_since: 1,
                last_seen: 1,
                updated_at: 1,
                expiration: 0,
            }]),
    );

    let view = store.current();
    let status = view.get_status("pk", "chan").unwrap();
    assert_eq!(status.slug, "reviewer");
    assert_eq!(view.list_status_sessions(Some("reviewer"), None).len(), 1);
}
