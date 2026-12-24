//! Thin per-turn hook clients (`turn_start` / `turn_check` / `turn_end`) that
//! forward to the daemon over the UDS. The actual context-assembly logic the
//! daemon runs lives in [`context`].

use super::*;

/// How a context block is emitted to the harness on stdout. Selected per
/// (host, hook-type): plain text is injected directly by Claude Code's
/// UserPromptSubmit and opencode; Codex and Claude Code PostToolUse use a
/// `hookSpecificOutput.additionalContext` envelope for model-visible context.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum EmitFormat {
    PlainText,
    HookSpecificAdditionalContext {
        hook_event_name: &'static str,
    },
    ContextObject,
    /// Kimi's Stop hook continues only when a hook returns a native denial.
    /// Pending fabric context becomes that denial reason and therefore the
    /// next model-step input.
    KimiStopBlock,
    /// Antigravity CLI injects hidden system context via `injectSteps[].systemMessage.systemMessage`.
    AgyInjectSteps,
    /// Antigravity CLI Stop hook continues once via `{"decision":"continue","reason":"..."}`.
    AgyStopContinue,
}

pub(super) struct HookContextResult {
    pub(super) context: Option<String>,
    pub(super) emitted: bool,
}

// ── turn-start / turn-check / turn-end ───────────────────────────────────────

/// `degraded_notice` is a caller-supplied marker (e.g. a failed session reassert)
/// that MUST reach the agent even when the daemon returns no other context — a
/// silently-dropped reassert would leave the turn un-aware with no visible sign.
/// It is prepended to whatever the daemon assembles.
pub(super) async fn turn_start(
    budget: &super::hooks::HookBudget,
    session: String,
    emit: EmitFormat,
    degraded_notice: Option<String>,
    user_prompt: Option<String>,
) -> Result<HookContextResult> {
    if session.is_empty() {
        if let Some(notice) = degraded_notice {
            emit_context(&notice, emit);
            return Ok(HookContextResult {
                context: Some(notice),
                emitted: true,
            });
        }
        return Ok(HookContextResult {
            context: None,
            emitted: false,
        });
    }
    let params = crate::cli::rpc_params(serde_json::json!({
        "harness_session": session,
        "prompt": user_prompt.unwrap_or_default(),
    }));
    // The daemon RPC can itself fail (daemon down/restarting) — exactly the case a
    // degradation marker exists for. If we have one, don't `?`-return and drop it:
    // log the RPC error loudly and still surface the notice so the agent sees the
    // "⚠ Fabric temporarily unavailable" marker instead of a silent un-aware turn.
    let v = match budget.call("turn_start", params).await {
        Ok(v) => v,
        Err(e) => {
            if let Some(notice) = degraded_notice {
                tracing::error!(error = %format!("{e:#}"), "turn_start: daemon RPC failed; emitting degraded marker only");
                emit_context(&notice, emit);
                return Ok(HookContextResult {
                    context: Some(notice),
                    emitted: true,
                });
            }
            eprintln!("[mosaico] turn-start hook skipped: {e:#}");
            return Ok(HookContextResult {
                context: None,
                emitted: false,
            });
        }
    };
    let combined = match (degraded_notice.as_deref(), v["context"].as_str()) {
        (Some(n), Some(c)) => Some(format!("{n}\n\n{c}")),
        (Some(n), None) => Some(n.to_string()),
        (None, Some(c)) => Some(c.to_string()),
        (None, None) => None,
    };
    if let Some(ctx) = combined {
        emit_context(&ctx, emit);
        return Ok(HookContextResult {
            context: Some(ctx),
            emitted: true,
        });
    }
    Ok(HookContextResult {
        context: None,
        emitted: false,
    })
}

pub(super) enum TurnCheckOutcome {
    Ok(HookContextResult),
    SessionNotFound,
    DaemonUnavailable(String),
}

/// Mid-turn check for PostToolUse / `PreInvocation` (`inv > 0`) hooks.
pub(super) async fn turn_check(
    budget: &super::hooks::HookBudget,
    session: Option<String>,
    emit: EmitFormat,
) -> Result<HookContextResult> {
    match turn_check_with_outcome(budget, session, emit).await {
        TurnCheckOutcome::Ok(result) => Ok(result),
        TurnCheckOutcome::SessionNotFound => Ok(HookContextResult {
            context: None,
            emitted: false,
        }),
        TurnCheckOutcome::DaemonUnavailable(detail) => {
            eprintln!("[mosaico] post-tool-use hook skipped: {detail}");
            Ok(HookContextResult {
                context: None,
                emitted: false,
            })
        }
    }
}

pub(super) async fn turn_check_with_outcome(
    budget: &super::hooks::HookBudget,
    session: Option<String>,
    emit: EmitFormat,
) -> TurnCheckOutcome {
    if crate::daemon::is_inhibited() {
        return TurnCheckOutcome::Ok(HookContextResult {
            context: None,
            emitted: false,
        });
    }
    let params = crate::cli::rpc_params(serde_json::json!({
        "harness_session": session,
        "inbox_only": matches!(emit, EmitFormat::AgyStopContinue),
    }));
    match budget.call("turn_check", params).await {
        Ok(v) => {
            if v["audit"]["skipped"].as_str() == Some("session-not-found") {
                return TurnCheckOutcome::SessionNotFound;
            }
            if let Some(ctx) = v["context"].as_str() {
                emit_context(ctx, emit);
                return TurnCheckOutcome::Ok(HookContextResult {
                    context: Some(ctx.to_string()),
                    emitted: true,
                });
            }
            TurnCheckOutcome::Ok(HookContextResult {
                context: None,
                emitted: false,
            })
        }
        Err(e) => TurnCheckOutcome::DaemonUnavailable(format!("{e:#}")),
    }
}

fn emit_context(content: &str, emit: EmitFormat) {
    println!("{}", render_context_output(content, emit));
}

pub(super) fn render_context_output(content: &str, emit: EmitFormat) -> String {
    match emit {
        EmitFormat::PlainText => content.to_string(),
        EmitFormat::HookSpecificAdditionalContext { hook_event_name } => {
            let obj = serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": hook_event_name,
                    "additionalContext": content,
                }
            });
            obj.to_string()
        }
        EmitFormat::ContextObject => serde_json::json!({ "context": content }).to_string(),
        EmitFormat::KimiStopBlock => serde_json::json!({
            "hookSpecificOutput": {
                "message": content,
                "permissionDecision": "deny",
                "permissionDecisionReason": content,
            }
        })
        .to_string(),
        EmitFormat::AgyInjectSteps => serde_json::json!({
            "injectSteps": [{
                "systemMessage": {
                    "systemMessage": content,
                }
            }]
        })
        .to_string(),
        EmitFormat::AgyStopContinue => serde_json::json!({
            "decision": "continue",
            "reason": content,
        })
        .to_string(),
    }
}

pub(super) async fn turn_end(budget: &super::hooks::HookBudget, session: String) -> Result<()> {
    if session.is_empty() || crate::daemon::is_inhibited() {
        return Ok(());
    }
    if let Err(e) = budget
        .call(
            "turn_end",
            crate::cli::rpc_params(serde_json::json!({"harness_session": session})),
        )
        .await
    {
        eprintln!("[mosaico] stop hook skipped: {e:#}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "turn/tests.rs"]
mod tests;
