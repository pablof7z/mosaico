use std::sync::{Arc, Mutex};
use std::time::Duration;

use nostr::key::Keys;

use super::{PendingPublishJobs, StatusOutcome};
use crate::domain::Status;
use crate::fabric_provider::{ConfirmedGroupScope, Nip29Provider};
use crate::reconcile::StatusEffect;

const PUBLISH_ATTEMPTS: usize = 3;
const RETRY_DELAY: Duration = Duration::from_millis(250);

/// What one job's publication achieved.
pub(super) struct PublishReport {
    /// Some effect stopped only because the local publish gate could not yet
    /// verify its channel from the group view; it can succeed once the view
    /// delivers the group.
    pub(super) deferred: bool,
}

pub(super) async fn apply_status_effects(
    outcome: &StatusOutcome,
    provider: &Nip29Provider,
    keys: &Keys,
    trigger: &str,
    confirmed_scope: Option<&ConfirmedGroupScope>,
    prior_deferrals: u32,
    pending: &Arc<Mutex<PendingPublishJobs>>,
) -> PublishReport {
    let mut deferred = false;
    for effect in &outcome.effects {
        let (status, require_member) = match effect {
            StatusEffect::Publish { status, .. } => (status, true),
            StatusEffect::Expire { status } => (status, false),
        };
        let source_ref = format!(
            "status/{}#rev:{}:{trigger}",
            status.agent.pubkey, outcome.revision
        );
        for attempt in 1..=PUBLISH_ATTEMPTS {
            match enqueue_status(provider, keys, status, require_member, confirmed_scope).await {
                Ok(event_id) => {
                    tracing::debug!(
                        event_id = %event_id,
                        source_ref,
                        "status accepted by relay"
                    );
                    break;
                }
                Err(error) => {
                    let superseded = pending
                        .lock()
                        .expect("presence publish queue poisoned")
                        .supersedes(&status.agent.pubkey, outcome.revision);
                    let unverified = error
                        .downcast_ref::<crate::fabric_provider::PublishScopeUnverified>()
                        .is_some();
                    match on_failure(unverified, superseded, attempt, prior_deferrals) {
                        FailureAction::Retry => tokio::time::sleep(RETRY_DELAY).await,
                        FailureAction::Stop {
                            deferred: defer,
                            warn,
                        } => {
                            deferred |= defer;
                            let error = format!("{error:#}");
                            if warn {
                                tracing::warn!(%error, source_ref, attempt, superseded, "status publication stopped");
                            } else {
                                tracing::debug!(%error, source_ref, attempt, superseded, "status publication deferred again");
                            }
                            break;
                        }
                    }
                }
            }
        }
    }
    PublishReport { deferred }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FailureAction {
    Retry,
    Stop { deferred: bool, warn: bool },
}

/// What a failed status publication does next. The local publish gate's
/// refusal is not retried in-job (only a group change can change its
/// answer): the job is deferred, warning only on its first deferral so a
/// permanently refused status cannot warn on every periodic retry.
pub(super) fn on_failure(
    unverified: bool,
    superseded: bool,
    attempt: usize,
    prior_deferrals: u32,
) -> FailureAction {
    if superseded {
        return FailureAction::Stop {
            deferred: false,
            warn: true,
        };
    }
    if unverified {
        return FailureAction::Stop {
            deferred: true,
            warn: prior_deferrals == 0,
        };
    }
    if attempt < PUBLISH_ATTEMPTS {
        FailureAction::Retry
    } else {
        FailureAction::Stop {
            deferred: false,
            warn: true,
        }
    }
}

async fn enqueue_status(
    provider: &Nip29Provider,
    keys: &Keys,
    status: &Status,
    require_member: bool,
    confirmed_scope: Option<&ConfirmedGroupScope>,
) -> anyhow::Result<String> {
    let event_id = match confirmed_scope {
        Some(scope) => {
            provider
                .enqueue_status_after_confirmed_scope(status, keys, scope, require_member)
                .await?
        }
        None => {
            provider
                .enqueue_status(status, keys, require_member, None)
                .await?
        }
    };
    Ok(event_id.to_hex())
}
