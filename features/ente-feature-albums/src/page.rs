//! Open collection contract. See docs/design/album-page.md.
//! Official 82415edd, web/apps/photos/src/components/gallery/sections/albums/
//! album-files.ts:95-147 (section summary and ordered membership).

use ente_sync::{AlbumSection, LibraryVisibility, MutateFailure, MutateRequest, Query, QueryFailure, QueryTicket};

/// Project a fresh summary from the requested section. Hidden requires a live gate.
#[derive(Debug, PartialEq, Eq)]
pub struct Header {
    pub id: i64,
    pub section: AlbumSection,
    pub name: String,
    pub file_count: u64,
}

/// Fixed-size projection of one engine row. No titles, thumbnails or file handles.
#[derive(Debug, PartialEq, Eq)]
pub struct Tile {
    pub id: i64,
    pub creation_time: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Window {
    pub header: Header,
    pub offset: usize,
    pub tiles: Box<[Tile]>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub enum AlbumPageState {
    #[default]
    Closed,
    Loading {
        header: Header,
        offset: usize,
        ticket: QueryTicket,
    },
    Failed {
        header: Header,
        offset: usize,
        error: QueryFailure,
    },
    Ready(Window),
    Changing {
        window: Window,
        attempt: u64,
        target: LibraryVisibility,
    },
}

/// The caller supplies fresh engine tickets, including on reopen and retry.
/// Route answers only from the owning query consumer / mutation dispatcher.
pub enum AlbumPageEvent {
    Open(Header, QueryTicket),
    Seek {
        offset: usize,
        ticket: QueryTicket,
    },
    Retry(QueryTicket),
    Loaded(QueryTicket, Result<Box<[Tile]>, QueryFailure>),
    Change(LibraryVisibility, u64),
    Changed(u64, Result<(), MutateFailure>),
    Back,
    /// Sign-out, section change, invalidated membership or lost Hidden gate.
    Retire,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AlbumPageEffect {
    Read(QueryTicket, Query),
    Cancel(QueryTicket),
    Write(MutateRequest),
    ShowError(MutateFailure),
    Return(AlbumSection),
    RefreshAfterChange {
        from: AlbumSection,
        target: LibraryVisibility,
    },
}

const LIMIT: usize = 256;

fn load(header: Header, offset: usize, ticket: QueryTicket) -> (AlbumPageState, Vec<AlbumPageEffect>) {
    let query = Query::AlbumFiles {
        collection: header.id,
        offset,
        limit: LIMIT,
    };
    (
        AlbumPageState::Loading { header, offset, ticket },
        vec![AlbumPageEffect::Read(ticket, query)],
    )
}

/// Official 82415edd, web/apps/photos/src/components/collections/CollectionHeader.tsx:
/// 427-441,486-503,558-582,660-697. The menu further restricts targets by album kind and role.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut AlbumPageState, event: AlbumPageEvent) -> Vec<AlbumPageEffect> {
    use AlbumPageEffect as Fx;
    use AlbumPageEvent as E;
    use AlbumPageState as S;

    let (next, effects) = match (std::mem::take(state), event) {
        (S::Closed, E::Open(header, ticket)) => load(header, 0, ticket),
        (S::Failed { header, offset, .. }, E::Retry(ticket)) => load(header, offset, ticket),
        (S::Ready(window), E::Seek { offset, ticket })
            if offset != window.offset && (offset as u64) < window.header.file_count =>
        {
            load(window.header, offset, ticket)
        }
        (S::Loading { header, offset, ticket }, E::Loaded(answer, result)) if ticket == answer => {
            let next = match result {
                Ok(tiles) if tiles.len() <= LIMIT && (offset == 0 || !tiles.is_empty()) => {
                    S::Ready(Window { header, offset, tiles })
                }
                Ok(_) => S::Failed {
                    header,
                    offset,
                    error: QueryFailure::Store,
                },
                Err(error) => S::Failed { header, offset, error },
            };
            (next, vec![])
        }
        (S::Ready(window), E::Change(target, attempt))
            if matches!(
                (window.header.section, target),
                (
                    AlbumSection::Normal,
                    LibraryVisibility::Archived | LibraryVisibility::Hidden
                ) | (
                    AlbumSection::Archived,
                    LibraryVisibility::Visible | LibraryVisibility::Hidden
                ) | (AlbumSection::Hidden, LibraryVisibility::Visible)
            ) =>
        {
            let request = MutateRequest::SetCollectionVisibility {
                attempt,
                collection: window.header.id,
                visibility: target,
            };
            (
                S::Changing {
                    window,
                    attempt,
                    target,
                },
                vec![Fx::Write(request)],
            )
        }
        (
            S::Changing {
                window,
                attempt,
                target,
            },
            E::Changed(answer, result),
        ) if attempt == answer => match result {
            Ok(()) => (
                S::Closed,
                vec![Fx::RefreshAfterChange {
                    from: window.header.section,
                    target,
                }],
            ),
            Err(error) => (S::Ready(window), vec![Fx::ShowError(error)]),
        },
        (S::Loading { header, ticket, .. }, E::Back) => {
            (S::Closed, vec![Fx::Cancel(ticket), Fx::Return(header.section)])
        }
        (S::Loading { ticket, .. }, E::Retire) => (S::Closed, vec![Fx::Cancel(ticket)]),
        (
            S::Failed { header, .. }
            | S::Ready(Window { header, .. })
            | S::Changing {
                window: Window { header, .. },
                ..
            },
            E::Back,
        ) => (S::Closed, vec![Fx::Return(header.section)]),
        (S::Failed { .. } | S::Ready(_) | S::Changing { .. }, E::Retire) => (S::Closed, vec![]),

        (
            old @ S::Closed,
            E::Seek { .. } | E::Retry(_) | E::Loaded(..) | E::Change(..) | E::Changed(..) | E::Back | E::Retire,
        )
        | (
            old @ S::Loading { .. },
            E::Open(..) | E::Seek { .. } | E::Retry(_) | E::Loaded(..) | E::Change(..) | E::Changed(..),
        )
        | (old @ S::Failed { .. }, E::Open(..) | E::Seek { .. } | E::Loaded(..) | E::Change(..) | E::Changed(..))
        | (
            old @ S::Ready(_),
            E::Open(..) | E::Seek { .. } | E::Retry(_) | E::Loaded(..) | E::Change(..) | E::Changed(..),
        )
        | (
            old @ S::Changing { .. },
            E::Open(..) | E::Seek { .. } | E::Retry(_) | E::Loaded(..) | E::Change(..) | E::Changed(..),
        ) => (old, vec![]),
    };
    *state = next;
    effects
}

#[cfg(test)]
mod tests;
