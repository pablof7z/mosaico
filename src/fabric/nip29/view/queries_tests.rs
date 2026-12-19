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
