//! Antigravity CLI (`agy`) native hook adapter.
//!
//! `~/.gemini/config/hooks.json` is shared across Antigravity CLI, App, and IDE.
//! Callbacks from App/IDE surfaces or without verified CLI ancestry / hosted
//! identity fail open with zero Mosaico state mutation.
//!
//! Lifecycle mapping (verified against `agy` 1.5.21):
//! - `SessionStart` (`session-start`): binds initial `conversationId`.
//! - `PreInvocation` (`pre-invocation`): `invocationNum == 0` starts/reasserts
//!   the turn and corroborates `lastUserInput`; `invocationNum > 0` runs a
//!   delta-only `turn_check` without starting a new turn.
//! - `Stop` (`stop`): ignores non-idle stops (`fullyIdle == false`); offers at
//!   most one bounded continuation (`{"decision":"continue","reason":"..."}`)
//!   on normal idle `NO_TOOL_CALL` stops when `continuationActive == false` and
//!   the session is hook-owned; otherwise settles the turn via `turn_end`.
//! - ACP-owned sessions (`MOSAICO_TRANSPORT != "" && != "pty"`) skip PTY
//!   registration and `Stop` lifecycle effects while still receiving fabric
//!   context through `PreInvocation`.

use super::hook_forensics::HookCallLog;
use super::observation::{find_ancestor_harness, harness_for_process, report_observation};
use super::prompt::extract_user_prompt;
use super::HostDef;
use crate::cli::turn::{turn_check, turn_end, turn_start, EmitFormat};
use anyhow::Result;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopAction {
    Ignore,
    CheckContinueOrSettle,
    SettleOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AgyScopeRejection {
    NonCliSurface,
    MissingCliAncestry,
}

impl AgyScopeRejection {
    pub(super) fn note(self) -> &'static str {
        match self {
            Self::NonCliSurface => "agy-non-cli-surface",
            Self::MissingCliAncestry => "agy-missing-cli-ancestry",
        }
    }
}

/// Detect non-CLI Antigravity product directories in `transcriptPath` or
/// `artifactDirectoryPath`. Antigravity CLI uses `antigravity-cli/`, whereas
/// Antigravity App uses `antigravity/` and IDE uses `antigravity-ide/`.
fn path_is_non_cli_surface(path: &str) -> bool {
    let normalized = path.replace('\\', "/").to_lowercase();
    if normalized.contains("/antigravity-cli/") {
        return false;
    }
    normalized.contains("/.gemini/antigravity/")
        || normalized.contains("/.gemini/antigravity-ide/")
        || normalized.contains("/antigravity-ide/")
}

pub(super) fn check_cli_scope(
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
    env: impl Fn(&str) -> Option<String>,
    observed_harness: Option<&str>,
) -> std::result::Result<(), AgyScopeRejection> {
    if let Some(obj) = obj {
        for key in ["transcriptPath", "artifactDirectoryPath"] {
            if let Some(path) = obj.get(key).and_then(|v| v.as_str()) {
                if path_is_non_cli_surface(path) {
                    return Err(AgyScopeRejection::NonCliSurface);
                }
            }
        }
    }
    let var = |key: &str| env(key).filter(|s| !s.is_empty());
    let has_hosted_identity = var("MOSAICO_PTY_SESSION").is_some()
        || var("MOSAICO_PUBKEY").is_some()
        || var("MOSAICO_OBSERVED_HARNESS").as_deref() == Some("agy");
    let has_cli_ancestry = observed_harness == Some("agy");
    if has_hosted_identity || has_cli_ancestry {
        Ok(())
    } else {
        Err(AgyScopeRejection::MissingCliAncestry)
    }
}

pub(super) fn is_managed_transport(env: impl Fn(&str) -> Option<String>) -> bool {
    env("MOSAICO_TRANSPORT")
        .filter(|s| !s.is_empty())
        .is_some_and(|transport| transport != "pty")
}

pub(super) fn invocation_num(obj: Option<&serde_json::Map<String, serde_json::Value>>) -> u64 {
    obj.and_then(|o| o.get("invocationNum"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
}

pub(super) fn classify_stop(
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
    managed_transport: bool,
) -> StopAction {
    if managed_transport {
        return StopAction::Ignore;
    }
    let fully_idle = obj
        .and_then(|o| o.get("fullyIdle"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if !fully_idle {
        return StopAction::Ignore;
    }
    let continuation_active = obj
        .and_then(|o| o.get("continuationActive"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // AGY 1.5.21 increments `executionNum` (0 -> 1 -> 2 ...) across Stop-hook
    // continuations even when `continuationActive` remains false. Gate on BOTH
    // so a Stop hook can never trigger more than one continuation per turn.
    let execution_num = obj
        .and_then(|o| o.get("executionNum"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let reason = obj
        .and_then(|o| o.get("terminationReason"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let normal_completion = reason.is_empty() || reason == "NO_TOOL_CALL";
    if !continuation_active && execution_num == 0 && normal_completion {
        StopAction::CheckContinueOrSettle
    } else {
        StopAction::SettleOnly
    }
}

pub(super) fn observed_agy_process(
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
) -> (Option<i32>, Option<&'static str>) {
    let watch_pid = obj
        .and_then(|o| o.get("pid").or_else(|| o.get("watch_pid")))
        .and_then(|v| v.as_i64())
        .map(|n| n as i32)
        .or_else(|| find_ancestor_harness().map(|(_, pid)| pid));
    let observed = std::env::var("MOSAICO_OBSERVED_HARNESS")
        .ok()
        .filter(|value| !value.is_empty())
        .and_then(|value| match crate::session::Harness::from_str(&value) {
            crate::session::Harness::Unknown => None,
            harness => Some(harness.as_str()),
        })
        .or_else(|| watch_pid.and_then(harness_for_process))
        .or_else(|| find_ancestor_harness().map(|(harness, _)| harness));
    (watch_pid, observed)
}

pub(super) fn check_session_start(
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
    call_log: &HookCallLog,
) -> bool {
    let (_, observed) = observed_agy_process(obj);
    if let Err(rejection) = check_cli_scope(obj, |k| std::env::var(k).ok(), observed) {
        call_log.note(
            rejection.note(),
            serde_json::json!({ "hook_type": "session-start" }),
        );
        return false;
    }
    !is_managed_transport(|k| std::env::var(k).ok())
}

pub(super) struct DispatchArgs<'a> {
    pub(super) hook_type: &'a str,
    pub(super) host: &'a HostDef,
    pub(super) sid: &'a str,
    pub(super) agent_slug: &'a str,
    pub(super) cwd: &'a Path,
    pub(super) resume_id: Option<String>,
    pub(super) profile: Option<String>,
    pub(super) obj: Option<&'a serde_json::Map<String, serde_json::Value>>,
    pub(super) emit: EmitFormat,
    pub(super) call_log: &'a HookCallLog,
}

pub(super) async fn dispatch(args: DispatchArgs<'_>) -> Result<()> {
    match args.hook_type {
        "pre-invocation" => {
            run_pre_invocation(
                args.host,
                args.sid,
                args.agent_slug,
                args.cwd,
                args.resume_id,
                args.profile,
                args.obj,
                args.emit,
                args.call_log,
            )
            .await
        }
        "stop" => run_stop(args.host, args.sid, args.obj, args.emit, args.call_log).await,
        _ => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_pre_invocation(
    host: &HostDef,
    sid: &str,
    agent_slug: &str,
    cwd: &Path,
    resume_id: Option<String>,
    profile: Option<String>,
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
    emit: EmitFormat,
    call_log: &HookCallLog,
) -> Result<()> {
    let (watch_pid, observed_harness) = observed_agy_process(obj);
    if let Err(rejection) = check_cli_scope(obj, |k| std::env::var(k).ok(), observed_harness) {
        call_log.note(
            rejection.note(),
            serde_json::json!({ "hook_type": "pre-invocation" }),
        );
        return Ok(());
    }

    let managed = is_managed_transport(|k| std::env::var(k).ok());
    let mut degraded_notice: Option<String> = None;
    if !managed && !sid.is_empty() {
        if let Some(observed_harness) = observed_harness {
            if let Err(e) = report_observation(
                host,
                observed_harness,
                agent_slug,
                cwd,
                Some(sid.to_string()),
                resume_id,
                watch_pid,
                profile,
            )
            .await
            {
                let detail = format!("{e:#}");
                eprintln!("[mosaico] agy pre-invocation reassert skipped: {detail}");
                call_log.note(
                    "reassert-failed",
                    serde_json::json!({
                        "observed_harness": observed_harness,
                        "error": detail,
                    }),
                );
                degraded_notice = Some(
                    "<mosaico>\n⚠ Fabric temporarily unavailable — this session could not be \
                     reasserted with the daemon, so your inbox and channel awareness for this \
                     turn may be incomplete. Do NOT assume the channel is quiet or that you have \
                     no mentions.\n</mosaico>"
                        .to_string(),
                );
            }
        }
    }

    let inv = invocation_num(obj);
    if inv == 0 {
        let user_prompt = extract_user_prompt(obj);
        let result = turn_start(sid.to_string(), emit, degraded_notice, user_prompt).await?;
        call_log.context_audit(
            host.name,
            "pre-invocation",
            Some(sid),
            result.audit,
            result.context.as_deref(),
        );
    } else {
        let explicit = (!sid.is_empty()).then(|| sid.to_string());
        let result = turn_check(explicit.clone(), emit).await?;
        call_log.context_audit(
            host.name,
            "pre-invocation",
            explicit.as_deref(),
            result.audit,
            result.context.as_deref(),
        );
    }
    Ok(())
}

pub(super) async fn run_stop(
    host: &HostDef,
    sid: &str,
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
    emit: EmitFormat,
    call_log: &HookCallLog,
) -> Result<()> {
    let (_, observed_harness) = observed_agy_process(obj);
    if let Err(rejection) = check_cli_scope(obj, |k| std::env::var(k).ok(), observed_harness) {
        call_log.note(rejection.note(), serde_json::json!({ "hook_type": "stop" }));
        return Ok(());
    }
    if sid.is_empty() {
        return Ok(());
    }
    let managed = is_managed_transport(|k| std::env::var(k).ok());
    match classify_stop(obj, managed) {
        StopAction::Ignore => Ok(()),
        StopAction::CheckContinueOrSettle => {
            // Only block Stop for an actual unread direct mention in inbox;
            // never force extra turns for ambient presence deltas or notices.
            let result = turn_check(Some(sid.to_string()), emit).await?;
            call_log.context_audit(
                host.name,
                "stop",
                Some(sid),
                result.audit,
                result.context.as_deref(),
            );
            if result.emitted {
                // Bounded single continuation: leave the turn active until the
                // follow-up Stop fires with continuationActive = true.
                return Ok(());
            }
            turn_end(sid.to_string()).await
        }
        StopAction::SettleOnly => turn_end(sid.to_string()).await,
    }
}

#[cfg(test)]
#[path = "agy/tests.rs"]
mod tests;
