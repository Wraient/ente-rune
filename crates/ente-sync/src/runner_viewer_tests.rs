//! Engine-command integration through the real sync runner: streaming fetch,
//! real decryption, replica envelope and native decode over loopback HTTP.
use super::*;

/// Real production command -> streaming HTTP/decryption -> lease -> native decode.
/// Both HTTP endpoints are a loopback mock; this never contacts an Ente account.
#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_command_fetches_with_progress_then_decodes_the_leased_file() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::Complete).await
}

#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_refuses_oversized_download_before_streaming() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::DeclaredOversized).await
}

#[tokio::test]
async fn viewer_engine_caps_stream_with_lying_length() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::StreamedOversized).await
}

#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_refuses_fetch_hidden_while_streaming() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::HiddenMidStream).await
}

#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_refuses_oversized_lookup_body() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::OversizedLookup).await
}

#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_refuses_corrupt_complete_blob() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::CorruptComplete).await
}

#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_retries_truncated_blob() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::TruncatedStream).await
}

#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_refuses_corrupt_first_chunk() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::CorruptFirstChunk).await
}

#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_refuses_trailing_ciphertext() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::TrailingData).await
}

#[tokio::test(flavor = "current_thread")]
async fn viewer_engine_refuses_declared_body_without_final_tag() -> Result<()> {
    viewer_engine_fetch(ViewerTransfer::MissingFinalTag).await
}

#[tokio::test(flavor = "current_thread")]
async fn loopback_accept_times_out_without_a_blob_connection() -> Result<()> {
    viewer_engine_fetch_with(ViewerTransfer::MissingBlob, Duration::from_millis(100)).await
}

#[test]
fn loopback_guard_joins_after_an_early_error() -> Result<()> {
    let joined = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (release, blocked) = std::sync::mpsc::sync_channel(0);
    let server = Loopback {
        thread: Some(std::thread::Builder::new().name("viewer-guard".into()).spawn(move || {
            // Parked on the gate until the guard drops its sender.
            blocked.recv_timeout(Duration::from_secs(10)).unwrap_err();
            Ok(())
        })?),
        release: Some(release),
        joined: Some(joined.clone()),
    };
    // A command error returns before the normal cleanup block; the `?`/drop
    // still runs the guard. The flag is set after the Drop join, so a guard
    // that drops the handle without joining leaves it false deterministically.
    let early: Result<()> = Err(anyhow::anyhow!("injected command failure"));
    assert!(early.is_err());
    drop(server);
    assert!(
        joined.load(std::sync::atomic::Ordering::SeqCst),
        "guard returned without joining the server thread"
    );
    Ok(())
}
#[derive(Clone, Copy)]
enum ViewerTransfer {
    Complete,
    DeclaredOversized,
    StreamedOversized,
    HiddenMidStream,
    OversizedLookup,
    CorruptComplete,
    CorruptFirstChunk,
    TrailingData,
    MissingFinalTag,
    MissingBlob,
    TruncatedStream,
}
/// Join the guard with a watchdog: a server that loses its accept timeout must
/// fail the test, not hang it.
fn finish_with_watchdog(server: Loopback, wait: Duration) -> Result<()> {
    let (send, recv) = std::sync::mpsc::channel();
    let joiner = std::thread::Builder::new()
        .name("viewer-loopback-join".into())
        .spawn(move || {
            let _ = send.send(server.finish());
        })?;
    match recv.recv_timeout(wait) {
        Ok(result) => {
            joiner.join().unwrap();
            result
        }
        Err(_) => {
            // A blocked listener thread cannot be interrupted; leave it for
            // process exit and fail loudly instead of hanging the suite.
            std::mem::forget(joiner);
            anyhow::bail!("loopback server did not join within {wait:?}")
        }
    }
}
/// Owns the loopback thread: every exit path drops the gate sender (so a
/// server parked in `recv_timeout` disconnects) and joins the thread.
struct Loopback {
    thread: Option<std::thread::JoinHandle<Result<()>>>,
    release: Option<std::sync::mpsc::SyncSender<()>>,
    /// Set after the Drop join, so a test can prove the join ran.
    joined: Option<Arc<std::sync::atomic::AtomicBool>>,
}
impl Loopback {
    fn finish(mut self) -> Result<()> {
        drop(self.release.take());
        match self.thread.take().unwrap().join() {
            Err(payload) => std::panic::resume_unwind(payload),
            Ok(result) => result,
        }
    }
}
impl Drop for Loopback {
    fn drop(&mut self) {
        drop(self.release.take());
        if let Some(thread) = self.thread.take() {
            // A panic is already failing the test; a second panic from Drop
            // would abort, so the server's result is only joined here.
            let _ = thread.join();
            if let Some(joined) = &self.joined {
                joined.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }
}
async fn viewer_engine_fetch(case: ViewerTransfer) -> Result<()> {
    viewer_engine_fetch_with(case, Duration::from_secs(15)).await
}
async fn viewer_engine_fetch_with(case: ViewerTransfer, blob_accept_timeout: Duration) -> Result<()> {
    let oversized = matches!(
        case,
        ViewerTransfer::DeclaredOversized | ViewerTransfer::StreamedOversized
    );
    let streamed = matches!(case, ViewerTransfer::StreamedOversized);
    let hide = matches!(case, ViewerTransfer::HiddenMidStream);
    // A tampered blob still arrives complete, so only authentication rejects
    // it; a cut connection truncates the stream instead.
    let corrupt = matches!(case, ViewerTransfer::CorruptComplete);
    let corrupt_first = matches!(case, ViewerTransfer::CorruptFirstChunk);
    let trailing = matches!(case, ViewerTransfer::TrailingData);
    let missing_final = matches!(case, ViewerTransfer::MissingFinalTag);
    // The write() crypto mapping only runs once a full 4 MiB chunk flushes;
    // these cases exceed that chunk so the error is raised inside write().
    let large = corrupt_first || trailing;
    let truncated = matches!(case, ViewerTransfer::TruncatedStream);
    // The lookup body is rejected before any blob traffic: no gating applies.
    let lookup = matches!(case, ViewerTransfer::OversizedLookup);
    // A valid lookup whose signed URL points at a closed port: the server
    // must time out waiting for the blob connection it never gets.
    let missing_blob = matches!(case, ViewerTransfer::MissingBlob);
    use crate::{
        ViewerAnswer, ViewerTicket,
        viewer::{DecodeSource, ViewerCommand},
    };
    use ente_core::{
        b64,
        crypto::{blob, secretbox},
    };
    use std::io::{Read, Write};
    let dir = tempfile::tempdir()?;
    let mut runner = signed_in_runner(dir.path())?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    // Bounded accepts: a fetch that fails before reaching the blob must not
    // leave this thread parked in accept() past the test's watchdogs.
    listener.set_nonblocking(true)?;
    let origin = format!("http://{}", listener.local_addr()?);
    // A bound socket that never listens: the port stays reserved (no other
    // process or parallel fixture can take it) while connections are refused,
    // unlike a dropped listener whose port is immediately reusable. Held until
    // the fetch answers; the mock server below still proves its own
    // blob-accept timeout. tokio's socket sets no SO_REUSEADDR, so a second
    // bind without it fails deterministically while the reservation is held.
    let reserved: Option<tokio::net::TcpSocket> = if missing_blob {
        let socket = tokio::net::TcpSocket::new_v4()?;
        socket.bind("127.0.0.1:0".parse::<std::net::SocketAddr>()?)?;
        Some(socket)
    } else {
        None
    };
    let reserved_addr = reserved.as_ref().map(tokio::net::TcpSocket::local_addr).transpose()?;
    let blob_url = if missing_blob {
        format!("http://{}/blob", reserved_addr.expect("missing-blob reserves its port"))
    } else {
        format!("{origin}/blob")
    };
    let master = Key::generate();
    let collection_key = Key::generate();
    let file_key = Key::generate();
    let ck = secretbox::encrypt(collection_key.as_bytes(), &master);
    let fk = secretbox::encrypt(file_key.as_bytes(), &collection_key);
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(8, 6).write_to(&mut png, image::ImageFormat::Png)?;
    let plaintext = if large {
        vec![0u8; ente_core::crypto::stream::ENCRYPTION_CHUNK_SIZE]
    } else {
        png.into_inner()
    };
    let (decryption_header, encrypted_data) = if missing_final {
        // A complete HTTP body whose secretstream has no final tag: the
        // declared length matches, so only the crypto mapping can refuse it.
        let mut encryptor = ente_core::crypto::stream::Encryptor::new(&file_key);
        let header = *encryptor.header();
        (header, encryptor.push(&plaintext, false)?)
    } else {
        let blob = blob::encrypt(&plaintext, &file_key)?;
        (blob.decryption_header, blob.encrypted_data)
    };
    let collection = serde_json::json!({ "id":1,"owner":{"id":7},"encryptedKey":b64::encode(&ck.encrypted_data),"keyDecryptionNonce":b64::encode(ck.nonce.as_bytes()),"name":"Album","type":"album","updationTime":1 });
    let remote = serde_json::json!({"id":33,"ownerID":7,"collectionID":1,"encryptedKey":b64::encode(&fk.encrypted_data),"keyDecryptionNonce":b64::encode(fk.nonce.as_bytes()),"file":{"decryptionHeader":b64::encode(decryption_header.as_bytes()),"objectKey":"full"},"metadata":{"decryptionHeader":"","encryptedData":""},"isDeleted":false,"updationTime":1 });
    let mut body = encrypted_data;
    if corrupt {
        let middle = body.len() / 2;
        body[middle] ^= 0xFF;
    }
    if corrupt_first {
        body[100] ^= 0xFF;
    }
    if trailing {
        body.push(0xAA);
    }
    let mut store = replica_with_file(33)?;
    store.apply_collections(
        &[(
            1,
            Some(ente_store::Collection {
                id: 1,
                name: "Album".into(),
                kind: "album".into(),
                visibility: "visible".into(),
                remote_json: collection.to_string(),
            }),
        )],
        &[],
        2,
    )?;
    let file = store.timeline(1, 0)?.remove(0);
    store.apply_files(
        1,
        &[ente_store::FileChange {
            id: 33,
            file: Some(file),
            remote_json: remote.to_string(),
        }],
        &[],
        2,
    )?;
    runner.store = Arc::new(Mutex::new(store));
    let client = Arc::new(Client {
        session: Session::new(
            ApiConfig::new(origin.clone()),
            7,
            master,
            Key::generate(),
            SecretKey::try_from_slice(&[4; 32])?,
        )?,
        thumbnails: Api::new(Http::new()?, ApiConfig::new(origin.clone())),
        production: false,
        verifier: Default::default(),
        token: ente_core::crypto::SecretString::new("test-token".into()),
    });
    runner.scheduler = Scheduler::new(Some(client));
    let (release, blocked) = std::sync::mpsc::sync_channel(0);
    let during = Arc::new(tokio::sync::Notify::new());
    let entered = during.clone();
    let thread = std::thread::Builder::new()
        .name("viewer-loopback".into())
        .spawn(move || -> Result<()> {
            // Watchdogs bound EOF/read failures; the gate, rather than elapsed time,
            // synchronizes the actual downloading step against the dispatcher.
            for (index, body) in [
                serde_json::json!({"url":blob_url})
                    .to_string()
                    .into_bytes(),
                body,
            ].into_iter().enumerate() {
                // Poll instead of blocking: the blob connection may never come
                // (lookup rejected, fetch failed), and error paths join below.
                let (mut stream, _) = {
                    // The first connection is the lookup; keep the generous
                    // bound there. Only the blob accept gets the short test
                    // timeout. The phase names the failure so the test proves
                    // that it was the blob accept that expired.
                    let (phase, accept_bound) = if index == 0 {
                        ("lookup", Duration::from_secs(15))
                    } else {
                        ("blob", blob_accept_timeout)
                    };
                    let end = std::time::Instant::now() + accept_bound;
                    loop {
                        match listener.accept() {
                            Ok(pair) => break pair,
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                if std::time::Instant::now() >= end {
                                    anyhow::bail!("loopback server {phase} accept expired");
                                }
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            Err(error) => return Err(error.into()),
                        }
                    }
                };
                // macOS inherits the listener's nonblocking flag on accept; the
                // request read below must block (bounded by its timeout).
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(10)))?;
                // A client that stops reading must not block a response write
                // past the join watchdogs.
                stream.set_write_timeout(Some(Duration::from_secs(10)))?;
                let mut request = vec![];
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte)?;
                    request.push(byte[0]);
                }
                let expected = if index == 0 { b"GET /files/download/v3/33 HTTP/1.1\r\n".as_slice() } else { b"GET /blob HTTP/1.1\r\n".as_slice() };
                assert!(request.starts_with(expected), "unexpected mock method/path");
                if lookup && index == 0 {
                    // 100 KiB of trailing garbage after a valid-looking prefix:
                    // only the 64 KiB lookup cap rejects this before parsing,
                    // so the server intentionally ends here. Reaching the
                    // second accept would mean the blob was requested anyway.
                    let mut big = serde_json::json!({"url":format!("{origin}/blob")}).to_string().into_bytes();
                    big.extend(std::iter::repeat_n(b'x', 100 * 1024));
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        big.len()
                    )?;
                    stream.write_all(&big)?;
                    drop(stream);
                    // The cap must refuse this before any blob request. Poll
                    // the second accept briefly: a connection here would mean
                    // the client requested the blob anyway.
                    let end = std::time::Instant::now() + Duration::from_millis(200);
                    loop {
                        match listener.accept() {
                            Ok(_) => anyhow::bail!("oversized lookup still requested the blob"),
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                if std::time::Instant::now() >= end {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            Err(error) => return Err(error.into()),
                        }
                    }
                    return Ok(());
                }
                if truncated && index == 1 {
                    // A clean chunked end after half the ciphertext: the body
                    // stream finishes normally, so only decryption's missing
                    // final tag classifies this, and that stays retryable.
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
                        body.len() / 2
                    )?;
                    stream.write_all(&body[..body.len() / 2])?;
                    stream.write_all(b"\r\n0\r\n\r\n")?;
                    entered.notify_one(); blocked.recv_timeout(Duration::from_secs(10))?;
                    continue;
                }
                if streamed && index == 1 {
                    // Chunked framing overrides the deliberately false length. Two
                    // chunks that each fit the one-byte fetch limit still exceed
                    // it together, so only a cumulative byte count rejects this
                    // stream. The test observes the first chunk's progress before
                    // releasing the second.
                    write!(stream, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\nConnection: close\r\n\r\n1\r\n")?;
                    stream.write_all(&body[..1])?;
                    stream.write_all(b"\r\n")?;
                    entered.notify_one(); blocked.recv_timeout(Duration::from_secs(10))?;
                    write!(stream, "1\r\n")?;
                    stream.write_all(&body[1..2])?;
                    stream.write_all(b"\r\n0\r\n\r\n")?;
                    continue;
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    if oversized && request.starts_with(b"GET /blob ") {
                        crate::viewer_fetch::MAX_FETCH_BYTES + 1
                    } else {
                        body.len() as u64
                    }
                )?;
                if oversized && request.starts_with(b"GET /blob ") {
                    entered.notify_one();
                    blocked.recv_timeout(Duration::from_secs(10))?;
                    continue;
                }
                let split = body.len() / 2;
                stream.write_all(&body[..split])?;
                if request.starts_with(b"GET /blob ") {
                    entered.notify_one();
                    blocked.recv_timeout(Duration::from_secs(10))?;
                }
                stream.write_all(&body[split..])?;
            }
            Ok(())
        })?;
    let server = Loopback {
        thread: Some(thread),
        release: Some(release),
        joined: None,
    };
    let release = server.release.as_ref().unwrap().clone();
    let wake = Arc::new(tokio::sync::Notify::new());
    let w = wake.clone();
    runner.events.waker = Arc::new(move || w.notify_one());
    runner.viewer = crate::viewer::ViewerRunner::new(runner.events.clone(), Arc::new(TokioClock));
    if streamed {
        runner.viewer.fetch_limit = 1;
    }
    let ticket = ViewerTicket {
        generation: 1,
        attempt: 1,
        file_id: 33,
    };
    runner
        .command(Command::Viewer(ViewerCommand::Fetch {
            ticket,
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            reservation: None,
        }))
        .await?;
    // The server thread is joined on every path below (success, test error
    // or panic unwind through the test harness): accepts, reads and gates are
    // all bounded, so the join cannot hang the suite.
    let outcome: Result<()> = async {
        // The missing-blob case never reaches the server's blob gate; the
        // fetch answers from the failed connection instead.
        if !lookup && !missing_blob {
            tokio::time::timeout(Duration::from_secs(10), during.notified()).await?;
        }
        if streamed {
            // The first one-byte chunk is within the fetch limit: the fetch must
            // still be in flight with observed byte progress and no terminal answer.
            tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let notified = wake.notified();
                if lock(&runner.events.queue).iter().any(|e| {
                    matches!(e, Event::ViewerProgress { progress: crate::FetchProgress::Downloading { loaded, .. }, .. } if *loaded == 1)
                }) {
                    break;
                }
                notified.await;
            }
        })
        .await?;
            assert!(
                !lock(&runner.events.queue).iter().any(|e| matches!(e, Event::Viewer(_))),
                "a single in-limit chunk already produced a terminal answer"
            );
        }
        // Only the complete and hidden streams hold the second half behind the
        // gate long enough to observe byte progress first: a corrupt or
        // truncated fetch can complete before any progress is forwarded (the
        // result branch wins the biased select), so waiting for progress
        // there would hang a passing run.
        if matches!(
            case,
            ViewerTransfer::Complete | ViewerTransfer::HiddenMidStream
        ) {
            // Wait for observed byte progress while the server holds the second half.
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let notified = wake.notified();
                    if lock(&runner.events.queue).iter().any(|e| {
                        matches!(e,
                Event::ViewerProgress { progress: crate::FetchProgress::Downloading { loaded, .. }, .. } if *loaded > 0)
                    }) {
                        break;
                    }
                    notified.await;
                }
            })
            .await?;
            // Dispatcher remains usable DURING the streamed fetch, and progress is real.
            runner.command(Command::LoadTimeline { limit: 1, offset: 0 }).await?;
            let before = drain(&runner);
            assert!(
                before
                    .iter()
                    .any(|e| matches!(e, Event::Timeline(files) if files.len() == 1))
            );
            assert!(
                before
                    .iter()
                    .any(|e| matches!(e, Event::ViewerProgress { ticket: t, .. } if *t == ticket))
            );
            if hide {
                // Sync hides the file while the server still holds the second half:
                // streaming already passed its start check, so only the
                // publish-time recheck can refuse this fetch.
                lock(&runner.store).apply_files(
                    1,
                    &[ente_store::FileChange {
                        id: 33,
                        file: None,
                        remote_json: "{}".into(),
                    }],
                    &[],
                    3,
                )?;
                assert!(!lock(&runner.store).is_visible(33)?, "hiding the fixture did not take");
            }
        }
        let declared = matches!(case, ViewerTransfer::DeclaredOversized);
        if declared {
            // The declared length already exceeds the bound while the server still
            // withholds the body: rejection must not wait for EOF.
            let answer = reply(&runner, &wake).await.take().context("retired")?;
            assert!(
                matches!(answer, ViewerAnswer::Failed(crate::ViewerFailure::Permanent)),
                "declared oversize was not refused up front: {answer:?}"
            );
        }
        if lookup {
            // No gating applies: awaiting the reply yields the supervisor, which
            // fails at the lookup cap while the server exits on its own.
            let answer = reply(&runner, &wake).await.take().context("retired")?;
            assert!(
                matches!(answer, ViewerAnswer::Failed(crate::ViewerFailure::Permanent)),
                "oversized lookup body was not refused: {answer:?}"
            );
            runner.teardown().await;
            return Ok(());
        }
        // The missing-blob case never reaches the gate the release unblocks;
        // sending on the rendezvous channel would only block until the server
        // exits.
        if !missing_blob {
            release.send(())?;
        }
        if declared {
            // The refusal was already pinned above while the body was withheld;
            // only unblock the mock server before leaving.
            runner.teardown().await;
            return Ok(());
        }
        async fn reply(runner: &Runner, wake: &tokio::sync::Notify) -> crate::ViewerReply {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let notified = wake.notified();
                    let index = {
                        lock(&runner.events.queue)
                            .iter()
                            .position(|e| matches!(e, Event::Viewer(_)))
                    };
                    if let Some(i) = index {
                        let Some(Event::Viewer(reply)) = lock(&runner.events.queue).remove(i) else {
                            unreachable!()
                        };
                        return reply;
                    }
                    notified.await;
                }
            })
            .await
            .unwrap()
        }
        let answer = reply(&runner, &wake).await.take().context("retired")?;
        if missing_blob {
            assert!(
                matches!(answer, ViewerAnswer::Failed(crate::ViewerFailure::Transient)),
                "a failed blob connection must stay retryable: {answer:?}"
            );
            // The reservation is still held here: a second bind without
            // SO_REUSEADDR fails, which a dropped (reusable) port would not.
            let addr = reserved_addr.expect("missing-blob reserves its port");
            let probe = tokio::net::TcpSocket::new_v4()?;
            assert!(
                matches!(probe.bind(addr), Err(error) if error.kind() == std::io::ErrorKind::AddrInUse),
                "missing-blob port was not reserved until the fetch answered"
            );
            return Ok(());
        }
        if oversized
            || hide
            || lookup
            || corrupt
            || corrupt_first
            || trailing
            || missing_final
        {
            assert!(matches!(answer, ViewerAnswer::Failed(crate::ViewerFailure::Permanent)));
            runner.teardown().await;
            return Ok(());
        }
        if truncated {
            assert!(matches!(
                answer,
                ViewerAnswer::Failed(crate::ViewerFailure::Transient)
            ));
            runner.teardown().await;
            return Ok(());
        }
        let ViewerAnswer::Fetched(file) = answer else {
            anyhow::bail!("fetch failed: {answer:?}")
        };
        assert!(drain(&runner).iter().any(|e| matches!(e, Event::ViewerProgress {
        ticket: t, progress: crate::FetchProgress::Decrypting,
    } if *t == ticket)));
        let path = file.path().to_owned();
        assert!(path.exists());
        runner
            .command(Command::Viewer(ViewerCommand::Decode {
                ticket,
                deadline: tokio::time::Instant::now() + Duration::from_secs(10),
                max_bytes: 192,
                source: DecodeSource::Fetched(file),
            }))
            .await?;
        let ViewerAnswer::Decoded(image) = reply(&runner, &wake).await.take().context("retired")? else {
            anyhow::bail!("decode failed")
        };
        let rgba = image.into_rgba();
        assert_eq!((rgba.width, rgba.height, rgba.bytes()), (8, 6, 192));
        runner.command(Command::Viewer(ViewerCommand::Close)).await?;
        runner.teardown().await;
        Ok(())
    }
    .await;
    drop(release);
    if missing_blob {
        match finish_with_watchdog(server, Duration::from_secs(5)) {
            Err(error) => assert!(
                error.to_string().contains("blob accept expired"),
                "server ended without its blob accept timeout: {error:#}"
            ),
            Ok(()) => anyhow::bail!("server ended without its accept timeout"),
        }
        // The timeout is expected; the fetch outcome is still part of the test.
        return outcome;
    }
    // The guard joins on every exit path, including a panic in the body or a
    // `?` before the async block; a server panic resumes here so its assertion
    // message still fails the test, and a server error fails the test only
    // when the body itself succeeded. Every wait in the thread is bounded
    // (accept 15 s, read 10 s, both gates).
    match server.finish() {
        Ok(()) => {}
        Err(error) if outcome.is_ok() => return Err(error),
        // `finish` already resumes a server panic; an error on a failing body
        // keeps the body's own failure.
        Err(_) => {}
    }
    outcome
}
