use super::*;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn recv_with_timeout<T: Send + 'static>(
    label: &'static str,
    timeout: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    let h = match std::thread::Builder::new().name(label.into()).spawn(move || {
        let _ = tx.send(f());
    }) {
        Ok(h) => h,
        Err(e) => panic!("{label} spawn failed: {e}"),
    };
    let val = rx
        .recv_timeout(timeout)
        .unwrap_or_else(|e| panic!("{label} timed out after {timeout:?}: {e}"));
    if let Err(e) = h.join() {
        std::panic::resume_unwind(e);
    }
    val
}

#[derive(Debug, PartialEq, Eq)]
struct SizedItem {
    id: u32,
    bytes: usize,
}

impl QueuedItem for SizedItem {
    fn byte_len(&self) -> usize {
        self.bytes
    }
}

#[test]
fn entry_and_byte_caps_apply_backpressure_and_admit_an_oversized_item_alone() {
    let q = BoundedQueue::new(2, 100);
    let reader = QueueReader(Arc::clone(&q));
    let stop = AtomicBool::new(false);
    let pause = AtomicBool::new(false);

    q.push(SizedItem { id: 1, bytes: 60 }, &stop, &pause).unwrap();
    assert_eq!(reader.len(), 1);

    let q_prod = Arc::clone(&q);
    let (done_tx, done_rx) = mpsc::channel();
    let t = std::thread::Builder::new()
        .name("queue-test-producer".into())
        .spawn(move || {
            let stop2 = AtomicBool::new(false);
            let pause2 = AtomicBool::new(false);
            q_prod.push(SizedItem { id: 2, bytes: 60 }, &stop2, &pause2).unwrap();
            done_tx.send(()).unwrap();
        })
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    while lock_unpoison(&q.inner).waiters == 0 {
        assert!(Instant::now() < deadline, "producer never entered capacity wait");
        std::thread::yield_now();
    }
    assert_eq!(done_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    assert_eq!(reader.try_pop(), Some(SizedItem { id: 1, bytes: 60 }));
    done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    t.join().unwrap();

    assert_eq!(reader.try_pop(), Some(SizedItem { id: 2, bytes: 60 }));
    // An item above the byte budget (an 8K frame) is admitted into an empty queue...
    let q_big = Arc::clone(&q);
    let big = std::thread::Builder::new()
        .name("oversized-producer".into())
        .spawn(move || {
            let flags = (AtomicBool::new(false), AtomicBool::new(false));
            q_big.push(SizedItem { id: 3, bytes: 150 }, &flags.0, &flags.1)
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !big.is_finished() {
        assert!(
            Instant::now() < deadline,
            "an oversized item must not wait on an empty queue"
        );
        std::thread::yield_now();
    }
    assert_eq!(big.join().unwrap(), Ok(()));
    // ...and holds the queue alone: a later item waits until it is popped.
    let q_prod = Arc::clone(&q);
    let t = std::thread::Builder::new()
        .name("waiting-producer".into())
        .spawn(move || {
            let flags = (AtomicBool::new(false), AtomicBool::new(false));
            q_prod.push(SizedItem { id: 4, bytes: 1 }, &flags.0, &flags.1)
        })
        .unwrap();
    await_waiter(&q);
    assert_eq!(reader.len(), 1);
    assert_eq!(reader.try_pop(), Some(SizedItem { id: 3, bytes: 150 }));
    let pushed = recv_with_timeout("queue-test-oversized-join", Duration::from_secs(2), move || t.join());
    assert_eq!(pushed.unwrap(), Ok(()));
    assert_eq!(reader.try_pop(), Some(SizedItem { id: 4, bytes: 1 }));
}

/// Waits (bounded) until a producer thread is parked on `not_full`.
fn await_waiter<T: QueuedItem>(q: &BoundedQueue<T>) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while lock_unpoison(&q.inner).waiters == 0 {
        assert!(Instant::now() < deadline, "producer never entered capacity wait");
        std::thread::yield_now();
    }
}

#[test]
fn entry_cap_applies_backpressure_with_bytes_to_spare() {
    let q = BoundedQueue::new(2, 100);
    let reader = QueueReader(Arc::clone(&q));
    let (stop, pause) = (AtomicBool::new(false), AtomicBool::new(false));
    for id in 1..=2 {
        q.push(SizedItem { id, bytes: 10 }, &stop, &pause).unwrap();
    }
    let q_prod = Arc::clone(&q);
    let producer = std::thread::Builder::new()
        .name("queue-test-entry-producer".into())
        .spawn(move || {
            let (stop, pause) = (AtomicBool::new(false), AtomicBool::new(false));
            q_prod.push(SizedItem { id: 3, bytes: 10 }, &stop, &pause)
        })
        .unwrap();
    await_waiter(&q);
    assert_eq!(reader.len(), 2, "third item waits on the entry cap, not the byte cap");
    assert_eq!(reader.try_pop(), Some(SizedItem { id: 1, bytes: 10 }));
    let pushed = recv_with_timeout("queue-test-entry-join", Duration::from_secs(2), move || producer.join());
    assert_eq!(pushed.unwrap(), Ok(()));
    assert_eq!(reader.try_pop(), Some(SizedItem { id: 2, bytes: 10 }));
    assert_eq!(reader.try_pop(), Some(SizedItem { id: 3, bytes: 10 }));
}

#[test]
fn pause_wakes_a_waiting_producer_and_returns_its_item() {
    let q = BoundedQueue::new(1, 100);
    let reader = QueueReader(Arc::clone(&q));
    let stop = Arc::new(AtomicBool::new(false));
    let pause = Arc::new(AtomicBool::new(false));
    q.push(SizedItem { id: 1, bytes: 10 }, &stop, &pause).unwrap();
    let (q_prod, stop_p, pause_p) = (Arc::clone(&q), Arc::clone(&stop), Arc::clone(&pause));
    let producer = std::thread::Builder::new()
        .name("queue-test-paused-producer".into())
        .spawn(move || q_prod.push(SizedItem { id: 2, bytes: 10 }, &stop_p, &pause_p))
        .unwrap();
    await_waiter(&q);
    pause.store(true, Ordering::Release);
    q.wake_producers();
    let res = recv_with_timeout("queue-test-paused-join", Duration::from_secs(2), move || {
        producer.join()
    });
    assert_eq!(
        res.unwrap(),
        Err(PushInterrupted::Paused(SizedItem { id: 2, bytes: 10 }))
    );
    assert_eq!(reader.len(), 1, "pausing must not drop or pop the queued item");
    assert_eq!(reader.try_pop(), Some(SizedItem { id: 1, bytes: 10 }));
}

#[test]
fn pause_interrupt_returns_item_and_finish_ends_pop() {
    let q = BoundedQueue::new(1, 100);
    let reader = QueueReader(Arc::clone(&q));
    let stop = AtomicBool::new(false);
    let pause = AtomicBool::new(false);

    q.push(SizedItem { id: 1, bytes: 10 }, &stop, &pause).unwrap();

    pause.store(true, Ordering::Release);
    q.wake_producers();
    let q_paused = Arc::clone(&q);
    let res = recv_with_timeout("queue-test-paused-push", Duration::from_secs(2), move || {
        let flags = (AtomicBool::new(false), AtomicBool::new(true));
        q_paused.push(SizedItem { id: 2, bytes: 10 }, &flags.0, &flags.1)
    });
    assert_eq!(res, Err(PushInterrupted::Paused(SizedItem { id: 2, bytes: 10 })));

    assert_eq!(reader.try_pop(), Some(SizedItem { id: 1, bytes: 10 }));
    assert!(reader.is_empty());

    pause.store(false, Ordering::Release);
    q.push(SizedItem { id: 3, bytes: 10 }, &stop, &pause).unwrap();
    q.finish(false);
    let (first, second, reader) = recv_with_timeout("queue-test-pop", Duration::from_secs(2), move || {
        (reader.pop(), reader.pop(), reader)
    });
    assert_eq!(first, Some(SizedItem { id: 3, bytes: 10 }));
    assert_eq!(second, None);

    // Dropping the last reader unblocks further pushes instead of stalling producers.
    drop(reader);
    assert_eq!(q.push(SizedItem { id: 4, bytes: 10 }, &stop, &pause), Ok(()));
}

#[test]
fn dropping_the_reader_releases_a_waiting_producer() {
    let q = BoundedQueue::new(1, 100);
    let reader = QueueReader(Arc::clone(&q));
    let (stop, pause) = (AtomicBool::new(false), AtomicBool::new(false));
    q.push(SizedItem { id: 1, bytes: 10 }, &stop, &pause).unwrap();
    let q_prod = Arc::clone(&q);
    let producer = std::thread::Builder::new()
        .name("queue-test-orphaned-producer".into())
        .spawn(move || {
            let (stop, pause) = (AtomicBool::new(false), AtomicBool::new(false));
            q_prod.push(SizedItem { id: 2, bytes: 10 }, &stop, &pause)
        })
        .unwrap();
    await_waiter(&q);
    drop(reader);
    let res = recv_with_timeout("queue-test-orphaned-join", Duration::from_secs(2), move || {
        producer.join()
    });
    assert_eq!(
        res.unwrap(),
        Ok(()),
        "a closed queue discards the item and releases the producer"
    );
}
