//! Runs the albums machine's effects: the paged engine query, cover decodes through
//! `ente-media`'s pool, and the terminal answers that feed back into [`crate::machine`].
//!
//! The shell owns the engine and the window waker. It links its handle once boot has one and
//! feeds one engine stream to this feature; fixtures and headless albums never open a profile.

#![forbid(unsafe_code)]

use std::collections::VecDeque;

use ente_media::{DecodeExecutor, DecodePool, DropReason, Job, ManualDecodePool, SubmitError, Wake};
use ente_sync::auth::AuthState;
use ente_sync::{
    Command, EngineHandle, Event as EngineEvent, QueryAnswer, QueryFailure, QueryOwner, QueryRequest, QueryTicket,
};
use rune::{Tx, Waker};

use crate::loader::{self, LoaderEffect, LoaderEvent, LoaderState};
use crate::machine::{AlbumsEffect, AlbumsEvent, AlbumsState, CoverSource, LayoutState, SortBy, advance_with};
use crate::sort_menu::{self, SortMenuEvent, SortMenuState};
use crate::{Albums, EngineLink, PoolSlot};

/// Decode threads: covers are small; the UI and sync threads need cores too (gallery precedent).
const DECODE_WORKERS: usize = 2;
/// Queued cover decodes, well above one visible window (`covers::MAX_COVER_ENTRIES`).
pub const DECODE_QUEUE: usize = 256;

impl Albums {
    pub fn start(&mut self, waker: &Waker) {
        if matches!(&self.pool, PoolSlot::Started(_)) {
            return;
        }
        let wake: Wake = waker.clone();
        let built: std::io::Result<Box<dyn DecodeExecutor>> = if matches!(&self.pool, PoolSlot::Manual) {
            Ok(Box::new(ManualDecodePool::new(DECODE_QUEUE, wake)))
        } else {
            DecodePool::new(DECODE_WORKERS, DECODE_QUEUE, wake).map(|pool| Box::new(pool) as Box<dyn DecodeExecutor>)
        };
        match built {
            Ok(pool) => self.pool = PoolSlot::Started(pool),
            // A missing decoder only leaves cover placeholders; no album data is lost.
            Err(error) => log::warn!("albums: cover decode pool unavailable: {error}"),
        }
    }

    /// Adopts the shell's engine and the consumer identities allocated for this feature.
    /// A restart replaces the handle and owners; a page in flight on the old handle is
    /// aborted and its attempt settles as failed, so nothing waits for an answer that
    /// cannot come. Live cover fetches belong to the old engine's queue, which nobody
    /// drains after the switch, so they need no fence: their answers can never arrive.
    pub fn link_engine(&mut self, engine: EngineHandle, owner: QueryOwner) {
        let generation = engine.worker_generation();
        let thumb_owner = engine.thumb_owner();
        self.engine = EngineLink::Linked {
            engine,
            owner,
            thumb_owner,
            generation,
        };
        self.next_ticket = 0;
        let effects = loader::step(
            &mut self.loader,
            LoaderEvent::Abort {
                message: "the engine restarted".into(),
            },
        );
        let mut events = VecDeque::new();
        let mut rebuild = false;
        self.run_loader(effects, &mut events);
        self.drain_events(&mut events, &mut rebuild);
        self.signed_in = false;
    }

    /// Feeds one engine event. Query answers are accepted only from this feature's own
    /// `QueryOwner` and worker generation; the loader additionally checks the ticket and
    /// query it names, so a stale or foreign page changes nothing. Thumbnail answers are
    /// accepted only for this feature's own [`ThumbOwner`](ente_sync::ThumbOwner): the
    /// gallery timeline shares the same engine queue, and its answers carry its own
    /// owner, so each feature matches only its own attempts.
    pub fn engine_event(&mut self, event: &EngineEvent) -> bool {
        match event {
            EngineEvent::ThumbnailReady {
                id,
                generation,
                token,
                jpeg,
                owner,
            } => {
                if self.thumb_owner() != Some(*owner) {
                    return false;
                }
                self.handle(
                    AlbumsEvent::CoverThumbReady {
                        file_id: *id,
                        token: *token,
                        engine_generation: *generation,
                        jpeg: jpeg.clone(),
                    },
                    None,
                )
            }
            EngineEvent::ThumbnailFailed {
                id,
                generation,
                token,
                owner,
                ..
            } => {
                if self.thumb_owner() != Some(*owner) {
                    return false;
                }
                self.handle(
                    AlbumsEvent::CoverThumbFailed {
                        file_id: *id,
                        token: *token,
                        engine_generation: *generation,
                    },
                    None,
                )
            }
            EngineEvent::ThumbnailsOverloaded {
                generation,
                requests,
                overflowed,
                watermark: _,
                owner,
            } => {
                if self.thumb_owner() != Some(*owner) {
                    return false;
                }
                // The watermark lives in this owner's attempt space (one batch, one
                // owner), but albums fail closed without timers instead of deferring,
                // so only the listed attempts and the truncation flag matter.
                self.handle(
                    AlbumsEvent::CoversOverloaded {
                        requests: requests.clone(),
                        overflowed: *overflowed,
                        engine_generation: *generation,
                    },
                    None,
                )
            }
            EngineEvent::QueryAnswer {
                owner,
                ticket,
                query,
                result,
            } => {
                let EngineLink::Linked {
                    owner: mine,
                    generation,
                    ..
                } = &self.engine
                else {
                    return false;
                };
                if owner != mine || ticket.generation != *generation {
                    return false;
                }
                self.answer(*ticket, *query, result.clone())
            }
            EngineEvent::AuthChanged(auth) => match auth {
                AuthState::SignedIn { .. } => {
                    if self.signed_in {
                        return false;
                    }
                    self.signed_in = true;
                    self.session_started()
                }
                AuthState::SignedOut => self.signed_out(),
                // Logout failed, so the session and its list are still valid: keep them (the
                // next `SignedIn` refreshes behind the list). `signed_in` drops so that
                // answer is not treated as a repeated event.
                AuthState::SignOutFailed => {
                    self.signed_in = false;
                    false
                }
                _ => false,
            },
            // A sync commit may contain album rows the first load did not see (it can finish
            // before the replica holds any albums). Reload behind a shown list, refill an
            // empty one, and supersede a load still paging before the commit.
            EngineEvent::SyncDone(_) => self.signed_in && self.handle(AlbumsEvent::ReplicaSynced, None),
            _ => false,
        }
    }

    /// A completed sign-out: drop the previous session's list and retire a page in flight,
    /// so nothing can publish into the next session and the old user's album names cannot
    /// flash after the next login on a shared machine. Live cover fetches are fenced at
    /// the engine too: the next session mints fresh tokens from zero, so an old answer
    /// must never match a new fetch.
    fn signed_out(&mut self) -> bool {
        self.signed_in = false;
        self.open_album.clear();
        let fence = self.cover_fence();
        let mut rebuild = self.handle(AlbumsEvent::SignedOut, None);
        // Retire the page after the reset: its terminal `Failed` names the attempt the reset
        // just superseded, so the machine ignores it while the loader holds no stale ticket.
        let effects = loader::step(
            &mut self.loader,
            LoaderEvent::Abort {
                message: "signed out".into(),
            },
        );
        let mut events = VecDeque::new();
        self.run_loader(effects, &mut events);
        self.drain_events(&mut events, &mut rebuild);
        self.fence_covers(fence);
        rebuild
    }

    /// Live engine fetches as cancel targets, for the sign-out fence. Read before the
    /// reset drops them.
    fn cover_fence(&self) -> Vec<ente_sync::ThumbRequest> {
        match &self.state {
            AlbumsState::Ready(data) => data
                .covers
                .fetching()
                .into_iter()
                .map(|(_, file, token)| ente_sync::ThumbRequest { id: file, token })
                .collect(),
            AlbumsState::Loading { .. } | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
        }
    }

    /// Fence live cover fetches at the engine at one generation above the current fence,
    /// so their late answers are dropped at drain and can never match the next session's
    /// re-minted tokens. Best-effort: a refused or unlinked send leaves nothing behind
    /// that the reset did not already retire locally.
    fn fence_covers(&self, targets: Vec<ente_sync::ThumbRequest>) {
        if targets.is_empty() {
            return;
        }
        let (owner, engine) = match &self.engine {
            EngineLink::Linked {
                engine, thumb_owner, ..
            } => (*thumb_owner, engine.clone()),
            EngineLink::Off => return,
        };
        let generation = engine.thumbnail_generation(owner).saturating_add(1);
        let _ = engine.send(Command::CancelThumbnails {
            requests: targets,
            generation,
            owner,
        });
    }

    /// The owner/generation-checked half of [`Self::engine_event`]: one answer through the
    /// loader and into the machine.
    fn answer(
        &mut self,
        ticket: QueryTicket,
        query: ente_sync::Query,
        result: Result<QueryAnswer, QueryFailure>,
    ) -> bool {
        let effects = loader::step(&mut self.loader, LoaderEvent::Answer { ticket, query, result });
        let mut events = VecDeque::new();
        let mut rebuild = false;
        self.run_loader(effects, &mut events);
        self.drain_events(&mut events, &mut rebuild);
        rebuild
    }

    /// The first signed-in answer after a link: load the list, or refresh one left by an
    /// earlier session.
    fn session_started(&mut self) -> bool {
        match &self.state {
            // `Loading` holds attempt 0 with no answer in flight; the shell runs this first load.
            AlbumsState::Loading { .. } => {
                let effects = self.initial_load();
                let mut events = VecDeque::new();
                let mut rebuild = false;
                self.run_effects(effects, &mut events, &mut rebuild);
                self.drain_events(&mut events, &mut rebuild);
                rebuild
            }
            AlbumsState::Failed { .. } => self.handle(AlbumsEvent::Retry, None),
            AlbumsState::Ready(_) | AlbumsState::Empty { .. } => self.handle(AlbumsEvent::Reload, None),
        }
    }

    pub fn sort_by(&self) -> SortBy {
        match &self.state {
            AlbumsState::Loading { sort_by, .. }
            | AlbumsState::Empty { sort_by, .. }
            | AlbumsState::Failed { sort_by, .. } => *sort_by,
            AlbumsState::Ready(data) => data.sort_by,
        }
    }

    pub fn menu_open(&self) -> bool {
        matches!(self.menu, SortMenuState::Open { .. })
    }

    /// A tile press the shell has not consumed yet, oldest first (the album page slice drains these).
    pub fn take_open_album(&mut self) -> Option<i64> {
        self.open_album.pop_front()
    }

    /// Drives the sort menu; a pick re-sorts the shown list through the machine.
    pub fn sort_menu(&mut self, event: SortMenuEvent) -> bool {
        let mut changed = false;
        for effect in sort_menu::step(&mut self.menu, event) {
            // Every effect repaints; a pick also re-sorts the shown list.
            changed = true;
            if let sort_menu::SortMenuEffect::ChangeSort(sort_by) = effect {
                changed |= self.handle(AlbumsEvent::ChangeSort(sort_by), None);
            }
        }
        changed
    }

    /// Scenes settle once laid out, visible covers painted, no page in flight, nothing
    /// fetching and nothing decoding; idle then draws no frames.
    pub fn settled(&self) -> bool {
        self.decoding() == 0
            && matches!(self.loader, LoaderState::Idle)
            && match &self.state {
                AlbumsState::Loading { .. } => false,
                AlbumsState::Ready(data) => {
                    data.visible.is_some()
                        && matches!(data.layout, LayoutState::Measured(_))
                        && data.covers.decoding().is_empty()
                        && data.covers.fetching().is_empty()
                }
                AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => true,
            }
    }

    /// The cover source and engine fence for the next admission: fixtures decode synthetic
    /// art, while a linked engine fetches at its current per-owner fence.
    fn fetch_params(&self) -> (CoverSource, u64) {
        match &self.engine {
            EngineLink::Linked {
                engine, thumb_owner, ..
            } => (CoverSource::Engine, engine.thumbnail_generation(*thumb_owner)),
            EngineLink::Off => (CoverSource::Synthetic, 0),
        }
    }

    /// Steps the model, runs its effects and returns whether the view must run again.
    pub fn handle(&mut self, event: AlbumsEvent, _tx: Option<&mut Tx>) -> bool {
        let (source, engine_generation) = self.fetch_params();
        let effects = advance_with(&mut self.state, event, source, engine_generation);
        self.dispatch(effects)
    }

    /// Applies finished cover decodes; false when nothing visible changed.
    pub fn poll(&mut self) -> bool {
        let mut events = VecDeque::new();
        self.drain_pool(&mut events);
        let mut rebuild = false;
        self.drain_events(&mut events, &mut rebuild);
        rebuild
    }

    fn dispatch(&mut self, effects: Vec<AlbumsEffect>) -> bool {
        let mut rebuild = false;
        let mut events = VecDeque::new();
        self.run_effects(effects, &mut events, &mut rebuild);
        self.drain_events(&mut events, &mut rebuild);
        rebuild
    }

    fn drain_events(&mut self, events: &mut VecDeque<AlbumsEvent>, rebuild: &mut bool) {
        let (source, engine_generation) = self.fetch_params();
        while let Some(event) = events.pop_front() {
            let effects = advance_with(&mut self.state, event, source, engine_generation);
            self.run_effects(effects, events, rebuild);
        }
    }

    fn run_effects(&mut self, effects: Vec<AlbumsEffect>, events: &mut VecDeque<AlbumsEvent>, rebuild: &mut bool) {
        for effect in effects {
            match effect {
                AlbumsEffect::Rebuild => *rebuild = true,
                AlbumsEffect::OpenAlbum(id) => self.open_album.push_back(id),
                AlbumsEffect::Load { attempt } => self.load(attempt, events),
                AlbumsEffect::Decode(job) => self.submit(job, events),
                AlbumsEffect::RequestCovers {
                    requests,
                    engine_generation,
                } => self.request_covers(requests, engine_generation, events),
                AlbumsEffect::CancelFetches { requests } => self.cancel_fetches(requests),
                AlbumsEffect::CancelCovers { targets } => {
                    if let PoolSlot::Started(pool) = &self.pool {
                        pool.cancel(&targets);
                        Self::pool_drops(pool.as_ref(), events);
                    }
                }
                AlbumsEffect::Paint { pixels, image } => pixels.set(image.width, image.height, image.pixels),
            }
        }
    }

    /// Sends one admitted cover-fetch batch to the engine. A refused send fails the named
    /// attempts closed (a terminal `CoverRequestFailed`) instead of leaving them in
    /// `Fetching` with no answer on the way.
    fn request_covers(
        &self,
        requests: Vec<crate::machine::CoverFetch>,
        engine_generation: u64,
        events: &mut VecDeque<AlbumsEvent>,
    ) {
        let refused = |requests: Vec<crate::machine::CoverFetch>| AlbumsEvent::CoverRequestFailed {
            requests: requests
                .into_iter()
                .map(|fetch| ente_sync::ThumbRequest {
                    id: fetch.file,
                    token: fetch.token,
                })
                .collect(),
            engine_generation,
        };
        let (owner, engine) = match &self.engine {
            EngineLink::Linked {
                engine, thumb_owner, ..
            } => (*thumb_owner, engine.clone()),
            // No engine mid-drain: the admission just ran on the fixture path, so this
            // is unreachable. Fail closed if it ever happens.
            EngineLink::Off => {
                events.push_back(refused(requests));
                return;
            }
        };
        let batch: Vec<ente_sync::ThumbRequest> = requests
            .iter()
            .map(|fetch| ente_sync::ThumbRequest {
                id: fetch.file,
                token: fetch.token,
            })
            .collect();
        let command = Command::RequestThumbnails {
            requests: batch,
            // Visible covers share the timeline tiles' priority: they are on screen now.
            priority: 1,
            generation: engine_generation,
            owner,
        };
        if engine.send(command).is_err() {
            events.push_back(refused(requests));
        }
    }

    /// Drops in-flight engine fetches for these attempts only. Retained covers keep
    /// theirs, so a scroll reversal never restarts a visible cover's fetch. A dropped
    /// cancel (full command queue) is only wasted bandwidth: the re-admission's fresh
    /// token supersedes the orphan at the scheduler and the orphan's late answer
    /// matches no live fetch.
    fn cancel_fetches(&self, requests: Vec<ente_sync::ThumbRequest>) {
        let (owner, engine) = match &self.engine {
            EngineLink::Linked {
                engine, thumb_owner, ..
            } => (*thumb_owner, engine.clone()),
            EngineLink::Off => return,
        };
        let generation = engine.thumbnail_generation(owner);
        let _ = engine.send(Command::CancelThumbnails {
            requests,
            generation,
            owner,
        });
    }

    /// Starts one paged load. Fixtures have no engine: their `Load` settles with an explicit,
    /// attempt-matched failure instead of leaving the skeleton waiting forever (issue #130).
    fn load(&mut self, attempt: u64, events: &mut VecDeque<AlbumsEvent>) {
        let generation = match &self.engine {
            EngineLink::Linked { generation, .. } => *generation,
            EngineLink::Off => {
                events.push_back(AlbumsEvent::AlbumsFailed {
                    attempt,
                    message: "the engine is not running".into(),
                });
                return;
            }
        };
        self.next_ticket = self.next_ticket.saturating_add(1);
        let effects = loader::step(
            &mut self.loader,
            LoaderEvent::Load {
                attempt,
                generation,
                ticket: self.next_ticket,
            },
        );
        self.run_loader(effects, events);
    }

    fn run_loader(&mut self, effects: Vec<LoaderEffect>, events: &mut VecDeque<AlbumsEvent>) {
        for effect in effects {
            match effect {
                LoaderEffect::Query { ticket, query } => {
                    // Pages mint their own tickets from the load's, so carry every minted
                    // ticket into the consumer counter: the next load must not reuse a page
                    // ticket of an older load (unique within an owner, `lib.rs`).
                    self.next_ticket = self.next_ticket.max(ticket.attempt);
                    let refused = match &self.engine {
                        EngineLink::Linked { engine, owner, .. } => engine
                            .send(Command::Query(QueryRequest {
                                owner: *owner,
                                ticket,
                                query,
                            }))
                            .err()
                            .map(|refused| format!("could not ask the engine: {refused}")),
                        EngineLink::Off => Some("the engine is not running".into()),
                    };
                    if let Some(message) = refused {
                        let effects = loader::step(&mut self.loader, LoaderEvent::Abort { message });
                        self.run_loader(effects, events);
                    }
                }
                LoaderEffect::Loaded { attempt, albums } => {
                    events.push_back(AlbumsEvent::AlbumsLoaded { attempt, albums });
                }
                LoaderEffect::Failed { attempt, message } => {
                    events.push_back(AlbumsEvent::AlbumsFailed { attempt, message });
                }
            }
        }
    }

    fn submit(&mut self, job: Job, events: &mut VecDeque<AlbumsEvent>) {
        let (id, generation, token) = (job.id, job.generation, job.token);
        match &self.pool {
            PoolSlot::Started(pool) => {
                // Admission mints this load's cover generation; set it before submit.
                pool.set_generation(generation);
                match pool.submit(job) {
                    Ok(()) => {}
                    Err(SubmitError::Stale) => {}
                    Err(SubmitError::Full | SubmitError::TooLarge) => {
                        // Refused submit fails closed: the machine synthesizes the one answer
                        // the admission already reserved (`docs/design/albums.md`).
                        events.push_back(AlbumsEvent::CoverDropped {
                            id,
                            generation,
                            token,
                            reason: DropReason::Budget,
                        });
                    }
                }
            }
            PoolSlot::Default | PoolSlot::Manual => {
                events.push_back(AlbumsEvent::CoverDropped {
                    id,
                    generation,
                    token,
                    reason: DropReason::Budget,
                });
            }
        }
    }

    fn drain_pool(&mut self, events: &mut VecDeque<AlbumsEvent>) {
        if let PoolSlot::Started(pool) = &self.pool {
            events.extend(pool.drain().into_iter().map(|decoded| AlbumsEvent::CoverDecoded {
                id: decoded.id,
                generation: decoded.generation,
                token: decoded.token,
                result: decoded.result,
            }));
            Self::pool_drops(pool.as_ref(), events);
        }
    }

    fn pool_drops(pool: &dyn DecodeExecutor, events: &mut VecDeque<AlbumsEvent>) {
        events.extend(
            pool.take_dropped()
                .into_iter()
                .map(|dropped| AlbumsEvent::CoverDropped {
                    id: dropped.id,
                    generation: dropped.generation,
                    token: dropped.token,
                    reason: dropped.reason,
                }),
        );
    }

    /// Queued or running cover decodes, for tools and tests.
    pub fn decoding(&self) -> usize {
        match &self.pool {
            PoolSlot::Started(pool) => pool.busy(),
            PoolSlot::Default | PoolSlot::Manual => 0,
        }
    }

    /// Runs queued decodes synchronously on a manual executor; returns how many ran.
    pub fn drive_decodes(&self) -> usize {
        match &self.pool {
            PoolSlot::Started(pool) => pool.drive(),
            PoolSlot::Default | PoolSlot::Manual => 0,
        }
    }
}
