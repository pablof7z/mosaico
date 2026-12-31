use anyhow::{bail, Result};
use std::time::{Duration, Instant};

mod reset;

/// How long `stop` waits for a shut-down daemon to actually exit (release its
/// startup flock) before giving up and reporting it as still-running.
const DAEMON_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn stop() -> Result<()> {
    let stopped = request_shutdown();
    if crate::pty::reap_sessions_on_stop_enabled() {
        if !stopped {
            bail!("selected daemon did not stop; refusing to reap its supervisors")
        }
        let report = crate::pty::reap_home_supervisors()?;
        if !report.is_clean() {
            bail!(
                "failed to reap selected instance supervisors: {}",
                report.errors.join("; ")
            );
        }
    }
    crate::daemon::set_inhibit();
    eprintln!(
        "[mosaico] hooks will not restart the daemon; \
         run `mosaico daemon restart` to resume"
    );
    Ok(())
}

pub(super) async fn restart() -> Result<()> {
    if !request_shutdown() {
        bail!("daemon shutdown did not complete; refusing to start a second daemon")
    }

    crate::daemon::clear_inhibit();
    let mut client = crate::daemon::client::Client::connect_or_spawn().await?;
    client.call("ping", serde_json::json!({})).await?;
    eprintln!("[mosaico] daemon restarted");
    Ok(())
}

pub(super) fn reset_state(args: super::args::ResetStateArgs) -> Result<()> {
    if !args.yes_i_know_this_wipes_local_state {
        bail!("refusing to reset without explicit destructive confirmation")
    }
    reset::run()
}

pub(super) async fn health(args: super::args::DaemonHealthArgs) -> Result<()> {
    use crate::daemon::protocol::{CallContext, CallerKind};
    use crate::daemon::telemetry_types::{HealthSnapshot, ReadinessState};

    const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
    let result = tokio::time::timeout(PROBE_TIMEOUT, async {
        let mut client =
            crate::daemon::client::Client::connect_running_as(CallerKind::Probe).await?;
        let ctx = CallContext {
            caller: CallerKind::Probe,
            trace_id: None,
            deadline_ms: Some(PROBE_TIMEOUT.as_millis() as u64),
        };
        client
            .call_with_context("health", serde_json::json!({}), ctx)
            .await
    })
    .await;

    let value = match result {
        Ok(Ok(v)) => v,
        Ok(Err(err)) => bail!("daemon health probe failed: {err:#}"),
        Err(_) => bail!(
            "daemon health probe timed out after {}ms",
            PROBE_TIMEOUT.as_millis()
        ),
    };

    let snapshot: HealthSnapshot = serde_json::from_value(value)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&snapshot)?);
    } else {
        println!(
            "readiness={:?} pid={} uptime={}s in_flight={} store_max_wait_60s={}ms store_max_hold_60s={}ms worst_site={} rpc_errors_60s={} rpc_deadlines_60s={} rpc_slow_successes_60s={}",
            snapshot.readiness,
            snapshot.pid,
            snapshot.uptime_secs,
            snapshot.in_flight_rpcs,
            snapshot.store_max_wait_ms_60s,
            snapshot.store_max_hold_ms_60s,
            snapshot.store_worst_site_60s.as_deref().unwrap_or("none"),
            snapshot.rpc_errors_60s,
            snapshot.rpc_deadline_breaches_60s,
            snapshot.rpc_slow_successes_60s,
        );
    }

    if snapshot.readiness != ReadinessState::Ready {
        bail!(
            "daemon readiness is degraded (store_max_wait_60s={}ms, store_max_hold_60s={}ms, worst_site={}, rpc_errors_60s={}, rpc_deadlines_60s={}, rpc_slow_successes_60s={})",
            snapshot.store_max_wait_ms_60s,
            snapshot.store_max_hold_ms_60s,
            snapshot.store_worst_site_60s.as_deref().unwrap_or("none"),
            snapshot.rpc_errors_60s,
            snapshot.rpc_deadline_breaches_60s,
            snapshot.rpc_slow_successes_60s,
        );
    }
    Ok(())
}

/// Ask a running daemon to exit without spawning one. Returns whether it is
/// safe for a caller to start a replacement daemon.
fn request_shutdown() -> bool {
    match crate::daemon::blocking::request_shutdown_if_running() {
        Ok(true) => wait_for_exit(),
        Ok(false) => {
            eprintln!("[mosaico] daemon was not running");
            true
        }
        Err(err) => {
            eprintln!("[mosaico] could not stop daemon: {err:#}");
            false
        }
    }
}

/// The RPC layer acks `shutdown` before the daemon has torn down its relay
/// connection, socket, and startup flock. Poll that flock so `stop` confirms
/// the process really exited.
fn wait_for_exit() -> bool {
    let deadline = Instant::now() + DAEMON_SHUTDOWN_TIMEOUT;
    loop {
        match crate::daemon::StartupLock::try_acquire() {
            Ok(Some(_lock)) => {
                eprintln!("[mosaico] daemon stopped");
                return true;
            }
            Ok(None) => {}
            Err(error) => {
                eprintln!(
                    "[mosaico] daemon shutdown requested but could not confirm exit: {error}"
                );
                return false;
            }
        }
        if Instant::now() >= deadline {
            eprintln!(
                "[mosaico] daemon shutdown requested but it did not exit within \
                 {DAEMON_SHUTDOWN_TIMEOUT:?}"
            );
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
