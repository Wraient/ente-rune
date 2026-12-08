use super::*;
use ente_core::crypto::stream::{self, ABYTES, ENCRYPTION_CHUNK_SIZE as C};
use std::io::{self, Cursor, Read, Write};
include!("hash_vectors.rs");

struct Fragmented<R> {
    inner: R,
    interrupted: bool,
    limit: usize,
}
impl<R: Read> Read for Fragmented<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if !self.interrupted {
            self.interrupted = true;
            return Err(io::ErrorKind::Interrupted.into());
        }
        let count = out.len().min(self.limit);
        self.inner.read(&mut out[..count])
    }
}
#[test]
fn hashes_match_electron_libsodium_fixtures_and_original_base64() {
    let boundary: Vec<u8> = (0..C).map(|i| i as u8).chain(b"boundary".iter().copied()).collect();
    for (data, expected) in [
        (b"".as_slice(), EMPTY),
        (b"abc".as_slice(), ABC),
        (include_bytes!("../tests/fixtures/pixel.png").as_slice(), PNG),
        (boundary.as_slice(), BOUNDARY),
    ] {
        let mut reader = Fragmented {
            inner: Cursor::new(data),
            interrupted: false,
            limit: 997,
        };
        let digest = dedupe_hash(&mut reader).unwrap();
        assert_eq!(digest.as_str(), expected);
        assert_eq!(digest.as_str().len(), 88);
        assert!(!format!("{digest:?}").contains(expected));
    }
}
#[test]
fn encryption_roundtrips_existing_decryptor_at_every_chunk_boundary() {
    let key = Key::from_bytes([0x42; 32]);
    for len in [0, 1, C - 1, C, C + 1, C * 2, C * 2 + 31] {
        let plain: Vec<u8> = (0..len).map(|i| ((i * 31) ^ (i >> 20)) as u8).collect();
        let mut reader = Fragmented {
            inner: Cursor::new(&plain),
            interrupted: false,
            limit: 32749,
        };
        let mut cipher = Vec::new();
        let mut progress = Vec::new();
        let result = encrypt(&mut reader, &mut cipher, &key, |p| {
            progress.push(p);
            Control::Continue
        })
        .unwrap();
        assert_eq!(cipher.len(), stream::estimate_encrypted_size(len));
        assert_eq!(result.size.plaintext, len as u64);
        assert_eq!(result.size.ciphertext, cipher.len() as u64);
        assert_eq!(progress.last(), Some(&result.size));
        let mut output = Vec::new();
        stream::decrypt_file(&mut Cursor::new(&cipher), &mut output, &result.header, &key).unwrap();
        assert_eq!(plain, output);
        assert_eq!(result.hash, dedupe_hash(&mut Cursor::new(&plain)).unwrap());
        // Check message boundaries/tags independently of decrypt_file's EOF handling.
        let mut decoder = stream::Decryptor::new(&result.header, &key);
        let chunks: Vec<_> = cipher.chunks(C + ABYTES).collect();
        for (i, chunk) in chunks.iter().enumerate() {
            let (_, final_tag) = decoder.pull(chunk).unwrap();
            assert_eq!(final_tag, i + 1 == chunks.len());
        }
        decoder.finish().unwrap();
    }
}
#[test]
fn encrypted_output_authenticates_and_rejects_truncation_wrong_key_and_trailing_data() {
    let key = Key::from_bytes([7; 32]);
    let mut cipher = Vec::new();
    let result = encrypt(&mut Cursor::new(vec![3; C + 7]), &mut cipher, &key, |_| {
        Control::Continue
    })
    .unwrap();
    let decrypt = |bytes: &[u8], k: &Key| stream::decrypt_file_data(bytes, &result.header, k);
    assert!(decrypt(&cipher, &Key::from_bytes([8; 32])).is_err());
    assert!(decrypt(&cipher[..C + ABYTES], &key).is_err()); // complete non-final message
    assert!(decrypt(&cipher[..cipher.len() - 1], &key).is_err());
    cipher[0] ^= 1;
    assert!(decrypt(&cipher, &key).is_err());
    cipher[0] ^= 1;
    cipher.push(0);
    assert!(decrypt(&cipher, &key).is_err());
}
#[test]
fn cancellation_discards_partial_stream_and_reports_no_success() {
    let key = Key::from_bytes([4; 32]);
    let mut cipher = Vec::new();
    let result = encrypt(&mut io::repeat(7).take((C * 2 + 9) as u64), &mut cipher, &key, |p| {
        if p.ciphertext > 0 {
            Control::Cancel
        } else {
            Control::Continue
        }
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(cipher.len(), C + ABYTES);
    let mut sink = Vec::new();
    assert!(matches!(
        encrypt(&mut Cursor::new(b"abc"), &mut sink, &key, |_| Control::Cancel),
        Err(Error::Cancelled)
    ));
    assert!(sink.is_empty());
}
struct BadRead;
impl Read for BadRead {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}
struct BadWrite;
impl Write for BadWrite {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::StorageFull.into())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
#[test]
fn source_and_sink_errors_never_return_an_encrypted_descriptor_or_digest() {
    let key = Key::from_bytes([4; 32]);
    assert!(matches!(dedupe_hash(&mut BadRead), Err(Error::Io(..))));
    assert!(matches!(
        encrypt(&mut BadRead, &mut Vec::new(), &key, |_| Control::Continue),
        Err(Error::Io(..))
    ));
    assert!(matches!(
        encrypt(&mut Cursor::new(b"abc"), &mut BadWrite, &key, |_| Control::Continue),
        Err(Error::Io(..))
    ));
}
struct BoundedSource {
    left: usize,
}
impl Read for BoundedSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        assert!(out.len() <= C);
        let n = out.len().min(self.left);
        out[..n].fill(0x31);
        self.left -= n;
        Ok(n)
    }
}
#[derive(Default)]
struct BoundedSink {
    count: u64,
    messages: usize,
}
impl Write for BoundedSink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        assert!(data.len() <= C + ABYTES);
        self.count += data.len() as u64;
        self.messages += 1;
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
#[test]
fn multi_chunk_input_is_read_and_written_without_whole_file_buffers() {
    let size = C * 5 + 13;
    let mut sink = BoundedSink::default();
    let result = encrypt(
        &mut BoundedSource { left: size },
        &mut sink,
        &Key::from_bytes([9; 32]),
        |_| Control::Continue,
    )
    .unwrap();
    assert_eq!(result.size.plaintext, size as u64);
    assert_eq!(result.size.ciphertext, sink.count);
    assert_eq!(sink.messages, 6);
}

#[test]
fn cancellation_before_first_read_and_first_write_has_no_side_effects() {
    let key = Key::from_bytes([11; 32]);
    let mut output = Vec::new();
    assert!(matches!(
        encrypt(&mut BadRead, &mut output, &key, |_| Control::Cancel),
        Err(Error::Cancelled)
    ));
    let mut calls = 0;
    let result = encrypt(&mut Cursor::new(b"never write me"), &mut output, &key, |_| {
        calls += 1;
        if calls == 2 { Control::Cancel } else { Control::Continue }
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    assert!(output.is_empty());
}
struct ShortWriter(Vec<u8>);
impl Write for ShortWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = bytes.len().min(7);
        self.0.extend_from_slice(&bytes[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
#[test]
fn short_writes_are_completed_before_counting_or_publishing_the_ciphertext() {
    let key = Key::from_bytes([12; 32]);
    let input = b"fragmented sink must receive every authenticated byte";
    let mut sink = ShortWriter(Vec::new());
    let result = encrypt(&mut Cursor::new(input), &mut sink, &key, |_| Control::Continue).unwrap();
    assert_eq!(result.size.ciphertext, sink.0.len() as u64);
    assert_eq!(stream::decrypt_file_data(&sink.0, &result.header, &key).unwrap(), input);
}

#[test]
fn encrypt_hash_observes_actual_same_size_source_edits() {
    let original = b"source-before";
    let changed = b"source-after!";
    assert_eq!(original.len(), changed.len());
    let expected = dedupe_hash(&mut Cursor::new(original)).unwrap();
    let result = encrypt(
        &mut Cursor::new(changed),
        &mut io::sink(),
        &Key::from_bytes([13; 32]),
        |_| Control::Continue,
    )
    .unwrap();
    assert_ne!(
        result.hash, expected,
        "an unchanged size/mtime cannot certify source identity"
    );
    assert_eq!(result.hash, dedupe_hash(&mut Cursor::new(changed)).unwrap());
    let fixture = encrypt(
        &mut Cursor::new(include_bytes!("../tests/fixtures/pixel.png")),
        &mut io::sink(),
        &Key::from_bytes([14; 32]),
        |_| Control::Continue,
    )
    .unwrap();
    assert_eq!(
        fixture.hash.as_str(),
        PNG,
        "same hash parameters as the independent fixture"
    );
}
