use super::*;
use crate::channels::EXAMPLE_USER_NSEC;
use crate::nostr_client::NostrRelayClient;
use nostr::event::EventId;
use nostr::filter::Filter;
use nostr::key::Keys;
use nostr::nips::nip19::ToBech32;
use std::path::Path;

fn add_workspace_mapping(home: &Home, channel: &str, path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    let map_path = home.dir.path().join("workspaces.json");
    let mut map = std::fs::read_to_string(&map_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&s).ok())
        .unwrap_or_default();
    map.insert(
        channel.to_string(),
        serde_json::Value::String(path.to_string_lossy().to_string()),
    );
    std::fs::write(&map_path, serde_json::to_string(&map).unwrap()).unwrap();
}

#[test]
fn standalone_dispatch_authenticates_explicit_nsec_and_emits_deterministic_json() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = Home::new();
    crate::channels::write_config(&home, false);

    let root = format!(
        "standalone-dispatch-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let root_ref = format!("#{root}");
    let work_dir = home.dir.path().join(&root);
    add_workspace_mapping(&home, &root, &work_dir);
    let agent = "dispatch-worker";
    configure_pty_agent(&home, agent, "forever");

    crate::channels::initialize_workspace_root(&root, &work_dir.to_string_lossy());

    let signer = Keys::parse(EXAMPLE_USER_NSEC).unwrap();
    let signer_hex = signer.secret_key().to_secret_hex();
    let signer_pubkey = signer.public_key().to_hex();
    assert!(
        wait_until(Duration::from_secs(25), || channel_has_members(
            &root_ref,
            &[&signer_pubkey]
        )),
        "operator signer did not become an observed member of {root_ref}"
    );

    let relay = shared_nip29_relay_url();
    let observer = rt()
        .block_on(NostrRelayClient::connect(signer, &relay))
        .unwrap();

    // 1. Standalone dispatch via --nsec + --json (zero ambient session).
    let output = run_cli_with_env(
        &home,
        &[
            "dispatch",
            agent,
            "--workspace",
            &root,
            "--nsec",
            EXAMPLE_USER_NSEC,
            "--json",
            "--message",
            "claim note from hook",
        ],
        &[("MOSAICO_PUBKEY", ""), ("MOSAICO_PTY_SESSION", "")],
    );
    assert!(
        output.status.success(),
        "standalone dispatch via --nsec failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let dispatch_id = receipt["dispatch_event_id"].as_str().unwrap();
    let message_id = receipt["message_event_id"].as_str().unwrap();
    let spawned_pubkey = receipt["pubkey"].as_str().unwrap();
    let spawned_handle = receipt["handle"].as_str().unwrap();
    assert!(!spawned_handle.is_empty());
    assert_eq!(receipt["agent"], agent);
    assert_eq!(receipt["workspace"], root);
    assert_eq!(receipt["channel"], root_ref);
    assert_eq!(receipt["route_channel"], root);

    let store = Store::open(&home.store_path()).unwrap();
    assert_eq!(
        store
            .session_identity(spawned_pubkey)
            .unwrap()
            .unwrap()
            .handle,
        spawned_handle
    );
    drop(store);

    // Verify both relay events were signed by the explicit standalone signer.
    for event_id_hex in [dispatch_id, message_id] {
        let event_id = EventId::from_hex(event_id_hex).unwrap();
        let events = rt()
            .block_on(observer.fetch_events(Filter::new().id(event_id), Duration::from_secs(5)))
            .unwrap();
        let [event] = events.as_slice() else {
            panic!("expected one relay event for {event_id_hex}");
        };
        event.verify().unwrap();
        assert_eq!(event.pubkey.to_hex(), signer_pubkey);
        assert!(event
            .tags
            .iter()
            .any(|tag| tag.as_slice() == ["h", root.as_str()]));
    }

    let spawned_npub = nostr::key::PublicKey::from_hex(spawned_pubkey)
        .unwrap()
        .to_bech32()
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(15), || {
            let store = Store::open(&home.store_path()).unwrap();
            receiver_inbox_rows(&store, spawned_pubkey)
                .iter()
                .any(|row| {
                    row.from_pubkey == signer_pubkey
                        && row.body == format!("nostr:{spawned_npub}: claim note from hook")
                })
        }),
        "dispatched handoff message did not reach the new session's inbox"
    );

    // 2. Standalone dispatch via --nsec-file + stdin message, even when
    // MOSAICO_PUBKEY points to an active unrelated session: must sign as the
    // --nsec-file key and never borrow the ambient session.
    let nsec_file = home.dir.path().join("hook.nsec");
    std::fs::write(&nsec_file, format!("{signer_hex}\n")).unwrap();
    let nsec_file_arg = nsec_file.to_string_lossy().to_string();
    let via_file = run_cli_stdin_with_env_in_dir(
        &home,
        &[
            "dispatch",
            agent,
            "--workspace",
            &root,
            "--channel",
            &root_ref,
            "--nsec-file",
            &nsec_file_arg,
            "--json",
            "--message",
            "-",
        ],
        "handoff from file key\n",
        &[("MOSAICO_PUBKEY", spawned_pubkey)],
        &work_dir,
    );
    assert!(
        via_file.status.success(),
        "standalone dispatch via --nsec-file failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&via_file.stdout),
        String::from_utf8_lossy(&via_file.stderr)
    );
    let file_receipt: serde_json::Value = serde_json::from_slice(&via_file.stdout).unwrap();
    let file_dispatch_id = file_receipt["dispatch_event_id"].as_str().unwrap();
    let file_events = rt()
        .block_on(observer.fetch_events(
            Filter::new().id(EventId::from_hex(file_dispatch_id).unwrap()),
            Duration::from_secs(5),
        ))
        .unwrap();
    let [file_event] = file_events.as_slice() else {
        panic!("expected one relay event for {file_dispatch_id}");
    };
    assert_eq!(
        file_event.pubkey.to_hex(),
        signer_pubkey,
        "--nsec-file dispatch must sign with the file key, never the ambient MOSAICO_PUBKEY session"
    );
    assert_ne!(file_receipt["pubkey"].as_str().unwrap(), spawned_pubkey);

    // 3. Standalone dispatch via MOSAICO_NSEC env var (human output).
    let via_env = run_cli_with_env(
        &home,
        &[
            "dispatch",
            agent,
            "--workspace",
            &root,
            "--message",
            "handoff from env",
        ],
        &[
            ("MOSAICO_NSEC", &signer_hex),
            ("MOSAICO_PUBKEY", ""),
            ("MOSAICO_PTY_SESSION", ""),
        ],
    );
    assert!(
        via_env.status.success(),
        "standalone dispatch via MOSAICO_NSEC failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&via_env.stdout),
        String::from_utf8_lossy(&via_env.stderr)
    );
    let human_stdout = String::from_utf8_lossy(&via_env.stdout);
    assert!(human_stdout.contains("dispatched @"), "{human_stdout}");
    assert!(
        human_stdout.contains(&format!("in {root} via {root_ref}; message ")),
        "{human_stdout}"
    );

    // 4. Failure cases: missing caller session, invalid nsec, unauthorized
    // outsider key, unknown child channel, and help secret hiding.
    let no_caller = run_cli_with_env(
        &home,
        &[
            "dispatch",
            agent,
            "--workspace",
            &root,
            "--message",
            "no auth",
        ],
        &[
            ("MOSAICO_NSEC", ""),
            ("MOSAICO_PUBKEY", ""),
            ("MOSAICO_PTY_SESSION", ""),
        ],
    );
    assert!(!no_caller.status.success());
    assert!(no_caller.stdout.is_empty());
    // Empty MOSAICO_NSEC fails closed on invalid --nsec rather than borrowing a session.
    assert!(String::from_utf8_lossy(&no_caller.stderr).contains("invalid --nsec"));

    let missing_session = run_cli(
        &home,
        &[
            "dispatch",
            agent,
            "--workspace",
            &root,
            "--message",
            "no auth",
        ],
    );
    assert!(!missing_session.status.success());
    assert!(missing_session.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing_session.stderr)
        .contains("dispatch must be run from within a mosaico agent session"));

    let bad_secret = "invalid-dispatch-secret-placeholder";
    let invalid = run_cli(
        &home,
        &[
            "dispatch",
            agent,
            "--workspace",
            &root,
            "--nsec",
            bad_secret,
            "--message",
            "bad key",
        ],
    );
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    let invalid_err = String::from_utf8_lossy(&invalid.stderr);
    assert!(invalid_err.contains("invalid --nsec"), "{invalid_err}");
    assert!(!invalid_err.contains(bad_secret));

    let outsider = Keys::generate().secret_key().to_secret_hex();
    let unauthorized = run_cli(
        &home,
        &[
            "dispatch",
            agent,
            "--workspace",
            &root,
            "--nsec",
            &outsider,
            "--message",
            "outsider attempt",
        ],
    );
    assert!(!unauthorized.status.success());
    assert!(unauthorized.stdout.is_empty());
    let unauth_err = String::from_utf8_lossy(&unauthorized.stderr);
    assert!(
        unauth_err.contains("signer is not a member"),
        "{unauth_err}"
    );
    assert!(!unauth_err.contains(&outsider));

    let missing_channel = run_cli(
        &home,
        &[
            "dispatch",
            agent,
            "--workspace",
            &root,
            "--channel",
            &format!("{root_ref}/nonexistent-child"),
            "--nsec",
            EXAMPLE_USER_NSEC,
            "--message",
            "missing channel",
        ],
    );
    assert!(!missing_channel.status.success());
    assert!(missing_channel.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing_channel.stderr).contains("not found"));

    let help = run_cli_with_env(
        &home,
        &["dispatch", "--help"],
        &[("MOSAICO_NSEC", &outsider)],
    );
    assert!(help.status.success());
    assert!(!String::from_utf8_lossy(&help.stdout).contains(&outsider));
    assert!(!String::from_utf8_lossy(&help.stderr).contains(&outsider));

    let log = std::fs::read_to_string(home.dir.path().join("daemon.log")).unwrap();
    assert!(!log.contains(&outsider));
    assert!(!log.contains(bad_secret));
    assert!(!log.contains(EXAMPLE_USER_NSEC));
    assert!(!log.contains(&signer_hex));
}
