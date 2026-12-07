//! The engine's bounded blocking lane for feature work (`Command::Blocking`).
use super::*;

#[test]
fn blocking_jobs_run_off_the_caller_thread_on_the_engine_runtime() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    let engine = Engine::start(config, Arc::new(|| ()))?;
    let (to, ran) = std::sync::mpsc::channel();
    let caller = std::thread::current().id();
    let job = crate::BlockingJob::new(move || {
        let _ = to.send(std::thread::current().id());
    });
    assert!(engine.send(Command::Blocking(job)).is_ok());
    let worker = ran.recv_timeout(std::time::Duration::from_secs(10))?;
    assert_ne!(worker, caller);
    engine.shutdown()
}

#[test]
fn a_saturated_blocking_lane_drops_queued_jobs_instead_of_holding_their_captures() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    let engine = Engine::start(config, Arc::new(|| ()))?;
    let wait = std::time::Duration::from_secs(10);
    let (started, running) = std::sync::mpsc::channel();
    let mut releases = Vec::new();
    // One job holds the lane's worker and a second waits for it: the lane is full.
    for n in 0..2 {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let started = started.clone();
        let job = crate::BlockingJob::new(move || {
            let _ = started.send(n);
            let _ = held.recv();
        });
        assert!(engine.send(Command::Blocking(job)).is_ok());
        releases.push(release);
    }
    assert_eq!(running.recv_timeout(wait)?, 0);
    // A capture that reports when it is dropped: a refused job must release it now. A panicking
    // destructor must not stop the engine, so the next refusal is still answered.
    struct Capture(std::sync::mpsc::Sender<&'static str>, bool);
    impl Drop for Capture {
        fn drop(&mut self) {
            let _ = self.0.send("dropped");
            assert!(!self.1, "capture destructor panicked");
        }
    }
    let (to, seen) = std::sync::mpsc::channel();
    for panics in [true, false] {
        let capture = Capture(to.clone(), panics);
        let queued = crate::BlockingJob::new(move || {
            let _ = capture.0.send("ran");
        });
        assert!(engine.send(Command::Blocking(queued)).is_ok());
        assert_eq!(seen.recv_timeout(wait)?, "dropped");
    }
    // Releasing the running job hands the worker to the waiting one; the finished job's lane
    // place was freed before its worker, so the lane admits again.
    releases[0].send(())?;
    assert_eq!(running.recv_timeout(wait)?, 1);
    let (ran_to, ran) = std::sync::mpsc::channel();
    let job = crate::BlockingJob::new(move || {
        let _ = ran_to.send(());
    });
    assert!(engine.send(Command::Blocking(job)).is_ok());
    releases[1].send(())?;
    ran.recv_timeout(wait)?;
    drop((to, releases));
    engine.shutdown()
}
