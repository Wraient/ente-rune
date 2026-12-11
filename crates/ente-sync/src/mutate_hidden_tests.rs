//! Real runner against the mutate loopback mock (fixture only): hide/unhide
//! membership moves, the default-hidden album, and replay after a partial
//! commit. Split from `mutate_tests` by the 800-line file cap; both modules
//! sit under the runner and share its mock helpers.
use super::mutate_tests::{
    MockServer, Recorded, World, collection_json, file_change, file_json, finish_sync, has_sync_settled, only_request,
    open_magic, run_mutation, runner_with, sealed_magic, seeded_store, store_file, world,
};
use super::*;
use crate::{MutateReply, MutateRequest, SourcedFile};
use ente_core::{
    b64,
    crypto::{Key, Nonce, secretbox},
};
use serde_json::{Value, json};

struct Hidden {
    world: World,
    hidden_key: Key,
    second_hidden_key: Key,
    legacy_key: Key,
}

fn hidden_collection_json(hidden: &Hidden, id: i64, key: &Key) -> Result<String> {
    let magic = sealed_magic(&json!({"subType": 1, "visibility": 2}), key, 1)?;
    collection_json(
        id,
        7,
        key,
        &hidden.world.master,
        &hidden.world.secret,
        Some(magic),
        None,
    )
}

fn stored_hidden(id: i64, remote: &str) -> ente_store::Collection {
    ente_store::Collection {
        id,
        name: "Hidden".into(),
        kind: "defaultHidden".into(),
        visibility: "hidden".into(),
        remote_json: remote.into(),
    }
}

/// Seeded store plus the default-hidden album (id 4; id 5 too when `deep`),
/// file 39 only in it, file 40 in it with legacy hidden visibility, file 41
/// in album 2. File 37 already sits in albums 1 and 3; file 38 only in the
/// shared album 3.
fn setup_hidden(statuses: Vec<u16>, deep: bool) -> Result<(tempfile::TempDir, Hidden, MockServer, Runner)> {
    let dir = tempfile::tempdir()?;
    let hidden = Hidden {
        world: world()?,
        hidden_key: Key::generate(),
        second_hidden_key: Key::generate(),
        legacy_key: Key::generate(),
    };
    let mut store = seeded_store(&hidden.world)?;
    let coll4 = hidden_collection_json(&hidden, 4, &hidden.hidden_key)?;
    let mut collections = vec![(4, Some(stored_hidden(4, &coll4)))];
    if deep {
        let coll5 = hidden_collection_json(&hidden, 5, &hidden.second_hidden_key)?;
        collections.push((5, Some(stored_hidden(5, &coll5))));
    }
    store.apply_collections(&collections, &[], 30)?;
    let legacy_magic = sealed_magic(&json!({"keep": 1, "visibility": 2}), &hidden.legacy_key, 7)?;
    store.apply_files(
        4,
        &[
            file_change(
                39,
                Some(store_file(39, 7)),
                file_json(39, 4, 7, &hidden.world.file_key, &hidden.hidden_key, None)?,
            ),
            file_change(
                40,
                Some(store_file(40, 7)),
                file_json(40, 4, 7, &hidden.legacy_key, &hidden.hidden_key, Some(legacy_magic))?,
            ),
        ],
        &[],
        31,
    )?;
    store.apply_files(
        2,
        &[file_change(
            41,
            Some(store_file(41, 7)),
            file_json(41, 2, 7, &hidden.world.file_key, &hidden.world.target_key, None)?,
        )],
        &[],
        32,
    )?;
    let mock = MockServer::start(statuses)?;
    let runner = runner_with(dir.path(), &mock.origin, &hidden.world, store)?;
    Ok((dir, hidden, mock, runner))
}

fn posts(mock: &MockServer, path: &str) -> Vec<Recorded> {
    mock.recorded()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == path)
        .collect()
}

fn opened_key(item: &Value, key: &Key) -> Result<Vec<u8>> {
    let nonce = Nonce::try_from_slice(&b64::decode(item["keyDecryptionNonce"].as_str().expect("nonce"))?)?;
    let sealed = b64::decode(item["encryptedKey"].as_str().expect("encrypted key"))?;
    Ok(secretbox::decrypt(&sealed, &nonce, key)?.as_slice().to_vec())
}

fn sourced(id: i64, collection: i64) -> SourcedFile {
    SourcedFile { id, collection }
}

#[tokio::test(flavor = "current_thread")]
async fn hide_moves_only_the_carried_membership_and_rewraps_the_key() -> Result<()> {
    let (_dir, hidden, mock, mut runner) = setup_hidden(vec![200], false)?;
    // File 37 sits in owned album 1 and shared album 3; hiding it viewed in
    // album 1 moves only that membership: no request touches album 3.
    let reply = run_mutation(
        &mut runner,
        MutateRequest::HideFiles {
            attempt: 41,
            files: vec![sourced(37, 1)],
        },
    )
    .await?;
    assert_eq!(reply, MutateReply::FilesHidden { attempt: 41 });
    let moves = posts(&mock, "/collections/move-files");
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].body["fromCollectionID"], 1);
    assert_eq!(moves[0].body["toCollectionID"], 4);
    let item = &moves[0].body["files"][0];
    assert_eq!(item["id"], 37);
    assert_eq!(moves[0].body["files"].as_array().expect("files").len(), 1);
    assert_eq!(
        opened_key(item, &hidden.hidden_key)?.as_slice(),
        hidden.world.file_key.as_bytes()
    );
    assert!(opened_key(item, &hidden.world.source_key).is_err());
    assert!(posts(&mock, "/collections/v3/remove-files").is_empty());
    assert!(has_sync_settled(&finish_sync(&mut runner).await?));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn hide_removes_a_shared_source_and_skips_the_default_hidden_source() -> Result<()> {
    let (_dir, _hidden, mock, mut runner) = setup_hidden(vec![200], false)?;
    let reply = run_mutation(
        &mut runner,
        MutateRequest::HideFiles {
            attempt: 42,
            files: vec![sourced(38, 3), sourced(39, 4)],
        },
    )
    .await?;
    assert_eq!(reply, MutateReply::FilesHidden { attempt: 42 });
    let removes = posts(&mock, "/collections/v3/remove-files");
    assert_eq!(removes.len(), 1);
    assert_eq!(removes[0].body, json!({"collectionID": 3, "fileIDs": [38]}));
    assert!(
        posts(&mock, "/collections/move-files").is_empty(),
        "already-hidden files stay put"
    );
    assert!(has_sync_settled(&finish_sync(&mut runner).await?));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn hide_creates_the_default_hidden_album_when_missing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let world = world()?;
    let mock = MockServer::start(vec![200, 200])?;
    let mut runner = runner_with(dir.path(), &mock.origin, &world, seeded_store(&world)?)?;
    let reply = run_mutation(
        &mut runner,
        MutateRequest::HideFiles {
            attempt: 43,
            files: vec![sourced(33, 1)],
        },
    )
    .await?;
    assert_eq!(reply, MutateReply::FilesHidden { attempt: 43 });
    let created = only_request(&mock, "POST", "/collections");
    assert_eq!(created.body["type"], "album");
    let collection_key = opened_key(&created.body, &world.master)?;
    assert_eq!(collection_key.len(), 32);
    let collection_key = Key::try_from_slice(&collection_key)?;
    let name = secretbox::decrypt(
        &b64::decode(created.body["encryptedName"].as_str().expect("name"))?,
        &Nonce::try_from_slice(&b64::decode(
            created.body["nameDecryptionNonce"].as_str().expect("nonce"),
        )?)?,
        &collection_key,
    )?;
    assert_eq!(name.as_slice(), b".hidden");
    let magic = &created.body["magicMetadata"];
    assert_eq!(magic["version"], 1);
    assert_eq!(magic["count"], 2);
    assert_eq!(
        open_magic(magic, &collection_key)?,
        json!({"subType": 1, "visibility": 2})
    );
    let moves = posts(&mock, "/collections/move-files");
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].body["toCollectionID"], 44, "moves land in the created album");
    assert_eq!(
        opened_key(&moves[0].body["files"][0], &collection_key)?.as_slice(),
        world.file_key.as_bytes()
    );
    assert!(has_sync_settled(&finish_sync(&mut runner).await?));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn hide_uses_the_smallest_default_hidden_album_id() -> Result<()> {
    let (_dir, _hidden, mock, mut runner) = setup_hidden(vec![200], true)?;
    let reply = run_mutation(
        &mut runner,
        MutateRequest::HideFiles {
            attempt: 44,
            files: vec![sourced(33, 1)],
        },
    )
    .await?;
    assert_eq!(reply, MutateReply::FilesHidden { attempt: 44 });
    let moves = posts(&mock, "/collections/move-files");
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].body["toCollectionID"], 4);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn unhide_moves_to_the_chosen_album_and_clears_legacy_hidden_visibility() -> Result<()> {
    let (_dir, hidden, mock, mut runner) = setup_hidden(vec![200, 200], false)?;
    let reply = run_mutation(
        &mut runner,
        MutateRequest::UnhideFiles {
            attempt: 45,
            collection: 2,
            files: vec![sourced(40, 4)],
        },
    )
    .await?;
    assert_eq!(
        reply,
        MutateReply::FilesUnhidden {
            attempt: 45,
            collection: 2
        }
    );
    let moves = posts(&mock, "/collections/move-files");
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].body["fromCollectionID"], 4);
    assert_eq!(moves[0].body["toCollectionID"], 2);
    assert_eq!(
        opened_key(&moves[0].body["files"][0], &hidden.world.target_key)?.as_slice(),
        hidden.legacy_key.as_bytes()
    );
    let put = only_request(&mock, "PUT", "/files/magic-metadata");
    assert_eq!(put.body["metadataList"][0]["id"], 40);
    let magic = &put.body["metadataList"][0]["magicMetadata"];
    assert_eq!(magic["version"], 7, "the remote version is kept");
    assert_eq!(magic["count"], 2);
    assert_eq!(
        open_magic(magic, &hidden.legacy_key)?,
        json!({"keep": 1, "visibility": 0}),
        "legacy own-hidden visibility is merged back to visible"
    );
    assert!(has_sync_settled(&finish_sync(&mut runner).await?));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn unhide_skips_the_group_already_at_the_destination() -> Result<()> {
    let (_dir, _hidden, mock, mut runner) = setup_hidden(vec![], false)?;
    let reply = run_mutation(
        &mut runner,
        MutateRequest::UnhideFiles {
            attempt: 46,
            collection: 1,
            files: vec![sourced(33, 1)],
        },
    )
    .await?;
    assert_eq!(
        reply,
        MutateReply::FilesUnhidden {
            attempt: 46,
            collection: 1
        }
    );
    assert!(posts(&mock, "/collections/move-files").is_empty());
    assert!(
        mock.recorded().iter().all(|r| r.method != "PUT"),
        "file 33 carries no legacy hidden visibility to clear"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn partial_hide_fails_once_and_retry_skips_the_committed_source() -> Result<()> {
    let (_dir, hidden, mock, mut runner) = setup_hidden(vec![200, 400, 200], false)?;
    let files = vec![sourced(33, 1), sourced(41, 2)];
    let reply = run_mutation(
        &mut runner,
        MutateRequest::HideFiles {
            attempt: 47,
            files: files.clone(),
        },
    )
    .await?;
    assert_eq!(
        reply,
        MutateReply::Failed {
            attempt: 47,
            reason: crate::MutateFailure::Permanent
        }
    );
    let moves = posts(&mock, "/collections/move-files");
    assert_eq!(moves.len(), 2, "album 1 committed, album 2 was refused");
    assert_eq!(moves[0].body["fromCollectionID"], 1);
    assert_eq!(moves[1].body["fromCollectionID"], 2);
    assert!(
        has_sync_settled(&finish_sync(&mut runner).await?),
        "a partially committed hide still syncs before the retry"
    );
    // Reconcile the replica as the sync lands album 1's committed move.
    lock(&runner.store).apply_files(1, &[file_change(33, None, "{}".into())], &[], 40)?;
    let moved = file_json(33, 4, 7, &hidden.world.file_key, &hidden.hidden_key, None)?;
    lock(&runner.store).apply_files(4, &[file_change(33, Some(store_file(33, 7)), moved)], &[], 41)?;
    let reply = run_mutation(&mut runner, MutateRequest::HideFiles { attempt: 48, files }).await?;
    assert_eq!(reply, MutateReply::FilesHidden { attempt: 48 });
    let moves = posts(&mock, "/collections/move-files");
    assert_eq!(moves.len(), 3, "the retry posts only the unfinished source");
    assert_eq!(moves[2].body["fromCollectionID"], 2);
    assert_eq!(moves[2].body["files"][0]["id"], 41);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn hide_batches_moves_at_one_thousand_files() -> Result<()> {
    let (_dir, hidden, mock, mut runner) = setup_hidden(vec![200, 200], false)?;
    let changes: Vec<ente_store::FileChange> = (200..=1200)
        .map(|id| file_change(id, Some(store_file(id, 7)), hidden.world.file33.clone()))
        .collect();
    lock(&runner.store).apply_files(1, &changes, &[], 50)?;
    let reply = run_mutation(
        &mut runner,
        MutateRequest::HideFiles {
            attempt: 49,
            files: (200..=1200).map(|id| sourced(id, 1)).collect(),
        },
    )
    .await?;
    assert_eq!(reply, MutateReply::FilesHidden { attempt: 49 });
    let moves = posts(&mock, "/collections/move-files");
    assert_eq!(moves.len(), 2);
    assert_eq!(moves[0].body["files"].as_array().expect("files").len(), 1000);
    assert_eq!(moves[1].body["files"].as_array().expect("files").len(), 1);
    Ok(())
}
