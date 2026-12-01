use super::hook_forensics::HookCallLog;
use super::HostDef;

/// Harness user-prompt text used to corroborate PTY inject acceptance.
pub(super) fn extract_user_prompt(
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Option<String> {
    let obj = obj?;
    for key in [
        "prompt",
        "userPrompt",
        "user_prompt",
        "lastUserInput",
        "content",
        "message",
    ] {
        if let Some(text) = obj
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(text.to_string());
        }
    }
    None
}

pub(super) fn note_empty_session_id(
    host: &HostDef,
    hook_type: &str,
    sid: &str,
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
    call_log: &HookCallLog,
) {
    if sid.is_empty()
        && matches!(
            hook_type,
            "user-prompt-submit" | "post-tool-use" | "pre-invocation"
        )
        && obj
            .map(|o| host.session_id_fields.iter().any(|f| o.contains_key(*f)))
            .unwrap_or(false)
    {
        eprintln!(
            "[mosaico] session-id field(s) present but empty for host {} ({:?}); \
             fabric injection skipped this turn",
            host.name(),
            host.session_id_fields
        );
        call_log.note(
            "empty-session-id",
            serde_json::json!({
                "host": host.name(),
                "hook_type": hook_type,
                "fields_tried": host.session_id_fields,
            }),
        );
    }
}
