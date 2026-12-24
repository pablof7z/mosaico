#[path = "tests/membership.rs"]
mod membership;

use super::*;

fn running(store: &Store) -> Session {
    store.get_session("pk").unwrap().unwrap()
}

fn seed() -> Store {
    let store = Store::open_memory().unwrap();
    let registration = RegisterSession {
        pubkey: "pk".into(),
        observed_harness: "grok".into(),
        agent_slug: "grok".into(),
        launch_channel_h: "room".into(),
        work_root: "room".into(),
        child_pid: Some(42),
        now: 1,
    };
    store
        .reserve_session_with_facts(
            &registration,
            &AdmittedRuntimeFacts {
                observed_harness: "grok".into(),
                claimed_harness: String::new(),
                preset: String::new(),
                transport: "pty".into(),
                endpoint_provenance: "launch".into(),
            },
        )
        .unwrap();
    store
}

#[test]
fn detach_while_working_arms_only_when_the_turn_ends() {
    let store = seed();
    let generation = running(&store).runtime_generation;
    assert!(store
        .apply_session_presentation_edge("pk", generation, 1, PresentationState::Headed, 5)
        .unwrap());
    assert!(store
        .apply_session_turn_started("pk", generation, 10)
        .unwrap());
    assert!(store
        .apply_session_presentation_edge("pk", generation, 2, PresentationState::Headless, 20)
        .unwrap());
    assert_eq!(running(&store).idle_deadline, 0);

    assert!(store
        .apply_session_turn_ended("pk", generation, 30)
        .unwrap());
    assert_eq!(
        running(&store).idle_deadline,
        30 + HEADLESS_IDLE_TIMEOUT_SECS
    );
    assert!(store
        .list_due_idle_evictions(29 + HEADLESS_IDLE_TIMEOUT_SECS)
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .list_due_idle_evictions(30 + HEADLESS_IDLE_TIMEOUT_SECS)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn voluntary_sleep_waits_for_turn_end_allows_headed_and_fences_wakeup_timer() {
    let store = seed();
    let generation = running(&store).runtime_generation;
    assert!(store
        .apply_session_presentation_edge("pk", generation, 1, PresentationState::Headed, 5)
        .unwrap());
    assert!(store
        .apply_session_turn_started("pk", generation, 10)
        .unwrap());
    assert!(store
        .arm_session_sleep("pk", generation, Some(100), "check queued job", 15)
        .unwrap());

    // Repeated turn_started while already working must not disarm sleep.
    assert!(store
        .apply_session_turn_started("pk", generation, 16)
        .unwrap());
    assert!(running(&store).sleep_armed);
    // Not due while mid-turn.
    assert!(store.list_due_sleep_sessions().unwrap().is_empty());

    // Turn ends: headed session is now immediately due for voluntary sleep.
    assert!(store
        .apply_session_turn_ended("pk", generation, 20)
        .unwrap());
    assert_eq!(store.list_due_sleep_sessions().unwrap().len(), 1);

    // Pending inbox fences voluntary sleep until delivered.
    store
        .enqueue_inbox("ev-1", "pk", "human", "room", "wait one more thing", 21)
        .unwrap();
    assert!(store.list_due_sleep_sessions().unwrap().is_empty());
    let claimed = store
        .claim_pending_event_ids_for_pubkey(&["ev-1".to_string()], "pk", 22)
        .unwrap();
    assert_eq!(claimed.len(), 1);
    store
        .mark_injected_for_echo(&["ev-1".to_string()], "pk", 22)
        .unwrap();
    assert!(store.list_due_sleep_sessions().unwrap().is_empty());

    // Starting a new turn from idle disarms sleep and cancels the wake-up timer.
    assert!(store
        .apply_session_turn_started("pk", generation, 23)
        .unwrap());
    assert!(!running(&store).sleep_armed);
    assert!(store
        .apply_session_turn_ended("pk", generation, 25)
        .unwrap());
    assert!(store.list_due_sleep_sessions().unwrap().is_empty());

    // Arm again, settle turn, stop as SelfSleep, and confirm wake-up timer fires at 100.
    assert!(store
        .apply_session_turn_started("pk", generation, 30)
        .unwrap());
    assert!(store
        .arm_session_sleep("pk", generation, Some(100), "wake up call", 31)
        .unwrap());
    assert!(store
        .apply_session_turn_ended("pk", generation, 35)
        .unwrap());
    let current = running(&store);
    let stopping = store
        .reserve_sleep_stop("pk", generation, current.lifecycle_epoch, 36)
        .unwrap()
        .expect("sleep stop reserved");
    assert_eq!(stopping.runtime_state, RuntimeState::Stopping);
    assert_eq!(stopping.stop_reason, Some(StopReason::SelfSleep));
    assert!(!stopping.sleep_armed);

    let stopped = store
        .finalize_runtime_stopped_if_epoch(
            "pk",
            generation,
            stopping.lifecycle_epoch,
            StopReason::SelfSleep,
            37,
        )
        .unwrap()
        .expect("sleep stop finalized");
    assert_eq!(stopped.runtime_state, RuntimeState::Stopped);
    assert!(store.list_due_session_wakeups(99).unwrap().is_empty());
    let due = store.list_due_session_wakeups(100).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0.armed_generation, generation);
    assert_eq!(due[0].0.message, "wake up call");

    // Early resume bumps generation and atomically cancels the pending wake-up timer.
    let next_gen = store
        .reserve_session_with_facts(
            &RegisterSession {
                pubkey: "pk".into(),
                observed_harness: "grok".into(),
                agent_slug: "grok".into(),
                launch_channel_h: "room".into(),
                work_root: "room".into(),
                child_pid: Some(99),
                now: 50,
            },
            &AdmittedRuntimeFacts {
                observed_harness: "grok".into(),
                claimed_harness: String::new(),
                preset: String::new(),
                transport: "acp".into(),
                endpoint_provenance: "launch".into(),
            },
        )
        .unwrap();
    assert!(next_gen > generation);
    assert!(store.list_due_session_wakeups(200).unwrap().is_empty());
}

#[test]
fn reattach_cancels_deadline_and_stale_edges_are_ignored() {
    let store = seed();
    let session = running(&store);
    store
        .apply_session_presentation_edge(
            "pk",
            session.runtime_generation,
            2,
            PresentationState::Headless,
            10,
        )
        .unwrap();
    assert!(store
        .apply_session_presentation_edge(
            "pk",
            session.runtime_generation,
            3,
            PresentationState::Headed,
            20,
        )
        .unwrap());
    assert!(!store
        .apply_session_presentation_edge(
            "pk",
            session.runtime_generation,
            2,
            PresentationState::Headless,
            30,
        )
        .unwrap());
    let current = running(&store);
    assert_eq!(current.presentation_state, PresentationState::Headed);
    assert_eq!(current.idle_deadline, 0);
}

#[test]
fn pending_inbox_fences_idle_eviction() {
    let store = seed();
    let session = running(&store);
    store
        .apply_session_presentation_edge(
            "pk",
            session.runtime_generation,
            1,
            PresentationState::Headless,
            10,
        )
        .unwrap();
    store
        .enqueue_inbox("event", "pk", "human", "room", "hello", 20)
        .unwrap();
    let due = 10 + HEADLESS_IDLE_TIMEOUT_SECS;
    assert_eq!(running(&store).idle_deadline, 0);
    assert!(store.list_due_idle_evictions(due).unwrap().is_empty());
    assert!(store
        .reserve_due_idle_eviction(
            "pk",
            session.runtime_generation,
            session.lifecycle_epoch,
            1,
            due,
        )
        .unwrap()
        .is_none());
}

#[test]
fn completed_turn_consumes_injected_fence_and_rearms_true_idle() {
    let store = seed();
    let session = running(&store);
    store
        .apply_session_presentation_edge(
            "pk",
            session.runtime_generation,
            1,
            PresentationState::Headless,
            10,
        )
        .unwrap();
    store
        .enqueue_inbox("event", "pk", "human", "room", "hello", 20)
        .unwrap();
    store.claim_pending_for_pubkey("pk", 21).unwrap();
    store
        .mark_injected_for_echo(&["event".into()], "pk", 21)
        .unwrap();
    store
        .apply_session_turn_started("pk", session.runtime_generation, 22)
        .unwrap();

    assert!(store
        .apply_session_turn_ended("pk", session.runtime_generation, 30)
        .unwrap());
    let completed = running(&store);
    assert_eq!(completed.work_state, WorkState::Idle);
    assert_eq!(completed.idle_since, 30);
    assert_eq!(completed.idle_deadline, 30 + HEADLESS_IDLE_TIMEOUT_SECS);
    assert!(store.injected_for_pubkey("pk").unwrap().is_empty());
    assert_eq!(
        store
            .list_due_idle_evictions(30 + HEADLESS_IDLE_TIMEOUT_SECS)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn idle_turn_end_cannot_invent_or_extend_an_idle_deadline() {
    let store = seed();
    let session = running(&store);
    store
        .apply_session_presentation_edge(
            "pk",
            session.runtime_generation,
            1,
            PresentationState::Headless,
            10,
        )
        .unwrap();
    let original = running(&store).idle_deadline;

    assert!(!store
        .apply_session_turn_ended("pk", session.runtime_generation, 100)
        .unwrap());
    assert_eq!(running(&store).idle_deadline, original);
}

#[test]
fn rejected_old_end_does_not_clobber_a_superseding_turn_start() {
    let store = seed();
    let generation = running(&store).runtime_generation;
    assert!(store
        .apply_session_turn_started("pk", generation, 10)
        .unwrap());
    assert!(store
        .apply_session_turn_ended("pk", generation, 20)
        .unwrap());

    // A duplicate end loses its conditional Working -> Idle race. Before its
    // caller verifies generation ownership, the next turn may already begin.
    assert!(!store
        .apply_session_turn_ended("pk", generation, 21)
        .unwrap());
    assert!(store
        .apply_session_turn_started("pk", generation, 22)
        .unwrap());

    let superseding = running(&store);
    assert_eq!(superseding.runtime_generation, generation);
    assert!(superseding.is_running());
    assert_eq!(superseding.work_state, WorkState::Working);
    assert_eq!(superseding.turn_started_at, 22);
    assert_eq!(superseding.state_changed_at, 22);
}

#[test]
fn initial_epoch_zero_snapshot_is_applied_once() {
    let store = seed();
    let session = running(&store);
    assert!(store
        .apply_session_presentation_edge(
            "pk",
            session.runtime_generation,
            0,
            PresentationState::Headless,
            10,
        )
        .unwrap());
    assert!(!store
        .apply_session_presentation_edge(
            "pk",
            session.runtime_generation,
            0,
            PresentationState::Headed,
            20,
        )
        .unwrap());
    assert_eq!(
        running(&store).presentation_state,
        PresentationState::Headless
    );
}

#[test]
fn stopping_epoch_fences_attach_and_finalize_races() {
    let store = seed();
    let initial = running(&store);
    store
        .apply_session_presentation_edge(
            "pk",
            initial.runtime_generation,
            1,
            PresentationState::Headless,
            10,
        )
        .unwrap();
    let stopping = store
        .reserve_due_idle_eviction(
            "pk",
            initial.runtime_generation,
            initial.lifecycle_epoch,
            1,
            10 + HEADLESS_IDLE_TIMEOUT_SECS,
        )
        .unwrap()
        .unwrap();
    assert!(store
        .cancel_idle_eviction_on_presentation_change(
            "pk",
            initial.runtime_generation,
            stopping.lifecycle_epoch,
            2,
            PresentationState::Headed,
            700,
        )
        .unwrap());
    assert!(store
        .finalize_runtime_stopped_if_epoch(
            "pk",
            initial.runtime_generation,
            stopping.lifecycle_epoch,
            StopReason::IdleEvicted,
            stopping.stopped_at,
        )
        .unwrap()
        .is_none());
    assert!(running(&store).is_running());
}

#[test]
fn attach_detach_race_returns_to_running_with_a_fresh_deadline() {
    let store = seed();
    let initial = running(&store);
    store
        .apply_session_presentation_edge(
            "pk",
            initial.runtime_generation,
            1,
            PresentationState::Headless,
            10,
        )
        .unwrap();
    let stopping = store
        .reserve_due_idle_eviction(
            "pk",
            initial.runtime_generation,
            initial.lifecycle_epoch,
            1,
            10 + HEADLESS_IDLE_TIMEOUT_SECS,
        )
        .unwrap()
        .unwrap();
    assert!(store
        .cancel_idle_eviction_on_presentation_change(
            "pk",
            initial.runtime_generation,
            stopping.lifecycle_epoch,
            3,
            PresentationState::Headless,
            700,
        )
        .unwrap());
    let current = running(&store);
    assert_eq!(current.runtime_state, RuntimeState::Running);
    assert_eq!(current.presentation_state, PresentationState::Headless);
    assert_eq!(current.stopped_at, 0);
    assert_eq!(current.idle_deadline, 700 + HEADLESS_IDLE_TIMEOUT_SECS);
}

#[test]
fn unavailable_conditional_kill_unwinds_stopping_at_the_same_epoch() {
    let store = seed();
    let initial = running(&store);
    store
        .apply_session_presentation_edge(
            "pk",
            initial.runtime_generation,
            1,
            PresentationState::Headless,
            10,
        )
        .unwrap();
    let stopping = store
        .reserve_due_idle_eviction(
            "pk",
            initial.runtime_generation,
            initial.lifecycle_epoch,
            1,
            10 + HEADLESS_IDLE_TIMEOUT_SECS,
        )
        .unwrap()
        .unwrap();
    assert!(store
        .cancel_idle_eviction_on_presentation_change(
            "pk",
            initial.runtime_generation,
            stopping.lifecycle_epoch,
            1,
            PresentationState::Unavailable,
            700,
        )
        .unwrap());
    let current = running(&store);
    assert_eq!(current.runtime_state, RuntimeState::Running);
    assert_eq!(current.presentation_state, PresentationState::Unavailable);
    assert_eq!(current.idle_deadline, 0);
}

#[test]
fn generic_engine_exit_cannot_steal_idle_eviction_ownership() {
    let store = seed();
    let initial = running(&store);
    store
        .apply_session_presentation_edge(
            "pk",
            initial.runtime_generation,
            1,
            PresentationState::Headless,
            10,
        )
        .unwrap();
    let reserved_at = 10 + HEADLESS_IDLE_TIMEOUT_SECS;
    let stopping = store
        .reserve_due_idle_eviction(
            "pk",
            initial.runtime_generation,
            initial.lifecycle_epoch,
            1,
            reserved_at,
        )
        .unwrap()
        .unwrap();
    assert_eq!(stopping.stopped_at, reserved_at);
    assert!(!store
        .mark_runtime_stopped_if_generation(
            "pk",
            initial.runtime_generation,
            StopReason::Crash,
            reserved_at + 1,
        )
        .unwrap());
    let stopped = store
        .finalize_runtime_stopped_if_epoch(
            "pk",
            initial.runtime_generation,
            stopping.lifecycle_epoch,
            StopReason::IdleEvicted,
            stopping.stopped_at,
        )
        .unwrap()
        .unwrap();
    assert_eq!(stopped.stop_reason, Some(StopReason::IdleEvicted));
    assert_eq!(stopped.stopped_at, reserved_at);
}
