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
    // Both permits are held by running jobs.
    for _ in 0..2 {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let started = started.clone();
        let job = crate::BlockingJob::new(move || {
            let _ = started.send(());
            let _ = held.recv();
        });
        assert!(engine.send(Command::Blocking(job)).is_ok());
        running.recv_timeout(wait)?;
        releases.push(release);
    }
    // A capture that reports when it is dropped: the refused job must release it now.
    struct Capture(std::sync::mpsc::Sender<&'static str>);
    impl Drop for Capture {
        fn drop(&mut self) {
            let _ = self.0.send("dropped");
        }
    }
    let (to, seen) = std::sync::mpsc::channel();
    let capture = Capture(to.clone());
    let queued = crate::BlockingJob::new(move || {
        let _ = capture.0.send("ran");
    });
    assert!(engine.send(Command::Blocking(queued)).is_ok());
    assert_eq!(seen.recv_timeout(wait)?, "dropped");
    // Once a running job ends, the lane admits again.
    releases[0].send(())?;
    let mut admitted = false;
    for _ in 0..200 {
        let (to, ran) = std::sync::mpsc::channel();
        let job = crate::BlockingJob::new(move || {
            let _ = to.send(());
        });
        assert!(engine.send(Command::Blocking(job)).is_ok());
        if ran.recv_timeout(std::time::Duration::from_millis(50)).is_ok() {
            admitted = true;
            break;
        }
    }
    assert!(admitted);
    drop((to, releases));
    engine.shutdown()
}
