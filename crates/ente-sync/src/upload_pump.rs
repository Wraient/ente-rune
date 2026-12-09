//! Upload pump: owns one `ente_upload::Runner` on the dedicated upload pool and
//! translates `UploadCommand`s into runner commands, runner events into
//! `UploadReply`s. Pump state changes only on the engine thread (the caller
//! drains worker answers); workers only run stages. Collection keys are
//! resolved per `Start` through the injected resolver and copied into job specs.
use crate::upload_runtime::{SinkMsg, SinkReceiver, UploadPool, channel_sink};
use crate::upload_source::{BasicMetadataReader, DiskSpool, FallbackThumbnailer, FileSource};
use crate::upload_store::UploadStore;
use crate::upload_transport::{CreateCollectionRequest, HttpTransport};
use crate::{
    CommitLookup, CreateAttempt, DuplicateSeeder, MAX_UPLOAD_FILES, SkipReason, UploadCommand, UploadFileInput,
    UploadRefusal, UploadReply, UploadSession, UploadStart,
};
use ente_core::crypto::{Key, SecretString, secretbox};
use ente_upload::{
    DuplicateKey, DuplicateMatch, Event as RunnerEvent, Failure, Input, JobId, JobSpec, MediaKind, Runner, Seams,
    SourceId, StoreError, TransportError,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, channel},
    },
};

/// Resolves the decrypted collection key for a `Start`, from the replica.
pub type CollectionKeyResolver = Arc<dyn Fn(i64) -> Option<Key> + Send + Sync>;

struct SessionRec {
    collection_id: i64,
    jobs: Vec<JobId>,
}

/// Mirror of one job's runner-side standing, for routing Retry/Dismiss without
/// asking the runner (which only answers through events).
#[derive(Clone, Copy, PartialEq, Eq)]
struct JobState {
    in_runner: bool,
    retryable: bool,
}

/// Outcome of one picker new-album creation, answered off-thread (the
/// blocking POST must not stall the engine loop that owns this pump).
struct CreateOutcome {
    attempt: CreateAttempt,
    collection: Result<(i64, Key), ()>,
}

pub struct UploadPump {
    user_id: i64,
    runner: Runner,
    rx: SinkReceiver,
    pool: Arc<UploadPool>,
    transport: Arc<HttpTransport>,
    master_key: Option<Key>,
    created_keys: HashMap<i64, Key>,
    create_tx: Sender<CreateOutcome>,
    create_rx: Receiver<CreateOutcome>,
    create_waker: Arc<dyn Fn() + Send + Sync>,
    create_in_flight: bool,
    source: Arc<FileSource>,
    store: Arc<UploadStore>,
    resolver: CollectionKeyResolver,
    sessions: HashMap<UploadSession, SessionRec>,
    job_session: HashMap<JobId, UploadSession>,
    inputs: HashMap<JobId, UploadFileInput>,
    job_source: HashMap<JobId, SourceId>,
    state: HashMap<JobId, JobState>,
    next_source: u64,
    closing: bool,
}

/// Construction inputs for [`UploadPump::new`]: endpoint/token for the HTTP
/// transport, journal + spool locations, the replica store for duplicate
/// seeding (absent in tests without a replica), and the collection-key resolver.
pub struct PumpConfig {
    pub user_id: i64,
    pub endpoint: String,
    pub token: SecretString,
    pub journal_path: PathBuf,
    pub spool_dir: PathBuf,
    pub replica: Option<Arc<Mutex<ente_store::Store>>>,
    pub resolver: CollectionKeyResolver,
    /// Master key for encrypting a created collection's key; `None` (tests
    /// without a session) keeps picker creation on its failure fallback.
    pub master_key: Option<Key>,
}

impl UploadPump {
    /// Builds the pump with production seams: HTTP transport to the endpoint,
    /// the journal store (lookup walks the server collection diff through the
    /// same transport), disk spool, minimal metadata/thumbnail adapters.
    pub fn new(config: PumpConfig, waker: Arc<dyn Fn() + Send + Sync>) -> Result<Self, TransportError> {
        let PumpConfig {
            user_id,
            endpoint,
            token,
            journal_path,
            spool_dir,
            replica,
            resolver,
            master_key,
        } = config;
        let transport = Arc::new(HttpTransport::new(&endpoint, token)?);
        let (create_tx, create_rx) = channel();
        let lookup_transport = transport.clone();
        let lookup: CommitLookup = Arc::new(move |evidence| {
            lookup_transport
                .committed_file(evidence)
                .map_err(|_| StoreError::Transient)
        });
        let store =
            Arc::new(UploadStore::with_lookup(journal_path, Some(lookup)).map_err(|_| TransportError::Transient)?);
        if let Some(replica) = replica {
            store.set_duplicate_seeder(Some(replica_seeder(replica, resolver.clone(), user_id)));
        }
        let source = Arc::new(FileSource::new());
        let seams = Arc::new(Seams {
            source: source.clone(),
            spool: Arc::new(DiskSpool::new(spool_dir)),
            transport: transport.clone(),
            store: store.clone(),
            metadata: Arc::new(BasicMetadataReader),
            thumbnails: Arc::new(FallbackThumbnailer),
        });
        let (sink, rx) = channel_sink(waker.clone());
        let pool = Arc::new(UploadPool::new(2));
        Ok(Self {
            user_id,
            runner: Runner::new(Arc::new(sink), pool.clone(), seams),
            rx,
            pool,
            transport,
            master_key,
            created_keys: HashMap::new(),
            create_tx,
            create_rx,
            create_waker: waker,
            create_in_flight: false,
            source,
            store,
            resolver,
            sessions: HashMap::new(),
            job_session: HashMap::new(),
            inputs: HashMap::new(),
            job_source: HashMap::new(),
            state: HashMap::new(),
            next_source: 1,
            closing: false,
        })
    }

    pub fn user_id(&self) -> i64 {
        self.user_id
    }

    /// The journal/duplicate store, for host duplicate seeding.
    pub fn store(&self) -> &Arc<UploadStore> {
        &self.store
    }

    pub fn quiescent(&self) -> bool {
        self.runner.quiescent()
    }

    pub fn handle_command(&mut self, command: UploadCommand, out: &mut Vec<UploadReply>) {
        match command {
            UploadCommand::Start(start) => self.on_start(start, out),
            UploadCommand::CreateCollection { attempt, name } => self.on_create_collection(attempt, name, out),
            UploadCommand::Cancel { session } => self.on_cancel(session, out),
            UploadCommand::Retry { session, job } => self.on_retry(session, job, out),
            UploadCommand::Dismiss { session } => self.on_dismiss(session, out),
        }
    }

    /// Creates the picker's new album on a side thread (secretbox + blocking
    /// POST /collections, `collection.ts:89-117`); the answer lands through
    /// [`Self::drain`] like every other reply. Without a master key (or once
    /// closing) creation keeps its terminal failure fallback. Errors collapse
    /// to `()`: the UI machine's only handle is that fallback, and a retry
    /// simply creates again.
    fn on_create_collection(&mut self, attempt: CreateAttempt, name: String, out: &mut Vec<UploadReply>) {
        let failed = |out: &mut Vec<UploadReply>| out.push(UploadReply::CollectionCreateFailed { attempt });
        if self.closing {
            return failed(out);
        }
        let Some(master_key) = self.master_key.as_ref() else {
            return failed(out);
        };
        if self.create_in_flight {
            // One picker creation at a time: a second command while the first
            // POST is airborne gets the failure fallback, never a second album.
            return failed(out);
        }
        self.create_in_flight = true;
        let master_key = Key::from_bytes(*master_key.as_bytes());
        let transport = self.transport.clone();
        let tx = self.create_tx.clone();
        let waker = self.create_waker.clone();
        let spawned = std::thread::Builder::new()
            .name("ente-upload-create".to_string())
            .spawn(move || {
                let collection = create_collection_remote(&transport, &master_key, &name);
                let _ = tx.send(CreateOutcome { attempt, collection });
                waker();
            });
        if spawned.is_err() {
            self.create_in_flight = false;
            failed(out);
        }
    }

    /// Feeds every queued worker answer/progress into the runner.
    pub fn drain(&mut self, out: &mut Vec<UploadReply>) {
        loop {
            match self.rx.try_recv() {
                Ok(SinkMsg::Answer(answer)) => {
                    let events = self.runner.handle(Input::Answer(answer));
                    self.map_events(events, out);
                }
                Ok(SinkMsg::Progress(progress)) => {
                    let events = self.runner.handle(Input::Progress(progress));
                    self.map_events(events, out);
                }
                Err(_) => break,
            }
        }
        while let Ok(outcome) = self.create_rx.try_recv() {
            self.create_in_flight = false;
            match outcome.collection {
                Ok((collection_id, key)) => {
                    // The replica learns this collection on the next sync; the
                    // upload that follows the create resolves its key here.
                    self.created_keys.insert(collection_id, key);
                    out.push(UploadReply::CollectionCreated {
                        attempt: outcome.attempt,
                        collection_id,
                    });
                }
                Err(()) => out.push(UploadReply::CollectionCreateFailed {
                    attempt: outcome.attempt,
                }),
            }
        }
    }

    /// Shutdown (sign-out/teardown): cancels every runner job, drains what is
    /// already queued, and closes the pool to new work.
    pub fn shutdown(&mut self, out: &mut Vec<UploadReply>) {
        if self.closing {
            return;
        }
        self.closing = true;
        let events = self.runner.handle(Input::Command(ente_upload::Command::Shutdown));
        self.map_events(events, out);
        self.drain(out);
        self.pool.close();
    }

    /// The replica resolver first; when it can supply the key the cached
    /// created key is retired (the replica copy is the same key after sync),
    /// which bounds the cache to collections no sync has reached yet. Before
    /// any sync the created key is the only source. Every lookup goes through
    /// here, including the refused-job restart path.
    fn collection_key(&mut self, collection_id: i64) -> Option<Key> {
        if let Some(key) = (self.resolver)(collection_id) {
            self.created_keys.remove(&collection_id);
            return Some(key);
        }
        self.created_keys
            .get(&collection_id)
            .map(|key| Key::from_bytes(*key.as_bytes()))
    }

    fn on_start(&mut self, start: UploadStart, out: &mut Vec<UploadReply>) {
        let UploadStart {
            session,
            collection_id,
            files,
        } = start;
        let refused = |out: &mut Vec<UploadReply>, reason: UploadRefusal| {
            out.push(UploadReply::Refused {
                session,
                job: None,
                reason,
            });
        };
        if self.closing || self.sessions.contains_key(&session) || files.is_empty() {
            return refused(out, UploadRefusal::Closed);
        }
        if files.len() > MAX_UPLOAD_FILES {
            return refused(out, UploadRefusal::TooManyFiles { count: files.len() });
        }
        let Some(key) = self.collection_key(collection_id) else {
            return refused(out, UploadRefusal::Closed);
        };
        let jobs: Vec<JobId> = files.iter().map(|file| file.job).collect();
        self.sessions.insert(session, SessionRec { collection_id, jobs });
        for file in files {
            if self.job_session.contains_key(&file.job) {
                out.push(UploadReply::Refused {
                    session,
                    job: Some(file.job),
                    reason: UploadRefusal::Closed,
                });
                continue;
            }
            self.start_file(session, collection_id, &key, &file, out);
        }
    }

    fn start_file(
        &mut self,
        session: UploadSession,
        collection_id: i64,
        key: &Key,
        file: &UploadFileInput,
        out: &mut Vec<UploadReply>,
    ) {
        let skipped = |out: &mut Vec<UploadReply>, reason: SkipReason| {
            out.push(UploadReply::Skipped {
                session,
                job: file.job,
                reason,
            });
        };
        // Title/kind come from the path alone (no I/O on the engine thread); the
        // runner's Read stage reports size/missing/stamp failures from its worker.
        let Some(title) = file.path.file_name().and_then(|name| name.to_str()) else {
            return skipped(out, SkipReason::Unsupported);
        };
        let Some(kind) = file.path.extension().and_then(|ext| ext.to_str()).and_then(media_kind) else {
            return skipped(out, SkipReason::Unsupported);
        };
        let source_id = SourceId::new(self.next_source);
        self.next_source = self.next_source.saturating_add(1).max(1);
        self.source.register(source_id, file.path.clone());
        self.job_session.insert(file.job, session);
        self.inputs.insert(file.job, file.clone());
        self.job_source.insert(file.job, source_id);
        self.set_state(file.job, true, false);
        let events = self.runner.handle(Input::Command(ente_upload::Command::Start(JobSpec {
            job: file.job,
            source: source_id,
            collection_id,
            collection_key: Key::from_bytes(*key.as_bytes()),
            title: SecretString::new(title.to_owned()),
            kind,
        })));
        self.map_events(events, out);
    }

    fn on_cancel(&mut self, session: UploadSession, out: &mut Vec<UploadReply>) {
        let Some(rec) = self.sessions.get(&session) else {
            out.push(UploadReply::Refused {
                session,
                job: None,
                reason: UploadRefusal::UnknownSession,
            });
            return;
        };
        for job in rec.jobs.clone() {
            if self.state.get(&job).is_some_and(|state| state.in_runner) {
                let events = self.runner.handle(Input::Command(ente_upload::Command::Cancel(job)));
                self.map_events(events, out);
            }
        }
    }

    fn on_retry(&mut self, session: UploadSession, job: Option<JobId>, out: &mut Vec<UploadReply>) {
        let Some(rec) = self.sessions.get(&session) else {
            out.push(UploadReply::Refused {
                session,
                job,
                reason: UploadRefusal::UnknownSession,
            });
            return;
        };
        let collection_id = rec.collection_id;
        let targets: Vec<JobId> = match job {
            Some(job) if rec.jobs.contains(&job) => vec![job],
            Some(job) => {
                out.push(UploadReply::Refused {
                    session,
                    job: Some(job),
                    reason: UploadRefusal::UnknownSession,
                });
                return;
            }
            None => rec
                .jobs
                .iter()
                .copied()
                .filter(|job| self.state.get(job).is_some_and(|state| state.retryable))
                .collect(),
        };
        for job in targets {
            let state = self.state.get(&job).copied();
            if state
                == Some(JobState {
                    in_runner: true,
                    retryable: true,
                })
            {
                let events = self.runner.handle(Input::Command(ente_upload::Command::Retry(job)));
                self.map_events(events, out);
            } else if state
                != Some(JobState {
                    in_runner: true,
                    retryable: false,
                })
                && state
                    != Some(JobState {
                        in_runner: false,
                        retryable: false,
                    })
                && let Some(input) = self.inputs.get(&job).cloned()
            {
                // Refused at admission (not in the runner): restart the single file.
                let Some(key) = self.collection_key(collection_id) else {
                    out.push(UploadReply::Refused {
                        session,
                        job: Some(job),
                        reason: UploadRefusal::Closed,
                    });
                    continue;
                };
                self.set_state(job, true, false);
                self.start_file(session, collection_id, &key, &input, out);
            }
        }
    }

    fn on_dismiss(&mut self, session: UploadSession, out: &mut Vec<UploadReply>) {
        let Some(rec) = self.sessions.remove(&session) else {
            out.push(UploadReply::Refused {
                session,
                job: None,
                reason: UploadRefusal::UnknownSession,
            });
            return;
        };
        // Cancel drives every retained job to a terminal state (the runner then
        // drops it and discards its bundle/spool); queued answers for the gone
        // session are dropped by the mapper. Forgetting the mirrors here is safe
        // because no later command can name this session's jobs again.
        for job in rec.jobs {
            if self.state.get(&job).is_some_and(|state| state.in_runner) {
                let events = self.runner.handle(Input::Command(ente_upload::Command::Cancel(job)));
                self.map_events(events, out);
            }
            self.job_session.remove(&job);
            self.inputs.remove(&job);
            if let Some(source_id) = self.job_source.remove(&job) {
                self.source.unregister(source_id);
            }
            self.state.remove(&job);
        }
    }

    /// Maps runner events to replies, tagging each with its session. Events for
    /// dismissed sessions (forgotten in `on_dismiss`) are dropped: their UI is gone.
    fn map_events(&mut self, events: Vec<RunnerEvent>, out: &mut Vec<UploadReply>) {
        for event in events {
            let job = match &event {
                RunnerEvent::Queued { job }
                | RunnerEvent::Progress { job, .. }
                | RunnerEvent::Finished { job, .. }
                | RunnerEvent::Failed { job, .. }
                | RunnerEvent::Cancelled { job }
                | RunnerEvent::Unresolved { job, .. }
                | RunnerEvent::Exhausted { job }
                | RunnerEvent::Refused { job, .. } => *job,
            };
            let Some(session) = self.job_session.get(&job).copied() else {
                continue;
            };
            match event {
                RunnerEvent::Queued { .. } => {}
                RunnerEvent::Progress { stage, done, total, .. } => out.push(UploadReply::Progress {
                    session,
                    job,
                    stage,
                    done,
                    total,
                }),
                RunnerEvent::Finished { outcome, .. } => {
                    self.set_state(job, false, false);
                    out.push(UploadReply::Finished { session, job, outcome });
                }
                RunnerEvent::Failed { reason, .. } => match reason {
                    Failure::Unsupported => {
                        self.set_state(job, true, false);
                        out.push(UploadReply::Skipped {
                            session,
                            job,
                            reason: SkipReason::Unsupported,
                        });
                    }
                    Failure::ZeroSize => {
                        self.set_state(job, true, false);
                        out.push(UploadReply::Skipped {
                            session,
                            job,
                            reason: SkipReason::ZeroSize,
                        });
                    }
                    other => {
                        self.set_state(job, true, true);
                        out.push(UploadReply::Failed {
                            session,
                            job,
                            reason: other,
                        });
                    }
                },
                RunnerEvent::Cancelled { .. } => {
                    self.set_state(job, false, false);
                    out.push(UploadReply::Cancelled { session, job });
                }
                RunnerEvent::Unresolved { reason, .. } => {
                    self.set_state(job, true, true);
                    out.push(UploadReply::Unresolved { session, job, reason });
                }
                RunnerEvent::Exhausted { .. } => {
                    self.set_state(job, false, false);
                    out.push(UploadReply::Exhausted { session, job });
                }
                // Every runner refusal is retryable at the UI: re-Starting the
                // single file is the pump's retry path for jobs not in the runner.
                RunnerEvent::Refused { .. } => {
                    self.set_state(job, false, true);
                    out.push(UploadReply::Refused {
                        session,
                        job: Some(job),
                        reason: UploadRefusal::Closed,
                    });
                }
            }
        }
    }

    fn set_state(&mut self, job: JobId, in_runner: bool, retryable: bool) {
        self.state.insert(job, JobState { in_runner, retryable });
    }
}

/// Bound on replica files scanned by one duplicate seeding lookup.
const MAX_SEED_SCAN: usize = 100_000;

/// Replica duplicate seeder: finds already-synced files with the same title,
/// media kind and dedupe hash by decrypting candidate envelopes under their
/// collection keys — the identity the official `areFilesSame` compares
/// (`upload-service.ts:1017-1027` at `82415edd`: title + fileType + hash).
/// Runs on the upload worker (inside the dedupe stage), never the engine loop.
fn replica_seeder(
    replica: Arc<Mutex<ente_store::Store>>,
    resolver: CollectionKeyResolver,
    user_id: i64,
) -> DuplicateSeeder {
    Arc::new(move |key: &DuplicateKey<'_>| {
        let kind_name = match key.kind {
            MediaKind::Image => "image",
            MediaKind::Video => "video",
        };
        let mut offset = 0usize;
        let mut scanned = 0usize;
        loop {
            let page = {
                let store = replica.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                store.timeline(256, offset).ok()?
            };
            if page.is_empty() || scanned > MAX_SEED_SCAN {
                return None;
            }
            scanned += page.len();
            for file in &page {
                // Replica title is the edited-or-original name; the exact
                // metadata title is compared after decryption below.
                if file.title != key.title || file.kind != kind_name {
                    continue;
                }
                let memberships = {
                    let store = replica.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    store.file_memberships(file.id).ok()?
                };
                for (collection_id, remote_json) in memberships {
                    let Some(collection_key) = resolver(collection_id) else {
                        continue;
                    };
                    let Ok(remote) = serde_json::from_str::<ente_photos::files::RemoteFile>(&remote_json) else {
                        continue;
                    };
                    let Ok((file_key, documents)) = ente_photos::files::decrypt(&remote, &collection_key) else {
                        continue;
                    };
                    let title = serde_json::from_slice::<serde_json::Value>(&documents.original)
                        .ok()
                        .and_then(|value| {
                            value
                                .get("title")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned)
                        });
                    if title.as_deref() != Some(key.title) {
                        continue;
                    }
                    let Ok(info) = ente_photos::files::interpret(&remote, &file_key, &documents, user_id) else {
                        continue;
                    };
                    if info.hash.as_deref() == Some(key.hash.as_str()) {
                        return Some(DuplicateMatch {
                            file_id: file.id,
                            collection_id,
                            key: Some(Key::from_bytes(*file_key.as_bytes())),
                        });
                    }
                }
            }
            offset += page.len();
        }
    })
}

/// The create itself, on the side thread: a fresh collection key, the key
/// secretboxed under the master key, the name secretboxed under the new key
/// (`collection.ts:89-105` — `encryptBox` is libsodium secretbox, the vendored
/// `ente_core::crypto::secretbox`), then `POST /collections`.
fn create_collection_remote(transport: &HttpTransport, master_key: &Key, name: &str) -> Result<(i64, Key), ()> {
    let key = Key::generate();
    let encrypted_key = secretbox::encrypt(key.as_bytes(), master_key);
    let encrypted_name = secretbox::encrypt(name.as_bytes(), &key);
    let id = transport
        .create_collection(&CreateCollectionRequest {
            encrypted_key: encrypted_key.encrypted_data,
            key_nonce: encrypted_key.nonce.as_bytes().to_vec(),
            encrypted_name: encrypted_name.encrypted_data,
            name_nonce: encrypted_name.nonce.as_bytes().to_vec(),
        })
        .map_err(|_| ())?;
    Ok((id, key))
}

/// Extension-based media identity. Content sniffing belongs to the media slice;
/// an unknown extension is ineligible here rather than guessed.
fn media_kind(ext: &str) -> Option<MediaKind> {
    const IMAGE: &[&str] = &[
        "jpg", "jpeg", "png", "gif", "webp", "bmp", "heic", "heif", "avif", "tif", "tiff", "ico",
    ];
    const VIDEO: &[&str] = &["mp4", "mov", "mkv", "avi", "webm", "m4v", "3gp", "mpg", "mpeg", "wmv"];
    let lower = ext.to_ascii_lowercase();
    if IMAGE.contains(&lower.as_str()) {
        Some(MediaKind::Image)
    } else if VIDEO.contains(&lower.as_str()) {
        Some(MediaKind::Video)
    } else {
        None
    }
}
