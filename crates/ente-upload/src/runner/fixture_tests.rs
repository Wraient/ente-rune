//! Labelled fakes for the upload runner. No test here touches the real service,
//! credentials, the filesystem or a runtime; every seam is in-memory.
use super::*;
use crate::{Header, Key};
use ente_core::{
    b64,
    crypto::{Nonce, SecretString, SecretVec, secretbox, stream},
};
use std::{
    collections::{HashMap, VecDeque},
    io::{Cursor, Read, Write},
    ops::Deref,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};

pub(crate) const METADATA_JSON: &[u8] = br#"{"title":"fixture","fileType":1}"#;
pub(crate) const PUBLIC_JSON: &[u8] = br#"{"uploaderName":"tester"}"#;
pub(crate) const THUMB_JPEG: &[u8] = b"fixture-thumb-jpeg";

pub(crate) struct FakeSource {
    data: Mutex<HashMap<u64, (Vec<u8>, SourceStamp)>>,
    opens: AtomicUsize,
    panic: AtomicBool,
    change_at: Mutex<Option<usize>>,
}

impl FakeSource {
    fn new(id: u64, data: &[u8]) -> Self {
        let mut map = HashMap::new();
        map.insert(
            id,
            (
                data.to_vec(),
                SourceStamp {
                    size: data.len() as u64,
                    modified_ms: 1,
                },
            ),
        );
        Self {
            data: Mutex::new(map),
            opens: AtomicUsize::new(0),
            panic: AtomicBool::new(false),
            change_at: Mutex::new(None),
        }
    }

    pub(crate) fn add(&self, id: u64, data: Vec<u8>) {
        let stamp = SourceStamp {
            size: data.len() as u64,
            modified_ms: 1,
        };
        self.data.lock().unwrap().insert(id, (data, stamp));
    }

    pub(crate) fn set_panic(&self, panic: bool) {
        self.panic.store(panic, Ordering::SeqCst);
    }

    pub(crate) fn change_at(&self, open: usize) {
        *self.change_at.lock().unwrap() = Some(open);
    }

    /// Replace the bytes while keeping the reported size and timestamp.
    pub(crate) fn replace_same_stamp(&self, id: u64, data: &[u8]) {
        let mut map = self.data.lock().unwrap();
        let (current, stamp) = map.get_mut(&id).expect("source");
        assert_eq!(current.len(), data.len(), "same-size replacement");
        *current = data.to_vec();
        let _ = stamp;
    }
}

impl Source for FakeSource {
    fn open(&self, source: SourceId) -> Result<OpenedSource, SourceError> {
        let index = self.opens.fetch_add(1, Ordering::SeqCst);
        if self.panic.load(Ordering::SeqCst) {
            panic!("fake source panic");
        }
        let (data, mut stamp) = {
            let mut map = self.data.lock().unwrap();
            let (data, stamp) = map.get_mut(&source.get()).ok_or(SourceError::Missing)?;
            (data.clone(), *stamp)
        };
        if self.change_at.lock().unwrap().is_some_and(|at| index >= at) {
            stamp.modified_ms += 1;
        }
        Ok(OpenedSource {
            reader: Box::new(Cursor::new(data)),
            stamp,
        })
    }
}

pub(crate) struct FakeSpool {
    bodies: Mutex<HashMap<SpoolId, Vec<u8>>>,
    writes: AtomicUsize,
    discards: Mutex<Vec<SpoolId>>,
    log: Arc<Mutex<Vec<&'static str>>>,
}

impl FakeSpool {
    fn new(log: Arc<Mutex<Vec<&'static str>>>) -> Self {
        Self {
            bodies: Mutex::new(HashMap::new()),
            writes: AtomicUsize::new(0),
            discards: Mutex::new(Vec::new()),
            log,
        }
    }

    pub(crate) fn body_count(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }

    pub(crate) fn writes(&self) -> usize {
        self.writes.load(Ordering::SeqCst)
    }

    pub(crate) fn discards(&self) -> Vec<SpoolId> {
        self.discards.lock().unwrap().clone()
    }
}

impl Spool for FakeSpool {
    fn write_body(
        &self,
        id: SpoolId,
        write: &mut dyn FnMut(&mut dyn Write) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        let mut body = Vec::new();
        write(&mut body)?;
        // Only a successful callback publishes; an Err or panic drops the temp Vec.
        self.bodies.lock().unwrap().insert(id, body);
        Ok(())
    }

    fn open_body(&self, id: SpoolId) -> std::io::Result<Box<dyn Read + Send>> {
        let body = self
            .bodies
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "spool missing"))?;
        Ok(Box::new(Cursor::new(body)))
    }

    fn discard(&self, id: SpoolId) -> std::io::Result<()> {
        self.bodies.lock().unwrap().remove(&id);
        self.discards.lock().unwrap().push(id);
        self.log.lock().unwrap().push("spool-discard");
        Ok(())
    }
}

pub(crate) struct PutGate {
    started: mpsc::Sender<()>,
    release: Mutex<Option<mpsc::Receiver<()>>>,
    log: Arc<Mutex<Vec<&'static str>>>,
}

impl PutGate {
    pub(crate) fn new(
        started: mpsc::Sender<()>,
        release: Mutex<Option<mpsc::Receiver<()>>>,
        log: Arc<Mutex<Vec<&'static str>>>,
    ) -> Self {
        Self { started, release, log }
    }

    fn wait(&self) {
        let _ = self.started.send(());
        if let Some(release) = self.release.lock().unwrap().take() {
            let _ = release.recv();
        }
        self.log.lock().unwrap().push("put-gate-release");
    }
}

#[derive(Default)]
pub(crate) struct TransportState {
    pub(crate) upload_url_calls: usize,
    pub(crate) upload_url_md5s: Vec<Option<String>>,
    pub(crate) uploads: Vec<(String, u64, Vec<u8>)>,
    pub(crate) put_results: VecDeque<Result<(), TransportError>>,
    pub(crate) creates: Vec<CreateFileRequest>,
    pub(crate) create_results: VecDeque<Result<i64, TransportError>>,
    pub(crate) links: Vec<LinkRequest>,
    pub(crate) link_results: VecDeque<Result<(), TransportError>>,
    pub(crate) panic_on_create: bool,
    pub(crate) upload_url_error: Option<TransportError>,
    pub(crate) next_object: u64,
    pub(crate) next_file: i64,
}

pub(crate) struct FakeTransport {
    state: Mutex<TransportState>,
    log: Arc<Mutex<Vec<&'static str>>>,
    gate: Mutex<Option<Arc<PutGate>>>,
    create_gate: Mutex<Option<Arc<PutGate>>>,
}

impl FakeTransport {
    fn new(log: Arc<Mutex<Vec<&'static str>>>) -> Self {
        Self {
            state: Mutex::new(TransportState {
                next_file: 700,
                ..TransportState::default()
            }),
            log,
            gate: Mutex::new(None),
            create_gate: Mutex::new(None),
        }
    }

    pub(crate) fn configure(&self, change: impl FnOnce(&mut TransportState)) {
        change(&mut self.state.lock().unwrap());
    }

    pub(crate) fn state(&self) -> std::sync::MutexGuard<'_, TransportState> {
        self.state.lock().unwrap()
    }

    pub(crate) fn install_gate(&self, gate: Arc<PutGate>) {
        *self.gate.lock().unwrap() = Some(gate);
    }

    pub(crate) fn install_create_gate(&self, gate: Arc<PutGate>) {
        *self.create_gate.lock().unwrap() = Some(gate);
    }
}

impl Transport for FakeTransport {
    fn upload_url(&self, request: UploadUrlRequest) -> Result<UploadUrl, TransportError> {
        self.log.lock().unwrap().push("upload-url");
        let mut state = self.state.lock().unwrap();
        state.upload_url_calls += 1;
        if let Some(error) = state.upload_url_error {
            return Err(error);
        }
        state.next_object += 1;
        let n = state.next_object;
        assert!(request.content_length > 0);
        state
            .upload_url_md5s
            .push(request.content_md5.as_ref().map(|md5| md5.deref().to_owned()));
        Ok(UploadUrl {
            object_key: SecretString::new(format!("object-{n}")),
            url: SecretString::new(format!("https://upload.invalid/{n}")),
        })
    }

    fn put(&self, url: &str, length: u64, body: &mut dyn Read) -> Result<(), TransportError> {
        self.log.lock().unwrap().push("put-start");
        if let Some(gate) = self.gate.lock().unwrap().clone() {
            gate.wait();
        }
        let mut data = Vec::new();
        if body.take(length).read_to_end(&mut data).is_err() {
            self.log.lock().unwrap().push("put-error");
            return Err(TransportError::Transient);
        }
        let mut state = self.state.lock().unwrap();
        state.uploads.push((url.to_owned(), length, data));
        self.log.lock().unwrap().push("put-end");
        state.put_results.pop_front().unwrap_or(Ok(()))
    }

    fn create_file(&self, request: CreateFileRequest) -> Result<i64, TransportError> {
        self.log.lock().unwrap().push("create");
        let (panic, result) = {
            let mut state = self.state.lock().unwrap();
            state.creates.push(request);
            let panic = state.panic_on_create;
            (panic, state.create_results.pop_front())
        };
        if panic {
            panic!("fake create panic");
        }
        if let Some(gate) = self.create_gate.lock().unwrap().clone() {
            gate.wait();
        }
        match result {
            Some(result) => result,
            None => {
                let mut state = self.state.lock().unwrap();
                state.next_file += 1;
                Ok(state.next_file)
            }
        }
    }

    fn link_file(&self, request: LinkRequest) -> Result<(), TransportError> {
        self.log.lock().unwrap().push("link");
        let mut state = self.state.lock().unwrap();
        state.links.push(request);
        state.link_results.pop_front().unwrap_or(Ok(()))
    }
}

type ExpectedCommit = (i64, Option<String>, Option<i64>);

pub(crate) struct FakeStore {
    duplicate: Mutex<Option<DuplicateMatch>>,
    commit: Mutex<Option<i64>>,
    expected: Mutex<Option<ExpectedCommit>>,
    journal_failure: AtomicBool,
    journal: Mutex<Vec<bool>>,
    log: Arc<Mutex<Vec<&'static str>>>,
}

impl FakeStore {
    fn new(log: Arc<Mutex<Vec<&'static str>>>) -> Self {
        Self {
            duplicate: Mutex::new(None),
            commit: Mutex::new(None),
            expected: Mutex::new(None),
            journal_failure: AtomicBool::new(false),
            journal: Mutex::new(Vec::new()),
            log,
        }
    }

    pub(crate) fn set_duplicate(&self, duplicate: DuplicateMatch) {
        *self.duplicate.lock().unwrap() = Some(duplicate);
    }

    pub(crate) fn set_commit(&self, file_id: Option<i64>) {
        *self.commit.lock().unwrap() = file_id;
    }

    /// Independent expectation for the evidence a reconciliation query must carry.
    pub(crate) fn expect_commit(&self, collection: i64, object_key: Option<&str>, file_id: Option<i64>) {
        *self.expected.lock().unwrap() = Some((collection, object_key.map(str::to_owned), file_id));
    }

    pub(crate) fn fail_journal(&self, fail: bool) {
        self.journal_failure.store(fail, Ordering::SeqCst);
    }

    pub(crate) fn journal(&self) -> Vec<bool> {
        self.journal.lock().unwrap().clone()
    }
}

impl Store for FakeStore {
    fn find_duplicate(&self, _key: &DuplicateKey<'_>) -> Result<Option<DuplicateMatch>, StoreError> {
        Ok(self.duplicate.lock().unwrap().take())
    }

    fn find_commit(&self, evidence: &CommitEvidenceRecord) -> Result<Option<i64>, StoreError> {
        if let Some((collection, object_key, file_id)) = self.expected.lock().unwrap().clone() {
            assert_eq!(evidence.collection_id, collection);
            assert_eq!(evidence.object_key.as_deref(), object_key.as_deref());
            assert_eq!(evidence.file_id, file_id);
        }
        Ok(*self.commit.lock().unwrap())
    }

    fn journal(&self, entry: JournalEntry<'_>) -> Result<(), StoreError> {
        if self.journal_failure.load(Ordering::SeqCst) {
            return Err(StoreError::Transient);
        }
        match entry {
            JournalEntry::Committing { .. } => {
                self.log.lock().unwrap().push("journal-commit");
                self.journal.lock().unwrap().push(true);
            }
            JournalEntry::Settled { .. } => {
                self.log.lock().unwrap().push("journal-settled");
                self.journal.lock().unwrap().push(false);
            }
        }
        Ok(())
    }
}

pub(crate) struct FakeMetadata;
impl MetadataReader for FakeMetadata {
    fn read(&self, _input: MetadataInput<'_>) -> MetadataPayload {
        MetadataPayload {
            json: SecretVec::new(METADATA_JSON.to_vec()),
            public: Some(MagicPayload {
                version: 1,
                count: 1,
                json: SecretVec::new(PUBLIC_JSON.to_vec()),
            }),
        }
    }
}

pub(crate) struct FakeThumbnailer;
impl Thumbnailer for FakeThumbnailer {
    fn thumbnail(&self, _input: ThumbnailInput<'_>) -> Thumbnail {
        Thumbnail {
            jpeg: SecretVec::new(THUMB_JPEG.to_vec()),
            has_static: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct SinkQueue {
    inputs: Mutex<VecDeque<Input>>,
}

impl SinkQueue {
    pub(crate) fn next(&self) -> Option<Input> {
        self.inputs.lock().unwrap().pop_front()
    }
}

impl AnswerSink for SinkQueue {
    fn complete(&self, answer: Answer) {
        self.inputs.lock().unwrap().push_back(Input::Answer(Box::new(answer)));
    }

    fn progress(&self, progress: WorkProgress) {
        self.inputs.lock().unwrap().push_back(Input::Progress(progress));
    }

    fn wake(&self) {}
}

#[derive(Default)]
pub(crate) struct ManualSpawn {
    works: Mutex<VecDeque<Work>>,
}

impl ManualSpawn {
    pub(crate) fn next(&self) -> Option<Work> {
        self.works.lock().unwrap().pop_front()
    }

    pub(crate) fn run_next(&self) -> bool {
        self.next().is_some_and(|work| {
            work.run();
            true
        })
    }

    pub(crate) fn front_kind(&self) -> Option<WorkKind> {
        self.works.lock().unwrap().front().map(|work| work.kind)
    }
}

impl Spawn for ManualSpawn {
    fn spawn(&self, work: Work) {
        self.works.lock().unwrap().push_back(work);
    }
}

pub(crate) struct Harness {
    pub(crate) runner: Runner,
    pub(crate) spawn: Arc<ManualSpawn>,
    pub(crate) sink: Arc<SinkQueue>,
    pub(crate) source: Arc<FakeSource>,
    pub(crate) spool: Arc<FakeSpool>,
    pub(crate) transport: Arc<FakeTransport>,
    pub(crate) store: Arc<FakeStore>,
    pub(crate) log: Arc<Mutex<Vec<&'static str>>>,
}

impl Harness {
    pub(crate) fn new(data: &[u8]) -> Self {
        let log = Arc::new(Mutex::new(Vec::new()));
        let source = Arc::new(FakeSource::new(1, data));
        let spool = Arc::new(FakeSpool::new(Arc::clone(&log)));
        let transport = Arc::new(FakeTransport::new(Arc::clone(&log)));
        let store = Arc::new(FakeStore::new(Arc::clone(&log)));
        let sink = Arc::new(SinkQueue::default());
        let spawn = Arc::new(ManualSpawn::default());
        let seams = Arc::new(Seams {
            source: source.clone(),
            spool: spool.clone(),
            transport: transport.clone(),
            store: store.clone(),
            metadata: Arc::new(FakeMetadata),
            thumbnails: Arc::new(FakeThumbnailer),
        });
        let runner = Runner::new(sink.clone(), spawn.clone(), seams);
        Self {
            runner,
            spawn,
            sink,
            source,
            spool,
            transport,
            store,
            log,
        }
    }

    pub(crate) fn spec(&self, id: u64) -> JobSpec {
        JobSpec {
            job: JobId::new(id),
            source: SourceId::new(id),
            collection_id: 10,
            collection_key: Key::from_bytes([0x42; 32]),
            title: SecretString::new(format!("IMG_{id}.jpg")),
            kind: MediaKind::Image,
        }
    }

    pub(crate) fn add_source(&self, id: u64, data: &[u8]) {
        self.source.add(id, data.to_vec());
    }

    pub(crate) fn start(&mut self, id: u64) -> Vec<Event> {
        let spec = self.spec(id);
        self.runner.handle(Input::Command(Command::Start(spec)))
    }

    pub(crate) fn command(&mut self, command: Command) -> Vec<Event> {
        self.runner.handle(Input::Command(command))
    }

    pub(crate) fn drain_inputs(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        while let Some(input) = self.sink.next() {
            events.extend(self.runner.handle(input));
        }
        events
    }

    pub(crate) fn drive(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        for _ in 0..256 {
            let mut moved = false;
            while let Some(input) = self.sink.next() {
                events.extend(self.runner.handle(input));
                moved = true;
            }
            if self.spawn.run_next() {
                moved = true;
            }
            if !moved {
                break;
            }
        }
        events
    }

    pub(crate) fn start_and_drive(&mut self, id: u64) -> Vec<Event> {
        let mut events = self.start(id);
        events.extend(self.drive());
        events
    }

    pub(crate) fn log_pos(&self, tagged: &'static str) -> Option<usize> {
        self.log.lock().unwrap().iter().position(|entry| *entry == tagged)
    }
}

pub(crate) fn finished(events: &[Event]) -> Vec<Outcome> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Finished { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .collect()
}

pub(crate) fn failures(events: &[Event]) -> Vec<Failure> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Failed { reason, .. } => Some(*reason),
            _ => None,
        })
        .collect()
}

pub(crate) fn decode(header: &SecretString, data: &[u8], key: &Key) -> Vec<u8> {
    let header = Header::try_from_slice(&b64::decode(header.deref()).expect("header base64")).expect("header");
    stream::decrypt_file_data(data, &header, key).expect("ciphertext decrypts with descriptor key")
}

pub(crate) fn unwrap_file_key(create: &CreateFileRequest, collection_key: &Key) -> Key {
    let encrypted = b64::decode(create.encrypted_key.deref()).expect("encrypted key base64");
    let nonce =
        Nonce::try_from_slice(&b64::decode(create.key_nonce.deref()).expect("nonce base64")).expect("nonce length");
    let raw = secretbox::decrypt(&encrypted, &nonce, collection_key).expect("file key unwraps");
    Key::try_from_slice(&raw).expect("file key length")
}
