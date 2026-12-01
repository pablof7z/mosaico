use super::scope::AgyScopeRejection;
use super::*;

fn none_env(_: &str) -> Option<String> {
    None
}

#[test]
fn rejects_shared_app_and_ide_hook_payloads() {
    let app_payload = serde_json::json!({
        "conversationId": "conv-1",
        "transcriptPath": "/Users/dev/.gemini/antigravity/brain/conv-1/transcript.jsonl",
        "artifactDirectoryPath": "/Users/dev/.gemini/antigravity/brain/conv-1",
        "hookEventName": "PreInvocation",
        "invocationNum": 0
    });
    assert_eq!(
        check_cli_scope(app_payload.as_object(), none_env, Some("agy")),
        Err(AgyScopeRejection::NonCliSurface)
    );

    let ide_payload = serde_json::json!({
        "conversationId": "conv-2",
        "transcriptPath": "/Users/dev/.gemini/antigravity-ide/brain/conv-2/transcript.jsonl",
        "hookEventName": "SessionStart"
    });
    assert_eq!(
        check_cli_scope(ide_payload.as_object(), none_env, Some("agy")),
        Err(AgyScopeRejection::NonCliSurface)
    );
}

#[test]
fn accepts_cli_ancestry_or_hosted_identity_and_rejects_unverified_caller() {
    let cli_payload = serde_json::json!({
        "conversationId": "conv-cli-1",
        "cwd": "/tmp/ws",
        "transcriptPath": "/Users/dev/.gemini/antigravity-cli/brain/conv-cli-1/transcript.jsonl",
        "artifactDirectoryPath": "/Users/dev/.gemini/antigravity-cli/brain/conv-cli-1",
        "hookEventName": "PreInvocation",
        "invocationNum": 0,
        "initialNumSteps": 1,
        "lastUserInput": "Remember cedar-pty-418."
    });
    assert_eq!(
        check_cli_scope(cli_payload.as_object(), none_env, None),
        Err(AgyScopeRejection::MissingCliAncestry)
    );
    assert_eq!(
        check_cli_scope(cli_payload.as_object(), none_env, Some("agy")),
        Ok(())
    );
    assert_eq!(
        check_cli_scope(
            cli_payload.as_object(),
            |k| (k == "MOSAICO_PTY_SESSION").then(|| "pty-agy-1".to_string()),
            None
        ),
        Ok(())
    );
}

#[test]
fn invocation_num_distinguishes_turn_start_from_repeated_model_calls() {
    let first = serde_json::json!({ "invocationNum": 0, "initialNumSteps": 1 });
    let second = serde_json::json!({ "invocationNum": 1, "initialNumSteps": 3 });
    let missing = serde_json::json!({});
    assert_eq!(invocation_num(first.as_object()), 0);
    assert_eq!(invocation_num(second.as_object()), 1);
    assert_eq!(invocation_num(missing.as_object()), 0);
}

#[test]
fn stop_classification_bounds_continuation_and_respects_idle_and_acp() {
    let idle_normal = serde_json::json!({
        "executionNum": 0,
        "terminationReason": "NO_TOOL_CALL",
        "fullyIdle": true,
        "continuationActive": false
    });
    assert_eq!(
        classify_stop(idle_normal.as_object(), false),
        StopAction::CheckContinueOrSettle
    );
    assert_eq!(
        classify_stop(idle_normal.as_object(), true),
        StopAction::Ignore
    );

    let non_idle = serde_json::json!({
        "executionNum": 0,
        "terminationReason": "NO_TOOL_CALL",
        "fullyIdle": false,
        "continuationActive": false
    });
    assert_eq!(
        classify_stop(non_idle.as_object(), false),
        StopAction::Ignore
    );

    let after_continuation = serde_json::json!({
        "executionNum": 1,
        "terminationReason": "NO_TOOL_CALL",
        "fullyIdle": true,
        "continuationActive": true
    });
    assert_eq!(
        classify_stop(after_continuation.as_object(), false),
        StopAction::SettleOnly
    );

    // AGY 1.5.21 can keep `continuationActive: false` while incrementing `executionNum`.
    let exec_num_continued = serde_json::json!({
        "executionNum": 1,
        "terminationReason": "NO_TOOL_CALL",
        "fullyIdle": true,
        "continuationActive": false
    });
    assert_eq!(
        classify_stop(exec_num_continued.as_object(), false),
        StopAction::SettleOnly
    );

    for reason in [
        "USER_CANCELED",
        "ERROR",
        "MAX_INVOCATIONS",
        "MAX_TOKEN_BUDGET_EXCEEDED",
    ] {
        let aborted = serde_json::json!({
            "executionNum": 0,
            "terminationReason": reason,
            "fullyIdle": true,
            "continuationActive": false
        });
        assert_eq!(
            classify_stop(aborted.as_object(), false),
            StopAction::SettleOnly,
            "reason={reason}"
        );
    }
}
