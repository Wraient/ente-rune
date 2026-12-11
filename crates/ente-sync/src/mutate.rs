//! Write commands for library mutations: trash, permanent delete, restore,
//! visibility (archive, hidden) and hide/unhide file moves. One terminal
//! [`MutateReply`] per admitted request,
//! echoing the caller-minted attempt; only that reply applies.
//! Official endpoints at rev `82415edd`: `POST /files/trash` (`collection.ts:786`),
//! `POST /trash/delete` (`:804`), `POST /trash/empty` (`trash.ts:147`), `POST /collections/restore-files`
//! (`collection.ts:425`), `PUT` magic-metadata (`file.ts:90`, `collection.ts:1071,1123`). File ids only.

/// Visibility a mutation can set (`ItemVisibility`, `file-metadata.ts:56`):
/// 0 visible, 1 archived, 2 hidden. File *hiding* (`hideFiles`,
/// `collection.ts:1320`) moves memberships and does not set this on the
/// file; album hiding and the viewer visibility update do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryVisibility {
    Visible,
    Archived,
    Hidden,
}

/// One selected file with the collection it was selected in: its viewed
/// membership. Hide/unhide move exactly this membership (official
/// `EnteFile.collectionID`), never every membership the file has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourcedFile {
    pub id: i64,
    pub collection: i64,
}

/// One library mutation. `attempt` is caller-minted and echoed verbatim by the
/// reply. Engine batches at 1,000 (`file.ts:19`); a failure stops later batches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MutateRequest {
    /// Files leave every album for the trash (`/files/trash`).
    MoveToTrash { attempt: u64, files: Vec<i64> },
    /// Files in trash are permanently deleted (`/trash/delete`).
    DeletePermanently { attempt: u64, files: Vec<i64> },
    /// Trash permanently deleted up to the confirmed cutoff (`/trash/empty`).
    EmptyTrash { attempt: u64, last_updated_at: i64 },
    /// Trashed files return to `collection` (`/collections/restore-files`); keys re-wrapped.
    Restore {
        attempt: u64,
        collection: i64,
        files: Vec<i64>,
    },
    /// Set individually archived/visible/hidden on files (`/files/magic-metadata`).
    SetFileVisibility {
        attempt: u64,
        files: Vec<i64>,
        visibility: LibraryVisibility,
    },
    /// Set archived/visible/hidden on one album (owned or sharee route).
    SetCollectionVisibility {
        attempt: u64,
        collection: i64,
        visibility: LibraryVisibility,
    },
    /// Hide files (`hideFiles`, `collection.ts:1326-1346`): grouped by viewed
    /// source (`SourcedFile.collection`); default-hidden group skipped
    /// (`:1329`). Owned source moves to default-hidden
    /// (`/collections/move-files`, re-wrapped); shared removed
    /// (`collection.ts:816`). Exactly the carried membership moves. The
    /// engine MUST make replay safe: a group whose membership is already
    /// at the destination is skipped (never an error), a failure stops
    /// later groups, and committed groups stay committed — so a caller
    /// retry resending every original membership finishes only the rest.
    HideFiles { attempt: u64, files: Vec<SourcedFile> },
    /// Unhide files (`moveToCollection`, `collection.ts:439`): per carried
    /// source, move to `collection`; same replay obligation as `HideFiles`
    /// (already-there groups skip, failures stop later groups); clear
    /// legacy own-hidden visibility.
    UnhideFiles {
        attempt: u64,
        collection: i64,
        files: Vec<SourcedFile>,
    },
}

impl MutateRequest {
    pub fn attempt(&self) -> u64 {
        match self {
            Self::MoveToTrash { attempt, .. }
            | Self::DeletePermanently { attempt, .. }
            | Self::EmptyTrash { attempt, .. }
            | Self::Restore { attempt, .. }
            | Self::SetFileVisibility { attempt, .. }
            | Self::SetCollectionVisibility { attempt, .. }
            | Self::HideFiles { attempt, .. }
            | Self::UnhideFiles { attempt, .. } => *attempt,
        }
    }
}

/// Why a mutation failed (raw server text stays in the engine).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutateFailure {
    /// Worth retrying unchanged (network, 5xx, throttling).
    Transient,
    /// Retrying unchanged cannot succeed (version conflict, not owned).
    Permanent,
}

/// Why a request was refused before any work started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutateRefusal {
    /// No session, or too many mutation replies are still undrained to admit more.
    Closed,
}

/// The one terminal answer to a [`MutateRequest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutateReply {
    MovedToTrash { attempt: u64 },
    DeletedPermanently { attempt: u64 },
    TrashEmptied { attempt: u64 },
    Restored { attempt: u64, collection: i64 },
    FileVisibilitySet { attempt: u64 },
    CollectionVisibilitySet { attempt: u64, collection: i64 },
    FilesHidden { attempt: u64 },
    FilesUnhidden { attempt: u64, collection: i64 },
    Failed { attempt: u64, reason: MutateFailure },
    Refused { attempt: u64, reason: MutateRefusal },
}

impl MutateReply {
    pub fn attempt(&self) -> u64 {
        match self {
            Self::MovedToTrash { attempt }
            | Self::DeletedPermanently { attempt }
            | Self::TrashEmptied { attempt }
            | Self::Restored { attempt, .. }
            | Self::FileVisibilitySet { attempt }
            | Self::CollectionVisibilitySet { attempt, .. }
            | Self::FilesHidden { attempt }
            | Self::FilesUnhidden { attempt, .. }
            | Self::Failed { attempt, .. }
            | Self::Refused { attempt, .. } => *attempt,
        }
    }
}

use crate::lock;
use crate::session::Client;
use ente_collections::client::{Collection as RemoteCollection, EncryptedMetadata, File as RemoteFile};
use ente_core::{
    b64,
    crypto::{Key, blob, secretbox},
};
use ente_store::Store;
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

/// Official batch size (`web/packages/new/photos/services/file.ts:19`): batches run
/// sequentially, a failure stops later batches, and earlier ones stay committed (the
/// next sync reconciles), exactly like the official `batched` loop.
const BATCH: usize = 1000;
/// Undrained terminal replies at which admission refuses more work, the same bound
/// query answers use: an undrained consumer must not pile up replies it never reads.
const MAX_UNDRAINED_REPLIES: usize = 16;

/// Runs one admitted request to its single terminal reply. Signed-out and
/// over-bound requests are refused before any work starts; every other outcome is
/// the operation's success reply or one `Failed`. The bool is whether the replica
/// must reconcile by syncing: the operation applied, or an earlier batch committed
/// before a later one failed (a partial commit still syncs, so the retry below
/// sees the committed batches as already applied and skips them).
pub(crate) async fn execute(
    session: Option<Arc<Client>>,
    store: Arc<Mutex<Store>>,
    request: MutateRequest,
    undrained_replies: usize,
) -> (MutateReply, bool) {
    let attempt = request.attempt();
    let refused = MutateReply::Refused {
        attempt,
        reason: MutateRefusal::Closed,
    };
    if undrained_replies >= MAX_UNDRAINED_REPLIES {
        return (refused, false);
    }
    let Some(session) = session else {
        return (refused, false);
    };
    let mut committed = false;
    match run(&session, &store, &request, &mut committed).await {
        Ok(reply) => (reply, true),
        Err(reason) => (MutateReply::Failed { attempt, reason }, committed),
    }
}

/// One authenticated API call. Raw server text never leaves this function: the
/// reply carries only the failure class, retryable statuses included.
async fn request(session: &Client, put: bool, path: &str, body: &Value) -> Result<(), MutateFailure> {
    let builder = if put {
        session.api.put(path)
    } else {
        session.api.post(path)
    };
    let classify = |error: ente_core::http::Error| {
        if error.is_retryable() || error.is_connect() || error.is_timeout() {
            MutateFailure::Transient
        } else {
            MutateFailure::Permanent
        }
    };
    let response = builder.json(body).send().await.map_err(classify)?;
    response.error_for_code().await.map(|_| ()).map_err(classify)
}

/// `ItemVisibility` wire values (`web/packages/media/file-metadata.ts:56`).
fn visibility_value(visibility: LibraryVisibility) -> i64 {
    match visibility {
        LibraryVisibility::Visible => 0,
        LibraryVisibility::Archived => 1,
        LibraryVisibility::Hidden => 2,
    }
}

fn parse_file(json: &str) -> Result<RemoteFile, MutateFailure> {
    serde_json::from_str(json).map_err(|_| MutateFailure::Permanent)
}

fn parse_collection(json: &str) -> Result<RemoteCollection, MutateFailure> {
    serde_json::from_str(json).map_err(|_| MutateFailure::Permanent)
}

fn collection_remote(store: &Mutex<Store>, id: i64) -> Result<RemoteCollection, MutateFailure> {
    let stored = lock(store).collection(id).map_err(|_| MutateFailure::Permanent)?;
    parse_collection(&stored.ok_or(MutateFailure::Permanent)?.remote_json)
}

/// Merges one visibility update over the existing private magic metadata and
/// re-encrypts it, keeping the remote version: official
/// `updateFilesPrivateMagicMetadata` spreads `{...magicMetadata?.data, ...updates}`
/// at `magicMetadata?.version` (`file.ts`), and `createMagicMetadata` then drops
/// nullish entries and recounts (never overwrite: an undecryptable or malformed
/// existing payload fails closed instead of being replaced). Encryption is
/// `encryptMetadataJSON` — JSON under a secretstream final tag
/// (`libsodium.ts:119`) — which vendored `blob::encrypt_json` matches on the wire.
fn merged_magic(
    existing: Option<&EncryptedMetadata>,
    key: &Key,
    visibility: LibraryVisibility,
) -> Result<Value, MutateFailure> {
    let (version, mut data) = match existing {
        Some(metadata) => {
            let plaintext = metadata.decrypt(key).map_err(|_| MutateFailure::Permanent)?;
            let value: Value = serde_json::from_slice(&plaintext).map_err(|_| MutateFailure::Permanent)?;
            let object = value.as_object().ok_or(MutateFailure::Permanent)?.clone();
            (
                metadata.extra.get("version").and_then(Value::as_i64).unwrap_or(1),
                object,
            )
        }
        None => (1, Map::new()),
    };
    data.insert("visibility".into(), json!(visibility_value(visibility)));
    data.retain(|_, value| !value.is_null());
    let count = i64::try_from(data.len()).map_err(|_| MutateFailure::Permanent)?;
    let encrypted = blob::encrypt_json(&Value::Object(data), key).map_err(|_| MutateFailure::Permanent)?;
    Ok(json!({
        "version": version,
        "count": count,
        "data": b64::encode(&encrypted.encrypted_data),
        "header": b64::encode(encrypted.decryption_header.as_bytes()),
    }))
}

/// Executes the operation, marking `committed` once any batch posts successfully.
/// Replica envelopes are read under brief store locks and never across a request;
/// a file the replica cannot resolve fails permanently before its batch is posted.
/// An empty file list posts nothing and still succeeds, like official `batched`.
async fn run(
    session: &Client,
    store: &Mutex<Store>,
    op: &MutateRequest,
    committed: &mut bool,
) -> Result<MutateReply, MutateFailure> {
    match op {
        // `POST /files/trash` items (`collection.ts:786`): one item per file, as web
        // sends. The server rejects duplicate fileIDs and collections the user does
        // not own, and trashing marks every membership of the file deleted anyway,
        // so resolve one owned collection per file from the replica.
        MutateRequest::MoveToTrash { attempt, files } => {
            let mut items = Vec::with_capacity(files.len());
            let mut seen = std::collections::HashSet::new();
            for id in files {
                if !seen.insert(*id) {
                    continue;
                }
                let collections = lock(store)
                    .file_collections(*id)
                    .map_err(|_| MutateFailure::Permanent)?;
                if collections.is_empty() {
                    // Already trashed by an earlier committed batch and reconciled:
                    // skipping it lets a retry of the whole selection finish.
                    let trashed = lock(store)
                        .trash_key_envelope(*id)
                        .map_err(|_| MutateFailure::Permanent)?;
                    if trashed.is_none() {
                        return permanent();
                    }
                    continue;
                }
                let mut owned = None;
                for collection_id in collections {
                    if collection_remote(store, collection_id)?.owner.id == session.user_id {
                        owned = Some(collection_id);
                        break;
                    }
                }
                let Some(collection_id) = owned else {
                    return permanent();
                };
                items.push(json!({"fileID": id, "collectionID": collection_id}));
            }
            for batch in items.chunks(BATCH) {
                request(session, false, "/files/trash", &json!({"items": batch})).await?;
                *committed = true;
            }
            Ok(MutateReply::MovedToTrash { attempt: *attempt })
        }
        // `POST /trash/delete` (`collection.ts:804`).
        MutateRequest::DeletePermanently { attempt, files } => {
            for batch in files.chunks(BATCH) {
                request(session, false, "/trash/delete", &json!({"fileIDs": batch})).await?;
                *committed = true;
            }
            Ok(MutateReply::DeletedPermanently { attempt: *attempt })
        }
        // `POST /trash/empty` (`trash.ts:147`): `last_updated_at` is the confirmed
        // page's trash cursor, so only what was confirmed is deleted.
        MutateRequest::EmptyTrash {
            attempt,
            last_updated_at,
        } => {
            request(
                session,
                false,
                "/trash/empty",
                &json!({"lastUpdatedAt": last_updated_at}),
            )
            .await?;
            Ok(MutateReply::TrashEmptied { attempt: *attempt })
        }
        // `POST /collections/restore-files` (`collection.ts:425`): each file key is
        // opened from its trash envelope under the source collection key and
        // re-wrapped under the destination key with `encryptWithCollectionKey`
        // (`collection.ts:774`): `encryptBox(file.key, collection.key)` is libsodium
        // `crypto_secretbox_easy` with a fresh random nonce (`libsodium.ts:65`),
        // wire-identical to vendored `secretbox::encrypt`.
        MutateRequest::Restore {
            attempt,
            collection,
            files,
        } => {
            let target = collection_remote(store, *collection)?;
            let target_key = target.open_key(session).map_err(|_| MutateFailure::Permanent)?;
            for batch in files.chunks(BATCH) {
                let mut items = Vec::with_capacity(batch.len());
                for id in batch {
                    let envelope = lock(store)
                        .trash_key_envelope(*id)
                        .map_err(|_| MutateFailure::Permanent)?;
                    let Some((file_json, collection_json)) = envelope else {
                        // Already restored by an earlier committed batch and
                        // reconciled (the membership is back): skip so a retry
                        // of the whole selection can finish.
                        let restored = lock(store)
                            .file_collections(*id)
                            .map_err(|_| MutateFailure::Permanent)?;
                        if !restored.contains(collection) {
                            return permanent();
                        }
                        continue;
                    };
                    let remote = parse_file(&file_json)?;
                    let source = parse_collection(&collection_json)?;
                    let source_key = source.open_key(session).map_err(|_| MutateFailure::Permanent)?;
                    let file_key = remote.open_key(&source_key).map_err(|_| MutateFailure::Permanent)?;
                    let sealed = secretbox::encrypt(file_key.as_bytes(), &target_key);
                    items.push(json!({
                        "id": id,
                        "encryptedKey": b64::encode(&sealed.encrypted_data),
                        "keyDecryptionNonce": b64::encode(sealed.nonce.as_bytes()),
                    }));
                }
                if items.is_empty() {
                    continue;
                }
                request(
                    session,
                    false,
                    "/collections/restore-files",
                    &json!({"collectionID": collection, "files": items}),
                )
                .await?;
                *committed = true;
            }
            Ok(MutateReply::Restored {
                attempt: *attempt,
                collection: *collection,
            })
        }
        // `PUT /files/magic-metadata` (`file.ts:90`) over a versioned merge of each
        // file's current private metadata under its file key. Another owner's file
        // has no owner visibility to set (`files.rs` interpret), so it fails closed.
        MutateRequest::SetFileVisibility {
            attempt,
            files,
            visibility,
        } => {
            for batch in files.chunks(BATCH) {
                let mut list = Vec::with_capacity(batch.len());
                for id in batch {
                    let (file_json, collection_json) = lock(store)
                        .file_envelope(*id)
                        .map_err(|_| MutateFailure::Permanent)?
                        .ok_or(MutateFailure::Permanent)?;
                    let remote = parse_file(&file_json)?;
                    if remote.owner_id != session.user_id {
                        return permanent();
                    }
                    let source = parse_collection(&collection_json)?;
                    let collection_key = source.open_key(session).map_err(|_| MutateFailure::Permanent)?;
                    let file_key = remote.open_key(&collection_key).map_err(|_| MutateFailure::Permanent)?;
                    let merged = merged_magic(remote.magic_metadata.as_ref(), &file_key, *visibility)?;
                    list.push(json!({"id": id, "magicMetadata": merged}));
                }
                request(session, true, "/files/magic-metadata", &json!({"metadataList": list})).await?;
                *committed = true;
            }
            Ok(MutateReply::FileVisibilitySet { attempt: *attempt })
        }
        // Owned albums take the private route, shared-in albums the sharee route
        // (`collection.ts:990` `updateCollectionVisibility`; PUTs at `:1071`, `:1123`).
        MutateRequest::SetCollectionVisibility {
            attempt,
            collection,
            visibility,
        } => {
            let remote = collection_remote(store, *collection)?;
            let key = remote.open_key(session).map_err(|_| MutateFailure::Permanent)?;
            let (path, existing) = if remote.owner.id == session.user_id {
                ("/collections/magic-metadata", remote.magic_metadata.as_ref())
            } else {
                (
                    "/collections/sharee-magic-metadata",
                    remote.shared_magic_metadata.as_ref(),
                )
            };
            let merged = merged_magic(existing, &key, *visibility)?;
            request(session, true, path, &json!({"id": collection, "magicMetadata": merged})).await?;
            Ok(MutateReply::CollectionVisibilitySet {
                attempt: *attempt,
                collection: *collection,
            })
        }
        // H1 lands the move-files/remove-files execution (default-hidden
        // find-or-create, per-source grouping, key re-wrap like Restore);
        // until then every hide/unhide fails closed and syncs nothing.
        MutateRequest::HideFiles { .. } | MutateRequest::UnhideFiles { .. } => permanent(),
    }
}

/// Counts undrained replies, runs the request, and queues its one terminal reply.
/// Returns whether the runner must reconcile by syncing (applied, or a partial
/// batch committed before a later failure).
pub(crate) async fn dispatch(
    events: &crate::Events,
    session: Option<Arc<Client>>,
    store: Arc<Mutex<Store>>,
    request: MutateRequest,
) -> bool {
    let undrained = lock(&events.queue)
        .iter()
        .filter(|event| matches!(event, crate::Event::Mutate(_)))
        .count();
    let (reply, reconcile) = execute(session, store, request, undrained).await;
    events.push(crate::Event::Mutate(reply));
    reconcile
}

fn permanent<T>() -> Result<T, MutateFailure> {
    Err(MutateFailure::Permanent)
}
