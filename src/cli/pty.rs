use anyhow::Result;
use clap::Args;
use std::sync::Arc;

#[derive(Args)]
pub(in crate::cli) struct PtySupervisorArgs {
    #[arg(long)]
    id: String,
    #[arg(long)]
    instance_token: String,
    #[arg(long)]
    socket: std::path::PathBuf,
    #[arg(long)]
    cwd: std::path::PathBuf,
    #[arg(long)]
    agent: String,
    #[arg(long)]
    channel: Option<String>,
    #[arg(long)]
    session_name: Option<String>,
    #[arg(long)]
    ephemeral: bool,
    #[arg(last = true, required = true)]
    command: Vec<String>,
}

pub(in crate::cli) fn pty_supervisor(args: PtySupervisorArgs) -> Result<()> {
    crate::pty::run_supervisor(crate::pty::SupervisorArgs {
        id: args.id,
        instance_token: args.instance_token,
        socket: args.socket,
        cwd: args.cwd,
        agent: args.agent,
        channel: args.channel,
        session_name: args.session_name,
        ephemeral: args.ephemeral,
        command: args.command,
        events: crate::pty::SupervisorEventSink {
            on_presentation_changed: Arc::new(notify_presentation_changed),
            on_exit: Arc::new(notify_supervisor_exit),
        },
    })
}

fn notify_presentation_changed(pty_id: String, presentation: crate::pty::PresentationSnapshot) {
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        runtime.block_on(async move {
            let Ok(mut client) = crate::daemon::client::Client::connect_running().await else {
                return;
            };
            client
                .call(
                    "pty_presentation_changed",
                    serde_json::json!({
                        "pty_id": pty_id,
                        "presentation": presentation,
                    }),
                )
                .await
                .ok();
        });
    });
}

fn notify_supervisor_exit(report: crate::pty::SupervisorExitReport) {
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        runtime.block_on(async move {
            let Ok(mut client) = crate::daemon::client::Client::connect_running().await else {
                return;
            };
            let params = serde_json::to_value(&report).expect("serializing supervisor exit report");
            if client
                .call("pty_supervisor_exit", params)
                .await
                .is_ok_and(|result| result["accepted"].as_bool() == Some(true))
            {
                crate::pty::remove_exit_report(&report.pty_id);
            }
        });
    })
    .join()
    .ok();
}
