//! The Albums overview: a sectioned album grid over fixture [`AlbumEntry`] lists until the
//! engine's album query lands.
//!
//! Shape: [`machine`] holds the explicit state machine and the pure `advance` (transition
//! plus layout and cover admission); [`fixture`] builds the deterministic scene lists.
//! [`Albums`] ties them together for the app. This PR is the headless behavior core
//! (the viewer S4 PR-1 precedent): the decode-pool services, the Rune view, the shell
//! wiring and the scenes land in the follow-up; until then the emitted decode jobs are an
//! ignored service stub and tile presses have no shell effect.
//!
//! The engine's album query (`Command::Query(Albums)`) maps onto the
//! [`machine::AlbumEntry`] view-model input: collection id, decrypted name, file count
//! and cover file id, plus the kind/pin/updated fields the grouping and sort need.

#![forbid(unsafe_code)]

pub mod covers;
pub mod fixture;
pub mod layout;
pub mod machine;

#[cfg(test)]
mod cover_tests;
#[cfg(test)]
mod machine_tests;

use machine::{AlbumsEffect, AlbumsEvent, AlbumsState, advance};

pub struct Albums {
    state: machine::AlbumsState,
}

impl Albums {
    /// Waiting for the album list; the engine query answers it once that slice lands.
    pub fn loading() -> Self {
        Self {
            state: AlbumsState::Loading {
                attempt: 0,
                viewport: None,
                generation: 0,
                sort_by: machine::SortBy::DEFAULT,
            },
        }
    }

    fn fixture(albums: Vec<machine::AlbumEntry>) -> Self {
        let mut out = Self::loading();
        let _ = out.handle(AlbumsEvent::AlbumsLoaded { attempt: 0, albums }, None);
        out
    }

    /// The overview fixture: favourites plus owned, shared-by-you and shared-with-you
    /// albums (the follow-up's `albums-overview` scene).
    pub fn fixture_mixed() -> Self {
        Self::fixture(fixture::mixed())
    }

    /// Incoming shares only (the follow-up's `albums-shared` scene).
    pub fn fixture_shared() -> Self {
        Self::fixture(fixture::shared_only())
    }

    /// A load with nothing displayable (empty favourites, hidden collections).
    pub fn fixture_empty_source() -> Self {
        Self::fixture(fixture::hidden_only())
    }

    pub fn state(&self) -> &AlbumsState {
        &self.state
    }

    /// Steps the model. Effects are returned for the caller to run, never performed
    /// inside `step`: the follow-up's services run the decode jobs and the shell will
    /// consume `OpenAlbum` once the album page slice lands. True when the view must run
    /// again (always true here once views exist; the core has no view yet).
    pub fn handle(&mut self, event: AlbumsEvent, _tx: Option<&mut rune::Tx>) -> bool {
        let effects = advance(&mut self.state, event);
        let mut rebuild = false;
        for effect in effects {
            match effect {
                AlbumsEffect::Load { .. } | AlbumsEffect::OpenAlbum(_) => {
                    // The engine query and the album page are separate slices; until they
                    // land the shell runs neither (`docs/design/albums.md`).
                }
                AlbumsEffect::Decode(_) | AlbumsEffect::CancelCovers { .. } | AlbumsEffect::Paint { .. } => {
                    // Ignored service stub (viewer S4 PR-1 precedent): the decode-pool
                    // services land in the follow-up; tests feed completions manually.
                }
                AlbumsEffect::Rebuild => {
                    rebuild = true;
                }
            }
        }
        rebuild
    }
}
