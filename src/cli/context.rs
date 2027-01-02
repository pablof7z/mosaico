use serde_json::Value;

/// The caller-identity fields every in-session RPC sends so the daemon resolves
/// "which session am I" identically. The daemon-side mirror is
/// `CallerAnchor::from_params`.
pub(crate) struct InvocationContext {
    env_pubkey: Option<String>,
    pty_session: Option<String>,
    harness: Option<&'static str>,
    harness_session: Option<String>,
    watch_pid: Option<i32>,
    agent: Option<String>,
    cwd: Option<String>,
}

impl InvocationContext {
    pub(crate) fn from_current_process() -> Self {
        Self::from_env_and_anchor(
            |key| std::env::var(key).ok(),
            super::hooks::caller_watch_pid_anchor,
            std::env::current_dir()
                .ok()
                .map(|p| p.to_string_lossy().to_string()),
        )
    }

    fn from_env_and_anchor(
        env: impl Fn(&str) -> Option<String>,
        watch_anchor_fn: impl FnOnce() -> Option<super::hooks::ObservedHarnessProcess>,
        cwd: Option<String>,
    ) -> Self {
        let var = |key: &str| env(key).filter(|value| !value.is_empty());
        let env_pubkey = var("MOSAICO_PUBKEY");
        let pty_session = var("MOSAICO_PTY_SESSION");
        let admitted_harness =
            var("MOSAICO_OBSERVED_HARNESS").and_then(
                |value| match crate::session::Harness::from_str(&value) {
                    crate::session::Harness::Unknown => None,
                    harness => Some(harness.as_str()),
                },
            );
        let native_thread = if pty_session.is_none() {
            var("CODEX_THREAD_ID").map(|thread_id| ("codex", thread_id))
        } else {
            None
        };
        let (harness, harness_session, watch_pid) =
            if let Some((native_harness, thread_id)) = native_thread {
                (
                    Some(admitted_harness.unwrap_or(native_harness)),
                    Some(thread_id),
                    None,
                )
            } else if pty_session.is_none() && admitted_harness.is_none() {
                match watch_anchor_fn() {
                    Some(obs) => (
                        Some(obs.harness),
                        None,
                        (!obs.shared_host).then_some(obs.pid),
                    ),
                    None => (None, None, None),
                }
            } else {
                (admitted_harness, None, None)
            };
        Self {
            env_pubkey,
            pty_session,
            harness,
            harness_session,
            watch_pid,
            agent: var("MOSAICO_AGENT"),
            cwd,
        }
    }

    pub(crate) fn to_rpc_json(&self) -> Value {
        serde_json::json!({
            "env_pubkey": self.env_pubkey,
            "pty_session": self.pty_session,
            "harness": self.harness,
            "harness_session": self.harness_session,
            "watch_pid": self.watch_pid,
            "agent": self.agent,
            "cwd": self.cwd,
        })
    }
}

pub(crate) fn merge_rpc_params(mut base: Value, extra: Value) -> Value {
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            if value.is_null() && base.get(key).is_some_and(|current| !current.is_null()) {
                continue;
            }
            base.insert(key.clone(), value.clone());
        }
    }
    base
}

/// Out-of-process UDS daemon transport shared by CLI commands and MCP tools.
pub(crate) struct CliRpcTransport {
    identity: Value,
}

impl CliRpcTransport {
    pub(crate) fn current_process() -> Self {
        Self {
            identity: super::caller_identity(),
        }
    }

    pub(crate) fn with_identity(identity: Value) -> Self {
        Self { identity }
    }
}

impl crate::client_ops::RpcTransport for CliRpcTransport {
    async fn call(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let mut client = crate::daemon::client::Client::connect_or_spawn().await?;
        client
            .call(method, merge_rpc_params(self.identity.clone(), params))
            .await
    }

    async fn call_query(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let mut client = crate::daemon::client::Client::connect_or_spawn().await?;
        client.call(method, params).await
    }

    async fn read_snapshot(&self, params: Value) -> anyhow::Result<Vec<Value>> {
        let mut client = crate::daemon::client::Client::connect_or_spawn().await?;
        let mut rows = Vec::new();
        client
            .stream(
                "channel_read",
                merge_rpc_params(self.identity.clone(), params),
                |item| rows.push(item),
            )
            .await?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_optional_selector_does_not_erase_caller_pubkey() {
        let params = merge_rpc_params(
            serde_json::json!({"session": "pubkey", "cwd": "/work"}),
            serde_json::json!({"session": null, "cwd": "/override"}),
        );
        assert_eq!(params["session"], "pubkey");
        assert_eq!(params["cwd"], "/override");
    }

    #[test]
    fn codex_thread_id_anchors_unhosted_cli_on_harness_session_without_watch_pid() {
        let ctx = InvocationContext::from_env_and_anchor(
            |key| match key {
                "CODEX_THREAD_ID" => Some("01a25f2c-2fc3-7552-b5da-a56521d4e8ed".into()),
                _ => None,
            },
            || unreachable!("CODEX_THREAD_ID should bypass ancestor watch_pid lookup"),
            Some("/work/mosaico".into()),
        );
        let json = ctx.to_rpc_json();
        assert_eq!(json["harness"], "codex");
        assert_eq!(
            json["harness_session"],
            "01a25f2c-2fc3-7552-b5da-a56521d4e8ed"
        );
        assert!(json["watch_pid"].is_null());
    }

    #[test]
    fn shared_host_process_omits_watch_pid_when_no_thread_env_is_present() {
        let ctx = InvocationContext::from_env_and_anchor(
            |_| None,
            || {
                Some(super::super::hooks::ObservedHarnessProcess {
                    harness: "codex",
                    pid: 68975,
                    shared_host: true,
                })
            },
            Some("/work/mosaico".into()),
        );
        let json = ctx.to_rpc_json();
        assert_eq!(json["harness"], "codex");
        assert!(json["harness_session"].is_null());
        assert!(json["watch_pid"].is_null());
    }

    #[test]
    fn single_session_process_keeps_watch_pid_when_unhosted() {
        let ctx = InvocationContext::from_env_and_anchor(
            |_| None,
            || {
                Some(super::super::hooks::ObservedHarnessProcess {
                    harness: "agy",
                    pid: 92701,
                    shared_host: false,
                })
            },
            Some("/work/mosaico".into()),
        );
        let json = ctx.to_rpc_json();
        assert_eq!(json["harness"], "agy");
        assert!(json["harness_session"].is_null());
        assert_eq!(json["watch_pid"], 92701);
    }

    #[test]
    fn mosaico_pubkey_maps_to_env_pubkey_not_explicit_session() {
        let ctx = InvocationContext::from_env_and_anchor(
            |key| match key {
                "MOSAICO_PUBKEY" => Some("stale-pubkey".into()),
                "MOSAICO_PTY_SESSION" => Some("pty-live".into()),
                _ => None,
            },
            || None,
            Some("/work/household".into()),
        );
        let json = ctx.to_rpc_json();
        assert_eq!(json["env_pubkey"], "stale-pubkey");
        assert_eq!(json["pty_session"], "pty-live");
        assert!(json.get("session").is_none());
    }

    #[test]
    fn invocation_context_is_accepted_by_channel_send_rpcs_and_preserved_by_caller_params() {
        let ctx = InvocationContext::from_env_and_anchor(
            |key| match key {
                "MOSAICO_PUBKEY" => Some("ambient-pubkey".into()),
                "MOSAICO_PTY_SESSION" => Some("pty-live".into()),
                "MOSAICO_AGENT" => Some("worker".into()),
                _ => None,
            },
            || None,
            Some("/work/mosaico".into()),
        );
        let identity = ctx.to_rpc_json();

        let send = merge_rpc_params(
            identity.clone(),
            serde_json::json!({
                "channel": "#cauce",
                "message": "hello",
                "tags": ["tide-075-agy"],
            }),
        );
        let reply = merge_rpc_params(
            identity.clone(),
            serde_json::json!({
                "id": "abc123",
                "message": "hello",
            }),
        );
        let answer = merge_rpc_params(
            identity.clone(),
            serde_json::json!({
                "id": "abc123",
                "answers": [],
            }),
        );

        crate::daemon::server::validate_send(&send).unwrap();
        crate::daemon::server::validate_reply(&reply).unwrap();
        crate::daemon::server::validate_answer(&answer).unwrap();
        assert_eq!(
            crate::daemon::server::channel_send_caller_params(&send),
            identity
        );
    }
}
