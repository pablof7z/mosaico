use super::*;

#[derive(serde::Deserialize)]
struct PtySpawnParams {
    agent: String,
    root: String,
    /// The client's cwd, forwarded so the daemon spawns the agent in the
    /// directory the user actually invoked the direct launch from.
    #[serde(default)]
    cwd: Option<String>,
    /// The resolved opaque channel id to scope the spawned session into.
    #[serde(default)]
    channel: Option<String>,
    /// Operator-selected public handle prefix from `launch --name`.
    #[serde(default)]
    session_name: Option<String>,
    /// Optional initial prompt to open the fresh session on. Used by the headless
    /// launch path, where the child lives in the daemon.
    #[serde(default)]
    prompt: Option<String>,
    /// Raw arguments explicitly supplied after `--` for this launch.
    #[serde(default)]
    extra_args: Vec<String>,
    /// A non-interactive CLI caller cannot attach a PTY, so choose the
    /// harness's daemon-managed transport instead.
    #[serde(default)]
    managed: bool,
}

pub(in crate::daemon::server) async fn rpc_pty_spawn(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let p: PtySpawnParams =
        serde::Deserialize::deserialize(params).context("parsing pty_spawn params")?;
    let client_cwd = p.cwd.as_deref().map(std::path::Path::new);
    let group = p.channel.as_deref();
    if let Some(name) = p.session_name.as_deref().filter(|name| !name.is_empty()) {
        state.with_store(|s| s.ensure_custom_handle_available(&p.agent, name))?;
    }
    super::provision_before_spawn(state, &p.agent, &p.root, group).await?;
    let spawn = crate::daemon::server::session_ops::spawn_agent(
        state,
        &p.agent,
        &p.root,
        crate::daemon::server::session_ops::SpawnRequest {
            group,
            client_cwd,
            session_name: p.session_name.as_deref(),
            extra_args: &p.extra_args,
            intent: if p.managed {
                crate::daemon::server::session_ops::LaunchIntent::Managed
            } else {
                crate::daemon::server::session_ops::LaunchIntent::Interactive
            },
        },
    )
    .await?;
    if let Some(prompt) = p.prompt.as_deref().filter(|prompt| !prompt.is_empty()) {
        crate::daemon::server::session_ops::deliver_spawn_prompt(
            state,
            &spawn.pubkey,
            &spawn.endpoint.endpoint_ref(),
            prompt,
        )
        .await;
    }
    let handle = state.with_store(|store| {
        let session = store
            .get_session(&spawn.pubkey)?
            .context("spawned endpoint has no registered session")?;
        Ok::<String, anyhow::Error>(
            store
                .handle_for_pubkey(&session.pubkey)?
                .unwrap_or(session.agent_slug),
        )
    })?;
    Ok(serde_json::json!({
        "pty_id": spawn.endpoint.endpoint_id,
        "pty_socket": spawn.endpoint.meta.socket,
        "transport": spawn.endpoint.kind.as_str(),
        "handle": handle,
        "agent": p.agent,
        "root": p.root,
    }))
}
