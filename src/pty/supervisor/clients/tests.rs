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
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();

    // Drain the healthy client concurrently while the stalled peer never reads.
    let healthy_reader = std::thread::spawn(move || {
        let mut received = Vec::new();
        healthy.read_to_end(&mut received).unwrap();
        received
    });

    // Flood enough chunks to fill the stalled peer's kernel buffer + bounded
    // channel while giving the healthy reader thread time to drain.
    let big = vec![b'x'; 8192];
    let start = Instant::now();
    for i in 0..1200 {
        fanout(&clients, &big);
        if i % 16 == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "fanout should not block on a stalled peer"
    );
    fanout(&clients, b"SENTINEL");
    close_and_drain(&clients, Duration::from_secs(1));

    let received = healthy_reader.join().unwrap();
    assert!(
        received.ends_with(b"SENTINEL"),
        "healthy client should still receive final sentinel"
    );
}
