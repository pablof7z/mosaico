use super::*;
use crate::fabric::nip29::view::{TestGroup, TestGroupDelivery, TestRelayDelivery};
use crate::state::{Message, Profile, RelayEvent};
use crate::util::CHAT_RENDER_WORD_LIMIT;

fn row(body: String) -> Message {
    Message {
        message_id: "event-1".into(),
        channel_h: "channel-1".into(),
        author_pubkey: "pubkey-1".into(),
        body,
        created_at: 123,
        attachment_dir: String::new(),
        questions: Vec::new(),
        answer: None,
    }
}

fn profile(pubkey: &str, name: &str, slug: &str, host: &str, is_backend: bool) -> Profile {
    Profile {
        pubkey: pubkey.into(),
        name: name.into(),
        slug: slug.into(),
        agent_slug: String::new(),
        host: host.into(),
        kind: if is_backend {
            crate::domain::ProfileKind::Backend
        } else {
            crate::domain::ProfileKind::Agent
        },
        agents: Vec::new(),
        workspaces: Vec::new(),
        updated_at: 1,
    }
}

fn relay_message(message: &Message, tags_json: &str) -> RelayEvent {
    RelayEvent {
        id: message.message_id.clone(),
        kind: 9,
        pubkey: message.author_pubkey.clone(),
        created_at: message.created_at,
        channel_h: message.channel_h.clone(),
        d_tag: String::new(),
        content: message.body.clone(),
        tags_json: tags_json.into(),
    }
}

fn message(words: usize) -> String {
    (0..words)
        .map(|i| format!("word{i}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn chat_log_json_truncates_regular_reads() {
    let json = chat_log_row_to_json(
        &row(message(CHAT_RENDER_WORD_LIMIT + 1)),
        "writer",
        "laptop",
        true,
    );
    assert_eq!(json["id"], "event-");
    assert!(json.get("full_event_id").is_none());
    assert_eq!(json["truncated"], true);
    assert!(json["body"].as_str().unwrap().ends_with("..."));
    assert!(json.get("from_session").is_none());
    assert!(json.get("mentioned_session").is_none());
}

#[test]
fn chat_log_json_keeps_exact_id_reads_full() {
    let body = message(CHAT_RENDER_WORD_LIMIT + 1);
    let json = chat_log_row_to_json(&row(body.clone()), "writer", "laptop", false);
    assert_eq!(json["truncated"], false);
    assert_eq!(json["body"], body);
}

#[test]
fn chat_log_json_exposes_the_materialized_attachment_directory() {
    let mut message = row("see [report.md]".into());
    message.attachment_dir = "/tmp/mosaico-files/abcdef".into();
    let json = chat_log_row_to_json(&message, "writer", "laptop", false);
    assert_eq!(json["attachment_dir"], "/tmp/mosaico-files/abcdef");
}

#[test]
fn root_channel_read_backfill_and_live_scopes_include_nested_descendants() {
    let view = crate::fabric::nip29::view::Nip29ViewStore::default();
    view.install_test_group_delivery(TestGroupDelivery::new([
        TestGroup::new("root").metadata("channel", "", "", 1),
        TestGroup::new("task").metadata("Task", "", "root", 2),
        TestGroup::new("deep").metadata("Deep", "", "task", 3),
        TestGroup::new("leaf").metadata("Leaf", "", "deep", 4),
        TestGroup::new("other").metadata("Other", "", "", 5),
    ]));
    let snap = view.current();

    assert_eq!(
        read_scope::channel_read_scopes_for_view(&snap, "root"),
        vec![
            "deep".to_string(),
            "leaf".to_string(),
            "root".to_string(),
            "task".to_string()
        ]
    );
    assert_eq!(
        read_scope::channel_read_scopes_for_view(&snap, "task"),
        vec!["task".to_string()]
    );
    assert_eq!(
        read_scope::channel_read_scopes_for_view(&snap, "unknown"),
        vec!["unknown".to_string()]
    );
}

#[test]
fn channel_read_live_lag_is_terminal_stream_error() {
    let resp = stream_lag_error(42, "channel read --live", 3);

    let crate::daemon::protocol::ResponsePayload::Error(err) = resp.payload else {
        panic!("lag response is an error");
    };
    assert_eq!(err.code, "stream_lagged");
    assert!(err
        .message
        .contains("channel read --live dropped 3 live event"));
    assert!(err.message.contains("reconnect"));
}

#[test]
fn tail_lag_is_terminal_stream_error() {
    let resp = stream_lag_error(7, "tail", 11);

    let crate::daemon::protocol::ResponsePayload::Error(err) = resp.payload else {
        panic!("lag response is an error");
    };
    assert_eq!(err.code, "stream_lagged");
    assert!(err.message.contains("tail dropped 11 live event"));
}

// ── mention resolution + backend-traffic + whitelisted-host (regression) ──────

const TARGET_PK: &str = "379e863e8357163b5bce5d2688dc4f1dcc2d505222fb8d74db600f30535dfdfe";
const BACKEND_PK: &str = "9aa6883eee2f1ce43053a1eec2c1c8b1c712cbb3c77ec346d9f091982a50b461";
const HUMAN_PK: &str = "b1c712cbb3c77ec346d9f091982a50b461379e863e8357163b5bce5d2688dc4f";

#[tokio::test]
async fn chat_row_to_json_rewrites_nostr_mentions_in_body() {
    use nostr::key::PublicKey;
    use nostr::nips::nip19::ToBech32;

    let state = DaemonState::new_for_test().await;
    state.install_test_relay_delivery(TestRelayDelivery::new().profiles([profile(
        TARGET_PK,
        "target@laptop",
        "target",
        "laptop",
        false,
    )]));
    let npub = PublicKey::from_hex(TARGET_PK).unwrap().to_bech32().unwrap();
    let msg = row(format!("please ask nostr:{npub} for review"));

    let json = chat_row_to_json(&state, &msg, false);
    assert_eq!(json["body"], "please ask @target@laptop for review");
}

#[test]
fn is_backend_row_true_when_author_is_flagged_backend() {
    let view = crate::fabric::nip29::view::Nip29ViewStore::default();
    view.install_test_relay_delivery(TestRelayDelivery::new().profiles([profile(
        BACKEND_PK,
        "laptop (mosaico)",
        "hub",
        "laptop",
        true,
    )]));
    let mut msg = row("mgmt ok: 14 agent(s) on laptop".to_string());
    msg.author_pubkey = BACKEND_PK.to_string();

    assert!(is_backend_row(&view.current(), "", &msg));
}

#[test]
fn is_backend_row_true_when_recipient_is_flagged_backend() {
    let view = crate::fabric::nip29::view::Nip29ViewStore::default();
    let msg = row("list agents".to_string());
    view.install_test_relay_delivery(
        TestRelayDelivery::new()
            .profiles([profile(
                BACKEND_PK,
                "laptop (mosaico)",
                "hub",
                "laptop",
                true,
            )])
            .events([relay_message(&msg, &format!(r#"[["p","{BACKEND_PK}"]]"#))]),
    );

    assert!(is_backend_row(&view.current(), "", &msg));
}

#[test]
fn is_backend_row_false_for_ordinary_chat() {
    let view = crate::fabric::nip29::view::Nip29View::default();
    let msg = row("hi Pablo".to_string());

    assert!(!is_backend_row(&view, "", &msg));
}

#[tokio::test]
async fn chat_row_refs_renders_whitelisted_human_without_host() {
    let state = DaemonState::new_for_test_with_whitelisted(vec![HUMAN_PK.to_string()]).await;
    let mut msg = row("hi".to_string());
    msg.author_pubkey = HUMAN_PK.to_string();

    let (_, host) = chat_row_refs(&state, &msg);
    assert_eq!(
        host, "",
        "whitelisted human must render with no host, not `?`"
    );
}
