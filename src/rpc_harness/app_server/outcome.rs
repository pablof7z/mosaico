//! Sanitized terminal app-server turn outcomes.

pub(super) const MAX_ERROR_CHARS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFailure {
    pub message: String,
    pub additional_details: Option<String>,
}

/// Authoritative terminal status from the current Codex app-server protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed {
        thread_id: String,
        turn_id: String,
    },
    Failed {
        thread_id: String,
        turn_id: String,
        error: Option<TurnFailure>,
    },
    Interrupted {
        thread_id: String,
        turn_id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStartFailureKind {
    RejectedBeforeStart,
    ChildExited,
    Unknown,
}

#[derive(Debug)]
pub struct TurnStartFailure {
    pub turn_id: Option<String>,
    pub kind: TurnStartFailureKind,
    pub error: crate::rpc_harness::transport::RpcError,
}

impl std::fmt::Display for TurnStartFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)
    }
}

impl std::error::Error for TurnStartFailure {}

impl std::fmt::Display for TurnOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Completed { turn_id, .. } => write!(f, "turn {turn_id} completed"),
            Self::Interrupted { turn_id, .. } => write!(f, "turn {turn_id} interrupted"),
            Self::Failed { turn_id, error, .. } => {
                write!(f, "turn {turn_id} failed")?;
                if let Some(error) = error {
                    write!(f, ": {}", error.message)?;
                }
                Ok(())
            }
        }
    }
}

pub(super) fn sanitize_error(value: &str) -> String {
    crate::secret_scrub::scrub(value)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_ERROR_CHARS)
        .collect()
}
