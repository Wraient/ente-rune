use super::*;
use std::time::Instant;

#[test]
fn worker_slot_admission_bounds_live_workers_until_drop() {
    let active = AtomicUsize::new(0);
    let s1 = acquire_slot(&active, 2, None).expect("slot 1");
    let s2 = acquire_slot(&active, 2, None).expect("slot 2");
    assert_eq!(
        acquire_slot(&active, 2, None).err(),
        Some(VideoError::Busy),
        "saturation is retryable, not corrupt"
    );
    assert_eq!(active.load(Ordering::Acquire), 2);
    drop(s1);
    let s3 = acquire_slot(&active, 2, None).expect("slot freed on drop");
    assert!(acquire_slot(&active, 2, None).is_err());
    drop((s2, s3));
    assert_eq!(active.load(Ordering::Acquire), 0);
}

#[test]
fn no_panic_turns_a_panic_into_the_fallback_error() {
    let corrupt = || VideoError::corrupt("decode worker panicked");
    assert_eq!(no_panic(|| Ok::<u8, VideoError>(7), corrupt), Ok(7));
    assert_eq!(
        no_panic(|| Err::<u8, _>(VideoError::Stopped), corrupt),
        Err(VideoError::Stopped)
    );
    let panicking = || -> Result<u8, VideoError> { panic!("injected worker panic") };
    assert_eq!(no_panic(panicking, corrupt), Err(corrupt()));
}

#[cfg(target_os = "linux")]
#[test]
fn unknown_or_unusable_fps_falls_back_to_a_40ms_frame_interval() {
    use crate::ffmpeg::frame_interval;
    for fps in [
        None,
        Some(0.0),
        Some(-25.0),
        Some(f64::NAN),
        Some(f64::INFINITY),
        Some(1e-300),
    ] {
        assert_eq!(frame_interval(fps), Duration::from_millis(40), "fps {fps:?}");
    }
    assert_eq!(frame_interval(Some(20.0)), Duration::from_millis(50));
    assert_eq!(
        frame_interval(Some(30_000.0 / 1001.0)),
        Duration::from_secs_f64(1001.0 / 30_000.0)
    );
}

#[test]
fn mailbox_flood_keeps_the_newest_commands_and_the_pause_flag_matches_the_tail() {
    let shared = Shared {
        mb: Mutex::new((VecDeque::new(), DecoderState::Paused, 0, false)),
        cv: Condvar::new(),
        obs: Condvar::new(),
        stop: Arc::new(AtomicBool::new(false)),
        pause: AtomicBool::new(true),
        vq: BoundedQueue::new(1, 1),
        aq: BoundedQueue::new(1, 1),
    };
    let control = VideoControl {
        shared: Arc::new(shared),
    };
    for i in 0..1001 {
        if i % 2 == 0 { control.play() } else { control.pause() }
    }
    let s = &control.shared;
    {
        let g = lock_unpoison(&s.mb);
        assert_eq!(g.0.len(), 64, "the mailbox stays bounded");
        // 1001 commands, newest 64 kept: indices 937..=1000, so the oldest kept is a Pause.
        assert_eq!(
            g.0.front(),
            Some(&DecoderEvent::Pause),
            "the oldest commands are dropped"
        );
        assert_eq!(g.0.back(), Some(&DecoderEvent::Play), "the newest command survives");
    }
    assert!(
        !s.pause.load(Ordering::Acquire),
        "the pause flag matches the tail command"
    );
    // No worker owns this mailbox; mark it exited so `stop()` (and drop) return at once.
    lock_unpoison(&s.mb).3 = true;
}

fn spawn_reader<T: QueuedItem + Send + 'static>(
    reader: QueueReader<T>,
    tx: mpsc::Sender<bool>,
) -> std::thread::JoinHandle<Result<(), mpsc::SendError<bool>>> {
    let pop = move || tx.send(reader.pop().is_none());
    std::thread::Builder::new()
        .name("exit-reader".into())
        .spawn(pop)
        .unwrap()
}

#[test]
fn worker_exit_finishes_both_queues_so_waiting_readers_wake() {
    let shared = Arc::new(Shared {
        mb: Mutex::new((VecDeque::new(), DecoderState::Decoding, 0, false)),
        cv: Condvar::new(),
        obs: Condvar::new(),
        stop: Arc::new(AtomicBool::new(false)),
        pause: AtomicBool::new(false),
        vq: BoundedQueue::new(1, 1),
        aq: BoundedQueue::new(1, 1),
    });
    let (tx, rx) = mpsc::channel();
    let readers = [
        spawn_reader(QueueReader(Arc::clone(&shared.vq)), tx.clone()),
        spawn_reader(QueueReader(Arc::clone(&shared.aq)), tx),
    ];
    // `pop` exposes no wait checkpoint; give both readers time to block, so a regression hangs them.
    std::thread::sleep(Duration::from_millis(50));
    let live = AtomicUsize::new(0);
    // A worker that unwinds past the machine (state still `Decoding`) drops its slot all the same.
    drop(acquire_slot(&live, 1, Some(Arc::clone(&shared))).expect("slot"));
    for _ in 0..2 {
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(true),
            "a reader stayed blocked"
        );
    }
    readers.into_iter().for_each(|r| r.join().unwrap().unwrap());
    assert!(lock_unpoison(&shared.mb).3, "the exit flag is still published");
}

#[test]
fn the_slot_is_free_before_the_exit_flag_is_published() {
    let shared = Arc::new(Shared {
        mb: Mutex::new((VecDeque::new(), DecoderState::Stopped, 0, false)),
        cv: Condvar::new(),
        obs: Condvar::new(),
        stop: Arc::new(AtomicBool::new(true)),
        pause: AtomicBool::new(false),
        vq: BoundedQueue::new(1, 1),
        aq: BoundedQueue::new(1, 1),
    });
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    let slot = acquire_slot(&LIVE, 1, Some(Arc::clone(&shared))).expect("slot");
    // Hold the mailbox lock, as `stop()` does while it waits for the exit flag.
    let guard = lock_unpoison(&shared.mb);
    let dropper = std::thread::Builder::new()
        .name("slot-dropper".into())
        .spawn(move || drop(slot))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while LIVE.load(Ordering::Acquire) != 0 {
        assert!(
            Instant::now() < deadline,
            "the slot is still held when the exit flag can be seen"
        );
        std::thread::yield_now();
    }
    assert!(!guard.3, "the exit flag is published after the slot is freed");
    drop(guard);
    dropper.join().unwrap();
    assert!(lock_unpoison(&shared.mb).3);
}
