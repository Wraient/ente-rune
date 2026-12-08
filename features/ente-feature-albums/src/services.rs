//! Runs the albums machine's effects: cover decodes through `ente-media`'s pool and the
//! terminal answers that feed back into [`crate::machine`]. The paged query lands in the
//! follow-up; this slice is fixture-driven and paints real covers.

#![forbid(unsafe_code)]

use std::collections::VecDeque;

use ente_media::{DecodeExecutor, DecodePool, DropReason, Job, ManualDecodePool, SubmitError, Wake};
use rune::{Tx, Waker};

use crate::machine::{AlbumsEffect, AlbumsEvent, AlbumsState, LayoutState, SortBy, advance};
use crate::sort_menu::{self, SortMenuEvent, SortMenuState};
use crate::{Albums, PoolSlot};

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

    /// Fixture scenes are settled once laid out, visible covers painted and nothing decoding.
    pub fn settled(&self) -> bool {
        self.decoding() == 0
            && match &self.state {
                AlbumsState::Loading { .. } => false,
                AlbumsState::Ready(data) => {
                    data.visible.is_some()
                        && matches!(data.layout, LayoutState::Measured(_))
                        && data.covers.decoding().is_empty()
                }
                AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => true,
            }
    }

    /// Steps the model, runs its effects and returns whether the view must run again.
    pub fn handle(&mut self, event: AlbumsEvent, _tx: Option<&mut Tx>) -> bool {
        let effects = advance(&mut self.state, event);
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
        while let Some(event) = events.pop_front() {
            let effects = advance(&mut self.state, event);
            self.run_effects(effects, events, rebuild);
        }
    }

    fn run_effects(&mut self, effects: Vec<AlbumsEffect>, events: &mut VecDeque<AlbumsEvent>, rebuild: &mut bool) {
        for effect in effects {
            match effect {
                AlbumsEffect::Rebuild => *rebuild = true,
                AlbumsEffect::OpenAlbum(id) => self.open_album.push_back(id),
                // The engine query wiring (paged assembly under one QueryOwner) follows in
                // the next slice; fixtures keep their shown list on a reload.
                AlbumsEffect::Load { .. } => {}
                AlbumsEffect::Decode(job) => self.submit(job, events),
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
