use super::turn::{turn_check, turn_start};
use super::*;
use std::path::PathBuf;

mod agy;
mod applicability;
mod budget;
mod kimi_stop;
mod observation;
mod pre_tool;
mod prompt;
mod registry;

pub(crate) use budget::HookBudget;

pub(super) use observation::ObservedHarnessProcess;
use observation::{
    find_ancestor_harness, find_direct_agent_invocation, harness_for_process, report_observation,
};
use prompt::{extract_user_prompt, note_empty_session_id};
use registry::{find_hook_host, HostDef};

// ── hook adapter registry ─────────────────────────────────────────────────────
//
// Standard harnesses add one HOOK_HOSTS entry; non-standard needs extend
// HostDef fields rather than adding branches to hook_run.

pub(super) fn caller_watch_pid_anchor() -> Option<observation::ObservedHarnessProcess> {
    registry::caller_watch_pid_anchor()
}

// ── hook_run ──────────────────────────────────────────────────────────────────

pub(super) async fn hook_run(host_name: String, hook_type: String) -> Result<()> {
    use std::io::Read as _;

    let mut buf = String::new();
    let _ = std::io::stdin().read_to_string(&mut buf);
    let raw = serde_json::from_str::<serde_json::Value>(&buf).unwrap_or(serde_json::Value::Null);
    hook_dispatch(host_name, hook_type, raw).await
}

async fn hook_dispatch(host_name: String, hook_type: String, raw: serde_json::Value) -> Result<()> {
    let Some(host) = find_hook_host(&host_name) else {
        eprintln!("[mosaico] unknown host {host_name:?}; run `--host help` to list");
        return Ok(());
    };

    // The plugin is user-global, but Mosaico can only provide an isolated
    // Top Of Mind file to Goose processes it owns. Leave standalone Goose
    // sessions untouched instead of pretending they have fabric awareness.
    if host.name() == "goose" && std::env::var_os(crate::goose_integration::MOIM_ENV).is_none() {
        return Ok(());
    }

    // How context is emitted depends on host AND hook type. Claude Code's
    // PostToolUse and Codex turn hooks read model-visible context from the
    // `hookSpecificOutput.additionalContext` envelope.
    let emit = registry::emit_format(host, &hook_type);
    // Parse stdin — fail open if JSON is absent or malformed.
    let obj = raw.as_object();

    let sid: String = host
        .session_id_fields
        .iter()
        .find_map(|f| {
            obj.and_then(|o| o.get(*f))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .or_else(|| {
            host.session_id_env
                .and_then(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        })
        .unwrap_or_default();

    let cwd: PathBuf = obj
        .and_then(|o| o.get("cwd"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

    if applicability::inapplicable().is_some() {
        return Ok(());
    }

    // A slug from MOSAICO_AGENT (set by a Mosaico-hosted launch) is always
    // authoritative. Otherwise, look for a live Claude or Kimi ancestor using
    // its native `--agent <name>` selector (bypassing Mosaico hosting) and
    // treat it as that identity. The profile name is retained, but argv
    // remains owned by the harness driver plus an explicitly selected preset.
    let env_slug = agent_env_slug();
    let (agent_slug, profile): (String, Option<String>) = match &env_slug {
        Some(s) => (s.clone(), None),
        None if matches!(host.name(), "claude-code" | "kimi" | "agy") => {
            find_direct_agent_invocation(host.name())
                .map(|slug| (slug.clone(), Some(slug)))
                .unwrap_or_else(|| (host.agent_slug().to_string(), None))
        }
        None => (host.agent_slug().to_string(), None),
    };

    // Harness-native resume token, forwarded by programmatic hosts whose
    // assigned id differs from our identity (opencode → `ses_*`). claude-code /
    // codex omit it: their adopted `session_id` is already the resume token.
    let resume_id: Option<String> = obj
        .and_then(|o| o.get("resume_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    note_empty_session_id(host, &hook_type, &sid, obj);

    let budget = HookBudget::new(host.name(), &hook_type);

    match hook_type.as_str() {
        "session-start" => {
            if host.name() == "agy" && !agy::check_session_start(obj) {
                return Ok(());
            }
            let has_pty_anchor = std::env::var("MOSAICO_PTY_SESSION")
                .ok()
                .filter(|s| !s.is_empty())
                .is_some();
            let (watch_pid, observed_harness) = observed_process_info(obj);
            let Some(observed_harness) = observed_harness else {
                eprintln!(
                    "[mosaico] cannot observe a supported harness process for claimed host {:?}; session-start skipped",
                    host.name()
                );
                return Ok(());
            };

            let harness_session_id = if sid.is_empty() {
                None
            } else {
                Some(sid.clone())
            };

            if harness_session_id.is_none() && host.requires_harness_session && !has_pty_anchor {
                return Ok(());
            }

            if let Err(e) = report_observation(
                &budget,
                observation::SessionObservation {
                    host,
                    observed_harness,
                    agent_slug: &agent_slug,
                    cwd: &cwd,
                    harness_session_id,
                    resume_id,
                    watch_pid,
                    profile: profile.clone(),
                },
            )
            .await
            {
                let detail = format!("{e:#}");
                eprintln!("[mosaico] session-start hook skipped: {detail}");
                return Ok(());
            }
        }
        "session-end" => {
            if !sid.is_empty() {
                session_end_hook(&budget, sid, host.name()).await?;
            }
        }
        "user-prompt-submit" => {
            let mut degraded_notice: Option<String> = None;
            if !sid.is_empty() {
                let (watch_pid, observed_harness) = observed_process_info(obj);
                if let Some(observed_harness) = observed_harness {
                    if let Err(e) = report_observation(
                        &budget,
                        observation::SessionObservation {
                            host,
                            observed_harness,
                            agent_slug: &agent_slug,
                            cwd: &cwd,
                            harness_session_id: Some(sid.clone()),
                            resume_id: resume_id.clone(),
                            watch_pid,
                            profile,
                        },
                    )
                    .await
                    {
                        let detail = format!("{e:#}");
                        eprintln!("[mosaico] session reassert skipped: {detail}");
                        degraded_notice = Some(observation::FABRIC_UNAVAILABLE_NOTICE.to_string());
                    }
                } else {
                    eprintln!(
                        "[mosaico] session reassert skipped: could not observe a supported harness process"
                    );
                    degraded_notice = Some(observation::FABRIC_UNAVAILABLE_NOTICE.to_string());
                }
            }
            let user_prompt = extract_user_prompt(obj);
            let result =
                turn_start(&budget, sid.clone(), emit, degraded_notice, user_prompt).await?;
            if host.name() == "goose" {
                crate::goose_integration::sync_hook_context(&hook_type, result.context.as_deref())?;
            }
        }
        "post-tool-use" => {
            let explicit = if sid.is_empty() { None } else { Some(sid) };
            let result = turn_check(&budget, explicit.clone(), emit).await?;
            if host.name() == "goose" {
                crate::goose_integration::sync_hook_context(&hook_type, result.context.as_deref())?;
            }
        }
        "pre-tool-use" => {
            if let Some(output) = pre_tool::check(&budget, host, &sid, &cwd, &raw).await {
                println!("{output}");
            }
        }
        "pre-invocation" | "stop" if host.name() == "agy" => {
            let args = agy::DispatchArgs {
                budget: &budget,
                hook_type: &hook_type,
                host,
                sid: &sid,
                agent_slug: &agent_slug,
                cwd: &cwd,
                resume_id,
                profile,
                obj,
                emit,
            };
            agy::dispatch(args).await?;
        }
        "stop" => kimi_stop::run(&budget, host, &sid, emit).await?,
        other => {
            // Fail open: unknown hook types are ignored so future harness
            // versions can add hooks without breaking this binary.
            eprintln!("[mosaico] unrecognised hook type {other:?} for host {host_name}");
        }
    }
    Ok(())
}

fn observed_process_info(
    obj: Option<&serde_json::Map<String, serde_json::Value>>,
) -> (Option<i32>, Option<&'static str>) {
    let watch_pid = obj
        .and_then(|o| o.get("pid").or_else(|| o.get("watch_pid")))
        .and_then(|v| v.as_i64())
        .and_then(|n| i32::try_from(n).ok())
        .or_else(|| find_ancestor_harness().map(|(_, pid)| pid));
    let observed_harness = std::env::var("MOSAICO_OBSERVED_HARNESS")
        .ok()
        .filter(|value| !value.is_empty())
        .and_then(|value| match crate::session::Harness::from_str(&value) {
            crate::session::Harness::Unknown => None,
            harness => Some(harness.as_str()),
        })
        .or_else(|| watch_pid.and_then(harness_for_process))
        .or_else(|| find_ancestor_harness().map(|(harness, _)| harness));
    (watch_pid, observed_harness)
}
