#![forbid(unsafe_code)]
//! Picker new-album creation journeys (MOCK server, labelled): create a
//! collection through the pump, upload into it (including through the
//! refused-job retry restart), and pin the wire shapes. No real account;
//! the token is a fixture string the mock never validates beyond presence.
// reason: the shared harness compiles per test crate; items unused in this crate warn as dead code
#[allow(dead_code)]
mod common;

use common::*;
use ente_core::b64;
use ente_core::crypto::{Key, Nonce, secretbox};
use ente_sync::{CreateAttempt, UploadCommand, UploadFileInput, UploadReply, UploadSession, UploadStart};
use ente_upload::{JobId, Outcome, content_md5_base64};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Picker new-album creation (MOCK): `CreateCollection` POSTs /collections
/// with the key secretboxed under the master key and the name under the new
/// collection key; the following upload to the created id resolves its key
/// from the pump's created-key cache (the resolver knows only collection 7).
/// Without the create slice the first reply is `CollectionCreateFailed`.
#[test]
fn pump_create_collection_then_upload_to_created() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let z = write_file(dir.path(), "z.jpg", b"zeta-photo-bytes-created-album");
    let master = Key::from_bytes([9; 32]);
    let mut rig = Rig::with_master_key(&mock, dir.path(), Some(Key::from_bytes(*master.as_bytes())));

    rig.command(UploadCommand::CreateCollection {
        attempt: CreateAttempt::new(5),
        name: "rune-upload-test".into(),
    });
    rig.drive_until(|reply| {
        matches!(
            reply,
            UploadReply::CollectionCreated { .. } | UploadReply::CollectionCreateFailed { .. }
        )
    });
    let replies = rig.take();
    assert!(
        replies.iter().any(|reply| matches!(
            reply,
            UploadReply::CollectionCreated { attempt, collection_id } if *attempt == CreateAttempt::new(5) && *collection_id == 99
        )),
        "collection created expected, got {replies:?}"
    );

    let posts = mock.posts("/collections");
    assert_eq!(posts.len(), 1, "one create-collection POST");
    let body: serde_json::Value = serde_json::from_slice(&posts[0].body).unwrap_or_else(|_| panic!("create body json"));
    assert_eq!(body["type"], "album");
    let opened_key = secretbox::decrypt(
        &b64::decode(body["encryptedKey"].as_str().expect("encryptedKey")).expect("key b64"),
        &Nonce::try_from_slice(
            &b64::decode(body["keyDecryptionNonce"].as_str().expect("key nonce")).expect("nonce b64"),
        )
        .expect("key nonce len"),
        &master,
    )
    .expect("collection key opens under the master key");
    let collection_key = Key::try_from_slice(&opened_key).expect("collection key len");
    let opened_name = secretbox::decrypt(
        &b64::decode(body["encryptedName"].as_str().expect("encryptedName")).expect("name b64"),
        &Nonce::try_from_slice(
            &b64::decode(body["nameDecryptionNonce"].as_str().expect("name nonce")).expect("nonce b64"),
        )
        .expect("name nonce len"),
        &collection_key,
    )
    .expect("album name opens under the collection key");
    assert_eq!(opened_name, b"rune-upload-test");

    rig.command(UploadCommand::Start(UploadStart {
        session: UploadSession::new(9),
        collection_id: 99,
        files: vec![UploadFileInput {
            job: JobId::new(50),
            path: z,
        }],
    }));
    rig.drive_until(|reply| matches!(reply, UploadReply::Finished { .. } | UploadReply::Failed { .. }));
    let replies = rig.take();
    assert!(
        replies.iter().any(|reply| matches!(
            reply,
            UploadReply::Finished {
                outcome: Outcome::Uploaded(_),
                ..
            }
        )),
        "upload into the created collection finished, got {replies:?}"
    );
    let creates = mock.posts("/files");
    let last_create: serde_json::Value =
        serde_json::from_slice(&creates.last().expect("file create").body).expect("create json");
    assert_eq!(last_create["collectionID"], 99, "file created in the new collection");

    // Wire pin: every PUT carries Content-MD5 of its exact body bytes.
    let puts = mock.puts();
    assert_eq!(puts.len(), 2, "file and thumbnail PUTs");
    for put in &puts {
        // The mock lowercases the whole head (values included), so compare
        // case-insensitively: presence + digest bytes are what is pinned.
        let expected = content_md5_base64(&put.body);
        assert!(
            put.content_md5
                .as_deref()
                .is_some_and(|header| header.eq_ignore_ascii_case(&expected)),
            "PUT {} Content-MD5 header matches its body",
            put.path
        );
    }
}

/// Review Major pin (MOCK): a job the runner refused at admission
/// (64 retained jobs) retries into a picker-created collection through the
/// pump's restarted-file path, which must resolve the created key from the
/// cache — the replica resolver cannot know the new collection yet.
#[test]
fn refused_job_retries_into_created_collection() {
    let mock = MockServer::start();
    *mock
        .state
        .gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("tempdir"));
    let master = Key::from_bytes([9; 32]);
    let mut rig = Rig::with_master_key(&mock, dir.path(), Some(Key::from_bytes(*master.as_bytes())));

    rig.command(UploadCommand::CreateCollection {
        attempt: CreateAttempt::new(7),
        name: "rune-upload-test".into(),
    });
    rig.drive_until(|reply| matches!(reply, UploadReply::CollectionCreated { .. }));
    let _ = rig.take();

    // Fill the runner's 64 retained slots with failed jobs (never dismissed).
    mock.state.always_fail_puts.store(true, Ordering::SeqCst);
    let fill: Vec<(u64, PathBuf)> = (0..64u64)
        .map(|i| {
            let bytes = format!("fill-{i}-bytes").into_bytes();
            (1000 + i, write_file(dir.path(), &format!("f{i}.jpg"), &bytes))
        })
        .collect();
    rig.command(start(20, &fill));
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        rig.pump.drain(&mut rig.replies);
        let failed = rig
            .replies
            .iter()
            .filter(|r| matches!(r, UploadReply::Failed { .. }))
            .count();
        if failed >= 64 {
            break;
        }
        assert!(Instant::now() < deadline, "fill jobs stalled at {failed} failed");
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = rig.take();
    mock.state.always_fail_puts.store(false, Ordering::SeqCst);

    // A new job into the created collection is refused at admission...
    let z = write_file(dir.path(), "retry.jpg", b"retry-into-created-bytes");
    rig.command(UploadCommand::Start(UploadStart {
        session: UploadSession::new(21),
        collection_id: 99,
        files: vec![UploadFileInput {
            job: JobId::new(2000),
            path: z,
        }],
    }));
    rig.drive_until(|reply| {
        matches!(
            reply,
            UploadReply::Refused { job: Some(job), .. } if *job == JobId::new(2000)
        )
    });
    let _ = rig.take();

    // ...then, once the retained session is dismissed, Retry restarts it
    // through the created-key cache and uploads.
    rig.command(UploadCommand::Dismiss {
        session: UploadSession::new(20),
    });
    let _ = rig.take();
    rig.command(UploadCommand::Retry {
        session: UploadSession::new(21),
        job: Some(JobId::new(2000)),
    });
    rig.drive_until(|reply| {
        matches!(
            reply,
            UploadReply::Finished { .. } | UploadReply::Failed { .. } | UploadReply::Refused { .. }
        )
    });
    let replies = rig.take();
    assert!(
        replies.iter().any(|reply| matches!(
            reply,
            UploadReply::Finished {
                outcome: Outcome::Uploaded(_),
                ..
            }
        )),
        "retried job uploads into the created collection, got {replies:?}"
    );
    let creates = mock.posts("/files");
    let last_create: serde_json::Value =
        serde_json::from_slice(&creates.last().expect("file create").body).expect("create json");
    assert_eq!(last_create["collectionID"], 99);
}
