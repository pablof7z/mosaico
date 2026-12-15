use super::*;
use nostr::prelude::{EventBuilder, Filter, Keys, Kind, Tag};
use std::collections::BTreeSet;
use std::time::Duration;

const GROUP: &str = "shared-roster";

#[test]
fn two_daemons_preserve_the_relay_roster_of_a_shared_root() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let first = Home::new();
    write_config(&first, false);
    let relay = shared_nip29_relay_url();
    initialize_workspace_root(GROUP, first.dir.path().to_str().unwrap());

    let first_backend = Keys::parse(EXAMPLE_BACKEND_SEC_HEX).unwrap();
    let second_backend = Keys::generate();
    let second_operator = Keys::generate();
    let member = Keys::generate().public_key().to_hex();
    rt().block_on(async {
        let client = NostrRelayClient::connect(first_backend.clone(), &relay)
            .await
            .unwrap();
        let seed = EventBuilder::new(Kind::Custom(9000), "").tags([
            Tag::custom("h", [GROUP]),
            Tag::custom(
                "p",
                [second_operator.public_key().to_hex(), "admin".to_string()],
            ),
            Tag::custom("p", [member.clone()]),
        ]);
        let ack = client.send_event_builder(seed).await.unwrap();
        assert!(
            !ack.success.is_empty(),
            "seed shared roster: {:?}",
            ack.failed
        );
    });

    let mut admins = BTreeSet::from([
        first_backend.public_key().to_hex(),
        pubkey_of(EXAMPLE_USER_NSEC),
        second_operator.public_key().to_hex(),
    ]);
    assert_relay_roster(&relay, &admins, &member, "before second init");

    let second = Home::new();
    let config = second.dir.path().join("config.json");
    let mut second_config = serde_json::json!({
        "backendName": "second-host",
        "relay": relay,
        "mosaicoPrivateKey": second_backend.secret_key().to_secret_hex(),
        "userNsec": second_operator.secret_key().to_secret_hex(),
        "whitelistedPubkeys": [second_operator.public_key().to_hex()],
    });
    std::fs::write(&config, second_config.to_string()).unwrap();
    initialize_workspace_root(GROUP, second.dir.path().to_str().unwrap());
    admins.insert(second_backend.public_key().to_hex());
    assert_relay_roster(&relay, &admins, &member, "after second init");

    let log_boundary = daemon_log_boundary(&second);
    let new_admin = Keys::generate().public_key().to_hex();
    second_config["whitelistedPubkeys"] = serde_json::json!([new_admin]);
    let staged = config.with_extension("next");
    std::fs::write(&staged, second_config.to_string()).unwrap();
    std::fs::rename(staged, config).unwrap();
    let log = second.dir.path().join("daemon.log");
    assert!(
        wait_until(Duration::from_secs(10), || {
            let contents = std::fs::read_to_string(&log).unwrap_or_default();
            contents
                .get(log_boundary..)
                .unwrap_or(&contents)
                .contains("reconciled managed channel administrators for configuration generation")
        }),
        "config reload did not reconcile the shared group"
    );
    admins.insert(new_admin);
    assert_relay_roster(&relay, &admins, &member, "after config reload");
}

fn assert_relay_roster(relay: &str, admins: &BTreeSet<String>, member: &str, phase: &str) {
    assert_eq!(&relay_roster(relay, 39_001), admins, "admins {phase}");
    let mut members = admins.clone();
    members.insert(member.to_string());
    assert_eq!(relay_roster(relay, 39_002), members, "members {phase}");
}

fn relay_roster(relay: &str, kind: u16) -> BTreeSet<String> {
    rt().block_on(async {
        let client = NostrRelayClient::connect(Keys::generate(), relay)
            .await
            .unwrap();
        let records = client
            .fetch_events(
                Filter::new().kind(Kind::Custom(kind)).identifier(GROUP),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(
            records.len(),
            1,
            "current relay group record of kind {kind}"
        );
        let record = &records[0];
        record.verify().unwrap();
        record
            .tags
            .iter()
            .filter_map(|tag| match tag.as_slice() {
                [name, pubkey, ..] if name == "p" => Some(pubkey.clone()),
                _ => None,
            })
            .collect()
    })
}
