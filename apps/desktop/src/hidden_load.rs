//! The Hidden section's load state machine (extracted from `hidden_link.rs`
//! at the file-size cap): owning the attempt-stamped paging over
//! `Query::Hidden` / `Query::Albums { Hidden }` / `AlbumFiles`. The gate,
//! ops draining and tick stay in `hidden_link.rs`; this module only moves
//! pages into the screen body.

use ente_feature_hidden::hidden_albums;
use ente_feature_hidden::screen::{HiddenAlbum, HiddenBody, HiddenItem};
use ente_sync::{
    AlbumSection, AlbumSummary, CollectionKind, Query, QueryAnswer, QueryFailure, QueryOwner, QueryTicket,
};

use crate::State;
use crate::hidden_link::{on_details, send_query};

/// Hidden page size (producer returns real offsets; 200 keeps first paint short).
pub(crate) const HIDDEN_PAGE: usize = 200;

/// Failure copy for a load the engine could not answer (the view's alert line).
pub(crate) const LOAD_FAILED: &str = "Couldn't load Hidden.";

/// One query the link sent and still owes an answer for. Page queries carry
/// the load attempt that issued them: a restart bumps the attempt, so a
/// late answer from the retired load is dropped, never applied.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PendingKind {
    Albums {
        attempt: u64,
        offset: usize,
    },
    HiddenFiles {
        attempt: u64,
        offset: usize,
    },
    AlbumFiles {
        attempt: u64,
        album: HiddenAlbum,
        offset: usize,
    },
    /// Source-album resolution for one gallery Hide selection file.
    FileDetails {
        file: ente_feature_gallery::selection::SelectionFile,
    },
}

/// Which of the overview's two parallel page streams is still owed answers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum OverviewPending {
    #[default]
    Both,
    AlbumsOnly,
    FilesOnly,
}

/// What the showing section is still paging in, as an explicit machine:
/// every load carries the attempt that issued it, and `Idle` once its body
/// is set. A page answer whose attempt the state no longer holds changes
/// nothing (the `PageLoaded { attempt }` rule Trash/Archive use).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum HiddenLoadState {
    #[default]
    Idle,
    Overview {
        attempt: u64,
        files: Vec<ente_store::File>,
        albums: Vec<AlbumSummary>,
        pending: OverviewPending,
    },
    Album {
        attempt: u64,
        album: HiddenAlbum,
        files: Vec<ente_store::File>,
    },
}

/// Mint the next load attempt and enter the overview state on a loading
/// body. Restarting (entry, Back, sync) always mints: answers stamped with
/// a retired attempt are dropped by the page handlers.
pub(crate) fn begin_overview(s: &mut State) -> u64 {
    s.hidden_link.next_load_attempt = s.hidden_link.next_load_attempt.saturating_add(1).max(1);
    let attempt = s.hidden_link.next_load_attempt;
    s.hidden.set_body(HiddenBody::Loading);
    s.hidden_link.load = HiddenLoadState::Overview {
        attempt,
        files: Vec::new(),
        albums: Vec::new(),
        pending: OverviewPending::Both,
    };
    attempt
}

/// Begin (or restart) the overview load: hidden-items files page one and
/// the hidden-albums list page one, in parallel.
pub(crate) fn start_overview(s: &mut State) {
    let attempt = begin_overview(s);
    let albums_sent = send_query(
        s,
        PendingKind::Albums { attempt, offset: 0 },
        Query::Albums {
            section: AlbumSection::Hidden,
            limit: HIDDEN_PAGE,
            offset: 0,
        },
    );
    let files_sent = send_query(
        s,
        PendingKind::HiddenFiles { attempt, offset: 0 },
        Query::Hidden {
            limit: HIDDEN_PAGE,
            offset: 0,
        },
    );
    if !albums_sent || !files_sent {
        fail_load(s);
    }
}

/// Mint the next load attempt and enter one hidden album's load
/// (`album-files.ts:41-50` at `82415edd`).
pub(crate) fn begin_album(s: &mut State, album: HiddenAlbum) -> u64 {
    s.hidden_link.next_load_attempt = s.hidden_link.next_load_attempt.saturating_add(1).max(1);
    let attempt = s.hidden_link.next_load_attempt;
    s.hidden.set_body(HiddenBody::Loading);
    s.hidden_link.load = HiddenLoadState::Album {
        attempt,
        files: Vec::new(),
        album,
    };
    attempt
}

/// Begin one hidden album's file list.
pub(crate) fn start_album(s: &mut State, album: HiddenAlbum) {
    let attempt = begin_album(s, album.clone());
    let collection = album.id;
    if !send_query(
        s,
        PendingKind::AlbumFiles {
            attempt,
            album,
            offset: 0,
        },
        Query::AlbumFiles {
            collection,
            limit: HIDDEN_PAGE,
            offset: 0,
        },
    ) {
        fail_load(s);
    }
}

/// The load produced no body: the section's retryable failure line.
pub(crate) fn fail_load(s: &mut State) {
    s.hidden_link.load = HiddenLoadState::Idle;
    s.hidden.set_body(HiddenBody::Failed { message: LOAD_FAILED });
}

/// Set the overview body once both pages are in. Overview items are the
/// default-hidden album's members (official `hiddenItems`
/// pseudo-collection), so each carries that album's id as the membership an
/// Unhide moves; a legacy own-hidden file (no default membership) resolves
/// to the same id and its unhide fails permanently in the engine rather
/// than guessing a source album the replica answer does not name.
pub(crate) fn finish_overview(s: &mut State, files: Vec<ente_store::File>, albums: &[AlbumSummary]) {
    let collection_id = s.hidden_link.default_hidden.unwrap_or(0);
    let items: Vec<HiddenItem> = files
        .into_iter()
        .map(|file| HiddenItem { file, collection_id })
        .collect();
    let total = items.len() as u64;
    s.hidden.set_body(HiddenBody::Overview {
        items,
        total,
        albums: hidden_albums(albums),
    });
}

/// One owned query answer; `None` for another consumer's (caller falls through).
pub(crate) fn on_query_answer(
    s: &mut State,
    owner: QueryOwner,
    ticket: QueryTicket,
    _query: Query,
    result: Result<QueryAnswer, QueryFailure>,
) -> Option<bool> {
    if s.hidden_link.owner != Some(owner) {
        return None;
    }
    let Some(at) = s.hidden_link.pending.iter().position(|(t, _)| *t == ticket) else {
        return Some(false);
    };
    let kind = s.hidden_link.pending.remove(at).1;
    let changed = match kind {
        PendingKind::Albums { attempt, offset } => on_albums_page(s, attempt, offset, result),
        PendingKind::HiddenFiles { attempt, offset } => on_hidden_page(s, attempt, offset, result),
        PendingKind::AlbumFiles { attempt, album, offset } => on_album_page(s, attempt, album, offset, result),
        PendingKind::FileDetails { file } => on_details(s, file, result),
    };
    Some(changed)
}

/// The live overview's attempt and pending stream, if it is the one `attempt` names.
fn live_overview(s: &State, attempt: u64) -> Option<OverviewPending> {
    match &s.hidden_link.load {
        HiddenLoadState::Overview {
            attempt: live, pending, ..
        } if *live == attempt => Some(*pending),
        _ => None,
    }
}

pub(crate) fn on_albums_page(
    s: &mut State,
    attempt: u64,
    offset: usize,
    result: Result<QueryAnswer, QueryFailure>,
) -> bool {
    // A retired attempt (or a stream this state no longer owes) changes
    // nothing: the current load keeps its pages and its pending set.
    let Some(pending) = live_overview(s, attempt) else {
        return false;
    };
    if pending == OverviewPending::FilesOnly {
        return false;
    }
    let Ok(QueryAnswer::Albums(list)) = result else {
        fail_load(s);
        return true;
    };
    for summary in &list.albums {
        if summary.kind == CollectionKind::Hidden {
            s.hidden_link.default_hidden = Some(summary.id);
        }
    }
    let load = std::mem::replace(&mut s.hidden_link.load, HiddenLoadState::Idle);
    let HiddenLoadState::Overview {
        attempt: live,
        files,
        mut albums,
        ..
    } = load
    else {
        return false;
    };
    debug_assert_eq!(live, attempt);
    debug_assert_eq!(albums.len(), offset);
    albums.extend(list.albums);
    match (pending, list.next_offset) {
        (_, Some(next)) => {
            s.hidden_link.load = HiddenLoadState::Overview {
                attempt,
                files,
                albums,
                pending,
            };
            if !send_query(
                s,
                PendingKind::Albums { attempt, offset: next },
                Query::Albums {
                    section: AlbumSection::Hidden,
                    limit: HIDDEN_PAGE,
                    offset: next,
                },
            ) {
                fail_load(s);
            }
            true
        }
        (OverviewPending::Both, None) => {
            s.hidden_link.load = HiddenLoadState::Overview {
                attempt,
                files,
                albums,
                pending: OverviewPending::FilesOnly,
            };
            true
        }
        (OverviewPending::AlbumsOnly, None) => {
            finish_overview(s, files, &albums);
            true
        }
        (OverviewPending::FilesOnly, None) => {
            s.hidden_link.load = HiddenLoadState::Overview {
                attempt,
                files,
                albums,
                pending: OverviewPending::FilesOnly,
            };
            true
        }
    }
}

pub(crate) fn on_hidden_page(
    s: &mut State,
    attempt: u64,
    offset: usize,
    result: Result<QueryAnswer, QueryFailure>,
) -> bool {
    let Some(pending) = live_overview(s, attempt) else {
        return false;
    };
    if pending == OverviewPending::AlbumsOnly {
        return false;
    }
    let Ok(QueryAnswer::Files(page)) = result else {
        fail_load(s);
        return true;
    };
    let load = std::mem::replace(&mut s.hidden_link.load, HiddenLoadState::Idle);
    let HiddenLoadState::Overview {
        attempt: live,
        mut files,
        albums,
        ..
    } = load
    else {
        return false;
    };
    debug_assert_eq!(live, attempt);
    debug_assert_eq!(files.len(), offset);
    let page_len = page.len();
    let complete = page_len < HIDDEN_PAGE;
    files.extend(page);
    match (pending, complete) {
        (OverviewPending::Both, false) | (OverviewPending::FilesOnly, false) => {
            let next = offset + page_len;
            s.hidden_link.load = HiddenLoadState::Overview {
                attempt,
                files,
                albums,
                pending,
            };
            if !send_query(
                s,
                PendingKind::HiddenFiles { attempt, offset: next },
                Query::Hidden {
                    limit: HIDDEN_PAGE,
                    offset: next,
                },
            ) {
                fail_load(s);
            }
            true
        }
        (OverviewPending::Both, true) => {
            s.hidden_link.load = HiddenLoadState::Overview {
                attempt,
                files,
                albums,
                pending: OverviewPending::AlbumsOnly,
            };
            true
        }
        (OverviewPending::FilesOnly, true) => {
            finish_overview(s, files, &albums);
            true
        }
        (OverviewPending::AlbumsOnly, _) => {
            s.hidden_link.load = HiddenLoadState::Overview {
                attempt,
                files,
                albums,
                pending: OverviewPending::AlbumsOnly,
            };
            true
        }
    }
}

pub(crate) fn on_album_page(
    s: &mut State,
    attempt: u64,
    album: HiddenAlbum,
    offset: usize,
    result: Result<QueryAnswer, QueryFailure>,
) -> bool {
    if !matches!(&s.hidden_link.load, HiddenLoadState::Album { attempt: live, .. } if *live == attempt) {
        return false;
    }
    let Ok(QueryAnswer::Files(page)) = result else {
        fail_load(s);
        return true;
    };
    let load = std::mem::replace(&mut s.hidden_link.load, HiddenLoadState::Idle);
    let HiddenLoadState::Album {
        attempt: live,
        mut files,
        ..
    } = load
    else {
        return false;
    };
    debug_assert_eq!(live, attempt);
    debug_assert_eq!(files.len(), offset);
    let page_len = page.len();
    files.extend(page);
    if page_len >= HIDDEN_PAGE {
        let next = offset + page_len;
        s.hidden_link.load = HiddenLoadState::Album {
            attempt,
            album: album.clone(),
            files,
        };
        let collection = album.id;
        if !send_query(
            s,
            PendingKind::AlbumFiles {
                attempt,
                album,
                offset: next,
            },
            Query::AlbumFiles {
                collection,
                limit: HIDDEN_PAGE,
                offset: next,
            },
        ) {
            fail_load(s);
        }
        return true;
    }
    let items: Vec<HiddenItem> = files
        .into_iter()
        .map(|file| HiddenItem {
            file,
            collection_id: album.id,
        })
        .collect();
    s.hidden.set_body(HiddenBody::Album { album, items });
    true
}
