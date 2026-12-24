//! Durable outcomes for daemon-owned native RPC turns.
//!
//! Presence remains lifecycle-only. This ledger records one exact delivery
//! attempt and its native terminal evidence for operator diagnostics.

use super::persist::ops::PersistOp;
use super::*;

const MAX_DIAGNOSTIC_CHARS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeTurnDeliveryKind {
    InboxEvent,
    SpawnPrompt,
}

impl NativeTurnDeliveryKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InboxEvent => "inbox_event",
            Self::SpawnPrompt => "spawn_prompt",
        }
    }

    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "inbox_event" => Ok(Self::InboxEvent),
            "spawn_prompt" => Ok(Self::SpawnPrompt),
            _ => anyhow::bail!("unknown NativeTurnDeliveryKind value {value:?}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeTurnOutcome {
    Started,
    Completed,
    Failed,
    Interrupted,
    RejectedBeforeStart,
    ChildExited,
    UnknownReconciled,
}

impl NativeTurnOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::RejectedBeforeStart => "rejected_before_start",
            Self::ChildExited => "child_exited",
            Self::UnknownReconciled => "unknown_reconciled",
        }
    }

    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "started" => Ok(Self::Started),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "interrupted" => Ok(Self::Interrupted),
            "rejected_before_start" => Ok(Self::RejectedBeforeStart),
            "child_exited" => Ok(Self::ChildExited),
            "unknown_reconciled" => Ok(Self::UnknownReconciled),
            _ => anyhow::bail!("unknown NativeTurnOutcome value {value:?}"),
        }
    }

    pub fn is_failure(self) -> bool {
        !matches!(self, Self::Started | Self::Completed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeTurnAttempt {
    pub id: i64,
    pub pubkey: String,
    pub runtime_generation: u64,
    pub delivery_kind: NativeTurnDeliveryKind,
    pub delivery_event_id: String,
    pub native_thread_id: String,
    pub native_turn_id: String,
    pub outcome: NativeTurnOutcome,
    pub error_message: String,
    pub error_details: String,
    pub started_at: u64,
    pub finished_at: u64,
}

#[derive(Debug)]
pub struct NewNativeTurnAttempt<'a> {
    pub pubkey: &'a str,
    pub runtime_generation: u64,
    pub delivery_kind: NativeTurnDeliveryKind,
    pub delivery_event_id: &'a str,
    pub native_thread_id: &'a str,
    pub started_at: u64,
}

#[derive(Debug)]
pub struct FinishNativeTurnAttempt<'a> {
    pub id: i64,
    pub pubkey: &'a str,
    pub runtime_generation: u64,
    pub native_turn_id: &'a str,
    pub outcome: NativeTurnOutcome,
    pub error_message: &'a str,
    pub error_details: &'a str,
    pub finished_at: u64,
}

fn diagnostic(value: &str) -> String {
    crate::secret_scrub::scrub(value)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_DIAGNOSTIC_CHARS)
        .collect()
}

impl Store {
    pub fn start_native_turn_attempt(&self, row: &NewNativeTurnAttempt<'_>) -> Result<i64> {
        anyhow::ensure!(
            row.runtime_generation > 0,
            "native turn attempt runtime_generation must be > 0"
        );
        anyhow::ensure!(
            !row.native_thread_id.is_empty(),
            "native turn attempt native_thread_id cannot be empty"
        );
        anyhow::ensure!(
            row.started_at > 0,
            "native turn attempt started_at must be > 0"
        );
        match row.delivery_kind {
            NativeTurnDeliveryKind::InboxEvent => anyhow::ensure!(
                !row.delivery_event_id.is_empty(),
                "inbox_event native turn attempt requires non-empty delivery_event_id"
            ),
            NativeTurnDeliveryKind::SpawnPrompt => anyhow::ensure!(
                row.delivery_event_id.is_empty(),
                "spawn_prompt native turn attempt requires empty delivery_event_id"
            ),
        }
        self.write_mem(|mem, ops| {
            let id = mem.next_native_turn_attempt_id;
            mem.next_native_turn_attempt_id += 1;
            let entry = NativeTurnAttempt {
                id,
                pubkey: row.pubkey.to_string(),
                runtime_generation: row.runtime_generation,
                delivery_kind: row.delivery_kind,
                delivery_event_id: row.delivery_event_id.to_string(),
                native_thread_id: row.native_thread_id.to_string(),
                native_turn_id: String::new(),
                outcome: NativeTurnOutcome::Started,
                error_message: String::new(),
                error_details: String::new(),
                started_at: row.started_at,
                finished_at: 0,
            };
            mem.native_turn_attempts.insert(id, entry.clone());
            ops.push(PersistOp::UpsertNativeTurnAttempt(entry));
            Ok(id)
        })
    }

    pub fn finish_native_turn_attempt(&self, row: &FinishNativeTurnAttempt<'_>) -> Result<bool> {
        if row.outcome == NativeTurnOutcome::Started {
            anyhow::bail!("a native turn attempt cannot finish as started");
        }
        anyhow::ensure!(
            row.finished_at > 0,
            "a finished native turn attempt must have finished_at > 0"
        );
        self.write_mem(|mem, ops| {
            let Some(entry) = mem.native_turn_attempts.get_mut(&row.id) else {
                return Ok(false);
            };
            if entry.pubkey != row.pubkey
                || entry.runtime_generation != row.runtime_generation
                || entry.outcome != NativeTurnOutcome::Started
                || entry.finished_at != 0
            {
                return Ok(false);
            }
            entry.native_turn_id = row.native_turn_id.to_string();
            entry.outcome = row.outcome;
            entry.error_message = diagnostic(row.error_message);
            entry.error_details = diagnostic(row.error_details);
            entry.finished_at = row.finished_at;
            ops.push(PersistOp::UpsertNativeTurnAttempt(entry.clone()));
            Ok(true)
        })
    }

    pub fn latest_native_turn_attempt(
        &self,
        pubkey: &str,
        runtime_generation: u64,
    ) -> Result<Option<NativeTurnAttempt>> {
        Ok(self.read_mem(|mem| {
            mem.native_turn_attempts
                .values()
                .rev()
                .find(|attempt| {
                    attempt.pubkey == pubkey
                        && attempt.runtime_generation == runtime_generation
                        && attempt.outcome != NativeTurnOutcome::Started
                })
                .cloned()
        }))
    }

    pub fn reconcile_open_native_turn_attempts(&self, now: u64) -> Result<usize> {
        anyhow::ensure!(
            now > 0,
            "reconcile_open_native_turn_attempts requires now > 0"
        );
        self.write_mem(|mem, ops| {
            let mut changed = 0usize;
            for entry in mem.native_turn_attempts.values_mut() {
                if entry.outcome == NativeTurnOutcome::Started && entry.finished_at == 0 {
                    entry.outcome = NativeTurnOutcome::UnknownReconciled;
                    entry.error_message =
                        "daemon restarted before native terminal evidence".to_string();
                    entry.finished_at = now;
                    ops.push(PersistOp::UpsertNativeTurnAttempt(entry.clone()));
                    changed += 1;
                }
            }
            Ok(changed)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_generation_outcome_is_bounded_redacted_and_at_most_once() {
        let store = Store::open_memory().unwrap();
        let id = store
            .start_native_turn_attempt(&NewNativeTurnAttempt {
                pubkey: "pk",
                runtime_generation: 7,
                delivery_kind: NativeTurnDeliveryKind::InboxEvent,
                delivery_event_id: "event",
                native_thread_id: "thread",
                started_at: 10,
            })
            .unwrap();
        let token = "sk-abcdefghijklmnopqrstuvwxyz123456";
        let message = format!("rejected {token} {}", "x".repeat(600));
        let finish = FinishNativeTurnAttempt {
            id,
            pubkey: "pk",
            runtime_generation: 7,
            native_turn_id: "turn",
            outcome: NativeTurnOutcome::Failed,
            error_message: &message,
            error_details: "",
            finished_at: 20,
        };
        assert!(store.finish_native_turn_attempt(&finish).unwrap());
        assert!(!store.finish_native_turn_attempt(&finish).unwrap());

        let row = store.latest_native_turn_attempt("pk", 7).unwrap().unwrap();
        assert_eq!(row.outcome, NativeTurnOutcome::Failed);
        assert!(!row.error_message.contains(token));
        assert!(row.error_message.chars().count() <= MAX_DIAGNOSTIC_CHARS);
        assert!(store.latest_native_turn_attempt("pk", 8).unwrap().is_none());
    }

    #[test]
    fn restart_reconciles_only_unfinished_attempts() {
        let store = Store::open_memory().unwrap();
        store
            .start_native_turn_attempt(&NewNativeTurnAttempt {
                pubkey: "pk",
                runtime_generation: 1,
                delivery_kind: NativeTurnDeliveryKind::SpawnPrompt,
                delivery_event_id: "",
                native_thread_id: "thread",
                started_at: 1,
            })
            .unwrap();
        assert_eq!(store.reconcile_open_native_turn_attempts(9).unwrap(), 1);
        let row = store.latest_native_turn_attempt("pk", 1).unwrap().unwrap();
        assert_eq!(row.outcome, NativeTurnOutcome::UnknownReconciled);
        assert_eq!(row.finished_at, 9);
    }
}
