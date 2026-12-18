use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

fn attach(clients: &Clients) -> UnixStream {
    let (supervisor, peer) = UnixStream::pair().unwrap();
    let reader = BufReader::new(supervisor);
    attach_client(
        reader,
        Arc::new(Mutex::new(Box::new(Vec::<u8>::new()))),
        clients,
        &Arc::new(Mutex::new(VecDeque::new())),
    )
    .unwrap();
    peer
}

fn clients() -> Clients {
    new_with_callback(Arc::new(|_| {}))
}

fn clients_with_changes() -> (Clients, Arc<Mutex<Vec<PresentationSnapshot>>>) {
    let changes = Arc::new(Mutex::new(Vec::new()));
    let captured = changes.clone();
    let clients = new_with_callback(Arc::new(move |presentation| {
        captured.lock().unwrap().push(presentation);
    }));
    (clients, changes)
}

fn wait_for(clients: &Clients, attached_clients: u64, attachment_epoch: u64) {
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        let current = snapshot(clients);
        if current.attached_clients == attached_clients
            && current.attachment_epoch == attachment_epoch
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let current = snapshot(clients);
    assert_eq!(current.attached_clients, attached_clients);
    assert_eq!(current.attachment_epoch, attachment_epoch);
}

#[test]
fn attach_and_detach_advance_the_epoch() {
    let (clients, changes) = clients_with_changes();
    let initial = snapshot(&clients);
    assert_eq!(initial.attached_clients, 0);
    assert_eq!(initial.attachment_epoch, 0);

    let peer = attach(&clients);
    let attached = snapshot(&clients);
    assert_eq!(attached.attached_clients, 1);
    assert_eq!(attached.attachment_epoch, 1);

    drop(peer);
    wait_for(&clients, 0, 2);
    let changes = changes.lock().unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(
        (changes[0].attached_clients, changes[0].attachment_epoch),
        (1, 1)
    );
    assert_eq!(
        (changes[1].attached_clients, changes[1].attachment_epoch),
        (0, 2)
    );
}

#[test]
fn fanout_pruning_emits_a_detach_edge() {
    let (clients, changes) = clients_with_changes();
    let peer = attach(&clients);
    peer.shutdown(std::net::Shutdown::Both).unwrap();

    fanout(&clients, b"output");

    wait_for(&clients, 0, 2);
    assert_eq!(
        changes.lock().unwrap().last().copied(),
        Some(snapshot(&clients))
    );
}

#[test]
fn conditional_kill_is_fenced_by_client_count_and_epoch() {
    let clients = clients();
    let kills = AtomicUsize::new(0);
    let killed = kill_if_headless(&clients, 0, |_| {
        kills.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
    .unwrap();
    assert!(matches!(killed, ConditionalKillOutcome::Killed { .. }));

    let peer = attach(&clients);
    let changed = kill_if_headless(&clients, 0, |_| {
        kills.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
    .unwrap();
    assert!(matches!(
        changed,
        ConditionalKillOutcome::PresentationChanged { .. }
    ));
    assert_eq!(kills.load(Ordering::SeqCst), 1);

    drop(peer);
    wait_for(&clients, 0, 2);
    let stale = kill_if_headless(&clients, 1, |_| {
        kills.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
    .unwrap();
    assert!(matches!(
        stale,
        ConditionalKillOutcome::PresentationChanged { .. }
    ));
    assert_eq!(kills.load(Ordering::SeqCst), 1);

    let current = kill_if_headless(&clients, 2, |_| {
        kills.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
    .unwrap();
    assert!(matches!(current, ConditionalKillOutcome::Killed { .. }));
    assert_eq!(kills.load(Ordering::SeqCst), 2);
}

#[test]
fn close_and_drain_flushes_final_output_before_returning() {
    let clients = clients();
    let mut peer = attach(&clients);
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();

    fanout(&clients, b"final failure footer\n");
    let captured = snapshot(&clients);
    assert_eq!(captured.attached_clients, 1);

    close_and_drain(&clients, Duration::from_secs(1));

    let mut received = Vec::new();
    peer.read_to_end(&mut received).unwrap();
    assert_eq!(received, b"final failure footer\n");
}

#[test]
fn stalled_client_does_not_block_healthy_client_fanout() {
    let clients = clients();
    let _stalled = attach(&clients);
    let mut healthy = attach(&clients);
    healthy
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();

    // Drain the healthy client concurrently and track its progress so we pace
    // to the healthy reader deterministically without flaky sleeps.
    let healthy_bytes = Arc::new(AtomicUsize::new(0));
    let healthy_bytes_reader = healthy_bytes.clone();
    let healthy_reader = std::thread::spawn(move || {
        let mut received = Vec::new();
        let mut buf = [0_u8; 32 * 1024];
        loop {
            match healthy.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    received.extend_from_slice(&buf[..n]);
                    healthy_bytes_reader.fetch_add(n, Ordering::Release);
                }
                Err(err) => panic!("healthy reader failed: {err}"),
            }
        }
        received
    });

    // Push past the stalled peer's kernel buffer + 4 MiB queue limit while
    // keeping the healthy reader comfortably within its buffer.
    let chunk = vec![b'x'; 64 * 1024];
    let mut sent = 0usize;
    let start = Instant::now();
    while snapshot(&clients).attached_clients > 1 {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "stalled client was not evicted in time"
        );
        fanout(&clients, &chunk);
        sent += chunk.len();
        // Wait until healthy has drained within 1 MiB of sent so it is never
        // evicted regardless of CPU scheduling load.
        let pace_deadline = Instant::now() + Duration::from_secs(2);
        while sent.saturating_sub(healthy_bytes.load(Ordering::Acquire)) > 1024 * 1024 {
            assert!(Instant::now() < pace_deadline, "healthy reader stalled");
            std::thread::yield_now();
        }
    }
    assert_eq!(snapshot(&clients).attached_clients, 1);

    fanout(&clients, b"SENTINEL");
    let drain_start = Instant::now();
    close_and_drain(&clients, Duration::from_secs(2));
    assert!(
        drain_start.elapsed() < Duration::from_millis(500),
        "evicted stalled client's writer thread should unblock promptly on shutdown"
    );

    let received = healthy_reader.join().unwrap();
    assert!(
        received.ends_with(b"SENTINEL"),
        "healthy client should still receive final sentinel"
    );
}
