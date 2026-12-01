//! Non-blocking background refresher for the operator home TUI.
//!
//! Keeps daemon RPC I/O completely off the terminal input loop: loads full
//! session history once in the background after startup, then polls only live
//! running sessions on the periodic tick and re-fetches history on demand when
//! a running session transitions to stopped.

use crate::cli::interactive::session_picker::data::{fetch_sessions_with, SessionRow};
use crate::daemon::client::Client;
use std::time::Duration;
use tokio::{sync::mpsc, task::JoinHandle};

pub(super) enum RefreshUpdate {
    Live(Vec<SessionRow>),
    Full(Vec<SessionRow>),
    Error(String),
}

pub(super) struct SessionRefresher {
    rx: mpsc::UnboundedReceiver<RefreshUpdate>,
    full_tx: mpsc::UnboundedSender<()>,
    task: JoinHandle<()>,
}

impl SessionRefresher {
    pub(super) fn start(interval: Duration) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let (full_tx, full_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_loop(interval, tx, full_rx));
        Self { rx, full_tx, task }
    }

    pub(super) fn request_full(&self) {
        let _ = self.full_tx.send(());
    }

    pub(super) fn try_recv(&mut self) -> Option<RefreshUpdate> {
        self.rx.try_recv().ok()
    }
}

impl Drop for SessionRefresher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run_loop(
    interval: Duration,
    tx: mpsc::UnboundedSender<RefreshUpdate>,
    mut full_rx: mpsc::UnboundedReceiver<()>,
) {
    let mut client: Option<Client> = None;
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut full_pending = true;

    loop {
        tokio::select! {
            request = full_rx.recv() => {
                if request.is_none() {
                    break;
                }
                while full_rx.try_recv().is_ok() {}
                full_pending = true;
            }
            _ = ticker.tick() => {}
        }
        match send_fetch(&mut client, &tx, !full_pending).await {
            Some(success) => full_pending = full_pending && !success,
            None => break,
        }
    }
}

async fn send_fetch(
    client: &mut Option<Client>,
    tx: &mpsc::UnboundedSender<RefreshUpdate>,
    running_only: bool,
) -> Option<bool> {
    let update = match fetch(client, running_only).await {
        Ok(rows) if running_only => RefreshUpdate::Live(rows),
        Ok(rows) => RefreshUpdate::Full(rows),
        Err(error) => RefreshUpdate::Error(format!("Live refresh failed: {error:#}")),
    };
    let success = !matches!(update, RefreshUpdate::Error(_));
    tx.send(update).ok()?;
    Some(success)
}

async fn fetch(client: &mut Option<Client>, running_only: bool) -> anyhow::Result<Vec<SessionRow>> {
    if client.is_none() {
        *client = Some(Client::connect_or_spawn().await?);
    }
    let result = fetch_sessions_with(client.as_mut().expect("connected above"), running_only).await;
    if result.is_err() {
        *client = None;
    }
    result
}
