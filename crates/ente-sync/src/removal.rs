//! Bounded removal/restore payloads and their sorted merge.
//!
//! A committed replica stage can only publish at most [`MAX_REMOVAL_IDS`] ids; undrained
//! events coalesce by merging sorted batches in one linear pass, so the queue lock never
//! pays repeated vector insertions. Alternating removals and restores cannot merge (their
//! order matters), so at [`MAX_SYNC_NOTIFICATIONS`] the whole undrained notification run is
//! collapsed into one explicit `Overflowed` marker: the gallery then keeps its tiles until
//! the reload instead of growing the queue without bound.

use crate::Event;
use ente_store::File;
use std::collections::VecDeque;

/// Most ids one removal or restore notification carries (512 KiB of `i64`).
pub(crate) const MAX_REMOVAL_IDS: usize = 65_536;

/// Most undrained removal/restore notification events kept in the queue (32 × 512 KiB of
/// payload at the per-event cap). Past this, order cannot be preserved by merging, so the
/// run becomes one explicit overflow notice.
pub(crate) const MAX_SYNC_NOTIFICATIONS: usize = 32;

/// Bounded invalidation payload. Overflow retains the gallery until timeline reload.
#[derive(Debug)]
pub enum RemovedFiles {
    Ids(Vec<i64>),
    Overflowed,
}

/// Merge `incoming` into `target`, both sorted-unique after this call. A large batch is
/// unioned in one linear pass so two ~32k batches never move a billion elements under the
/// queue lock; a small batch (the common one-stage page) is inserted by binary search, which
/// appends for the ascending ids the producer reports. Returns true when the merged unique
/// count would exceed [`MAX_REMOVAL_IDS`] (the caller degrades to
/// [`RemovedFiles::Overflowed`]). On overflow `target` is left untouched.
pub(crate) fn merge_sorted_ids(target: &mut Vec<i64>, incoming: &mut Vec<i64>) -> bool {
    incoming.sort_unstable();
    incoming.dedup();
    if incoming.is_empty() {
        return false;
    }
    if target.is_empty() {
        // Keep `incoming` intact: its caller may publish the same batch.
        target.extend_from_slice(incoming);
        if target.len() > MAX_REMOVAL_IDS {
            target.truncate(MAX_REMOVAL_IDS);
            return true;
        }
        return false;
    }
    if incoming.len() <= 64 {
        for &id in incoming.iter() {
            if let Err(index) = target.binary_search(&id) {
                if target.len() == MAX_REMOVAL_IDS {
                    return true;
                }
                if index == target.len() {
                    target.push(id);
                } else {
                    target.insert(index, id);
                }
            }
        }
        return false;
    }
    let mut merged = Vec::with_capacity((target.len() + incoming.len()).min(MAX_REMOVAL_IDS + 1));
    let (mut i, mut j) = (0, 0);
    while i < target.len() || j < incoming.len() {
        let next = match (target.get(i), incoming.get(j)) {
            (Some(left), Some(right)) if left < right => {
                i += 1;
                *left
            }
            (Some(left), Some(right)) if right < left => {
                j += 1;
                *right
            }
            (Some(left), Some(_)) => {
                i += 1;
                j += 1;
                *left
            }
            (Some(left), None) => {
                i += 1;
                *left
            }
            (None, Some(right)) => {
                j += 1;
                *right
            }
            (None, None) => break,
        };
        if merged.last() == Some(&next) {
            continue;
        }
        if merged.len() == MAX_REMOVAL_IDS {
            return true;
        }
        merged.push(next);
    }
    *target = merged;
    false
}

/// Keep one undrained `Timeline` answer: a newer request replaces the queued page in place.
/// Returns true when the answer was superseded (the caller must not append another event).
pub(crate) fn supersede_timeline(queue: &mut VecDeque<Event>, files: &mut Vec<File>) -> bool {
    if let Some(Event::Timeline(queued)) = queue.iter_mut().rev().find(|e| matches!(e, Event::Timeline(_))) {
        *queued = std::mem::take(files);
        true
    } else {
        false
    }
}

/// Keep one undrained sync completion: the latest `Counts` replaces the older queued one.
/// `SyncDone` only reports success; failures are `Error { operation: Sync | SyncWorker }` and
/// are never folded into it, so a later success cannot mask an earlier error event.
pub(crate) fn coalesce_sync_done(queue: &mut VecDeque<Event>) {
    queue.retain(|e| !matches!(e, Event::SyncDone(_) | Event::SyncUnchanged(_)));
}

/// Collapse an over-long undrained removal/restore run into one `Overflowed` notice at the
/// oldest notification's position. Pages keep their relative order; the overflow marker means
/// "keep the current gallery until the reload", so retiring the whole run loses nothing the
/// cap does not already degrade explicitly.
pub(crate) fn collapse_sync_notifications(queue: &mut VecDeque<Event>, generation: u64) {
    let positions = queue
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, Event::FilesRemoved { .. } | Event::FilesRestored { .. }))
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    if positions.len() < MAX_SYNC_NOTIFICATIONS {
        return;
    }
    for &i in positions.iter().rev() {
        queue.remove(i);
    }
    let at = positions[0].min(queue.len());
    queue.insert(
        at,
        Event::FilesRemoved {
            generation,
            files: RemovedFiles::Overflowed,
        },
    );
}

/// Merge a new removal payload into a queued one of the same generation.
pub(crate) fn merge_removed(target: &mut RemovedFiles, incoming: RemovedFiles) {
    match (&mut *target, incoming) {
        (RemovedFiles::Ids(queued), RemovedFiles::Ids(mut ids)) => {
            if merge_sorted_ids(queued, &mut ids) {
                *target = RemovedFiles::Overflowed;
            }
        }
        (RemovedFiles::Ids(_), RemovedFiles::Overflowed) => *target = RemovedFiles::Overflowed,
        (RemovedFiles::Overflowed, RemovedFiles::Ids(_) | RemovedFiles::Overflowed) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_merge_dedupes_and_preserves_order() {
        let mut target = vec![2, 4, 8];
        let mut incoming = vec![9, 1, 4, 8];
        assert!(!merge_sorted_ids(&mut target, &mut incoming));
        assert_eq!(target, [1, 2, 4, 8, 9]);
    }

    #[test]
    fn merge_reports_overflow_at_the_cap() {
        let mut target = (0..MAX_REMOVAL_IDS as i64).collect();
        let mut incoming = vec![MAX_REMOVAL_IDS as i64];
        assert!(merge_sorted_ids(&mut target, &mut incoming));
        assert_eq!(target.len(), MAX_REMOVAL_IDS, "overflow leaves the old payload intact");
        // Duplicates of already queued ids do not overflow.
        let mut target = (0..MAX_REMOVAL_IDS as i64).collect();
        let mut incoming = vec![0, 7, MAX_REMOVAL_IDS as i64 - 1];
        assert!(!merge_sorted_ids(&mut target, &mut incoming));
    }
}
