//! Album page service: resolves the album summary a page is opened with, prepares the
//! engine reads and the visibility write, and fences their answers by ticket or attempt.
//!
//! `docs/design/album-page.md` "Data and ownership": an id alone is not authority. Before a
//! page reads one file it re-resolves the album in its section, because a sync on another
//! device can hide it at any time (issue #216). The shell owns the engine consumer identity
//! and routes only its own answers here; this module matches the ticket, the query and the
//! mutation attempt. Official 82415edd,
//! web/apps/photos/src/components/gallery/sections/albums/album-files.ts:95-127.

#![forbid(unsafe_code)]

use ente_sync::{
    AlbumSection, LibraryVisibility, MAX_QUERY_PAGE, MutateFailure, MutateRequest, Query, QueryAnswer, QueryFailure,
    QueryTicket,
};

use crate::page::{AlbumPageEffect, AlbumPageEvent, AlbumPageState, Header, Tile, Window, step};

/// The live Hidden gate, handed in by the shell that owns it. Albums never imports the
/// Hidden feature; the shell maps `HiddenGateState` to this capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiddenAccess {
    Locked,
    Unlocked,
}

/// Summary pages are read with the engine's widest page; the store may stop earlier and
/// return `next_offset`, and the walk follows it.
const LOOKUP_LIMIT: usize = MAX_QUERY_PAGE;

/// The summary walk feeding one `Resolving` page.
#[derive(Debug, Default, PartialEq, Eq)]
enum LookupState {
    #[default]
    Idle,
    Scanning {
        /// The page machine's resolve ticket; `Resolved` answers under it.
        base: QueryTicket,
        /// The section page currently in flight.
        pending: QueryTicket,
        collection: i64,
        section: AlbumSection,
        offset: usize,
    },
}

/// One engine read or write the shell runs. The shell stamps its own `QueryOwner` on
/// `Query` and routes only that owner's answers back.
#[derive(Debug, PartialEq, Eq)]
pub enum PageServiceEffect {
    Query {
        ticket: QueryTicket,
        query: Query,
    },
    Write(MutateRequest),
    ShowError(MutateFailure),
    Return(AlbumSection),
    RefreshAfterChange {
        from: AlbumSection,
        target: LibraryVisibility,
    },
    /// The page closed without navigation: a sync removed the album from its section, or
    /// the Hidden gate closed. The shell closes the window and stays in the current list.
    Retired,
}

/// The page machine plus summary lookup. Tickets and mutation attempts are minted here, so
/// they stay unique across reopen, sync and retry until the engine restarts.
pub struct PageService {
    page: AlbumPageState,
    lookup: LookupState,
    /// The live gate at the last shell event; a Hidden summary is not projected while
    /// this is `Locked`, even if the lookup was started when it was open.
    access: HiddenAccess,
    generation: u64,
    next_counter: u64,
}

impl PageService {
    /// `generation` is the engine worker generation answers must echo (`link_engine`).
    pub fn new(generation: u64) -> Self {
        Self {
            page: AlbumPageState::Closed,
            lookup: LookupState::Idle,
            access: HiddenAccess::Locked,
            generation,
            next_counter: 0,
        }
    }

    /// The shell adopts a restarted engine: every old ticket and attempt is now stale, and
    /// the Hidden gate is treated as closed until the shell says otherwise.
    pub fn link_engine(&mut self, generation: u64) {
        self.generation = generation;
        self.next_counter = 0;
        self.access = HiddenAccess::Locked;
        self.lookup = LookupState::Idle;
        self.page = AlbumPageState::Closed;
    }

    pub fn page(&self) -> &AlbumPageState {
        &self.page
    }

    /// Open a tile, card or suggestion. `header` is the caller's projection of the entry it
    /// pressed, not authority: the service resolves the current summary in its section
    /// before any file read (issue #216). A Hidden album needs `Unlocked`; without it the
    /// page retires and no query leaves the service.
    pub fn open(&mut self, header: Header, access: HiddenAccess) -> Vec<PageServiceEffect> {
        self.access = access;
        if header.section == AlbumSection::Hidden && access == HiddenAccess::Locked {
            return self.retire_lost();
        }
        let ticket = self.mint();
        self.advance(AlbumPageEvent::Open(header, ticket))
    }

    /// Move the mounted window to an absolute index.
    pub fn seek(&mut self, offset: usize) -> Vec<PageServiceEffect> {
        let ticket = self.mint();
        self.advance(AlbumPageEvent::Seek { offset, ticket })
    }

    /// Retry a failed resolution or page; the fresh resolve ticket is minted here.
    pub fn retry(&mut self) -> Vec<PageServiceEffect> {
        let ticket = self.mint();
        self.advance(AlbumPageEvent::Retry(ticket))
    }

    /// A committed sync: drop the window and re-resolve the same id and section with a fresh
    /// ticket. The shell forwards this before repainting (AP3b).
    pub fn replica_synced(&mut self, access: HiddenAccess) -> Vec<PageServiceEffect> {
        self.access = access;
        if access == HiddenAccess::Locked && self.hidden_open() {
            return self.retire_lost();
        }
        let ticket = self.mint();
        self.advance(AlbumPageEvent::ReplicaChanged(ticket))
    }

    /// Start a visibility write; the attempt routes the one `Changed` answer.
    pub fn change(&mut self, target: LibraryVisibility) -> Vec<PageServiceEffect> {
        let attempt = self.next_attempt();
        self.advance(AlbumPageEvent::Change(target, attempt))
    }

    pub fn changed(&mut self, attempt: u64, result: Result<(), MutateFailure>) -> Vec<PageServiceEffect> {
        self.advance(AlbumPageEvent::Changed(attempt, result))
    }

    /// The Hidden gate closed (clock expiry, lock, sign-out): a Hidden page retires without
    /// a reread; the shell also calls `retire` for sections it leaves.
    pub fn gate_locked(&mut self) -> Vec<PageServiceEffect> {
        self.access = HiddenAccess::Locked;
        if self.hidden_open() {
            return self.retire_lost();
        }
        Vec::new()
    }

    /// One engine answer for this consumer. The shell drops answers for any other
    /// `QueryOwner` before calling this. Returns effects only for the live lookup page or
    /// the live file page; every other ticket, query or section is stale and is dropped.
    pub fn answer(
        &mut self,
        ticket: QueryTicket,
        query: &Query,
        result: Result<QueryAnswer, QueryFailure>,
    ) -> Vec<PageServiceEffect> {
        if let LookupState::Scanning {
            base,
            pending,
            collection,
            section,
            offset,
        } = self.lookup
        {
            if ticket != pending {
                return Vec::new();
            }
            let Query::Albums {
                section: answer_section,
                offset: answer_offset,
                ..
            } = query
            else {
                return Vec::new();
            };
            if *answer_section != section || *answer_offset != offset {
                return Vec::new();
            }
            return self.lookup_answer(base, collection, section, offset, result);
        }

        let (current, collection, offset) = match &self.page {
            AlbumPageState::Loading {
                header, offset, ticket, ..
            } => (*ticket, header.id, *offset),
            _ => return Vec::new(),
        };
        if ticket != current {
            return Vec::new();
        }
        let Query::AlbumFiles {
            collection: answer_collection,
            offset: answer_offset,
            ..
        } = query
        else {
            return Vec::new();
        };
        if *answer_collection != collection || *answer_offset != offset {
            return Vec::new();
        }
        let page = match result {
            Ok(QueryAnswer::Files(files)) => Ok(files
                .into_iter()
                .map(|file| Tile {
                    id: file.id,
                    creation_time: file.creation_time,
                })
                .collect()),
            // A mismatched answer shape is a protocol failure, not an empty page.
            Ok(_) => Err(QueryFailure::Store),
            Err(failure) => Err(failure),
        };
        self.advance(AlbumPageEvent::Loaded(ticket, page))
    }

    /// The shell could not hand this read to the engine (no link, full queue): settle it
    /// once as retryable instead of leaving the page waiting.
    pub fn refused(&mut self, ticket: QueryTicket) -> Vec<PageServiceEffect> {
        if let LookupState::Scanning { base, pending, .. } = self.lookup {
            if ticket == pending {
                return self.resolve_failed(base, QueryFailure::Busy);
            }
            return Vec::new();
        }
        let current = match &self.page {
            AlbumPageState::Loading { ticket, .. } => *ticket,
            _ => return Vec::new(),
        };
        if ticket != current {
            return Vec::new();
        }
        self.advance(AlbumPageEvent::Loaded(ticket, Err(QueryFailure::Busy)))
    }

    /// Close and navigate back to the section the page came from.
    pub fn back(&mut self) -> Vec<PageServiceEffect> {
        self.lookup = LookupState::Idle;
        self.advance(AlbumPageEvent::Back)
    }

    /// Close without navigation (sign-out, section change, shell shutdown).
    pub fn retire(&mut self) -> Vec<PageServiceEffect> {
        self.lookup = LookupState::Idle;
        self.advance(AlbumPageEvent::Retire)
    }

    fn advance(&mut self, event: AlbumPageEvent) -> Vec<PageServiceEffect> {
        let effects = step(&mut self.page, event);
        self.run(effects)
    }

    fn mint(&mut self) -> QueryTicket {
        QueryTicket {
            generation: self.generation,
            attempt: self.next_attempt(),
        }
    }

    fn next_attempt(&mut self) -> u64 {
        self.next_counter = self.next_counter.saturating_add(1);
        self.next_counter
    }

    /// Run page effects, turning the resolve intent into summary queries and passing the
    /// prepared read/write through. `Cancel` is a local fence: drop the lookup it names.
    fn run(&mut self, effects: Vec<AlbumPageEffect>) -> Vec<PageServiceEffect> {
        let mut out = Vec::new();
        for effect in effects {
            match effect {
                AlbumPageEffect::Resolve {
                    ticket,
                    collection,
                    section,
                } => out.extend(self.start_lookup(ticket, collection, section)),
                AlbumPageEffect::Read(ticket, query) => out.push(PageServiceEffect::Query { ticket, query }),
                AlbumPageEffect::Cancel(ticket) => {
                    let fenced = match &self.lookup {
                        LookupState::Scanning { base, pending, .. } => *base == ticket || *pending == ticket,
                        LookupState::Idle => false,
                    };
                    if fenced {
                        self.lookup = LookupState::Idle;
                    }
                }
                AlbumPageEffect::Write(request) => out.push(PageServiceEffect::Write(request)),
                AlbumPageEffect::ShowError(error) => out.push(PageServiceEffect::ShowError(error)),
                AlbumPageEffect::Return(section) => out.push(PageServiceEffect::Return(section)),
                AlbumPageEffect::RefreshAfterChange { from, target } => {
                    out.push(PageServiceEffect::RefreshAfterChange { from, target });
                }
            }
        }
        out
    }

    /// Start walking one section for the album id. The page's resolve ticket names the first
    /// page; later pages mint their own tickets.
    fn start_lookup(&mut self, base: QueryTicket, collection: i64, section: AlbumSection) -> Vec<PageServiceEffect> {
        if section == AlbumSection::Hidden && self.access == HiddenAccess::Locked {
            return self.retire_lost();
        }
        self.lookup = LookupState::Scanning {
            base,
            pending: base,
            collection,
            section,
            offset: 0,
        };
        vec![PageServiceEffect::Query {
            ticket: base,
            query: Query::Albums {
                section,
                limit: LOOKUP_LIMIT,
                offset: 0,
            },
        }]
    }

    fn lookup_answer(
        &mut self,
        base: QueryTicket,
        collection: i64,
        section: AlbumSection,
        offset: usize,
        result: Result<QueryAnswer, QueryFailure>,
    ) -> Vec<PageServiceEffect> {
        match result {
            Err(failure) => self.resolve_failed(base, failure),
            Ok(QueryAnswer::Albums(list)) => {
                let Some(summary) = list.albums.into_iter().find(|album| album.id == collection) else {
                    // The id left this section (hidden, archived or removed). Never fall
                    // through to a file read; retire instead of retrying a lookup that
                    // will not succeed until the overview reloads.
                    let Some(next) = list.next_offset.filter(|next| *next > offset) else {
                        return self.retire_lost();
                    };
                    let pending = self.mint();
                    self.lookup = LookupState::Scanning {
                        base,
                        pending,
                        collection,
                        section,
                        offset: next,
                    };
                    return vec![PageServiceEffect::Query {
                        ticket: pending,
                        query: Query::Albums {
                            section,
                            limit: LOOKUP_LIMIT,
                            offset: next,
                        },
                    }];
                };
                // Re-check the gate at publish: the answer may have been in flight when
                // the shell locked Hidden.
                if section == AlbumSection::Hidden && self.access == HiddenAccess::Locked {
                    return self.retire_lost();
                }
                // The overview's cover choice: `AlbumSummary.cover` is exactly what the
                // overview projects (`loader.rs` `cover_file_id: summary.cover`); no second
                // query and no guessing.
                let header = Header::from_summary(section, summary);
                self.lookup = LookupState::Idle;
                let read = self.mint();
                self.advance(AlbumPageEvent::Resolved(base, Ok(header), read))
            }
            // A summary query that returns another answer shape is a protocol failure.
            Ok(_) => self.resolve_failed(base, QueryFailure::Store),
        }
    }

    fn resolve_failed(&mut self, base: QueryTicket, failure: QueryFailure) -> Vec<PageServiceEffect> {
        self.lookup = LookupState::Idle;
        let read = self.mint();
        self.advance(AlbumPageEvent::Resolved(base, Err(failure), read))
    }

    /// The page no longer has this album: close without navigation (a lookup error is the
    /// retryable path instead).
    fn retire_lost(&mut self) -> Vec<PageServiceEffect> {
        self.lookup = LookupState::Idle;
        let mut effects = self.advance(AlbumPageEvent::Retire);
        effects.push(PageServiceEffect::Retired);
        effects
    }

    fn hidden_open(&self) -> bool {
        if matches!(
            self.lookup,
            LookupState::Scanning {
                section: AlbumSection::Hidden,
                ..
            }
        ) {
            return true;
        }
        match &self.page {
            AlbumPageState::Closed => false,
            AlbumPageState::Resolving { header, .. }
            | AlbumPageState::Loading { header, .. }
            | AlbumPageState::Failed { header, .. }
            | AlbumPageState::ChangingAfterSync { header, .. } => header.section == AlbumSection::Hidden,
            AlbumPageState::Ready(Window { header, .. })
            | AlbumPageState::Changing {
                window: Window { header, .. },
                ..
            } => header.section == AlbumSection::Hidden,
        }
    }
}

#[cfg(test)]
mod tests;
