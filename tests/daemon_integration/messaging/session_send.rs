use super::*;
use crate::channels::EXAMPLE_USER_NSEC;
use crate::nostr_client::NostrRelayClient;
use nostr::event::EventId;
use nostr::filter::Filter;
use nostr::key::Keys;
use nostr::nips::nip19::ToBech32;

#[test]
fn session_send_publishes_as_supplied_signer_and_routes_to_the_exact_session() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = Home::new();
    crate::channels::write_config(&home, false);
    let signer = Keys::parse(EXAMPLE_USER_NSEC).unwrap();
    let signer_hex = signer.secret_key().to_secret_hex();
    let signer_pubkey = signer.public_key().to_hex();
    let pubkey = rt().block_on(async {
        let mut client = Client::connect_or_spawn().await.unwrap();
        let session = client
            .call(
                "session_start",
                hook_session_start(
                    serde_json::json!({
                        "agent": "session-send-worker",
                        "harness_session": "native-session-send-test",
                        "cwd": "/tmp",
                        "watch_pid": std::process::id(),
                    }),
                    "claude-code",
                ),
            )
            .await
            .unwrap();
        session["pubkey"].as_str().unwrap().to_string()
    });
    let store = Store::open(&home.store_path()).unwrap();
    let channel = only_session_route(&store, &pubkey);
    let handle = store.session_identity(&pubkey).unwrap().unwrap().handle;
    drop(store);
    assert!(
        wait_until(Duration::from_secs(25), || channel_has_members(
            "#tmp",
            &[&signer_pubkey, &pubkey]
        )),
        "signer and target did not become observed channel members"
    );
    let mention = format!("@{handle}");
    let npub = nostr::key::PublicKey::from_hex(&pubkey)
        .unwrap()
        .to_bech32()
        .unwrap();
    let relay = shared_nip29_relay_url();
    let observer = rt()
        .block_on(NostrRelayClient::connect(signer, &relay))
        .unwrap();

    for (selector, key, args, stdin, body) in [
        (
            mention.as_str(),
            EXAMPLE_USER_NSEC,
            &["--message", "flag message"][..],
            "",
            "flag message",
        ),
        (
            npub.as_str(),
            &signer_hex,
            &["positional message"][..],
            "",
            "positional message",
        ),
        (
            pubkey.as_str(),
            EXAMPLE_USER_NSEC,
            &["-"][..],
            "first line\nsecond line\n",
            "first line\nsecond line",
        ),
        (
            handle.as_str(),
            EXAMPLE_USER_NSEC,
            &["--message", "-"][..],
            "flag stdin\n",
            "flag stdin",
        ),
    ] {
        let mut command = vec!["session", "send", selector, "--nsec", key, "--json"];
        command.extend_from_slice(args);
        let output = run_cli_stdin(&home, &command, stdin);
        assert!(
            output.status.success(),
            "session send failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let receipt: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let id = receipt["id"].as_str().unwrap();
        assert_eq!(
            receipt,
            serde_json::json!({
                "id": id, "channel": channel, "handle": handle, "pubkey": pubkey,
            })
        );
        let event_id = EventId::from_hex(id).unwrap();
        let events = rt()
            .block_on(observer.fetch_events(Filter::new().id(event_id), Duration::from_secs(5)))
            .unwrap();
        let [event] = events.as_slice() else {
            panic!("expected one relay event for {id}")
        };
        event.verify().unwrap();
        assert_eq!(event.kind.as_u16(), 9);
        assert_eq!(event.pubkey.to_hex(), signer_pubkey);
        assert!(event
            .tags
            .iter()
            .any(|tag| tag.as_slice() == ["h", &channel]));
        assert!(event
            .tags
            .iter()
            .any(|tag| tag.as_slice() == ["p", &pubkey]));
        assert_eq!(event.content, format!("nostr:{npub}: {body}"));
        assert!(
            wait_until(Duration::from_secs(10), || {
                observed_message(id).is_some_and(|message| {
                    message["body"]
                        .as_str()
                        .is_some_and(|text| text.ends_with(body))
                })
            }),
            "relay event {id} did not reach channel read"
        );
        assert!(
            wait_until(Duration::from_secs(10), || {
                let store = Store::open(&home.store_path()).unwrap();
                receiver_inbox_rows(&store, &pubkey)
                    .iter()
                    .any(|row| row.from_pubkey == signer_pubkey && row.body == event.content)
            }),
            "relay event {id} did not reach the recipient inbox"
        );
    }

    let rejected = run_cli(
        &home,
        &[
            "session",
            "send",
            &handle,
            "--nsec",
            "invalid-secret-placeholder",
            "hello",
        ],
    );
    assert!(!rejected.status.success());
    assert!(rejected.stdout.is_empty());
    let error = String::from_utf8_lossy(&rejected.stderr);
    assert!(error.contains("invalid --nsec"));
    assert!(!error.contains("invalid-secret-placeholder"));
    let unknown = run_cli(
        &home,
        &[
            "session",
            "send",
            "native-session-send-test",
            "--nsec",
            EXAMPLE_USER_NSEC,
            "hello",
        ],
    );
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("no local session matching"));

    let outsider = Keys::generate().secret_key().to_secret_hex();
    let unauthorized = run_cli(
        &home,
        &["session", "send", &handle, "--nsec", &outsider, "hello"],
    );
    assert!(!unauthorized.status.success());
    assert!(unauthorized.stdout.is_empty());
    let error = String::from_utf8_lossy(&unauthorized.stderr);
    assert!(error.contains("signer is not a member"));
    assert!(!error.contains(&outsider));
    let log = std::fs::read_to_string(home.dir.path().join("daemon.log")).unwrap();
    assert!(!log.contains(&outsider));
    assert!(!log.contains("invalid-secret-placeholder"));
}
