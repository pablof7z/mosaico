use super::HostDef;
use crate::cli::turn::{turn_check, turn_end, EmitFormat};
use anyhow::Result;

pub(super) async fn run(
    budget: &super::HookBudget,
    host: &HostDef,
    session_id: &str,
    emit: EmitFormat,
) -> Result<()> {
    if session_id.is_empty() {
        return Ok(());
    }
    if host.name() != "kimi" {
        return turn_end(budget, session_id.to_string()).await;
    }

    // Kimi ignores PostToolUse stdout and permits only one Stop-hook
    // continuation per turn. Deliver any late fabric delta, then close the
    // original turn even when Kimi performs that single continuation.
    let _ = turn_check(budget, Some(session_id.to_string()), emit).await?;
    turn_end(budget, session_id.to_string()).await
}
