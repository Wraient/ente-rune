use super::*;

use std::cell::RefCell;
use std::io::Cursor;
use std::rc::Rc;

use ente_core::crypto::stream::{Encryptor, decrypt_file_data, encrypt_file};

const CHUNK: usize = ENCRYPTION_CHUNK_SIZE;
const CT: usize = DECRYPTION_CHUNK_SIZE;

fn test_key(seed: u8) -> Key {
    Key::from_bytes([seed; 32])
}

/// Encrypt a body exactly as an Ente upload does: full 4 MiB chunks, the final chunk tagged
/// FINAL (including a full-size final chunk and the empty file's single 17-byte chunk).
fn encrypt(plaintext: &[u8], key: &Key) -> (Header, Vec<u8>) {
    let mut ciphertext = Vec::new();
    let header = encrypt_file(&mut Cursor::new(plaintext), &mut ciphertext, key).unwrap();
    (header, ciphertext)
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i.wrapping_mul(37).wrapping_add(11) % 251) as u8)
        .collect()
}

fn open(key: &Key, header: Header, ciphertext: Vec<u8>) -> RandomAccessDecryptor<VecSource> {
    RandomAccessDecryptor::new(key, header, VecSource::new(ciphertext)).expect("layout is valid")
}

fn read_all<S: ChunkSource>(reader: &mut RandomAccessDecryptor<S>) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    reader.read_to_end(&mut out)?;
    Ok(out)
}

fn stream_failure(error: &io::Error) -> &StreamError {
    stream_error(error).expect("io error carries the typed stream error")
}

struct VecSource {
    data: Vec<u8>,
}

impl VecSource {
    fn new(data: Vec<u8>) -> Self {
        Self { data }
    }
}

impl ChunkSource for VecSource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), SourceError> {
        let start = offset as usize;
        buf.copy_from_slice(&self.data[start..start + buf.len()]);
        Ok(())
    }
}

/// Records every `(offset, len)` the reader asks for.
struct RecordingSource {
    data: Vec<u8>,
    reads: Rc<RefCell<Vec<(u64, usize)>>>,
}

impl ChunkSource for RecordingSource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), SourceError> {
        self.reads.borrow_mut().push((offset, buf.len()));
        let start = offset as usize;
        buf.copy_from_slice(&self.data[start..start + buf.len()]);
        Ok(())
    }
}

/// Fails exactly one matching `(offset, len)` read with `Unavailable`, then serves normally,
/// recording every read even when it fails.
struct FlakySource {
    data: Vec<u8>,
    fail: Option<(u64, usize)>,
    reads: Rc<RefCell<Vec<(u64, usize)>>>,
}

impl ChunkSource for FlakySource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), SourceError> {
        self.reads.borrow_mut().push((offset, buf.len()));
        if self.fail == Some((offset, buf.len())) {
            self.fail = None;
            return Err(SourceError::Unavailable);
        }
        let start = offset as usize;
        buf.copy_from_slice(&self.data[start..start + buf.len()]);
        Ok(())
    }
}

/// Corrupts one byte of the first read matching `(offset, len)`, then serves honest bytes.
struct LieOnceSource {
    data: Vec<u8>,
    lie: Option<(u64, usize)>,
}

impl ChunkSource for LieOnceSource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), SourceError> {
        let start = offset as usize;
        buf.copy_from_slice(&self.data[start..start + buf.len()]);
        if self.lie == Some((offset, buf.len())) {
            self.lie = None;
            buf[0] ^= 0x80;
        }
        Ok(())
    }
}

/// Corrupts one byte of the first matching read, then serves honest bytes, recording every read.
struct LyingReadSource {
    data: Vec<u8>,
    lie: Option<(u64, usize)>,
    reads: Rc<RefCell<Vec<(u64, usize)>>>,
}

impl ChunkSource for LyingReadSource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), SourceError> {
        self.reads.borrow_mut().push((offset, buf.len()));
        let start = offset as usize;
        buf.copy_from_slice(&self.data[start..start + buf.len()]);
        if self.lie == Some((offset, buf.len())) {
            self.lie = None;
            buf[0] ^= 0x01;
        }
        Ok(())
    }
}

#[test]
fn round_trips_every_layout_size_and_matches_the_sequential_decryptor() {
    for &size in &[0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 517] {
        let key = test_key(7);
        let plaintext = pattern(size);
        let (header, ciphertext) = encrypt(&plaintext, &key);

        let mut decryptor = open(&key, header, ciphertext.clone());
        assert_eq!(decryptor.plaintext_len(), size as u64, "size {size}");
        assert_eq!(decryptor.ciphertext_len(), ciphertext.len() as u64);
        assert_eq!(read_all(&mut decryptor).unwrap(), plaintext, "size {size}");

        // The vendored sequential path is the independent byte-for-byte oracle.
        let sequential = decrypt_file_data(&ciphertext, &header, &key).unwrap();
        assert_eq!(sequential, plaintext, "sequential divergence at size {size}");
    }
}

#[test]
fn seeks_forward_backward_and_randomly_match_the_plaintext() {
    let key = test_key(11);
    let plaintext = pattern(3 * CHUNK + 517);
    let (header, ciphertext) = encrypt(&plaintext, &key);
    let mut decryptor = open(&key, header, ciphertext);

    for index in (0..4).rev() {
        let start = index * CHUNK;
        let end = (start + CHUNK).min(plaintext.len());
        assert_eq!(decryptor.seek(SeekFrom::Start(start as u64)).unwrap(), start as u64);
        let mut buf = vec![0u8; end - start];
        decryptor.read_exact(&mut buf).unwrap();
        assert_eq!(buf, &plaintext[start..end], "reverse chunk {index}");
    }

    // One read spanning a chunk boundary returns the contiguous plaintext.
    let crossing_start = 2 * CHUNK - 1_000;
    assert_eq!(
        decryptor.seek(SeekFrom::Start(crossing_start as u64)).unwrap(),
        crossing_start as u64
    );
    let mut crossing = vec![0u8; 200_000];
    decryptor.read_exact(&mut crossing).unwrap();
    assert_eq!(crossing, &plaintext[crossing_start..crossing_start + 200_000]);

    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..64 {
        let position = (next() % plaintext.len() as u64) as usize;
        let len = (next() % 200_000 + 1) as usize;
        let end = (position + len).min(plaintext.len());
        assert_eq!(
            decryptor.seek(SeekFrom::Start(position as u64)).unwrap(),
            position as u64
        );
        let mut buf = vec![0u8; end - position];
        decryptor.read_exact(&mut buf).unwrap();
        assert_eq!(buf, &plaintext[position..end], "random offset {position}");
    }
}

#[test]
fn the_nonce_table_reads_only_tags_and_macs_of_earlier_chunks() {
    let key = test_key(13);
    let plaintext = pattern(3 * CHUNK + 517);
    let (header, ciphertext) = encrypt(&plaintext, &key);
    let reads = Rc::new(RefCell::new(Vec::new()));
    let source = RecordingSource {
        data: ciphertext,
        reads: Rc::clone(&reads),
    };
    let mut decryptor = RandomAccessDecryptor::new(&key, header, source).unwrap();

    decryptor.seek(SeekFrom::Start(2 * CHUNK as u64)).unwrap();
    decryptor.read_exact(&mut [0u8; 1]).unwrap();

    let reads = reads.borrow();
    assert_eq!(
        *reads,
        vec![
            (0, 1),                                   // chunk 0 tag byte
            ((CT - MAC_BYTES) as u64, MAC_BYTES),     // chunk 0 MAC
            (CT as u64, 1),                           // chunk 1 tag byte
            ((2 * CT - MAC_BYTES) as u64, MAC_BYTES), // chunk 1 MAC
            (2 * CT as u64, CT),                      // the requested chunk, whole
        ],
        "seeking to chunk 2 must not read the earlier chunks' bodies"
    );
}

#[test]
fn a_tampered_mac_byte_fails_the_chunk_and_the_nonce_chain_it_feeds() {
    let key = test_key(17);
    let plaintext = pattern(CHUNK + 10);

    // The first 8 bytes of a chunk's MAC feed the next chunk's nonce (`update_state` XORs only
    // the reduced MAC), so tampering there fails chunk 0 and chunk 1.
    let (header, mut ciphertext) = encrypt(&plaintext, &key);
    ciphertext[CT - MAC_BYTES] ^= 0x80;

    let mut decryptor = open(&key, header, ciphertext);
    let mut byte = [0u8; 1];
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::Authentication { index: 0 }
    ));
    assert_eq!(byte, [0], "no plaintext may be copied on failure");

    decryptor.seek(SeekFrom::Start(CHUNK as u64)).unwrap();
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(
        matches!(stream_failure(&error), StreamError::Authentication { index: 1 }),
        "chunk 1's nonce mixes in chunk 0's first 8 MAC bytes"
    );

    // The last 8 MAC bytes are outside the nonce: chunk 0 fails, chunk 1 still authenticates.
    let (header, mut ciphertext) = encrypt(&plaintext, &key);
    ciphertext[CT - 1] ^= 0x80;
    let mut decryptor = open(&key, header, ciphertext);
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::Authentication { index: 0 }
    ));
    decryptor.seek(SeekFrom::Start(CHUNK as u64)).unwrap();
    let mut tail = vec![0u8; 10];
    decryptor.read_exact(&mut tail).unwrap();
    assert_eq!(tail, &plaintext[CHUNK..]);
}

#[test]
fn a_tampered_ciphertext_byte_fails_only_its_chunk() {
    let key = test_key(19);
    let plaintext = pattern(CHUNK + 10);
    let (header, mut ciphertext) = encrypt(&plaintext, &key);
    ciphertext[CT / 2] ^= 0x01;

    let mut decryptor = open(&key, header, ciphertext);
    let mut byte = [0u8; 1];
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::Authentication { index: 0 }
    ));

    // Later nonces depend on chunk 0's MAC bytes, which are unchanged.
    decryptor.seek(SeekFrom::Start(CHUNK as u64)).unwrap();
    let mut tail = vec![0u8; 10];
    decryptor.read_exact(&mut tail).unwrap();
    assert_eq!(tail, &plaintext[CHUNK..]);
}

#[test]
fn a_tampered_header_byte_fails_authentication() {
    let key = test_key(23);
    let plaintext = pattern(1_000);
    let (header, ciphertext) = encrypt(&plaintext, &key);

    for offset in [0, 16] {
        let mut bytes = *header.as_bytes();
        bytes[offset] ^= 0x01;
        let mut decryptor =
            RandomAccessDecryptor::new(&key, Header::from_bytes(bytes), VecSource::new(ciphertext.clone())).unwrap();
        let error = read_all(&mut decryptor).unwrap_err();
        assert!(
            matches!(stream_failure(&error), StreamError::Authentication { index: 0 }),
            "header byte {offset}"
        );
    }
}

#[test]
fn an_earlier_final_tag_is_rejected_before_any_plaintext() {
    let key = test_key(29);
    let mut encryptor = Encryptor::new(&key);
    let header = *encryptor.header();
    let mut ciphertext = encryptor.push(&pattern(CHUNK), true).unwrap();
    ciphertext.extend(encryptor.push(&pattern(10), true).unwrap());

    let mut decryptor = open(&key, header, ciphertext.clone());
    let mut byte = [0u8; 1];
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(matches!(stream_failure(&error), StreamError::EarlyFinal { index: 0 }));

    // Seeking straight to the later chunk must reject the earlier FINAL while building its
    // nonce: the earlier chunk is authenticated, then its tag decides the error.
    let mut decryptor = open(&key, header, ciphertext);
    decryptor.seek(SeekFrom::Start(CHUNK as u64)).unwrap();
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(matches!(stream_failure(&error), StreamError::EarlyFinal { index: 0 }));
}

#[test]
fn a_corrupt_prefix_tag_is_reported_as_authentication_on_a_cold_later_read() {
    let key = test_key(79);
    let plaintext = pattern(CHUNK + 10);
    let (header, mut ciphertext) = encrypt(&plaintext, &key);
    ciphertext[0] ^= 0x01; // MESSAGE (0) becomes PUSH (1) before the MAC is checked

    let mut decryptor = open(&key, header, ciphertext);
    decryptor.seek(SeekFrom::Start(CHUNK as u64)).unwrap();
    let error = decryptor.read(&mut [0u8; 1]).unwrap_err();
    assert!(
        matches!(stream_failure(&error), StreamError::Authentication { index: 0 }),
        "an unauthenticated prefix tag must not masquerade as a structural tag error"
    );
}

#[test]
fn a_missing_final_tag_is_rejected() {
    let key = test_key(31);
    let mut encryptor = Encryptor::new(&key);
    let header = *encryptor.header();
    let ciphertext = encryptor.push(&pattern(100), false).unwrap();

    let mut decryptor = open(&key, header, ciphertext);
    let mut byte = [0u8; 1];
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(matches!(stream_failure(&error), StreamError::MissingFinal));
    assert_eq!(byte, [0], "no plaintext may be copied on failure");
}

#[test]
fn truncation_at_a_chunk_boundary_reports_a_missing_final_tag() {
    let key = test_key(37);
    let plaintext = pattern(CHUNK + 10);
    let (header, ciphertext) = encrypt(&plaintext, &key);
    let truncated = ciphertext[..CT].to_vec();

    let mut decryptor = open(&key, header, truncated);
    let mut byte = [0u8; 1];
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(
        matches!(stream_failure(&error), StreamError::MissingFinal),
        "the surviving full chunk still carries MESSAGE"
    );
}

#[test]
fn truncation_inside_a_chunk_fails_authentication() {
    let key = test_key(41);
    let plaintext = pattern(1_000);
    let (header, mut ciphertext) = encrypt(&plaintext, &key);
    ciphertext.truncate(ciphertext.len() - 5);

    let mut decryptor = open(&key, header, ciphertext);
    let error = read_all(&mut decryptor).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::Authentication { index: 0 }
    ));
}

#[test]
fn a_body_shorter_than_one_chunk_is_rejected() {
    let key = test_key(43);
    for len in [0, 1, ABYTES - 1] {
        let ciphertext = vec![0u8; len];
        let result = RandomAccessDecryptor::new(&test_key(43), Header::from_bytes([0; 24]), VecSource::new(ciphertext));
        assert!(
            matches!(result, Err(StreamError::InvalidLayout { length }) if length == len as u64),
            "len {len}"
        );
    }

    // A 16-byte remainder cannot be a chunk: tag + MAC is 17 bytes.
    let (header, mut ciphertext) = encrypt(&pattern(CHUNK + 100), &key);
    ciphertext.truncate(CT + 16);
    let result = RandomAccessDecryptor::new(&test_key(43), header, VecSource::new(ciphertext));
    assert!(matches!(result, Err(StreamError::InvalidLayout { .. })));
}

#[test]
fn the_empty_file_is_one_empty_final_chunk() {
    let key = test_key(47);
    let (header, ciphertext) = encrypt(&[], &key);
    assert_eq!(ciphertext.len(), ABYTES);

    let mut decryptor = open(&key, header, ciphertext.clone());
    assert_eq!(read_all(&mut decryptor).unwrap(), Vec::<u8>::new());

    // EOF authenticates the only chunk even though it has no plaintext: a tampered MAC fails
    // the read instead of looking like a clean empty file.
    let mut tampered = ciphertext;
    tampered[ABYTES - 1] ^= 0x01;
    let mut decryptor = open(&key, header, tampered);
    let error = decryptor.read(&mut [0u8; 1]).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::Authentication { index: 0 }
    ));
}

#[test]
fn an_unavailable_chunk_read_is_retryable_without_losing_state() {
    let key = test_key(53);
    let plaintext = pattern(CHUNK + 10);
    let (header, ciphertext) = encrypt(&plaintext, &key);
    let tail_len = ciphertext.len() - CT;
    let source = FlakySource {
        data: ciphertext,
        fail: Some((CT as u64, tail_len)),
        reads: Rc::new(RefCell::new(Vec::new())),
    };
    let mut decryptor = RandomAccessDecryptor::new(&key, header, source).unwrap();

    decryptor.seek(SeekFrom::Start(CHUNK as u64)).unwrap();
    let mut out = [0xa5u8; 10];
    let error = decryptor.read(&mut out).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::Source(SourceError::Unavailable)
    ));
    assert!(stream_failure(&error).is_retryable());
    assert_eq!(out, [0xa5u8; 10], "a failed read returns no bytes");

    // The retry succeeds from the same position.
    assert_eq!(decryptor.read(&mut out).unwrap(), 10);
    assert_eq!(out, &plaintext[CHUNK..]);
}

#[test]
fn an_unavailable_nonce_table_read_is_retryable() {
    let key = test_key(59);
    let plaintext = pattern(2 * CHUNK + 10);
    let (header, ciphertext) = encrypt(&plaintext, &key);
    let tail_len = ciphertext.len() - 2 * CT;
    let reads = Rc::new(RefCell::new(Vec::new()));
    let source = FlakySource {
        data: ciphertext,
        fail: Some(((2 * CT - MAC_BYTES) as u64, MAC_BYTES)),
        reads: Rc::clone(&reads),
    };
    let mut decryptor = RandomAccessDecryptor::new(&key, header, source).unwrap();

    decryptor.seek(SeekFrom::Start(2 * CHUNK as u64)).unwrap();
    let mut out = [0u8; 10];
    let error = decryptor.read(&mut out).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::Source(SourceError::Unavailable)
    ));

    // The table did not advance past the failed MAC read; the retry reads that MAC again and then
    // serves chunk 2, without re-reading chunk 0's metadata or body.
    reads.borrow_mut().clear();
    assert_eq!(decryptor.read(&mut out).unwrap(), 10);
    assert_eq!(out, &plaintext[2 * CHUNK..]);
    assert_eq!(
        *reads.borrow(),
        vec![
            (CT as u64, 1),
            ((2 * CT - MAC_BYTES) as u64, MAC_BYTES),
            (2 * CT as u64, tail_len),
        ],
        "the retry must resume at chunk 1's metadata"
    );
}

#[test]
fn a_source_that_lies_once_about_a_prefix_mac_heals_the_nonce_chain_on_retry() {
    let key = test_key(89);
    let plaintext = pattern(2 * CHUNK + 10);
    let (header, ciphertext) = encrypt(&plaintext, &key);
    // Chunk 0's stored MAC seeds chunk 1's nonce. The first read of it is wrong, as a torn write
    // or a range reported before its bytes were durable would be; the source is honest afterwards.
    let source = LieOnceSource {
        data: ciphertext,
        lie: Some(((CT - MAC_BYTES) as u64, MAC_BYTES)),
    };
    let mut decryptor = RandomAccessDecryptor::new(&key, header, source).unwrap();

    decryptor.seek(SeekFrom::Start(CHUNK as u64)).unwrap();
    let mut out = [0xa5u8; 10];
    let error = decryptor.read(&mut out).unwrap_err();
    assert!(
        matches!(stream_failure(&error), StreamError::Authentication { index: 1 }),
        "the wrong prefix MAC poisons chunk 1's nonce"
    );
    assert_eq!(out, [0xa5u8; 10], "a failed read returns no bytes");

    // The nonce entries derived from the wrong MAC were dropped, so this retry re-reads the
    // now-honest MAC and heals instead of failing chunk 1 forever.
    assert_eq!(decryptor.read(&mut out).unwrap(), 10);
    assert_eq!(out, &plaintext[CHUNK..CHUNK + 10]);

    // Chunk 2 reuses the rebuilt table and reads correctly too.
    decryptor.seek(SeekFrom::Start(2 * CHUNK as u64)).unwrap();
    assert_eq!(decryptor.read(&mut out).unwrap(), 10);
    assert_eq!(out, &plaintext[2 * CHUNK..2 * CHUNK + 10]);
}

#[test]
fn a_prefix_tag_that_changes_between_reads_reports_source_changed() {
    let key = test_key(97);
    let plaintext = pattern(CHUNK + 10);
    let (header, ciphertext) = encrypt(&plaintext, &key);
    let source = LyingReadSource {
        data: ciphertext,
        lie: Some((0, 1)),
        reads: Rc::new(RefCell::new(Vec::new())),
    };
    let mut decryptor = RandomAccessDecryptor::new(&key, header, source).unwrap();

    decryptor.seek(SeekFrom::Start(CHUNK as u64)).unwrap();
    let mut out = [0xa5u8; 10];
    let error = decryptor.read(&mut out).unwrap_err();
    assert!(
        matches!(stream_failure(&error), StreamError::SourceChanged { index: 0 }),
        "the authenticated re-read disagrees with the earlier tag byte"
    );
    assert!(!stream_failure(&error).is_retryable());
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(out, [0xa5u8; 10], "a failed read returns no bytes");

    // A retry re-inspects the now-honest tag byte and serves chunk 1.
    assert_eq!(decryptor.read(&mut out).unwrap(), 10);
    assert_eq!(out, &plaintext[CHUNK..CHUNK + 10]);
}

#[test]
fn a_changed_prefix_tag_keeps_the_cached_chunk() {
    let key = test_key(101);
    let plaintext = pattern(3 * CHUNK + 10);
    let (header, ciphertext) = encrypt(&plaintext, &key);
    let reads = Rc::new(RefCell::new(Vec::new()));
    let source = LyingReadSource {
        data: ciphertext,
        // The 1-byte tag read of chunk 1 lies once; the whole-chunk re-read is honest.
        lie: Some((CT as u64, 1)),
        reads: Rc::clone(&reads),
    };
    let mut decryptor = RandomAccessDecryptor::new(&key, header, source).unwrap();

    // Cache chunk 0.
    let mut out = [0u8; 10];
    assert_eq!(decryptor.read(&mut out).unwrap(), 10);
    assert_eq!(out, &plaintext[..10]);
    assert_eq!(decryptor.cached.as_ref().map(|cached| cached.index), Some(0));

    // Reading chunk 2 cold re-reads chunk 1's tag and reports the changed source; verifying the
    // prefix chunk must not evict the cached chunk 0.
    decryptor.seek(SeekFrom::Start(2 * CHUNK as u64)).unwrap();
    let error = decryptor.read(&mut out).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::SourceChanged { index: 1 }
    ));
    assert_eq!(decryptor.cached.as_ref().map(|cached| cached.index), Some(0));

    // Seeking back serves chunk 0 from the cache without another chunk-0 body read.
    reads.borrow_mut().clear();
    decryptor.seek(SeekFrom::Start(0)).unwrap();
    assert_eq!(decryptor.read(&mut out).unwrap(), 10);
    assert_eq!(out, &plaintext[..10]);
    assert_eq!(
        *reads.borrow(),
        Vec::new(),
        "the failed prefix check must not evict the cached chunk"
    );
}

#[test]
fn a_terminal_source_error_is_not_advertised_as_a_retryable_io_kind() {
    struct TerminalSource {
        calls: usize,
        kind: io::ErrorKind,
        data: Vec<u8>,
    }

    impl ChunkSource for TerminalSource {
        fn len(&self) -> u64 {
            self.data.len() as u64
        }

        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), SourceError> {
            self.calls += 1;
            if self.calls <= 3 {
                return Err(SourceError::Io(io::Error::from(self.kind)));
            }
            let start = offset as usize;
            buf.copy_from_slice(&self.data[start..start + buf.len()]);
            Ok(())
        }
    }

    let key = test_key(83);
    let plaintext = pattern(100);
    let (header, ciphertext) = encrypt(&plaintext, &key);

    // `read_to_end` retries `Interrupted`, and kind-based callers wait on `WouldBlock`; a terminal
    // source error must use neither outer kind.
    for kind in [io::ErrorKind::Interrupted, io::ErrorKind::WouldBlock] {
        let source = TerminalSource {
            calls: 0,
            kind,
            data: ciphertext.clone(),
        };
        let mut decryptor = RandomAccessDecryptor::new(&key, header, source).unwrap();
        let error = read_all(&mut decryptor).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other, "{kind:?}");
        assert!(
            matches!(
                stream_error(&error),
                Some(StreamError::Source(SourceError::Io(inner))) if inner.kind() == kind
            ),
            "{kind:?}"
        );
    }
}

#[test]
fn a_body_above_the_nonce_table_budget_is_rejected() {
    struct ClaimedLenSource(u64);

    impl ChunkSource for ClaimedLenSource {
        fn len(&self) -> u64 {
            self.0
        }

        fn read_at(&mut self, _offset: u64, _buf: &mut [u8]) -> Result<(), SourceError> {
            unreachable!("construction performs no source I/O");
        }
    }

    let chunk_bytes = DECRYPTION_CHUNK_SIZE as u64;
    let at_limit = MAX_CHUNKS * chunk_bytes;
    assert!(
        RandomAccessDecryptor::new(&test_key(103), Header::from_bytes([0; 24]), ClaimedLenSource(at_limit),).is_ok(),
        "a body at the nonce-table budget is accepted"
    );

    let over = at_limit + chunk_bytes;
    let result = RandomAccessDecryptor::new(&test_key(103), Header::from_bytes([0; 24]), ClaimedLenSource(over));
    assert!(matches!(result, Err(StreamError::BodyTooLarge { length }) if length == over));
}

#[test]
fn push_and_rekey_tags_are_rejected() {
    use crypto_secretstream::Tag;

    let key = test_key(61);
    let (header, ciphertext) = crafted(&key, &[(pattern(CHUNK), Tag::Push), (pattern(10), Tag::Final)]);
    let mut decryptor = open(&key, header, ciphertext.clone());
    let mut byte = [0u8; 1];
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::UnsupportedTag { index: 0, tag: 1 }
    ));

    // Building chunk 1's nonce also rejects the PUSH on chunk 0.
    let mut decryptor = open(&key, header, ciphertext);
    decryptor.seek(SeekFrom::Start(CHUNK as u64)).unwrap();
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::UnsupportedTag { index: 0, tag: 1 }
    ));

    let (header, ciphertext) = crafted(&key, &[(pattern(10), Tag::Rekey)]);
    let mut decryptor = open(&key, header, ciphertext);
    let error = decryptor.read(&mut byte).unwrap_err();
    assert!(matches!(
        stream_failure(&error),
        StreamError::UnsupportedTag { index: 0, tag: 2 }
    ));
}

/// Encrypt chunks with explicit secretstream tags (Ente itself only emits MESSAGE/FINAL).
fn crafted(key: &Key, chunks: &[(Vec<u8>, crypto_secretstream::Tag)]) -> (Header, Vec<u8>) {
    let upstream: crypto_secretstream::Key = (*key.as_bytes()).into();
    let (header, mut push) = crypto_secretstream::PushStream::init(rand_core_06::OsRng, &upstream);
    let mut ciphertext = Vec::new();
    for (data, tag) in chunks {
        let mut buffer = data.clone();
        push.push(&mut buffer, &[], *tag).unwrap();
        ciphertext.extend_from_slice(&buffer);
    }
    (Header::from_bytes(*header.as_ref()), ciphertext)
}

#[test]
fn a_libsodium_empty_final_chunk_after_full_chunks_is_accepted() {
    use crypto_secretstream::Tag;

    // Ente's producers never append an empty final message after full chunks, but libsodium
    // allows it and the sequential decoder accepts it; the reader must stay byte-identical.
    let key = test_key(71);
    let plaintext = pattern(CHUNK);
    let (header, ciphertext) = crafted(&key, &[(plaintext.clone(), Tag::Message), (Vec::new(), Tag::Final)]);
    assert_eq!(ciphertext.len(), CT + ABYTES);

    let mut decryptor = open(&key, header, ciphertext.clone());
    assert_eq!(read_all(&mut decryptor).unwrap(), plaintext);
    assert_eq!(decrypt_file_data(&ciphertext, &header, &key).unwrap(), plaintext);
}

#[test]
fn seek_reports_the_plaintext_length_and_rejects_before_the_start() {
    let key = test_key(67);
    let plaintext = pattern(1_000);
    let (header, ciphertext) = encrypt(&plaintext, &key);
    let mut decryptor = open(&key, header, ciphertext);

    let len = decryptor.seek(SeekFrom::End(0)).unwrap();
    assert_eq!(len, plaintext.len() as u64);
    assert_eq!(decryptor.seek(SeekFrom::End(-5)).unwrap(), len - 5);
    let mut tail = [0u8; 5];
    decryptor.read_exact(&mut tail).unwrap();
    assert_eq!(tail, &plaintext[995..]);

    assert_eq!(decryptor.seek(SeekFrom::Start(len + 10)).unwrap(), len + 10);
    assert_eq!(decryptor.read(&mut [0u8; 1]).unwrap(), 0);
    assert!(decryptor.seek(SeekFrom::Current(-(len as i64) - 20)).is_err());
    assert!(decryptor.seek(SeekFrom::End(-(len as i64) - 1)).is_err());
}

#[test]
fn the_vendored_primitive_rejects_a_short_chunk_buffer() {
    use ente_core::crypto::random_access::{ChunkError, decrypt_chunk};

    let key = test_key(107);
    let header = Header::from_bytes([9u8; 24]);
    let chunk_key = ente_core::crypto::random_access::derive_chunk_key(&key, &header);
    let nonce = ente_core::crypto::random_access::initial_nonce(&header);
    // Shorter than tag + MAC: the primitive's own floor, below the reader's layout check.
    let mut buffer = vec![0u8; ABYTES - 1];
    assert!(matches!(
        decrypt_chunk(&chunk_key, &nonce, 0, true, &mut buffer),
        Err(ChunkError::InvalidLayout)
    ));
}
