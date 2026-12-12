//! Paged assembly of one Albums query answer.
//!
//! The engine returns at most `MAX_QUERY_PAGE` rows or `MAX_ALBUM_BYTES` of names per page
//! (`crates/ente-sync/src/query.rs:18-20`), with `next_offset` while rows remain. The loader
//! requests pages until `next_offset` is absent, aggregates them under one machine attempt,
//! and emits exactly one `AlbumsLoaded`; a page failure, an unexpected answer, a page that
//! does not advance, or an aggregate over `MAX_ALBUMS` emits `AlbumsFailed` with no partial
//! list (`docs/design/albums.md`). Only the answer for the latest minted ticket is fresh;
//! an answer for a superseded attempt or ticket is stale and changes nothing.
//!
//! Pages are `ORDER BY id LIMIT/OFFSET` reads, not a replica snapshot: a sync commit between
//! two pages can shift the unread suffix and skip a row. The sync completion is the revision
//! signal we have (`SyncDone` → `AlbumsEvent::ReplicaSynced`): it supersedes a load still
//! paging and reloads a published list, so the fresh load is the fence and no skipped row
//! survives the sync.

#![forbid(unsafe_code)]

use ente_sync::{
    AlbumSection, AlbumSummary, CollectionKind, MAX_QUERY_PAGE, Query, QueryAnswer, QueryFailure, QueryTicket, Share,
};

use crate::machine::{AlbumEntry, AlbumKind, MAX_ALBUMS};

/// One load's pages. `albums` is the complete aggregate so far; `ticket` names the only
/// page whose answer is fresh.
pub struct Loading {
    pub attempt: u64,
    pub ticket: QueryTicket,
    pub offset: usize,
    pub albums: Vec<AlbumEntry>,
}

/// The loader's phase: no load in flight, or one attempt's pages being assembled.
pub enum LoaderState {
    Idle,
    Loading(Loading),
}

/// Inputs that advance the loader. `Load` supersedes any page in flight (a second `Reload`).
pub enum LoaderEvent {
    Load {
        attempt: u64,
        generation: u64,
        /// Unique within the consumer (the shell's ticket counter); the loader mints the
        /// next page's ticket from it.
        ticket: u64,
    },
    Answer {
        ticket: QueryTicket,
        query: Query,
        result: Result<QueryAnswer, QueryFailure>,
    },
    /// A local refusal (no engine, a full command queue): terminal for the load.
    Abort { message: String },
}

pub enum LoaderEffect {
    /// Ask the engine for this page; the consumer stamps its own `QueryOwner` on it.
    Query {
        ticket: QueryTicket,
        query: Query,
    },
    Loaded {
        attempt: u64,
        albums: Vec<AlbumEntry>,
    },
    Failed {
        attempt: u64,
        message: String,
    },
}

/// The total transition table; every state × event pair is written out.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut LoaderState, event: LoaderEvent) -> Vec<LoaderEffect> {
    match event {
        LoaderEvent::Load {
            attempt,
            generation,
            ticket,
        } => {
            let ticket = QueryTicket {
                generation,
                attempt: ticket.max(1),
            };
            *state = LoaderState::Loading(Loading {
                attempt,
                ticket,
                offset: 0,
                albums: Vec::new(),
            });
            vec![LoaderEffect::Query {
                ticket,
                query: Query::Albums {
                    section: AlbumSection::Normal,
                    limit: MAX_QUERY_PAGE,
                    offset: 0,
                },
            }]
        }
        LoaderEvent::Abort { message } => match state {
            LoaderState::Idle => Vec::new(),
            LoaderState::Loading(load) => {
                let attempt = load.attempt;
                *state = LoaderState::Idle;
                vec![LoaderEffect::Failed { attempt, message }]
            }
        },
        LoaderEvent::Answer { ticket, query, result } => {
            let LoaderState::Loading(load) = state else {
                return Vec::new();
            };
            if load.ticket != ticket {
                return Vec::new();
            }
            let Query::Albums {
                section: AlbumSection::Normal,
                offset,
                ..
            } = query
            else {
                return Vec::new();
            };
            if offset != load.offset {
                return Vec::new();
            }
            match result {
                Err(failure) => {
                    let attempt = load.attempt;
                    *state = LoaderState::Idle;
                    vec![LoaderEffect::Failed {
                        attempt,
                        message: failure_message(failure),
                    }]
                }
                Ok(QueryAnswer::Albums(list)) => {
                    let next_offset = list.next_offset;
                    let page: Vec<AlbumEntry> = list.albums.into_iter().filter_map(entry).collect();
                    // Check the aggregate before extending: the bound is enforced at admission,
                    // so the vector never transiently holds more than `MAX_ALBUMS`.
                    if load.albums.len().saturating_add(page.len()) > MAX_ALBUMS {
                        let attempt = load.attempt;
                        *state = LoaderState::Idle;
                        return vec![LoaderEffect::Failed {
                            attempt,
                            message: format!("too many albums: over the {MAX_ALBUMS} admission bound"),
                        }];
                    }
                    load.albums.extend(page);
                    match next_offset {
                        None => {
                            let attempt = load.attempt;
                            let albums = std::mem::take(&mut load.albums);
                            *state = LoaderState::Idle;
                            vec![LoaderEffect::Loaded { attempt, albums }]
                        }
                        // A page must move forward; an engine that repeats an offset would
                        // otherwise page forever.
                        Some(next) if next > offset => {
                            load.offset = next;
                            load.ticket.attempt = load.ticket.attempt.saturating_add(1);
                            vec![LoaderEffect::Query {
                                ticket: load.ticket,
                                query: Query::Albums {
                                    section: AlbumSection::Normal,
                                    limit: MAX_QUERY_PAGE,
                                    offset: next,
                                },
                            }]
                        }
                        Some(_) => {
                            let attempt = load.attempt;
                            *state = LoaderState::Idle;
                            vec![LoaderEffect::Failed {
                                attempt,
                                message: "album paging did not advance".into(),
                            }]
                        }
                    }
                }
                Ok(_) => {
                    let attempt = load.attempt;
                    *state = LoaderState::Idle;
                    vec![LoaderEffect::Failed {
                        attempt,
                        message: "unexpected answer for an album query".into(),
                    }]
                }
            }
        }
    }
}

/// Map one engine summary onto the overview's input contract. Archived rows never display;
/// system, uncategorized and hidden still go through the machine's own admission
/// (`docs/design/albums.md`), so one place decides what is visible.
///
/// Ownership decides a favourites collection before its kind (`reducer.ts:944-958`): one
/// shared with the user is an incoming share (renamed to the shared-favourites fallback,
/// `reducer.ts:1009-1017`), while the user's own shared favourites stay favourites and also
/// list under "Shared by you".
pub fn entry(summary: AlbumSummary) -> Option<AlbumEntry> {
    if summary.archived {
        return None;
    }
    let incoming = matches!(summary.share, Share::Incoming { .. });
    let kind = match summary.kind {
        CollectionKind::Favorites => match summary.share {
            Share::Incoming { .. } => AlbumKind::SharedWithMe,
            Share::SharedOutgoing | Share::SharedViaLink | Share::SharedOnlyViaLink => AlbumKind::SharedFavourites,
            Share::Owned => AlbumKind::Favourites,
        },
        CollectionKind::Uncategorized => AlbumKind::Uncategorized,
        CollectionKind::Hidden => AlbumKind::Hidden,
        CollectionKind::Album | CollectionKind::Folder => match summary.share {
            Share::Owned => AlbumKind::Album,
            Share::SharedOutgoing | Share::SharedViaLink | Share::SharedOnlyViaLink => AlbumKind::SharedByMe,
            Share::Incoming { .. } => AlbumKind::SharedWithMe,
        },
        // The official summary adds the `quickLink` filter attribute only for a
        // quicklink-kind collection without sharees (`reducer.ts:979-985`); a share-less
        // link is dropped like an owned one, while shares with people reach the overview.
        CollectionKind::Quicklink => match summary.share {
            Share::Owned | Share::SharedOnlyViaLink => return None,
            Share::SharedOutgoing | Share::SharedViaLink => AlbumKind::SharedByMe,
            Share::Incoming { .. } => AlbumKind::SharedWithMe,
        },
        CollectionKind::Unknown => return None,
    };
    // Official `person_favorites` needs the owner's email, which the summary does not carry;
    // its `shared_favorites` fallback is the name shown instead (`translation.json:1162`).
    let name = if summary.kind == CollectionKind::Favorites && incoming {
        "Shared favorites".into()
    } else {
        summary.name
    };
    Some(AlbumEntry {
        id: summary.id,
        name,
        file_count: summary.file_count,
        cover_file_id: summary.cover,
        kind,
        // A pinned favourite counts as pinned, not favourites (`reducer.ts:1006-1017`).
        pinned: summary.pinned || summary.sharee_pinned,
        updated_us: Some(summary.updation_time),
    })
}

fn failure_message(failure: QueryFailure) -> String {
    match failure {
        QueryFailure::LoginRequired => "sign in to load albums",
        QueryFailure::Busy => "the album query is busy; try again",
        QueryFailure::NotInReplica | QueryFailure::KeyMissing => "album records are not in the local replica",
        QueryFailure::Decrypt => "an album record could not be decrypted",
        QueryFailure::Store => "the local album replica could not be read",
        QueryFailure::Cancelled => "the album load was cancelled",
        QueryFailure::TooLarge => "the album query is too large",
    }
    .into()
}
