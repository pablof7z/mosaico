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

use super::observation::report_observation;
use super::prompt::extract_user_prompt;
use super::HostDef;
use crate::cli::turn::{
    turn_check, turn_check_with_outcome, turn_end, turn_start, EmitFormat, TurnCheckOutcome,
};
use anyhow::Result;
use std::path::Path;

mod scope;

use scope::{check_cli_scope, is_managed_transport, observed_agy_process};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopAction {
    Ignore,
    CheckContinueOrSettle,
    SettleOnly,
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

pub(super) fn check_session_start(
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
) -> bool {
    let (_, observed) = observed_agy_process(obj);
    if check_cli_scope(obj, |k| std::env::var(k).ok(), observed).is_err() {
        return false;
    }
    !is_managed_transport(|k| std::env::var(k).ok())
}

pub(super) struct DispatchArgs<'a> {
    pub(super) budget: &'a super::HookBudget,
    pub(super) hook_type: &'a str,
    pub(super) host: &'a HostDef,
    pub(super) sid: &'a str,
    pub(super) agent_slug: &'a str,
    pub(super) cwd: &'a Path,
    pub(super) resume_id: Option<String>,
    pub(super) profile: Option<String>,
    pub(super) obj: Option<&'a serde_json::Map<String, serde_json::Value>>,
    pub(super) emit: EmitFormat,
}

pub(super) async fn dispatch(args: DispatchArgs<'_>) -> Result<()> {
    match args.hook_type {
        "pre-invocation" => {
            run_pre_invocation(
                args.budget,
                args.host,
                args.sid,
                args.agent_slug,
                args.cwd,
                args.resume_id,
                args.profile,
                args.obj,
                args.emit,
            )
            .await
        }
        "stop" => run_stop(args.budget, args.sid, args.obj, args.emit).await,
        _ => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_pre_invocation(
    budget: &super::HookBudget,
    host: &HostDef,
    sid: &str,
    agent_slug: &str,
    cwd: &Path,
    resume_id: Option<String>,
    profile: Option<String>,
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
    emit: EmitFormat,
) -> Result<()> {
    let (watch_pid, observed_harness) = observed_agy_process(obj);
    if check_cli_scope(obj, |k| std::env::var(k).ok(), observed_harness).is_err() {
        return Ok(());
    }

    let inv = invocation_num(obj);
    let managed = is_managed_transport(|k| std::env::var(k).ok());
    if inv == 0 {
        let mut degraded_notice: Option<String> = None;
        if !managed && !sid.is_empty() {
            if let Some(observed_harness) = observed_harness {
                if let Err(e) = report_observation(
                    budget,
                    super::observation::SessionObservation {
                        host,
                        observed_harness,
                        agent_slug,
                        cwd,
                        harness_session_id: Some(sid.to_string()),
                        resume_id,
                        watch_pid,
                        profile,
                    },
                )
                .await
                {
                    let detail = format!("{e:#}");
                    eprintln!("[mosaico] agy pre-invocation reassert skipped: {detail}");
                    degraded_notice =
                        Some(super::observation::FABRIC_UNAVAILABLE_NOTICE.to_string());
                }
            }
        }
        let user_prompt = extract_user_prompt(obj);
        let _ = turn_start(budget, sid.to_string(), emit, degraded_notice, user_prompt).await?;
    } else {
        let explicit = (!sid.is_empty()).then(|| sid.to_string());
        match turn_check_with_outcome(budget, explicit.clone(), emit).await {
            TurnCheckOutcome::Ok(_) => {}
            TurnCheckOutcome::SessionNotFound => {
                if !managed && !sid.is_empty() {
                    if let Some(observed_harness) = observed_harness {
                        match report_observation(
                            budget,
                            super::observation::SessionObservation {
                                host,
                                observed_harness,
                                agent_slug,
                                cwd,
                                harness_session_id: Some(sid.to_string()),
                                resume_id,
                                watch_pid,
                                profile,
                            },
                        )
                        .await
                        {
                            Ok(_) => {
                                let _ = turn_check(budget, explicit, emit).await?;
                            }
                            Err(e) => {
                                eprintln!("[mosaico] agy mid-turn reassert skipped: {e:#}");
                            }
                        }
                    }
                }
            }
            TurnCheckOutcome::DaemonUnavailable(detail) => {
                if !managed && !sid.is_empty() {
                    if let Some(observed_harness) = observed_harness {
                        match report_observation(
                            budget,
                            super::observation::SessionObservation {
                                host,
                                observed_harness,
                                agent_slug,
                                cwd,
                                harness_session_id: Some(sid.to_string()),
                                resume_id,
                                watch_pid,
                                profile,
                            },
                        )
                        .await
                        {
                            Ok(_) => {
                                let _ = turn_check(budget, explicit, emit).await?;
                            }
                            Err(e) => {
                                eprintln!("[mosaico] agy mid-turn reassert skipped: {e:#}");
                            }
                        }
                    }
                } else {
                    eprintln!("[mosaico] post-tool-use hook skipped: {detail}");
                }
            }
        }
    }
    Ok(())
}

pub(super) async fn run_stop(
    budget: &super::HookBudget,
    sid: &str,
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
    emit: EmitFormat,
) -> Result<()> {
    let (_, observed_harness) = observed_agy_process(obj);
    if check_cli_scope(obj, |k| std::env::var(k).ok(), observed_harness).is_err() {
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
            let result = turn_check(budget, Some(sid.to_string()), emit).await?;
            if result.emitted {
                // Bounded single continuation: leave the turn active until the
                // follow-up Stop fires with continuationActive = true.
                return Ok(());
            }
            turn_end(budget, sid.to_string()).await
        }
        StopAction::SettleOnly => turn_end(budget, sid.to_string()).await,
    }
}

#[cfg(test)]
#[path = "agy/tests.rs"]
mod tests;
