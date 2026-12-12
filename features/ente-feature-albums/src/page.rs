//! Open collection contract. See docs/design/album-page.md.
//! Official 82415edd, web/apps/photos/src/components/gallery/sections/albums/album-files.ts:95-147.

use ente_sync::{
    AlbumSection, AlbumSort, AlbumSummary, CollectionKind, LibraryVisibility, MutateFailure, MutateRequest, Query,
    QueryFailure, QueryTicket, Share,
};

/// Project a fresh summary from the requested section. Hidden requires a live gate.
#[derive(Debug, PartialEq, Eq)]
pub struct Header {
    pub id: i64,
    pub section: AlbumSection,
    pub kind: CollectionKind,
    pub share: Share,
    pub sort_by: AlbumSort,
    pub name: String,
    pub file_count: u64,
    /// Official 82415edd, web/apps/photos/src/components/collections/CollectionHeader.tsx:118,174-185 uses the same cover as the overview at sm+.
    pub cover_file_id: Option<i64>,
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
    Resolving {
        header: Header,
        offset: usize,
        ticket: QueryTicket,
    },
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
    /// A sync invalidated the window. Wait for the write before resolving on failure.
    ChangingAfterSync {
        header: Header,
        offset: usize,
        attempt: u64,
        target: LibraryVisibility,
        refresh: QueryTicket,
    },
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
    ReplicaChanged(QueryTicket),
    Retry(QueryTicket),
    /// Answer to Resolve, with a distinct fresh ticket for the file read.
    Resolved(QueryTicket, Result<Header, QueryFailure>, QueryTicket),
    Loaded(QueryTicket, Result<Box<[Tile]>, QueryFailure>),
    Change(LibraryVisibility, u64),
    Changed(u64, Result<(), MutateFailure>),
    Back,
    /// Sign-out, section change, invalidated membership or lost Hidden gate.
    Retire,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AlbumPageEffect {
    Resolve {
        ticket: QueryTicket,
        collection: i64,
        section: AlbumSection,
    },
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

fn resolve(header: Header, offset: usize, ticket: QueryTicket) -> (AlbumPageState, Vec<AlbumPageEffect>) {
    let effect = AlbumPageEffect::Resolve {
        ticket,
        collection: header.id,
        section: header.section,
    };
    (AlbumPageState::Resolving { header, offset, ticket }, vec![effect])
}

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

/// Official 82415edd, web/apps/photos/src/components/collections/CollectionHeader.tsx:523-704.
/// Shared-in albums get their own menu, including archive even in Hidden.
impl Header {
    /// The caller validates the section and gate before projecting a Query::Albums result.
    pub fn from_summary(section: AlbumSection, summary: AlbumSummary) -> Self {
        Self {
            id: summary.id,
            section,
            kind: summary.kind,
            share: summary.share,
            sort_by: summary.sort_by,
            name: summary.name,
            file_count: summary.file_count,
            cover_file_id: summary.cover,
        }
    }

    pub fn allows(&self, target: LibraryVisibility) -> bool {
        let incoming = matches!(self.share, Share::Incoming { .. });
        if !incoming && !matches!(self.kind, CollectionKind::Album | CollectionKind::Folder) {
            return false;
        }
        match self.section {
            AlbumSection::Normal => matches!(target, LibraryVisibility::Archived | LibraryVisibility::Hidden),
            AlbumSection::Archived => matches!(target, LibraryVisibility::Visible | LibraryVisibility::Hidden),
            AlbumSection::Hidden => {
                target == LibraryVisibility::Visible || (incoming && target == LibraryVisibility::Archived)
            }
        }
    }
}

/// Official 82415edd, web/apps/photos/src/components/collections/CollectionHeader.tsx:427-441,486-503.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut AlbumPageState, event: AlbumPageEvent) -> Vec<AlbumPageEffect> {
    use AlbumPageEffect as Fx;
    use AlbumPageEvent as E;
    use AlbumPageState as S;

    let (next, effects) = match (std::mem::take(state), event) {
        // #216: never read files from an overview tile's stale header. Open resolves the
        // album's current summary first; only a matching `Resolved` may start the read.
        (S::Closed, E::Open(header, ticket)) => resolve(header, 0, ticket),
        (S::Failed { header, offset, .. }, E::Retry(ticket) | E::ReplicaChanged(ticket))
        | (S::Ready(Window { header, offset, .. }), E::ReplicaChanged(ticket)) => resolve(header, offset, ticket),
        (S::Loading { header, offset, ticket } | S::Resolving { header, offset, ticket }, E::ReplicaChanged(fresh)) => {
            let (next, mut effects) = resolve(header, offset, fresh);
            effects.insert(0, Fx::Cancel(ticket));
            (next, effects)
        }
        (S::Resolving { header, offset, ticket }, E::Resolved(answer, result, read)) if ticket == answer => {
            match result {
                Ok(fresh) if fresh.id == header.id && fresh.section == header.section => {
                    let last = usize::try_from(fresh.file_count.saturating_sub(1)).unwrap_or(usize::MAX);
                    load(fresh, offset.min(last), read)
                }
                Ok(_) => (S::Closed, vec![Fx::Return(header.section)]),
                Err(error) => (S::Failed { header, offset, error }, vec![]),
            }
        }
        (
            S::Changing {
                window: Window { header, offset, .. },
                attempt,
                target,
            }
            | S::ChangingAfterSync {
                header,
                offset,
                attempt,
                target,
                ..
            },
            E::ReplicaChanged(refresh),
        ) => (
            S::ChangingAfterSync {
                header,
                offset,
                attempt,
                target,
                refresh,
            },
            vec![],
        ),
        (
            S::ChangingAfterSync {
                header,
                offset,
                attempt,
                target,
                refresh,
            },
            E::Changed(answer, result),
        ) if attempt == answer => match result {
            Ok(()) => (
                S::Closed,
                vec![Fx::RefreshAfterChange {
                    from: header.section,
                    target,
                }],
            ),
            Err(error) => {
                let (next, mut effects) = resolve(header, offset, refresh);
                effects.push(Fx::ShowError(error));
                (next, effects)
            }
        },
        (S::Ready(window), E::Seek { offset, ticket })
            if offset != window.offset && (offset as u64) < window.header.file_count =>
        {
            load(window.header, offset, ticket)
        }
        (S::Loading { header, offset, ticket }, E::Loaded(answer, result)) if ticket == answer => {
            let next = match result {
                Ok(tiles)
                    if tiles.len() <= LIMIT
                        && (header.file_count == 0) == tiles.is_empty()
                        && tiles.len() as u64 <= header.file_count.saturating_sub(offset as u64) =>
                {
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
        (S::Ready(window), E::Change(target, attempt)) if window.header.allows(target) => {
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
        (S::Loading { header, ticket, .. } | S::Resolving { header, ticket, .. }, E::Back) => {
            (S::Closed, vec![Fx::Cancel(ticket), Fx::Return(header.section)])
        }
        (S::Loading { ticket, .. } | S::Resolving { ticket, .. }, E::Retire) => (S::Closed, vec![Fx::Cancel(ticket)]),
        (
            S::Failed { header, .. }
            | S::ChangingAfterSync { header, .. }
            | S::Ready(Window { header, .. })
            | S::Changing {
                window: Window { header, .. },
                ..
            },
            E::Back,
        ) => (S::Closed, vec![Fx::Return(header.section)]),
        (S::Failed { .. } | S::Ready(_) | S::Changing { .. } | S::ChangingAfterSync { .. }, E::Retire) => {
            (S::Closed, vec![])
        }

        (
            old @ S::Closed,
            E::ReplicaChanged(_)
            | E::Seek { .. }
            | E::Retry(_)
            | E::Resolved(..)
            | E::Loaded(..)
            | E::Change(..)
            | E::Changed(..)
            | E::Back
            | E::Retire,
        )
        | (
            old @ (S::Loading { .. }
            | S::Resolving { .. }
            | S::Ready(_)
            | S::Changing { .. }
            | S::ChangingAfterSync { .. }),
            E::Open(..)
            | E::Seek { .. }
            | E::Retry(_)
            | E::Resolved(..)
            | E::Loaded(..)
            | E::Change(..)
            | E::Changed(..),
        )
        | (
            old @ S::Failed { .. },
            E::Open(..) | E::Seek { .. } | E::Resolved(..) | E::Loaded(..) | E::Change(..) | E::Changed(..),
        ) => (old, vec![]),
    };
    *state = next;
    effects
}

#[cfg(test)]
mod tests;
