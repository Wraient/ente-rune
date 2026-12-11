//! Event queue coalescing for the engine's single consumer.
use super::*;

impl Events {
    /// Ordinary backlog is bounded at 64 events; protected auth/media answers can
    /// take it above that (fewer than 128 including admitted commands). Answers to media requests (`ThumbnailReady`, `ThumbnailFailed`,
    /// the single `ThumbnailsOverloaded`) are never evicted: each request
    /// must get one. They stay bounded on their own: no media job starts at `MAX_BACKLOG`
    /// (48) undrained events and at most `MAX_ACTIVE` (8) run, so fewer than 64 are queued.
    pub(crate) fn push(&self, mut event: Event) {
        let mut queue = lock(&self.queue);
        if let Event::ViewerProgress { ticket, .. } = &event {
            queue.retain(|e| !matches!(e, Event::ViewerProgress { ticket: t, .. } if t == ticket));
        }
        // Wakes coalesce by timer identity: a published wake must never remove
        // the wake of a timer that is still armed. A superseded task can push
        // after a newer WakeAt queued its own wake; same-timer wakes still
        // replace each other, so at most one wake per timer id is queued.
        if let Event::ViewerWake { timer, .. } = &event {
            queue.retain(|e| !matches!(e, Event::ViewerWake { timer: t, .. } if t == timer));
        }
        // Progress is replaceable and carries no ordering for the gallery: drop it first so
        // one stage's removal can still coalesce with the previous stage's (a timeline page
        // or restore, by contrast, is never skipped: a removal must stay behind a snapshot
        // queued earlier or the snapshot would resurrect the removed files).
        if matches!(&event, Event::FilesRemoved { .. } | Event::FilesRestored { .. }) {
            queue.retain(|e| !matches!(e, Event::SyncProgress(_)));
        }
        // Only the tail may absorb this payload, and only a payload of the same generation.
        // Anything queued after an older removal (a timeline page, another generation) is an
        // ordering fence: merging across it would deliver the removal before that event.
        if let Event::FilesRemoved { generation, files } = &mut event
            && let Some(Event::FilesRemoved {
                generation: tail_generation,
                files: tail,
            }) = queue.back_mut()
            && tail_generation == generation
        {
            removal::merge_removed(tail, std::mem::replace(files, RemovedFiles::Overflowed));
            drop(queue);
            wake(&self.waker);
            return;
        }
        if let Event::FilesRestored { generation, ids } = &mut event
            && let Some(Event::FilesRestored {
                generation: tail_generation,
                ids: tail,
            }) = queue.back_mut()
            && tail_generation == generation
        {
            // A restored batch is bounded by the producer's ledger; a merge that somehow
            // exceeds the cap keeps the oldest ids and leaves the rest to the reload.
            let _ = removal::merge_sorted_ids(tail, ids);
            drop(queue);
            wake(&self.waker);
            return;
        }
        // A later LoadTimeline supersedes an undrained answer: only the newest requested page
        // is owed, so N undrained requests keep one protected Timeline event, not N. Only one
        // undrained SyncDone is kept too: the latest completion replaces the older one.
        if let Event::Timeline(files) = &mut event
            && removal::supersede_timeline(&mut queue, files)
        {
            drop(queue);
            wake(&self.waker);
            return;
        }
        if matches!(&event, Event::SyncDone(_)) {
            removal::coalesce_sync_done(&mut queue);
        }
        // An unchanged settle likewise keeps only the latest queued settle, and
        // never displaces a queued `SyncDone`, whose reload is still owed.
        if matches!(&event, Event::SyncUnchanged(_)) {
            queue.retain(|e| !matches!(e, Event::SyncUnchanged(_)));
        }
        // Alternating removals and restores cannot merge without changing their order, so an
        // over-long undrained run becomes one explicit overflow marker at its oldest position.
        if let Event::FilesRemoved { generation, .. } | Event::FilesRestored { generation, .. } = &event {
            removal::collapse_sync_notifications(&mut queue, *generation);
        }
        // Progress is replaceable; never accumulate one event per replica page.
        if matches!(&event, Event::SyncProgress(_)) {
            queue.retain(|e| !matches!(e, Event::SyncProgress(_)));
        }
        // The storage report belongs to the latest authentication state: at most one
        // is queued, so a resumed session can never lose it to a full event queue.
        if matches!(&event, Event::SessionStorage(_)) {
            queue.retain(|e| !matches!(e, Event::SessionStorage(_)));
        }
        // At most one overload notice is queued per owner and generation: one generation's
        // notices merge, and an older generation's notice is stale (its fence only grows;
        // `drain_events` drops it anyway). Notices never merge across owners: tokens and
        // watermarks live in each consumer's own attempt space. Its requests are unique by
        // (id, token) and at most `MAX_PENDING`; past that it only says `overflowed`.
        if let Event::ThumbnailsOverloaded {
            generation,
            requests,
            overflowed,
            watermark,
            owner,
        } = &mut event
        {
            queue.retain(
                |e| !matches!(e, Event::ThumbnailsOverloaded { generation: g, owner: o, .. } if o == owner && g < generation),
            );
            let queued = queue.iter_mut().find_map(|e| match e {
                Event::ThumbnailsOverloaded {
                    generation: queued_generation,
                    requests,
                    overflowed,
                    watermark,
                    owner: queued_owner,
                } if queued_owner == owner && queued_generation == generation => {
                    Some((requests, overflowed, watermark))
                }
                _ => None,
            });
            let merged = queued.is_some();
            let (target, flag, cover) = match queued {
                Some((queued, flag, cover)) => {
                    queued.append(requests);
                    // A truncated batch may omit rejections, so its watermark extends the
                    // covered range. A complete batch lists every token it rejects, so it
                    // extends nothing — unless the merge cap below drops some of them.
                    if *overflowed {
                        *cover = (*cover).max(*watermark);
                    }
                    (queued, flag, cover)
                }
                None => (requests, overflowed, watermark),
            };
            let mut seen = std::collections::HashSet::new();
            target.retain(|r| seen.insert((r.id, r.token)));
            if target.len() > engine::MAX_PENDING {
                let dropped = target[engine::MAX_PENDING..].iter().map(|r| r.token).max();
                target.truncate(engine::MAX_PENDING);
                *flag = true;
                // Tokens dropped by the cap were rejected but are now unlisted: they need
                // coverage just like a truncated batch's omissions.
                if let Some(max_dropped) = dropped {
                    *cover = (*cover).max(max_dropped);
                }
            }
            if merged {
                drop(queue);
                wake(&self.waker);
                return;
            }
        }
        if queue.len() >= 64 {
            let terminal = |e: &Event| {
                matches!(
                    e,
                    Event::AuthResult { .. }
                        | Event::Viewer(_)
                        | Event::ViewerWake { .. }
                        | Event::Timeline(_)
                        | Event::SyncDone(_)
                        | Event::SyncUnchanged(_)
                        | Event::FilesRemoved { .. }
                        | Event::FilesRestored { .. }
                        | Event::ThumbnailReady { .. }
                        | Event::ThumbnailFailed { .. }
                        | Event::ThumbnailsOverloaded { .. }
                        | Event::QueryAnswer { .. }
                        | Event::Mutate(_)
                        | Event::PasswordVerified { .. }
                )
            };
            let is_auth = |e: &Event| matches!(e, Event::AuthChanged(_));
            // Ordinary responses (notably `Timeline`) must never evict the latest
            // authentication state: it is the only notification that login succeeded.
            // The storage report is protected the same way: it belongs to that state.
            // An incoming auth state replaces the oldest queued one, so an auth backlog
            // stays bounded; anything else coalesces older auth states away but keeps
            // the latest, even if the queue then exceeds its bound by that one event
            // (as it already can for never-evicted media answers).
            let is_storage = |e: &Event| matches!(e, Event::SessionStorage(_));
            let incoming_auth = is_auth(&event);
            let last_auth = queue.iter().rposition(&is_auth);
            let evict = (queue.iter().position(|e| matches!(e, Event::SyncProgress(_))))
                .or_else(|| queue.iter().position(|e| !terminal(e) && !is_auth(e) && !is_storage(e)))
                .or_else(|| {
                    queue
                        .iter()
                        .enumerate()
                        .position(|(i, e)| is_auth(e) && (incoming_auth || Some(i) != last_auth))
                });
            if let Some(i) = evict {
                queue.remove(i);
            }
        }
        if let Event::FilesRestored { ids, .. } = &mut event {
            ids.sort_unstable();
            ids.dedup();
        }
        queue.push_back(event);
        drop(queue);
        wake(&self.waker);
    }
    pub(crate) fn error(&self, operation: Operation, error: impl std::fmt::Display) {
        self.push(Event::Error {
            operation,
            message: error.to_string(),
        });
    }
    /// Drop queued viewer wakes: `Some(id)` for a re-armed/cancelled timer, `None` for close.
    pub(crate) fn drop_viewer_wakes(&self, timer: Option<u64>) {
        let mut queue = lock(&self.queue);
        match timer {
            Some(id) => queue.retain(|e| !matches!(e, Event::ViewerWake { timer: t, .. } if *t == id)),
            None => queue.retain(|e| !matches!(e, Event::ViewerWake { .. })),
        }
    }
}
