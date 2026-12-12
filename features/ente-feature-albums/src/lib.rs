//! The Albums overview: a sectioned album grid over the engine's paged Albums query.
//!
//! [`machine`] holds the explicit state machine and the pure `advance`; [`loader`] assembles
//! one paged answer; [`fixture`] builds the scene lists. [`services`] runs the engine query
//! and decode-pool effects and owns the shell-facing [`Albums`]; [`view`] draws the grid and
//! [`sort_menu`] its sort menu.

#![forbid(unsafe_code)]

pub mod admission;
pub mod covers;
pub mod fetch;
pub mod fixture;
pub mod layout;
pub mod loader;
pub mod machine;
pub mod page;
mod page_layout;
pub mod page_menu;
pub mod page_service;
pub mod page_view;
pub mod sections;
pub mod services;
mod sign_out;
pub mod sort_menu;
pub mod view;

#[cfg(test)]
mod admission_tests;
#[cfg(test)]
mod cover_tests;
#[cfg(test)]
mod fetch_tests;
#[cfg(test)]
mod findings_tests;
#[cfg(test)]
mod loader_tests;
#[cfg(test)]
mod machine_tests;
#[cfg(test)]
mod reload_tests;
#[cfg(test)]
mod round2_tests;
#[cfg(test)]
mod sections_tests;
#[cfg(test)]
mod services_engine_tests;
#[cfg(test)]
mod services_tests;
#[cfg(test)]
mod view_tests;

pub use services::DECODE_QUEUE;
pub use sort_menu::{SortMenuEvent, SortMenuState};

use ente_media::DecodeExecutor;
use ente_sync::{EngineHandle, QueryOwner};
use std::collections::VecDeque;

use machine::{AlbumsEvent, AlbumsState, SortBy};

/// The engine connection and its consumer identities. `Off` for fixtures and scenes.
pub(crate) enum EngineLink {
    Off,
    Linked {
        engine: EngineHandle,
        /// This consumer's query identity; only answers echoed for it are accepted.
        owner: QueryOwner,
        thumb_owner: ente_sync::ThumbOwner,
        generation: u64,
    },
}

/// Which decode executor is built on [`Albums::start`]. Tests inject a manual pool so
/// completion is deterministic; production builds `ente_media::DecodePool`.
pub(crate) enum PoolSlot {
    Default,
    Manual,
    Started(Box<dyn DecodeExecutor>),
}

pub struct Albums {
    pub(crate) state: AlbumsState,
    /// The paged engine load under one attempt, if one is in flight.
    pub(crate) loader: loader::LoaderState,
    pub(crate) menu: SortMenuState,
    pub(crate) engine: EngineLink,
    pub(crate) pool: PoolSlot,
    /// Unique per consumer; each page mints the next ticket (engine tickets start at 1), and
    /// the counter follows every minted page so a later load never reuses one.
    pub(crate) next_ticket: u64,
    /// The last auth answer, so a repeated `SignedIn` does not reload the list.
    pub(crate) signed_in: bool,
    /// Pressed tiles' album ids in press order, waiting for the shell (album page slice follows).
    pub(crate) open_album: VecDeque<i64>,
}

impl Albums {
    /// Waiting for the album list; the shell runs [`Albums::initial_load`] once signed in.
    pub fn loading() -> Self {
        Self {
            state: AlbumsState::Loading {
                attempt: 0,
                viewport: None,
                generation: 0,
                sort_by: SortBy::DEFAULT,
                visible: None,
            },
            loader: loader::LoaderState::Idle,
            menu: SortMenuState::Closed,
            engine: EngineLink::Off,
            pool: PoolSlot::Default,
            next_ticket: 0,
            signed_in: false,
            open_album: VecDeque::new(),
        }
    }

    /// The first query after [`Albums::loading`]: `Loading` holds attempt 0 with no answer in
    /// flight, so the first signed-in engine event runs this `Load { attempt: 0 }` before
    /// anything else. Empty once the first answer lands.
    pub fn initial_load(&self) -> Vec<machine::AlbumsEffect> {
        match &self.state {
            AlbumsState::Loading { attempt, .. } => vec![machine::AlbumsEffect::Load { attempt: *attempt }],
            AlbumsState::Ready(_) | AlbumsState::Empty { .. } | AlbumsState::Failed { .. } => Vec::new(),
        }
    }

    fn fixture(albums: Vec<machine::AlbumEntry>) -> Self {
        let mut out = Self::loading();
        let _ = out.handle(AlbumsEvent::AlbumsLoaded { attempt: 0, albums }, None);
        out
    }

    /// The overview fixture: favourites plus owned, shared-by-you and shared-with-you
    /// albums (the `albums` scene).
    pub fn fixture_mixed() -> Self {
        Self::fixture(fixture::mixed())
    }

    /// Incoming shares only.
    pub fn fixture_shared() -> Self {
        Self::fixture(fixture::shared_only())
    }

    /// A load with nothing displayable (empty favourites, hidden collections).
    pub fn fixture_empty_source() -> Self {
        Self::fixture(fixture::hidden_only())
    }

    /// Uses a zero-thread `ente_media::ManualDecodePool` so tests can drive decodes via
    /// [`services::Albums::drive_decodes`].
    pub fn with_manual_decoder(mut self) -> Self {
        self.pool = PoolSlot::Manual;
        self
    }

    pub(crate) fn thumb_owner(&self) -> Option<ente_sync::ThumbOwner> {
        match &self.engine {
            EngineLink::Linked { thumb_owner, .. } => Some(*thumb_owner),
            EngineLink::Off => None,
        }
    }

    pub fn state(&self) -> &AlbumsState {
        &self.state
    }
}
