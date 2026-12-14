//! Host seam for mention-delivery policy.

use anyhow::Result;

use crate::reconcile::{DeliveryEffect, DeliveryScanFact};

pub(crate) fn drive(fact: DeliveryScanFact) -> Result<Vec<DeliveryEffect>> {
    let decision = crate::reconcile::delivery::decide(&fact);
    Ok(crate::reconcile::delivery::effects(decision.as_ref()))
}
