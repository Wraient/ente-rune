use crate::lock;
use crate::removal::{self, MAX_REMOVAL_IDS};
use crate::session::Client;
use crate::{Event, Events, Operation};
use anyhow::Result;
use ente_collections::client;
use ente_core::crypto::Key;
use ente_store::{Collection, File, FileChange, Store, TrashChange};
use std::sync::{Arc, Mutex};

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

#[cfg(test)]
pub fn file_changes(
    page: Vec<client::File>,
    key: &Key,
    user_id: i64,
    skipped: &mut Vec<i64>,
) -> Result<Vec<FileChange>> {
    Ok(file_changes_with_captions(page, key, user_id, skipped)?.0)
}

/// [`file_changes`] plus each readable file's caption from public magic metadata
/// (`vendor/ente/photos/src/files.rs:27,185`), which sync writes to `files.caption`
/// (migration 007) so search never decrypts envelopes per query. Deleted and skipped
/// files carry no caption row.
/// `file_changes` output plus each readable file's `(id, caption)` row for the store.
pub type FileChangesWithCaptions = (Vec<FileChange>, Vec<(i64, Option<String>)>);

pub fn file_changes_with_captions(
    page: Vec<client::File>,
    key: &Key,
    user_id: i64,
    skipped: &mut Vec<i64>,
) -> Result<FileChangesWithCaptions> {
    let mut changes = Vec::with_capacity(page.len());
    let mut captions = Vec::new();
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
            captions.push((id, f.caption.clone()));
            Some(File {
                id,
                owner_id: remote.owner_id,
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
    Ok((changes, captions))
}

/// Per gallery generation, the bounded set of ids already reported removed. After every
/// committed stage the engine checks which of them are visible again and publishes
/// `FilesRestored`, so a later stage (a restore, or a move whose destination album sorts
/// after the source) does not have to wait for the timeline reload to succeed.
#[derive(Default)]
pub(crate) struct RemovalLedger {
    generation: u64,
    ids: Vec<i64>,
    overflowed: bool,
    /// A stage committed changes but no terminal sync answer has published
    /// them yet (the sync failed after committing, so the retry's diffs are
    /// empty). The next successful publication must be `SyncDone` however
    /// empty that retry is, or a settled gallery/albums list never reloads
    /// the committed rows. Cleared when a publication succeeds.
    committed_unpublished: bool,
}

pub(crate) enum Recorded {
    None,
    Ids(Vec<i64>),
    Overflowed,
}

impl RemovalLedger {
    fn begin(&mut self, generation: u64) {
        if self.generation != generation {
            self.ids.clear();
            self.overflowed = false;
            self.generation = generation;
        }
    }

    /// Record this stage's removals. Returns the ids to publish for them, or `Overflowed` when
    /// restores can no longer be tracked id by id (gallery keeps tiles until a reload).
    pub(crate) fn record(&mut self, generation: u64, mut removed: Vec<i64>) -> Recorded {
        self.begin(generation);
        removed.sort_unstable();
        removed.dedup();
        if removed.is_empty() {
            return Recorded::None;
        }
        if self.overflowed {
            return Recorded::Overflowed;
        }
        if removed.len() > MAX_REMOVAL_IDS || removal::merge_sorted_ids(&mut self.ids, &mut removed) {
            self.ids.clear();
            self.overflowed = true;
            return Recorded::Overflowed;
        }
        Recorded::Ids(removed)
    }

    /// Sign-out clears the replica; the reported-removal state belongs to that replica and
    /// must not leak into the next session (an overflow would suppress its first removals).
    pub(crate) fn reset(&mut self) {
        self.ids.clear();
        self.overflowed = false;
        self.generation = 0;
        self.committed_unpublished = false;
    }

    /// A committed stage with changes: the obligation to publish a `SyncDone`
    /// for them survives this attempt failing (its cursor already advanced,
    /// so the retry will see empty diffs).
    pub(crate) fn note_committed(&mut self) {
        self.committed_unpublished = true;
    }

    pub(crate) fn committed_unpublished(&self) -> bool {
        self.committed_unpublished
    }

    #[cfg(test)]
    pub(crate) fn tracked(&self) -> &[i64] {
        &self.ids
    }

    #[cfg(test)]
    pub(crate) fn overflowed(&self) -> bool {
        self.overflowed
    }

    pub(crate) fn finish(&mut self, generation: u64) {
        // Keep same-generation ids: a later sync's restore must still probe them and
        // publish `FilesRestored`; they retire on the probe or generation change.
        self.begin(generation);
        self.overflowed = false;
        self.committed_unpublished = false;
    }
}

/// Skips committed before a later stage fails are reported too: the next sync starts after them.
pub async fn sync(
    session: Arc<Client>,
    store: Arc<Mutex<Store>>,
    events: &Events,
    epoch: u64,
    ledger: Arc<Mutex<RemovalLedger>>,
) -> Result<()> {
    let mut skipped = Skipped::default();
    // One-time caption backfill for rows synced before migration 007 (diff cursors
    // never resend them); a no-op once done. Runs here, on the sync task's blocking
    // pool, before any diff stage commits new rows.
    crate::search::caption_backfill(session.clone(), store.clone()).await?;
    let result = sync_stages(session, &store, events, &mut skipped, epoch, &ledger).await;
    skipped.report(events);
    let changed = result?;
    publish_sync_done(events, &ledger, epoch, changed, || Ok(lock(&store).counts()?))
}

/// Publish the sync's terminal answer only after the count read succeeds. A failed
/// post-commit read keeps the ledger so a same-generation retry can still report the
/// restores it has not delivered yet; the gallery gets the sync error and retries.
/// A sync whose diff pages were all empty committed nothing: it settles as
/// `SyncUnchanged` so a settled (`Live`) gallery does not reload (issue #189: the
/// periodic and focus syncs must stay quiet when nothing is new), while the initial
/// `Syncing` feed still settles through the same answer.
pub(crate) fn publish_sync_done(
    events: &Events,
    ledger: &Mutex<RemovalLedger>,
    generation: u64,
    changed: bool,
    counts: impl FnOnce() -> Result<ente_store::Counts>,
) -> Result<()> {
    let counts = counts()?;
    // An earlier attempt that committed and then failed left an obligation:
    // this (possibly empty) retry still publishes `SyncDone` for those rows.
    // `finish` clears the obligation only on this successful path; a failed
    // count read above leaves it for the retry, like the removal ids.
    let changed = changed || lock(ledger).committed_unpublished();
    lock(ledger).finish(generation);
    events.push(if changed {
        Event::SyncDone(counts)
    } else {
        Event::SyncUnchanged(counts)
    });
    Ok(())
}

async fn sync_stages(
    session: Arc<Client>,
    store: &Mutex<Store>,
    events: &Events,
    skipped: &mut Skipped,
    epoch: u64,
    ledger: &Mutex<RemovalLedger>,
) -> Result<bool> {
    // Whether any diff page carried a change (an update or a deletion). An
    // all-empty sync commits nothing and settles as `SyncUnchanged`.
    let mut changed = false;
    // Pre-stage snapshot: the file loop's set, plus envelopes for collections deleted later.
    let known = lock(store).collections()?;
    let mut current = known
        .into_iter()
        .map(|collection| (collection.id, collection))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut collection_json = current
        .values()
        .map(|collection| (collection.id, collection.remote_json.clone()))
        .collect::<std::collections::HashMap<_, _>>();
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
        for (id, change) in &changes {
            match change {
                Some(collection) => {
                    current.insert(*id, collection.clone());
                    collection_json.insert(*id, collection.remote_json.clone());
                }
                None => {
                    current.remove(id);
                }
            }
        }
        let removed = lock(store).apply_collections(&changes, &skipped_here, next)?;
        // A page carrying only undecryptable items still commits: recording
        // them hides previously visible rows. Note the publication obligation
        // before reporting removals — their probe can fail after the commit
        // (and cursor advance) already landed.
        let committed = !changes.is_empty() || !skipped_here.is_empty();
        if committed {
            changed = true;
            lock(ledger).note_committed();
        }
        report_stage(events, store, ledger, epoch, removed)?;
        skipped.collections.extend(skipped_here);
        // Progress only for a page that committed something: an empty page
        // (the usual periodic-sync case) must not wake the UI at all.
        if !changes.is_empty() {
            events.push(Event::SyncProgress(lock(store).counts()?));
        }
        if next <= cursor {
            break;
        }
        cursor = next;
    }
    for collection in current.values() {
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
            let (changes, captions, skipped_here) = tokio::task::spawn_blocking(move || {
                file_changes_with_captions(page.files, &key, user_id, &mut skipped_here)
                    .map(|(c, captions)| (c, captions, skipped_here))
            })
            .await??;
            let removed = lock(store).apply_files(collection.id, &changes, &skipped_here, next)?;
            if !captions.is_empty() {
                lock(store).set_captions(&captions, None, false)?;
            }
            let committed = !changes.is_empty() || !skipped_here.is_empty();
            if committed {
                changed = true;
                lock(ledger).note_committed();
            }
            report_stage(events, store, ledger, epoch, removed)?;
            skipped.files.extend(skipped_here);
            if !changes.is_empty() {
                events.push(Event::SyncProgress(lock(store).counts()?));
            }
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
                    file_json: Some(serde_json::to_string(&e.file)?),
                    collection_json: collection_json.get(&e.file.collection_id).cloned(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let removed = lock(store).apply_trash(&changes, page.cursor)?;
        if !changes.is_empty() {
            changed = true;
            lock(ledger).note_committed();
        }
        report_stage(events, store, ledger, epoch, removed)?;
        cursor = page.cursor;
        if !page.has_more {
            break;
        }
    }
    Ok(changed)
}

/// Publish a committed stage's removals, then any earlier removal that this stage made
/// visible again. Both notifications carry one generation and stay behind every event already
/// queued (the queue merges only a same-generation tail).
pub(crate) fn report_stage(
    events: &Events,
    store: &Mutex<Store>,
    ledger: &Mutex<RemovalLedger>,
    generation: u64,
    removed: Vec<i64>,
) -> Result<()> {
    let mut ledger = lock(ledger);
    match ledger.record(generation, removed) {
        Recorded::None => {}
        Recorded::Overflowed => {
            events.push(Event::FilesRemoved {
                generation,
                files: crate::RemovedFiles::Overflowed,
            });
            return Ok(());
        }
        Recorded::Ids(ids) => events.push(Event::FilesRemoved {
            generation,
            files: crate::RemovedFiles::Ids(ids),
        }),
    }
    if ledger.ids.is_empty() {
        return Ok(());
    }
    // Take the set so the visibility probe does not copy up to 65,536 ids under the lock.
    let mut candidates = std::mem::take(&mut ledger.ids);
    let visible = match lock(store).visible_among(&candidates) {
        Ok(visible) => visible,
        Err(e) => {
            ledger.ids = candidates;
            return Err(e.into());
        }
    };
    candidates.retain(|id| visible.binary_search(id).is_err());
    ledger.ids = candidates;
    if !visible.is_empty() {
        events.push(Event::FilesRestored {
            generation,
            ids: visible,
        });
    }
    Ok(())
}

/// Test-only producer for the queue bound; production stages go through [`report_stage`].
#[cfg(test)]
fn report_removed(events: &Events, generation: u64, mut ids: Vec<i64>) {
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return;
    }
    let files = if ids.len() > MAX_REMOVAL_IDS {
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
    fn publish_changed_commits_done_unchanged_settles() {
        let events = crate::tests::test_events();
        let ledger = Mutex::new(RemovalLedger::default());
        let counts = || {
            Ok(ente_store::Counts {
                collections: 0,
                files: 0,
                trash: 0,
            })
        };
        publish_sync_done(&events, &ledger, 1, true, counts).unwrap();
        publish_sync_done(&events, &ledger, 1, false, counts).unwrap();
        let queue = lock(&events.queue);
        assert_eq!(queue.len(), 2, "{queue:?}");
        assert!(matches!(queue.front(), Some(Event::SyncDone(_))), "{queue:?}");
        assert!(matches!(queue.back(), Some(Event::SyncUnchanged(_))), "{queue:?}");
    }

    /// A sync that committed a page and then failed (cursor already advanced)
    /// leaves an obligation: the empty retry still publishes `SyncDone` for
    /// those rows, a failed count read keeps the obligation, and a genuinely
    /// empty sync after a successful publication settles unchanged again.
    #[test]
    fn failed_attempt_obligation_makes_empty_retry_publish_done() {
        let events = crate::tests::test_events();
        let ledger = Mutex::new(RemovalLedger::default());
        let counts = || {
            Ok(ente_store::Counts {
                collections: 0,
                files: 0,
                trash: 0,
            })
        };
        lock(&ledger).note_committed();
        assert!(lock(&ledger).committed_unpublished());
        let failed = publish_sync_done(&events, &ledger, 1, false, || Err(anyhow::anyhow!("count read failed")));
        assert!(failed.is_err());
        assert!(
            lock(&ledger).committed_unpublished(),
            "failed count read keeps the obligation"
        );
        assert!(lock(&events.queue).is_empty(), "nothing published yet");

        publish_sync_done(&events, &ledger, 1, false, counts).unwrap();
        assert!(
            !lock(&ledger).committed_unpublished(),
            "publication clears the obligation"
        );
        publish_sync_done(&events, &ledger, 1, false, counts).unwrap();
        let queue = lock(&events.queue);
        assert_eq!(queue.len(), 2, "{queue:?}");
        assert!(matches!(queue.front(), Some(Event::SyncDone(_))), "{queue:?}");
        assert!(matches!(queue.back(), Some(Event::SyncUnchanged(_))), "{queue:?}");
    }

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
        // Only the tail coalesces, so a retired generation cannot jump ahead of a newer
        // queued payload: both are delivered in order and the gallery drops the stale one.
        let binding = lock(&events.queue);
        let queue = binding.iter().collect::<Vec<_>>();
        assert!(
            matches!(queue[..], [Event::FilesRemoved { generation: 7, .. }, Event::FilesRemoved { generation: 8, files: crate::RemovedFiles::Ids(ids) }, Event::FilesRemoved { generation: 7, files: crate::RemovedFiles::Ids(tail) }] if ids == &[4] && tail == &[5])
        );
    }

    #[test]
    fn removal_behind_a_queued_timeline_page_is_not_coalesced_across_it() {
        let events = crate::tests::test_events();
        events.push(Event::FilesRemoved {
            generation: 3,
            files: crate::RemovedFiles::Ids(vec![11]),
        });
        events.push(Event::Timeline(vec![]));
        events.push(Event::FilesRemoved {
            generation: 3,
            files: crate::RemovedFiles::Ids(vec![22]),
        });
        let binding = lock(&events.queue);
        let queue = binding.iter().collect::<Vec<_>>();
        assert!(
            matches!(queue[..], [
                Event::FilesRemoved { generation: 3, files: crate::RemovedFiles::Ids(first) },
                Event::Timeline(_),
                Event::FilesRemoved { generation: 3, files: crate::RemovedFiles::Ids(second) },
            ] if first == &[11] && second == &[22]),
            "the later removal must stay behind the queued page: {queue:?}"
        );
    }
}
