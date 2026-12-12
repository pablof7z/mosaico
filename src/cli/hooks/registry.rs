use super::observation::{find_ancestor_harness_process, ObservedHarnessProcess};
use crate::cli::turn::EmitFormat;
use crate::session::Harness;

/// How context blocks are returned to the model by a given harness.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HookOutputFormat {
    /// Plain text on stdout — Claude Code UserPromptSubmit and most harnesses.
    PlainText,
    /// Codex reads model-visible hook context from event-specific JSON output.
    HookSpecificAdditionalContext,
    /// Hermes plugin hooks consume a compact `{"context":"..."}` object.
    ContextObject,
    /// Antigravity CLI injects model-visible context via `injectSteps[].systemMessage.systemMessage`.
    AgyInjectSteps,
}

pub(super) struct HostDef {
    pub(super) harness: Harness,
    pub(super) session_id_fields: &'static [&'static str],
    pub(super) session_id_env: Option<&'static str>,
    pub(super) output_format: HookOutputFormat,
    pub(super) requires_harness_session: bool,
}

impl HostDef {
    pub(super) fn name(&self) -> &'static str {
        self.harness.as_str()
    }

    pub(super) fn agent_slug(&self) -> &'static str {
        self.harness.agent_slug()
    }
}

static HOOK_HOSTS: &[HostDef] = &[
    HostDef {
        harness: Harness::ClaudeCode,
        session_id_fields: &["session_id"],
        session_id_env: None,
        output_format: HookOutputFormat::PlainText,
        requires_harness_session: true,
    },
    HostDef {
        harness: Harness::Codex,
        session_id_fields: &["session_id"],
        session_id_env: None,
        output_format: HookOutputFormat::HookSpecificAdditionalContext,
        requires_harness_session: true,
    },
    HostDef {
        harness: Harness::Opencode,
        session_id_fields: &["session_id"],
        session_id_env: None,
        output_format: HookOutputFormat::PlainText,
        requires_harness_session: false,
    },
    HostDef {
        harness: Harness::Grok,
        session_id_fields: &["session_id"],
        session_id_env: Some("GROK_SESSION_ID"),
        output_format: HookOutputFormat::PlainText,
        requires_harness_session: true,
    },
    HostDef {
        harness: Harness::Goose,
        session_id_fields: &["session_id"],
        session_id_env: None,
        // Goose ignores hook stdout. Mosaico also publishes the same context
        // into the session-specific Top Of Mind file after this call.
        output_format: HookOutputFormat::PlainText,
        requires_harness_session: true,
    },
    HostDef {
        harness: Harness::Hermes,
        session_id_fields: &["session_id"],
        session_id_env: None,
        output_format: HookOutputFormat::ContextObject,
        requires_harness_session: true,
    },
    HostDef {
        harness: Harness::Kimi,
        session_id_fields: &["session_id"],
        session_id_env: None,
        output_format: HookOutputFormat::PlainText,
        requires_harness_session: true,
    },
    HostDef {
        harness: Harness::Pi,
        session_id_fields: &["session_id"],
        session_id_env: None,
        output_format: HookOutputFormat::PlainText,
        requires_harness_session: true,
    },
    HostDef {
        harness: Harness::Agy,
        session_id_fields: &["conversationId"],
        session_id_env: None,
        output_format: HookOutputFormat::AgyInjectSteps,
        requires_harness_session: true,
    },
];

pub(super) fn find_hook_host(name: &str) -> Option<&'static HostDef> {
    if name == "help" {
        eprintln!(
            "known hosts: {}",
            HOOK_HOSTS
                .iter()
                .map(HostDef::name)
                .collect::<Vec<_>>()
                .join(", ")
        );
        return None;
    }
    HOOK_HOSTS.iter().find(|host| host.name() == name)
}

pub(super) fn emit_format(host: &HostDef, hook_type: &str) -> EmitFormat {
    if host.harness == Harness::Kimi && hook_type == "stop" {
        return EmitFormat::KimiStopBlock;
    }
    if host.harness == Harness::Agy && hook_type == "stop" {
        return EmitFormat::AgyStopContinue;
    }
    if host.harness == Harness::ClaudeCode && hook_type == "post-tool-use" {
        return EmitFormat::HookSpecificAdditionalContext {
            hook_event_name: "PostToolUse",
        };
    }
    match host.output_format {
        HookOutputFormat::PlainText => EmitFormat::PlainText,
        HookOutputFormat::HookSpecificAdditionalContext => {
            EmitFormat::HookSpecificAdditionalContext {
                hook_event_name: hook_event_name(hook_type),
            }
        }
        HookOutputFormat::ContextObject => EmitFormat::ContextObject,
        HookOutputFormat::AgyInjectSteps => EmitFormat::AgyInjectSteps,
    }
}

fn hook_event_name(hook_type: &str) -> &'static str {
    match hook_type {
        "session-start" => "SessionStart",
        "session-end" => "SessionEnd",
        "user-prompt-submit" => "UserPromptSubmit",
        "post-tool-use" => "PostToolUse",
        "pre-tool-use" => "PreToolUse",
        "stop" => "Stop",
        _ => "Unknown",
    }
}

pub(super) fn caller_watch_pid_anchor() -> Option<ObservedHarnessProcess> {
    find_ancestor_harness_process()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::turn::render_context_output;

    #[test]
    fn harness_context_envelopes_render_current_adapter_contracts() {
        for host in ["claude-code", "grok", "opencode", "goose", "kimi", "pi"] {
            let format = emit_format(find_hook_host(host).unwrap(), "user-prompt-submit");
            assert_eq!(render_context_output("fabric", format), "fabric");
        }

        let claude = render_context_output(
            "fabric",
            emit_format(find_hook_host("claude-code").unwrap(), "post-tool-use"),
        );
        let claude: serde_json::Value = serde_json::from_str(&claude).unwrap();
        assert_eq!(claude["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        assert_eq!(claude["hookSpecificOutput"]["additionalContext"], "fabric");

        let codex = render_context_output(
            "fabric",
            emit_format(find_hook_host("codex").unwrap(), "user-prompt-submit"),
        );
        let codex: serde_json::Value = serde_json::from_str(&codex).unwrap();
        assert_eq!(
            codex["hookSpecificOutput"]["hookEventName"],
            "UserPromptSubmit"
        );
        assert_eq!(codex["hookSpecificOutput"]["additionalContext"], "fabric");

        let hermes = render_context_output(
            "fabric",
            emit_format(find_hook_host("hermes").unwrap(), "user-prompt-submit"),
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&hermes).unwrap(),
            serde_json::json!({"context": "fabric"})
        );

        let kimi = render_context_output(
            "fabric",
            emit_format(find_hook_host("kimi").unwrap(), "stop"),
        );
        let kimi: serde_json::Value = serde_json::from_str(&kimi).unwrap();
        assert_eq!(
            kimi["hookSpecificOutput"]["permissionDecisionReason"],
            "fabric"
        );

        let agy_pre = render_context_output(
            "fabric",
            emit_format(find_hook_host("agy").unwrap(), "pre-invocation"),
        );
        let agy_pre: serde_json::Value = serde_json::from_str(&agy_pre).unwrap();
        assert_eq!(
            agy_pre,
            serde_json::json!({
                "injectSteps": [{
                    "systemMessage": { "systemMessage": "fabric" }
                }]
            })
        );

        let agy_stop = render_context_output(
            "fabric",
            emit_format(find_hook_host("agy").unwrap(), "stop"),
        );
        let agy_stop: serde_json::Value = serde_json::from_str(&agy_stop).unwrap();
        assert_eq!(
            agy_stop,
            serde_json::json!({
                "decision": "continue",
                "reason": "fabric"
            })
        );
    }
}
