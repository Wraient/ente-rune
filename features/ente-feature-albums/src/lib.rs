//! The Albums overview: a sectioned album grid over fixture [`AlbumEntry`] lists until the
//! engine's album query lands.
//!
//! [`machine`] holds the state machine and the pure `advance`; [`fixture`] builds the scene
//! lists. [`services`] runs the decode-pool effects and owns the shell-facing [`Albums`];
//! [`view`] draws the grid and [`sort_menu`] its sort menu.

#![forbid(unsafe_code)]

pub mod admission;
pub mod covers;
pub mod fixture;
pub mod layout;
pub mod machine;
pub mod services;
pub mod sort_menu;
pub mod view;

#[cfg(test)]
mod admission_tests;
#[cfg(test)]
mod cover_tests;
#[cfg(test)]
mod findings_tests;
#[cfg(test)]
mod machine_tests;
#[cfg(test)]
mod reload_tests;
#[cfg(test)]
mod round2_tests;
#[cfg(test)]
mod view_tests;

pub use services::DECODE_QUEUE;
pub use sort_menu::{SortMenuEvent, SortMenuState};

use ente_media::DecodeExecutor;
use std::collections::VecDeque;

use machine::{AlbumsEvent, AlbumsState, SortBy};

/// Which decode executor is built on [`Albums::start`]. Tests inject a manual pool so
/// completion is deterministic; production builds `ente_media::DecodePool`.
pub(crate) enum PoolSlot {
    Default,
    Manual,
    Started(Box<dyn DecodeExecutor>),
}

pub struct Albums {
    pub(crate) state: AlbumsState,
    pub(crate) menu: SortMenuState,
    pub(crate) pool: PoolSlot,
    /// Pressed tiles' album ids in press order, waiting for the shell (album page slice follows).
    pub(crate) open_album: VecDeque<i64>,
}

impl Albums {
    /// Waiting for the album list; the engine query answers it once that slice lands.
    pub fn loading() -> Self {
        Self {
            state: AlbumsState::Loading {
                attempt: 0,
                viewport: None,
                generation: 0,
                sort_by: SortBy::DEFAULT,
                visible: None,
            },
            menu: SortMenuState::Closed,
            pool: PoolSlot::Default,
            open_album: VecDeque::new(),
        }
    }

    /// The first query the shell runs after [`Albums::loading`]: `Loading` holds attempt 0
    /// with no answer in flight, so the shell emits this `Load { attempt: 0 }` before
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

    pub fn state(&self) -> &AlbumsState {
        &self.state
    }
}
