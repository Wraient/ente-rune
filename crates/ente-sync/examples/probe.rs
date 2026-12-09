//! Run with the test account env sourced; prints measurements, never credentials.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, bail};
use ente_sync::{AuthCommand, AuthOutcome, AuthTicket, Command, Config, Engine, Event, ThumbRequest, auth::AuthState};
use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

struct Probe {
    engine: Engine,
    wakes: mpsc::Receiver<()>,
    pending: VecDeque<Event>,
}
impl Probe {
    fn start(config: Config) -> Result<Self> {
        let (tx, wakes) = mpsc::channel();
        let engine = Engine::start(
            config,
            Arc::new(move || {
                let _ = tx.send(());
            }),
        )?;
        Ok(Self {
            engine,
            wakes,
            pending: VecDeque::new(),
        })
    }
    fn next(&mut self) -> Result<Event> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                if let Event::Error { operation, message } = event {
                    bail!("{operation}: {message}");
                }
                return Ok(event);
            }
            self.pending.extend(self.engine.drain_events());
            if self.pending.is_empty() {
                self.wakes
                    .recv_timeout(Duration::from_secs(120))
                    .context("engine timed out")?;
            }
        }
    }
}

/// The probe's whole environment, read once at startup. Login values are only used when the
/// saved session does not resume.
struct TestEnv {
    endpoint: Option<String>,
    email: Option<String>,
    password: Option<Zeroizing<String>>,
}
impl TestEnv {
    #[expect(clippy::disallowed_methods)] // reason: the probe's startup boundary reads the environment once
    fn read() -> Self {
        Self {
            endpoint: std::env::var("ENTE_TEST_ENDPOINT").ok(),
            email: std::env::var("ENTE_TEST_EMAIL").ok(),
            password: std::env::var("ENTE_TEST_PASSWORD").ok().map(Zeroizing::new),
        }
    }
}

fn main() -> Result<()> {
    let start = Instant::now();
    let mut env = TestEnv::read();
    let mut config = Config::standard()?;
    if let Some(endpoint) = env.endpoint.take() {
        config.endpoint = endpoint;
    }
    let mut probe = Probe::start(config.clone())?;
    let generation = probe.engine.worker_generation();
    let mut attempt = 0u64;
    let mut next_auth = |command: AuthCommand| {
        attempt += 1;
        Command::Auth {
            ticket: AuthTicket { generation, attempt },
            deadline: tokio::time::Instant::now() + Duration::from_secs(60),
            command,
        }
    };
    let mut password_submitted = false;
    loop {
        match probe.next()? {
            Event::AuthChanged(AuthState::SignedOut) => {
                let email = env.email.take().context("ENTE_TEST_EMAIL is required")?;
                probe.engine.send(next_auth(AuthCommand::LoginStart { email }))?;
            }
            Event::AuthResult { outcome, .. } => match outcome {
                AuthOutcome::Challenge(AuthState::Password) => {
                    if password_submitted {
                        bail!("password was already submitted once; refusing another attempt");
                    }
                    password_submitted = true;
                    let password = env.password.take().context("ENTE_TEST_PASSWORD is required")?;
                    probe.engine.send(next_auth(AuthCommand::Password(password)))?;
                }
                AuthOutcome::Challenge(AuthState::EmailCode) => bail!(
                    "EMAIL_OTP_REQUIRED: account requires an email verification code. Stopped without retries; no password attempt made."
                ),
                AuthOutcome::Challenge(AuthState::SecondFactor { totp, passkey_url }) => {
                    if totp {
                        bail!("TOTP_REQUIRED: account requires an authenticator code. Stopped without retries.");
                    }
                    if passkey_url.is_some() {
                        bail!(
                            "PASSKEY_REQUIRED: interactive browser verification is required. Stopped without retries."
                        );
                    }
                    bail!("unsupported second factor");
                }
                AuthOutcome::Failed { kind } => bail!("auth failed: {kind:?}"),
                AuthOutcome::SignedIn { .. } => {}
                other => bail!("unexpected auth outcome: {other:?}"),
            },
            Event::AuthChanged(AuthState::SignedIn { resumed, .. }) => {
                println!(
                    "authenticated: resumed={resumed}, elapsed_ms={}",
                    start.elapsed().as_millis()
                );
                break;
            }
            Event::SessionStorage(storage) => println!("session_storage: {storage:?}"),
            _ => (),
        }
    }
    let sync_start = Instant::now();
    probe.engine.send(Command::Sync { generation: 0 })?;
    loop {
        if let Event::SyncDone(counts) = probe.next()? {
            println!(
                "sync: collections={} files={} trash={} elapsed_ms={}",
                counts.collections,
                counts.files,
                counts.trash,
                sync_start.elapsed().as_millis()
            );
            break;
        }
    }
    probe.engine.send(Command::LoadTimeline { limit: 1000, offset: 0 })?;
    let files = loop {
        if let Event::Timeline(files) = probe.next()? {
            break files;
        }
    };
    let ids = files.iter().take(20).map(|f| f.id).collect::<Vec<_>>();
    if ids.len() != 20 {
        probe.engine.shutdown()?;
        let mut resumed = Probe::start(config.clone())?;
        loop {
            match resumed.next()? {
                Event::AuthChanged(AuthState::SignedIn { resumed: true, .. }) => {
                    println!("restart: resumed without login");
                    break;
                }
                Event::AuthChanged(AuthState::SignedOut) => bail!("session did not resume"),
                _ => (),
            }
        }
        resumed.engine.send(Command::Sync { generation: 0 })?;
        loop {
            if let Event::SyncDone(counts) = resumed.next()? {
                println!(
                    "restart sync: collections={} files={} trash={}",
                    counts.collections, counts.files, counts.trash
                );
                break;
            }
        }
        resumed.engine.shutdown()?;
        bail!("need 20 visible photos for acceptance; found {}", ids.len());
    }
    let thumbs_start = Instant::now();
    let thumbs = probe.engine.handle().thumb_owner();
    probe.engine.send(Command::RequestThumbnails {
        requests: ids.iter().map(|&id| ThumbRequest { id, token: 0 }).collect(),
        priority: 1,
        generation: 1,
        owner: thumbs,
    })?;
    let mut got = HashSet::new();
    let mut sizes = Vec::new();
    let mut latencies = Vec::new();
    let mut failed = Vec::new();
    // Every request ends in ThumbnailReady or ThumbnailFailed; a failure is counted, never waited on.
    while got.len() + failed.len() < ids.len() {
        let event = probe.next()?;
        if let Event::ThumbnailFailed { id, message, .. } = &event {
            println!("thumbnail_failed: id={id} reason={message}");
            failed.push(*id);
        }
        if let Event::ThumbnailReady { id, jpeg, .. } = event {
            let image = image::load_from_memory(&jpeg).context("thumbnail image decode failed")?;
            println!(
                "thumbnail: bytes={} dimensions={}x{}",
                jpeg.len(),
                image.width(),
                image.height()
            );
            got.insert(id);
            sizes.push(jpeg.len());
            latencies.push(thumbs_start.elapsed().as_millis());
        }
    }
    if !failed.is_empty() {
        bail!("{} of {} thumbnails failed", failed.len(), ids.len());
    }
    sizes.sort_unstable();
    // Latency from the batch request until each thumbnail arrived (8 run concurrently).
    latencies.sort_unstable();
    println!(
        "thumbnails: decoded={} bytes min/median/max={}/{}/{} total_bytes={} \
         latency_ms min/median/max={}/{}/{} elapsed_ms={}",
        got.len(),
        sizes[0],
        sizes[sizes.len() / 2],
        sizes[sizes.len() - 1],
        sizes.iter().sum::<usize>(),
        latencies[0],
        latencies[latencies.len() / 2],
        latencies[latencies.len() - 1],
        thumbs_start.elapsed().as_millis()
    );
    probe.engine.shutdown()?;
    let mut probe = Probe::start(config.clone())?;
    loop {
        match probe.next()? {
            Event::AuthChanged(AuthState::SignedIn { resumed: true, .. }) => {
                println!("restart: resumed without login");
                break;
            }
            Event::AuthChanged(AuthState::SignedOut) => bail!("session did not resume"),
            _ => (),
        }
    }
    // Cache reuse is verified after restart, with no login or sync command. Every
    // requested thumbnail must already be on disk; the engine serves an existing
    // cache file without network access, and the delivered bytes must match it.
    let owner_dir = owner_cache_dir(&config.cache_dir)?;
    let on_disk = got
        .iter()
        .map(|id| Ok((*id, std::fs::read(owner_dir.join(format!("{id}.jpg")))?)))
        .collect::<Result<std::collections::HashMap<_, _>>>()
        .context("thumbnail missing from disk cache after restart")?;
    let restart_start = Instant::now();
    probe.engine.send(Command::RequestThumbnails {
        requests: got.iter().map(|&id| ThumbRequest { id, token: 0 }).collect(),
        priority: 1,
        generation: 2,
        owner: thumbs,
    })?;
    let mut cached = HashSet::new();
    while cached.len() < on_disk.len() {
        let event = probe.next()?;
        if let Event::ThumbnailFailed { id, message, .. } = &event {
            bail!("thumbnail {id} failed after restart: {message}");
        }
        if let Event::ThumbnailReady { id, jpeg, .. } = event {
            if on_disk.get(&id) != Some(&jpeg) {
                bail!("thumbnail {id} was not served from the disk cache");
            }
            image::load_from_memory(&jpeg)?;
            cached.insert(id);
        }
    }
    println!(
        "restart: disk-cache thumbnails decoded={} elapsed_ms={}",
        cached.len(),
        restart_start.elapsed().as_millis()
    );
    let file = files
        .iter()
        .find(|f| {
            f.kind == "image"
                && ["jpg", "jpeg", "png", "webp"]
                    .iter()
                    .any(|ext| f.title.to_ascii_lowercase().ends_with(ext))
        })
        .or_else(|| files.iter().find(|f| f.kind == "image"))
        .context("no image available for full-size check")?;
    probe
        .engine
        .send(Command::Viewer(ente_sync::viewer::ViewerCommand::Fetch {
            ticket: ente_sync::ViewerTicket {
                generation: probe.engine.worker_generation(),
                attempt: 1,
                file_id: file.id,
            },
            deadline: tokio::time::Instant::now() + Duration::from_secs(120),
            reservation: None,
        }))?;
    let full_start = Instant::now();
    loop {
        match probe.next()? {
            // A failed download must fail fast with its typed reason, so a failing
            // probe reports the failure instead of the 120 s engine timeout (#131).
            Event::Viewer(reply) => {
                match reply.take().context("retired viewer reply")? {
                    ente_sync::ViewerAnswer::Fetched(lease) => {
                        let path = lease.path().to_path_buf();
                        let bytes = std::fs::read(&path)?;
                        let image = image::load_from_memory(&bytes).context("full-size image decode failed")?;
                        println!(
                            "full_file: bytes={} dimensions={}x{} elapsed_ms={}",
                            bytes.len(),
                            image.width(),
                            image.height(),
                            full_start.elapsed().as_millis()
                        );
                        // Full-resolution plaintext is only a viewer staging file, remove after verification.
                        std::fs::remove_file(&path)?;
                        drop(lease);
                        break;
                    }
                    ente_sync::ViewerAnswer::Failed(failure) => {
                        bail!("full-size fetch failed: {failure:?}")
                    }
                    ente_sync::ViewerAnswer::Decoded(_) => {
                        bail!("unexpected decode answer for a fetch ticket")
                    }
                }
            }
            Event::ViewerProgress { .. } => {}
            // A background sync can interleave its own events while the fetch runs;
            // only the fetch ticket's answer ends the wait.
            _ => {}
        }
    }
    probe.engine.shutdown()?;
    println!(
        "complete: elapsed_ms={}; persisted session and thumbnail cache retained for later slices",
        start.elapsed().as_millis()
    );
    Ok(())
}

/// The signed-in owner's cache directory. The cache root must hold only it and the lock file:
/// thumbnails from the older flat layout and other owners' directories are removed on resume.
fn owner_cache_dir(root: &std::path::Path) -> Result<std::path::PathBuf> {
    let mut owners = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "engine.lock" {
            continue;
        }
        if !(entry.file_type()?.is_dir() && name.to_string_lossy().starts_with("owner-")) {
            bail!("unexpected entry left in the cache root: {}", name.to_string_lossy());
        }
        owners.push(entry.path());
    }
    match <[_; 1]>::try_from(owners) {
        Ok([dir]) => {
            println!("cache: one owner directory, nothing else in the cache root");
            Ok(dir)
        }
        Err(owners) => bail!("expected one owner cache directory, found {}", owners.len()),
    }
}
