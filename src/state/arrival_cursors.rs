//! Durable host-local arrival cursors for session admission fences.
//!
//! This is not a relay-state cache: it stores only an event id and the order in
//! which this daemon first observed it. Nostr runtime remains the sole owner of the event.

use super::persist::ops::PersistOp;
use super::*;

impl Store {
    pub(crate) fn claim_event_arrival(&self, event_id: &str) -> Result<(u64, bool)> {
        self.write_mem(|mem, ops| {
            if let Some(&seq) = mem.arrival_by_event.get(event_id) {
                return Ok((seq as u64, false));
            }
            let seq = mem.next_arrival_seq;
            mem.next_arrival_seq += 1;
            mem.arrival_by_event.insert(event_id.to_string(), seq);
            mem.arrival_by_seq.insert(seq, event_id.to_string());
            ops.push(PersistOp::InsertEventArrival {
                sequence: seq,
                event_id: event_id.to_string(),
            });
            Ok((seq as u64, true))
        })
    }

    #[cfg(test)]
    pub(crate) fn record_event_arrival(&self, event_id: &str) -> Result<u64> {
        self.claim_event_arrival(event_id)
            .map(|(sequence, _)| sequence)
    }

    pub(crate) fn event_arrival_sequence(&self, event_id: &str) -> Result<Option<u64>> {
        Ok(self.read_mem(|mem| mem.arrival_by_event.get(event_id).map(|&seq| seq as u64)))
    }

    /// Visit events first observed after `sequence`, in arrival order, until
    /// `visit` returns false.
    pub(crate) fn visit_event_arrivals_after(
        &self,
        sequence: u64,
        mut visit: impl FnMut(&str, u64) -> bool,
    ) -> Result<()> {
        let start = (sequence as i64).saturating_add(1);
        self.read_mem(|mem| {
            for (&seq, event_id) in mem.arrival_by_seq.range(start..) {
                if !visit(event_id, seq as u64) {
                    break;
                }
            }
        });
        Ok(())
    }

    pub(crate) fn latest_event_arrival_sequence(&self) -> Result<u64> {
        Ok(self.read_mem(|mem| mem.latest_arrival_sequence() as u64))
    }
}
