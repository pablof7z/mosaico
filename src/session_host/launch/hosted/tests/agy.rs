use super::*;

#[test]
fn agy_pty_and_acp_preserve_agent_profile_across_fresh_and_resume() {
    let (pty_fresh, _) = prepare(
        &["agy", "--mode", "auto", "--agent", "reviewer"],
        ResumeMechanism::AppendFlag("--conversation"),
        ConversationOpen::Fresh,
        &[],
    );
    assert_eq!(pty_fresh, ["agy", "--mode", "auto", "--agent", "reviewer"]);

    let (pty_resumed, _) = prepare(
        &["agy", "--mode", "auto", "--agent", "reviewer"],
        ResumeMechanism::AppendFlag("--conversation"),
        ConversationOpen::Resume {
            native_id: "conv-agy-42",
        },
        &["--model", "gemini-2.5-flash"],
    );
    assert_eq!(
        pty_resumed,
        [
            "agy",
            "--mode",
            "auto",
            "--agent",
            "reviewer",
            "--conversation",
            "conv-agy-42",
            "--model",
            "gemini-2.5-flash",
        ]
    );

    let (acp_resumed, prepared) = prepare(
        &["agy", "acp", "--agent", "reviewer"],
        ResumeMechanism::AcpSessionLoad,
        ConversationOpen::Resume {
            native_id: "conv-agy-42",
        },
        &["--sandbox"],
    );
    assert_eq!(
        acp_resumed,
        ["agy", "acp", "--agent", "reviewer", "--sandbox"]
    );
    assert_eq!(
        prepared.rpc.unwrap().argv,
        ["agy", "acp", "--agent", "reviewer", "--sandbox"]
    );
}

#[tokio::test]
async fn explicit_missing_agy_selector_fails_without_default_fallback() {
    let state = DaemonState::new_for_test().await;
    let err = super::super::super::source::resolve_agent_source(
        &state,
        "nonexistent-agy-role",
        std::path::Path::new("/tmp"),
        super::super::super::LaunchIntent::Managed,
        None,
    )
    .err()
    .expect("missing selector must fail loudly");
    assert!(super::super::super::source::UnknownAgent::is_cause_of(&err));
}
