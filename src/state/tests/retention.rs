use super::super::*;
use super::reg;

fn count_rows(s: &Store, table: &str) -> i64 {
    s.read_mem(|mem| match table {
        "inbox" => mem.inbox.len() as i64,
        "native_turn_attempts" => mem.native_turn_attempts.len() as i64,
        "event_claims" => mem.event_claims.len() as i64,
        "event_arrivals" => mem.arrival_by_event.len() as i64,
        _ => panic!("unexpected table {table}"),
    })
}

#[test]
fn retention_prune_preserves_pending_inbox() {
    let s = Store::open_memory().unwrap();
    s.reserve_hook_session_for_test(&reg("claude-code", "x", "h1"))
        .unwrap();
    s.enqueue_inbox("pending", "pk-agent", "from", "h1", "pending", 1)
        .unwrap();
    s.enqueue_inbox("old-done", "pk-agent", "from", "h1", "old", 1)
        .unwrap();
    s.enqueue_inbox("new-done", "pk-agent", "from", "h1", "new", 1)
        .unwrap();
    s.mark_delivered("old-done", "pk-agent", 1).unwrap();
    s.mark_delivered("new-done", "pk-agent", 10).unwrap();

    let report = s.prune_retained_state_before(5).unwrap();

    assert_eq!(report.delivered_inbox, 1);
    assert_eq!(s.peek_pending_for_pubkey("pk-agent").unwrap().len(), 1);
    assert_eq!(
        s.recently_delivered_for_pubkey("pk-agent", 0)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(count_rows(&s, "inbox"), 2);
}

#[test]
fn retention_preserves_arrival_tombstones_for_events_still_projected_by_the_relay() {
    let s = Store::open_memory().unwrap();
    s.record_event_arrival("old-event").unwrap();
    s.record_event_arrival("new-event").unwrap();

    let report = s.prune_retained_state_before(1_000_000).unwrap();

    assert_eq!(report.total(), 0);
    assert_eq!(count_rows(&s, "event_arrivals"), 2);
    assert_eq!(s.claim_event_arrival("old-event").unwrap(), (1, false));
}

#[test]
fn replayed_arrivals_do_not_consume_new_sequence_numbers() {
    let s = Store::open_memory().unwrap();
    assert_eq!(s.claim_event_arrival("first").unwrap(), (1, true));
    for _ in 0..1_000 {
        assert_eq!(s.claim_event_arrival("first").unwrap(), (1, false));
    }

    assert_eq!(s.claim_event_arrival("second").unwrap(), (2, true));
    assert_eq!(s.latest_event_arrival_sequence().unwrap(), 2);
}

#[test]
fn retention_prunes_finished_native_outcomes_but_keeps_open_attempts() {
    let s = Store::open_memory().unwrap();
    let finished = s
        .start_native_turn_attempt(&NewNativeTurnAttempt {
            pubkey: "pk",
            runtime_generation: 1,
            delivery_kind: NativeTurnDeliveryKind::InboxEvent,
            delivery_event_id: "event",
            native_thread_id: "thread",
            started_at: 1,
        })
        .unwrap();
    s.finish_native_turn_attempt(&FinishNativeTurnAttempt {
        id: finished,
        pubkey: "pk",
        runtime_generation: 1,
        native_turn_id: "turn",
        outcome: NativeTurnOutcome::Completed,
        error_message: "",
        error_details: "",
        finished_at: 2,
    })
    .unwrap();
    s.start_native_turn_attempt(&NewNativeTurnAttempt {
        pubkey: "pk",
        runtime_generation: 1,
        delivery_kind: NativeTurnDeliveryKind::SpawnPrompt,
        delivery_event_id: "",
        native_thread_id: "thread",
        started_at: 1,
    })
    .unwrap();

    let report = s.prune_retained_state_before(3).unwrap();

    assert_eq!(report.native_turn_attempts, 1);
    assert_eq!(count_rows(&s, "native_turn_attempts"), 1);
}

#[test]
fn terminally_failed_claims_are_pruned_after_the_retention_window() {
    let s = Store::open_memory().unwrap();
    for (event_id, failed_at) in [("old", 10), ("recent", 1_000)] {
        let key = "session-dispatch:backend:ghost";
        assert!(s
            .claim_orchestration_target(event_id, key, "admin", "route", "x", failed_at)
            .unwrap());
        s.fail_orchestration_target(event_id, key, failed_at, "test")
            .unwrap();
    }

    let report = s
        .prune_retained_state(500 + crate::state::COMPLETED_LEDGER_RETENTION_SECS)
        .unwrap();

    assert_eq!(report.completed_event_claims, 1);
    let remaining = |event_id: &str| {
        s.read_mem(|mem| {
            mem.event_claims
                .values()
                .filter(|r| r.event_id == event_id)
                .count() as u32
        })
    };
    assert_eq!((remaining("old"), remaining("recent")), (0, 1));
}
