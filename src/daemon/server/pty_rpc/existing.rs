use super::*;

#[derive(serde::Deserialize)]
struct ExistingLaunchParams {
    session: String,
    #[serde(default)]
    extra_args: Vec<String>,
}

pub(in crate::daemon::server) async fn rpc_pty_launch_existing(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let p: ExistingLaunchParams =
        serde::Deserialize::deserialize(params).context("parsing pty_launch_existing params")?;
    let Some(rec) = state
        .with_store(|store| super::super::resolution::resolve_public_session(store, &p.session))?
    else {
        return Ok(serde_json::json!({ "action": "not-found" }));
    };
    let handle = state
        .with_store(|store| store.handle_for_pubkey(&rec.pubkey))?
        .unwrap_or_else(|| rec.agent_slug.clone());

    if let Some(pty_id) = live_pty_for_session(state, &rec).await {
        ensure_no_launch_args(&p.extra_args, &handle)?;
        return Ok(serde_json::json!({
            "action": "attached",
            "pty_id": pty_id,
            "handle": handle,
        }));
    }
    if rec.is_running() {
        ensure_no_launch_args(&p.extra_args, &handle)?;
        return Ok(serde_json::json!({
            "action": "already-running",
            "handle": handle,
        }));
    }

    let Some(resume_id) = super::resume_token_for(state, &rec) else {
        return Ok(serde_json::json!({
            "action": missing_token_action(&rec.observed_harness),
            "handle": handle,
        }));
    };
    let pty_id = crate::daemon::server::session_ops::resume_agent(
        state,
        &rec,
        &resume_id,
        crate::daemon::server::session_ops::ResumeRequest::with_args(
            crate::daemon::server::session_ops::LaunchIntent::Interactive,
            &p.extra_args,
        ),
    )
    .await?;
    Ok(serde_json::json!({
        "action": "resumed",
        "pty_id": pty_id,
        "handle": handle,
    }))
}

pub(super) fn missing_token_action(observed_harness: &str) -> &'static str {
    let harness = crate::session::Harness::from_str(observed_harness);
    if crate::harness::driver::supports_pty_resume(harness) {
        "missing-resume-token"
    } else {
        "not-resumable"
    }
}

fn ensure_no_launch_args(extra_args: &[String], handle: &str) -> Result<()> {
    anyhow::ensure!(
        extra_args.is_empty(),
        "cannot apply launch arguments to {handle}: its harness is already running"
    );
    Ok(())
}

pub(super) async fn live_pty_for_session(
    state: &Arc<DaemonState>,
    rec: &crate::state::Session,
) -> Option<String> {
    if !rec.is_running() {
        return None;
    }
    let pty_id = super::pty_session_for(state, rec)?;
    for _ in 0..40 {
        if crate::pty::is_live(&pty_id) {
            return Some(pty_id);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    None
}
