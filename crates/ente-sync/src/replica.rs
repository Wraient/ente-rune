use crate::lock;
use crate::session::Client;
use crate::{Event, Events, Operation};
use anyhow::Result;
use ente_collections::client;
use ente_core::crypto::Key;
use ente_store::{Collection, File, FileChange, Store, TrashChange};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

/// Items whose keys or metadata could not be decrypted or interpreted.
///
/// Ente's web client fails the whole pull on one such item
/// (web/packages/new/photos/services/collection.ts: `getCollections` and
/// `pullCollectionFiles` rethrow `collectionDecryptionError`), so the cursor never advances
/// and every later item, collection and the trash stay unsynced. That is treated as a bug
/// (docs/parity/ledger.md): here the item is skipped, the page's cursor still commits, and
/// the ids are reported once per sync through `Event::Error`. Skipped ids are recorded in the
/// replica with the page, and fail closed: the skipped update could have hidden, archived or
/// deleted the item, so a skipped file, and every membership in a skipped collection, is not
/// visible (timeline, thumbnails, full files) until a later readable update for it arrives or
/// a full resync (logout and login, or a replica reset) clears the record.
#[derive(Default)]
pub struct Skipped {
    pub collections: Vec<i64>,
    pub files: Vec<i64>,
}

impl Skipped {
    fn report(&self, events: &Events) {
        if self.collections.is_empty() && self.files.is_empty() {
            return;
        }
        // Ids only: no names, keys or error text that could carry decrypted content.
        let sample = |ids: &[i64]| ids.iter().take(20).map(i64::to_string).collect::<Vec<_>>().join(",");
        events.error(
            Operation::Sync,
            format!(
                "skipped {} collections [{}] and {} files [{}] that could not be decrypted",
                self.collections.len(),
                sample(&self.collections),
                self.files.len(),
                sample(&self.files),
            ),
        );
    }
}

pub fn collection_changes(
    page: Vec<client::Collection>,
    session: &Client,
    skipped: &mut Vec<i64>,
) -> Result<Vec<(i64, Option<Collection>)>> {
    let mut changes = Vec::with_capacity(page.len());
    for remote in page {
        let id = remote.id;
        if remote.is_deleted() {
            changes.push((id, None));
            continue;
        }
        let interpreted = (ente_photos::collections::decrypt(&remote, session).ok()).and_then(|(key, documents)| {
            ente_photos::collections::interpret(&remote, &key, &documents, session.user_id).ok()
        });
        let Some(c) = interpreted else {
            skipped.push(id);
            continue;
        };
        changes.push((
            id,
            Some(Collection {
                id,
                name: c.name,
                kind: c.kind.name().into(),
                visibility: c.visibility.name().into(),
                remote_json: serde_json::to_string(&remote)?,
            }),
        ));
    }
    Ok(changes)
}

pub fn file_changes(
    page: Vec<client::File>,
    key: &Key,
    user_id: i64,
    skipped: &mut Vec<i64>,
) -> Result<Vec<FileChange>> {
    let mut changes = Vec::with_capacity(page.len());
    for remote in page {
        let id = remote.id;
        let file = if remote.is_deleted() {
            None
        } else {
            let interpreted = (ente_photos::files::decrypt(&remote, key).ok())
                .and_then(|(key, documents)| ente_photos::files::interpret(&remote, &key, &documents, user_id).ok());
            let Some(f) = interpreted else {
                skipped.push(id);
                continue;
            };
            Some(File {
                id,
                title: f.name,
                creation_time: f.created_at_micros,
                kind: f.kind.name().into(),
                width: f.width,
                height: f.height,
                visibility: f.visibility.map_or("visible", |v| v.name()).into(),
            })
        };
        changes.push(FileChange {
            id,
            file,
            remote_json: serde_json::to_string(&remote)?,
        });
    }
    Ok(changes)
}

/// Skips committed before a later stage fails are reported too: the next sync starts after them.
pub async fn sync(
    session: Arc<Client>,
    store: Arc<Mutex<Store>>,
    events: &Events,
    generation: Arc<AtomicU64>,
) -> Result<()> {
    let mut skipped = Skipped::default();
    let result = sync_stages(session, &store, events, &mut skipped, &generation).await;
    skipped.report(events);
    result?;
    events.push(Event::SyncDone(lock(&store).counts()?));
    Ok(())
}

async fn sync_stages(
    session: Arc<Client>,
    store: &Mutex<Store>,
    events: &Events,
    skipped: &mut Skipped,
    generation: &AtomicU64,
) -> Result<()> {
    let mut cursor = lock(store).cursor("collections")?;
    loop {
        let page = client::diff(&session, cursor).await?;
        let next = page.cursor;
        let session = session.clone();
        let mut skipped_here = Vec::new();
        let (changes, skipped_here) = tokio::task::spawn_blocking(move || {
            collection_changes(page.collections, &session, &mut skipped_here).map(|c| (c, skipped_here))
        })
        .await??;
        let epoch = generation.load(Ordering::Acquire);
        let removed = lock(store).apply_collections(&changes, &skipped_here, next)?;
        report_removed(events, epoch, removed);
        skipped.collections.extend(skipped_here);
        events.push(Event::SyncProgress(lock(store).counts()?));
        if next <= cursor {
            break;
        }
        cursor = next;
    }
    let collections = lock(store).collections()?;
    for collection in collections {
        let remote: client::Collection = serde_json::from_str(&collection.remote_json)?;
        let key = Arc::new(remote.open_key(&session)?);
        let mut cursor = lock(store).cursor(&format!("files:{}", collection.id))?;
        loop {
            let page = client::files_diff(&session, collection.id, cursor).await?;
            let next = page.cursor;
            let more = page.has_more;
            let key = key.clone();
            let user_id = session.user_id;
            let mut skipped_here = Vec::new();
            let (changes, skipped_here) = tokio::task::spawn_blocking(move || {
                file_changes(page.files, &key, user_id, &mut skipped_here).map(|c| (c, skipped_here))
            })
            .await??;
            let epoch = generation.load(Ordering::Acquire);
            let removed = lock(store).apply_files(collection.id, &changes, &skipped_here, next)?;
            report_removed(events, epoch, removed);
            skipped.files.extend(skipped_here);
            events.push(Event::SyncProgress(lock(store).counts()?));
            cursor = next;
            if !more {
                break;
            }
        }
    }
    let mut cursor = lock(store).cursor("trash")?;
    loop {
        let page = client::trash_diff(&session, cursor).await?;
        let changes = page
            .entries
            .iter()
            .map(|e| {
                Ok(TrashChange {
                    id: e.file.id,
                    collection_id: e.file.collection_id,
                    removed: e.is_deleted || e.is_restored,
                    remote_json: serde_json::to_string(e)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let epoch = generation.load(Ordering::Acquire);
        let removed = lock(store).apply_trash(&changes, page.cursor)?;
        report_removed(events, epoch, removed);
        cursor = page.cursor;
        if !page.has_more {
            break;
        }
    }
    Ok(())
}

/// Nonblocking, bounded coalescing; no UI consumer is required for sync to finish.
fn report_removed(events: &Events, generation: u64, mut ids: Vec<i64>) {
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return;
    }
    let files = if ids.len() > 65_536 {
        crate::RemovedFiles::Overflowed
    } else {
        crate::RemovedFiles::Ids(ids)
    };
    events.push(Event::FilesRemoved { generation, files });
}

#[cfg(test)]
mod removal_tests {
    use super::*;

    #[test]
    fn undrained_stages_are_bounded_and_do_not_wait_for_a_consumer() {
        let events = crate::tests::test_events();
        for id in 0..10_000 {
            report_removed(&events, 7, vec![id]);
        }
        assert!(
            matches!(lock(&events.queue).front(), Some(Event::FilesRemoved { files: crate::RemovedFiles::Ids(ids), .. }) if ids.len() == 10_000)
        );
        for id in 10_000..70_000 {
            report_removed(&events, 7, vec![id]);
        }
        let queue = lock(&events.queue);
        assert_eq!(queue.len(), 1);
        assert!(matches!(
            queue.front(),
            Some(Event::FilesRemoved {
                generation: 7,
                files: crate::RemovedFiles::Overflowed
            })
        ));
        drop(queue);
        // A replacement generation owns its own payload; retired reports cannot overwrite it.
        report_removed(&events, 8, vec![4]);
        report_removed(&events, 7, vec![5]);
        assert!(
            matches!(lock(&events.queue).front(), Some(Event::FilesRemoved { generation: 8, files: crate::RemovedFiles::Ids(ids) }) if ids == &[4])
        );
    }
}
