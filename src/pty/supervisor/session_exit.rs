use super::clients::{close_and_drain, fanout, snapshot, Clients};
use super::watchers::Watchers;
use crate::pty::PresentationSnapshot;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const EXIT_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
const EXIT_WATCH_FLUSH_TIMEOUT: Duration = Duration::from_millis(250);

pub(super) struct SessionExitGuard {
    pty_id: String,
    instance_token: String,
    supervisor_pid: u32,
    socket: std::path::PathBuf,
    clients: Clients,
    watchers: Arc<Watchers>,
    command: Vec<String>,
    backlog: Arc<Mutex<VecDeque<u8>>>,
    child_success: Option<bool>,
    child_exit_code: Option<u32>,
    diagnostic_tail: Option<String>,
    presentation: Option<PresentationSnapshot>,
    emitted: bool,
}

impl SessionExitGuard {
    pub(super) fn new(
        args: &super::SupervisorArgs,
        supervisor_pid: u32,
        clients: Clients,
        watchers: Arc<Watchers>,
        backlog: Arc<Mutex<VecDeque<u8>>>,
    ) -> Self {
        Self {
            pty_id: args.id.clone(),
            instance_token: args.instance_token.clone(),
            supervisor_pid,
            socket: args.socket.clone(),
            clients,
            watchers,
            command: args.command.clone(),
            backlog,
            child_success: None,
            child_exit_code: None,
            diagnostic_tail: None,
            presentation: None,
            emitted: false,
        }
    }

    pub(super) fn record_child_exit(
        &mut self,
        agent: &str,
        status: &portable_pty::ExitStatus,
        output_pump: &mut Option<std::thread::JoinHandle<()>>,
    ) {
        if let Some(output_pump) = output_pump.take() {
            let _ = output_pump.join();
        }
        let diagnostic_tail = {
            let backlog = self.backlog.lock().unwrap();
            crate::pty::diagnostic::plain_tail(&backlog)
        };
        if let Some(footer) =
            crate::pty::diagnostic::failure_footer(agent, &self.command, status, &diagnostic_tail)
        {
            fanout(&self.clients, &footer);
        }
        self.child_success = Some(status.success());
        self.child_exit_code = Some(status.exit_code());
        self.diagnostic_tail = Some(diagnostic_tail);
        self.presentation = Some(snapshot(&self.clients));
        close_and_drain(&self.clients, EXIT_DRAIN_TIMEOUT);
        self.emit_exit();
    }

    fn emit_exit(&mut self) {
        if self.emitted {
            return;
        }
        self.emitted = true;
        let diagnostic_tail = self.diagnostic_tail.clone().unwrap_or_else(|| {
            let backlog = self.backlog.lock().unwrap();
            crate::pty::diagnostic::plain_tail(&backlog)
        });
        let report = crate::pty::SupervisorExitReport {
            pty_id: self.pty_id.clone(),
            instance_token: self.instance_token.clone(),
            supervisor_pid: self.supervisor_pid,
            child_success: self.child_success,
            child_exit_code: self.child_exit_code,
            command: self.command.clone(),
            diagnostic_tail,
            presentation: self.presentation.unwrap_or_else(|| snapshot(&self.clients)),
            recorded_at: crate::util::now_secs(),
        };
        if let Err(error) = crate::pty::persist_exit_report(&report) {
            eprintln!("[mosaico pty supervisor] could not persist exit report: {error:#}");
        }
        if let Err(error) = super::super::meta::remove_socket_if_instance(
            &self.pty_id,
            &self.instance_token,
            &self.socket,
        ) {
            eprintln!(
                "[mosaico pty supervisor] could not remove socket {}: {error:#}",
                self.socket.display()
            );
        }
        self.watchers
            .publish_exit_and_flush(&report, EXIT_WATCH_FLUSH_TIMEOUT);
    }
}

impl Drop for SessionExitGuard {
    fn drop(&mut self) {
        self.emit_exit();
    }
}

#[cfg(test)]
fn notification_params(report: &crate::pty::SupervisorExitReport) -> serde_json::Value {
    serde_json::to_value(report).expect("serializing supervisor exit report")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_notification_carries_child_and_presentation_facts() {
        let params = notification_params(&crate::pty::SupervisorExitReport {
            pty_id: "pty-1".into(),
            instance_token: "instance-1".into(),
            supervisor_pid: 123,
            child_success: Some(false),
            child_exit_code: Some(17),
            command: vec!["codex".into(), "--bad".into()],
            diagnostic_tail: "unexpected argument".into(),
            presentation: PresentationSnapshot {
                attached_clients: 2,
                attachment_epoch: 9,
                changed_at: 8,
            },
            recorded_at: 10,
        });
        assert_eq!(params["pty_id"], "pty-1");
        assert_eq!(params["instance_token"], "instance-1");
        assert_eq!(params["supervisor_pid"], 123);
        assert_eq!(params["child_success"], false);
        assert_eq!(params["child_exit_code"], 17);
        assert_eq!(params["command"], serde_json::json!(["codex", "--bad"]));
        assert_eq!(params["diagnostic_tail"], "unexpected argument");
        assert_eq!(params["presentation"]["attached_clients"], 2);
        assert_eq!(params["presentation"]["attachment_epoch"], 9);
        assert_eq!(params["presentation"]["changed_at"], 8);
    }
}
