use super::*;

#[test]
fn hook_specific_context_uses_additional_context_envelope() {
    let rendered = render_context_output(
        "fabric snapshot",
        EmitFormat::HookSpecificAdditionalContext {
            hook_event_name: "UserPromptSubmit",
        },
    );
    let parsed: serde_json::Value = serde_json::from_str(&rendered).unwrap();

    assert_eq!(
        parsed["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    assert_eq!(
        parsed["hookSpecificOutput"]["additionalContext"],
        "fabric snapshot"
    );
    assert!(parsed.get("systemMessage").is_none());
}

#[test]
fn plain_context_stays_plain_text() {
    assert_eq!(
        render_context_output("fabric snapshot", EmitFormat::PlainText),
        "fabric snapshot"
    );
}

#[test]
fn context_object_is_consumable_by_hermes_plugins() {
    let rendered = render_context_output("fabric snapshot", EmitFormat::ContextObject);
    let parsed: serde_json::Value = serde_json::from_str(&rendered).unwrap();
    assert_eq!(parsed, serde_json::json!({"context": "fabric snapshot"}));
}

#[test]
fn kimi_stop_context_uses_native_block_contract() {
    let rendered = render_context_output("new fabric message", EmitFormat::KimiStopBlock);
    let parsed: serde_json::Value = serde_json::from_str(&rendered).unwrap();
    assert_eq!(parsed["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(
        parsed["hookSpecificOutput"]["permissionDecisionReason"],
        "new fabric message"
    );
}

#[test]
fn agy_context_and_stop_envelopes_follow_native_contracts() {
    let pre = render_context_output("fabric snapshot", EmitFormat::AgyInjectSteps);
    let pre: serde_json::Value = serde_json::from_str(&pre).unwrap();
    assert_eq!(
        pre,
        serde_json::json!({
            "injectSteps": [{
                "systemMessage": { "systemMessage": "fabric snapshot" }
            }]
        })
    );

    let stop = render_context_output("new mention", EmitFormat::AgyStopContinue);
    let stop: serde_json::Value = serde_json::from_str(&stop).unwrap();
    assert_eq!(
        stop,
        serde_json::json!({
            "decision": "continue",
            "reason": "new mention"
        })
    );
}
