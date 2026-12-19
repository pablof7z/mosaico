use super::projection::ListMode;
use super::*;
use crate::fabric::nip29::view::{Nip29ViewStore, TestGroup, TestGroupDelivery, TestRelayDelivery};
use crate::state::{Profile, RelayEvent, Store};
use std::ops::Deref;

struct ListFixture {
    store: Store,
    view: Nip29ViewStore,
}

impl Deref for ListFixture {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

impl ListFixture {
    fn new() -> Self {
        Self {
            store: Store::open_memory().unwrap(),
            view: Nip29ViewStore::default(),
        }
    }

    fn install_test_group_delivery(&self, delivery: TestGroupDelivery) {
        self.view.install_test_group_delivery(delivery);
    }

    fn install_test_relay_delivery(&self, delivery: TestRelayDelivery) {
        self.view.install_test_relay_delivery(delivery);
    }
}

fn build(
    fixture: &ListFixture,
    mode: ListMode,
    now: u64,
    backend_pubkey: &str,
) -> anyhow::Result<super::ChannelList> {
    super::projection::build(
        &fixture.store,
        &fixture.view.current(),
        mode,
        now,
        backend_pubkey,
    )
}

fn topology() -> ListFixture {
    topology_with_records(None, None)
}

fn topology_with_records(
    own_admins: Option<Vec<String>>,
    own_members: Option<Vec<String>>,
) -> ListFixture {
    let store = ListFixture::new();
    let mut own = TestGroup::new("own").metadata("general", "Primary workspace", "", 1);
    if let Some(admins) = own_admins {
        own = own.admins(admins);
    }
    if let Some(members) = own_members {
        own = own.members(members);
    }
    let alpha = TestGroup::new("alpha-h").metadata("alpha", "Alpha work", "own", 2);
    store.install_test_group_delivery(TestGroupDelivery::new([
        own,
        alpha,
        TestGroup::new("deep-h").metadata("deep", "Deep work", "alpha-h", 3),
        TestGroup::new("joined").metadata("general", "Peer workspace", "", 1),
        TestGroup::new("review-h").metadata("review", "Review work", "joined", 2),
        TestGroup::new("dev2").metadata("general", "Other workspace", "", 1),
        TestGroup::new("one-h").metadata("one", "First", "dev2", 2),
        TestGroup::new("two-h").metadata("two", "Second", "one-h", 3),
    ]));
    store
}

#[test]
fn caller_view_expands_own_and_joined_but_compacts_other_roots() {
    let store = topology();
    let view = build(
        &store,
        ListMode::Caller {
            own: "own".into(),
            joined: BTreeSet::from(["own".into(), "joined".into()]),
        },
        100,
        "",
    )
    .unwrap();

    assert_eq!(
        view.sections
            .iter()
            .map(|section| section.kind)
            .collect::<Vec<_>>(),
        ["own", "joined", "other"]
    );
    let own = &view.sections[0].channels[0];
    assert_eq!(own.path, "#own");
    assert_eq!(own.about, "Primary workspace");
    assert_eq!(own.children[0].path, "#own/alpha");
    assert_eq!(own.children[0].children[0].path, "#own/alpha/deep");

    let joined = &view.sections[1].channels[0];
    assert_eq!(joined.children[0].path, "#joined/review");

    let other = &view.sections[2].channels[0];
    assert_eq!(other.path, "#dev2");
    assert_eq!(other.subchannels, Some(2));
    assert!(other.children.is_empty());
}

#[test]
fn launch_workspace_is_compact_when_the_session_joined_no_channel_under_it() {
    let store = topology();
    let view = build(
        &store,
        ListMode::Caller {
            own: "own".into(),
            joined: BTreeSet::from(["joined".into()]),
        },
        100,
        "",
    )
    .unwrap();

    let own = &view.sections[0].channels[0];
    assert_eq!(own.path, "#own");
    assert_eq!(own.subchannels, Some(2));
    assert!(own.children.is_empty());
    assert_eq!(
        view.sections[1].channels[0].children[0].path,
        "#joined/review"
    );
}

#[test]
fn recursive_view_expands_unjoined_roots_without_opaque_ids() {
    let store = topology();
    let view = build(&store, ListMode::Recursive, 100, "").unwrap();
    let json = serde_json::to_string(&view).unwrap();

    let dev2 = view.sections[0]
        .channels
        .iter()
        .find(|root| root.path == "#dev2")
        .unwrap();
    assert_eq!(dev2.children[0].path, "#dev2/one");
    assert_eq!(dev2.children[0].children[0].path, "#dev2/one/two");
    assert!(!json.contains("one-h"));
    assert!(!json.contains("child_h"));
}

#[test]
fn counts_named_agents_from_the_retained_group_level() {
    let store = topology_with_records(
        Some(vec!["backend-pk".into(), "unknown-admin".into()]),
        Some(vec![
            "agent-pk".into(),
            "human-pk".into(),
            "backend-pk".into(),
        ]),
    );
    store.install_test_relay_delivery(
        TestRelayDelivery::new()
            .statuses([crate::state::Status {
                pubkey: "agent-pk".into(),
                channel_h: "own".into(),
                slug: "reviewer".into(),
                title: String::new(),
                activity: String::new(),
                workspace: String::new(),
                branch: String::new(),
                state: crate::session_state::SessionState::Idle,
                state_since: 1,
                last_seen: 1,
                updated_at: 1,
                expiration: 2_000,
            }])
            .profiles([
                Profile {
                    pubkey: "agent-pk".into(),
                    name: "reviewer".into(),
                    slug: "reviewer".into(),
                    agent_slug: "reviewer".into(),
                    host: "laptop".into(),
                    kind: crate::domain::ProfileKind::Agent,
                    agents: Vec::new(),
                    workspaces: Vec::new(),
                    updated_at: 1,
                },
                Profile {
                    pubkey: "human-pk".into(),
                    name: "Pablo".into(),
                    slug: "pablo".into(),
                    agent_slug: String::new(),
                    host: "laptop".into(),
                    kind: crate::domain::ProfileKind::Agent,
                    agents: Vec::new(),
                    workspaces: Vec::new(),
                    updated_at: 1,
                },
                Profile {
                    pubkey: "backend-pk".into(),
                    name: "backend".into(),
                    slug: "backend".into(),
                    agent_slug: "backend".into(),
                    host: "laptop".into(),
                    kind: crate::domain::ProfileKind::Backend,
                    agents: Vec::new(),
                    workspaces: Vec::new(),
                    updated_at: 1,
                },
            ])
            .events([RelayEvent {
                id: "msg".into(),
                kind: 9,
                pubkey: "agent-pk".into(),
                created_at: 40,
                channel_h: "own".into(),
                d_tag: String::new(),
                content: "hello".into(),
                tags_json: "[]".into(),
            }]),
    );

    let view = build(&store, ListMode::Workspace("own".into()), 100, "backend-pk").unwrap();
    let root = &view.sections[0].channels[0];
    assert_eq!(root.agents, Some(1));
    assert_eq!(root.last_activity.as_deref(), Some("1 min ago"));
    assert_eq!(root.children[0].agents, Some(0));

    let json = serde_json::to_value(view).unwrap();
    assert_eq!(json["sections"][0]["channels"][0]["agents"], 1);
    assert_eq!(
        json["sections"][0]["channels"][0]["children"][0]["agents"],
        0
    );
}

#[test]
fn compact_empty_root_has_no_zero_subchannel_suffix() {
    let store = ListFixture::new();
    store.install_test_group_delivery(TestGroupDelivery::new([TestGroup::new("solo").metadata(
        "general",
        "No children",
        "",
        1,
    )]));
    let view = build(&store, ListMode::All, 10, "").unwrap();

    let solo = &view.sections[0].channels[0];
    assert_eq!(solo.path, "#solo");
    assert_eq!(solo.subchannels, None);
}

#[test]
fn hydrated_roster_with_an_unclassified_identity_omits_the_agent_count() {
    let store = topology_with_records(Some(Vec::new()), Some(vec!["unknown-pk".into()]));

    let view = build(&store, ListMode::Workspace("own".into()), 10, "").unwrap();
    assert_eq!(view.sections[0].channels[0].agents, None);
}

#[test]
fn explicit_workspace_keeps_a_cold_registered_root_visible() {
    let store = ListFixture::new();
    let view = build(&store, ListMode::Workspace("cold".into()), 10, "").unwrap();

    let root = &view.sections[0].channels[0];
    assert_eq!(root.path, "#cold");
    assert_eq!(root.about, "");
    assert_eq!(root.agents, None);
}
