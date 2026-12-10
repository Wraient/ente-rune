//! Archive screen machine over `Query::Archive` pages: the attempt-stamped shape of
//! [`crate::machine::TrashViewState`] without the empty-trash lifecycle, which official
//! has no equivalent of. Designs are code: the state/event/effect enums plus the
//! exhaustive [`step_archive_view`], mirroring the `machine.rs`/`step.rs` layering.

#![forbid(unsafe_code)]

use ente_store::File as StoreFile;
use ente_ui::icons;
use rune::Icon;

use crate::view::{PageView, TileItem};

/// Which archive load an [`ArchiveViewState::Failed`] retries: first page or the continuation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFailedOp {
    LoadFirstPage,
    LoadMore,
}

/// Loaded archive pages plus next-attempt typing, carried through load-more and failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchivePageData {
    pub items: Vec<StoreFile>,
    /// Keyed archive rows; unreadable rows are skipped upstream like trash's `total`.
    pub total: u64,
    pub next_offset: Option<usize>,
    pub next_attempt: u64,
}

/// Archive screen over `Query::Archive` pages: the attempt-stamped shape of [`TrashViewState`]
/// without the empty-trash lifecycle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveViewState {
    Loading {
        attempt: u64,
        next_attempt: u64,
    },
    Ready {
        page: ArchivePageData,
    },
    LoadingMore {
        page: ArchivePageData,
        offset: usize,
        attempt: u64,
    },
    Failed {
        page: ArchivePageData,
        failed: ArchiveFailedOp,
    },
}

impl Default for ArchiveViewState {
    fn default() -> Self {
        Self::Loading {
            attempt: 1,
            next_attempt: 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveViewEvent {
    LoadRequested,
    LoadMoreRequested,
    PageLoaded {
        attempt: u64,
        items: Vec<StoreFile>,
        total: u64,
        next_offset: Option<usize>,
    },
    PageFailed {
        attempt: u64,
    },
    RetryRequested,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveViewEffect {
    LoadArchivePage { attempt: u64, offset: usize },
}

/// Next attempt plus successor; `None` at exhaustion (0 is never minted).
fn mint(next: u64) -> Option<(u64, u64)> {
    Some((next, next.checked_add(1)?))
}

/// Every pair named; unhandled pairs change nothing.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step_archive_view(state: &mut ArchiveViewState, event: ArchiveViewEvent) -> Vec<ArchiveViewEffect> {
    use ArchiveViewEvent as E;
    use ArchiveViewState as S;
    let old = std::mem::take(state);
    match old {
        S::Loading { attempt, next_attempt } => match event {
            E::PageLoaded {
                attempt: a,
                items,
                total,
                next_offset,
            } => {
                if a != attempt {
                    *state = S::Loading { attempt, next_attempt };
                    return vec![];
                }
                let page = ArchivePageData {
                    items,
                    total,
                    next_offset,
                    next_attempt,
                };
                // An empty first page with a continuation is not an empty archive:
                // keyed `total` counts rows the page may skip as unreadable, like
                // trash's producer (`crates/ente-sync/src/query.rs:608`). Keep
                // paging in this step instead of stranding the user on the empty
                // state; a continuation at the offset just loaded (0 here) makes
                // no progress and falls through to Ready, so loads cannot spin.
                if page.items.is_empty()
                    && let Some(off) = page.next_offset
                    && off != 0
                {
                    return start_archive_more(state, page, off, |page| S::Ready { page });
                }
                *state = S::Ready { page };
                vec![]
            }
            E::PageFailed { attempt: a } => {
                *state = if a == attempt {
                    S::Failed {
                        page: ArchivePageData {
                            items: vec![],
                            total: 0,
                            next_offset: None,
                            next_attempt,
                        },
                        failed: ArchiveFailedOp::LoadFirstPage,
                    }
                } else {
                    S::Loading { attempt, next_attempt }
                };
                vec![]
            }
            // Mint afresh: a refresh supersedes the in-flight first page.
            E::LoadRequested => start_archive_load(state, next_attempt, 0, || S::Loading { attempt, next_attempt }),
            E::LoadMoreRequested | E::RetryRequested => {
                *state = S::Loading { attempt, next_attempt };
                vec![]
            }
        },
        S::Ready { page } => match event {
            E::LoadRequested => {
                let next = page.next_attempt;
                start_archive_load(state, next, 0, || S::Ready { page })
            }
            E::LoadMoreRequested => match page.next_offset {
                Some(offset) => start_archive_more(state, page, offset, |page| S::Ready { page }),
                None => {
                    *state = S::Ready { page };
                    vec![]
                }
            },
            E::PageLoaded { .. } | E::PageFailed { .. } | E::RetryRequested => {
                *state = S::Ready { page };
                vec![]
            }
        },
        S::LoadingMore { page, offset, attempt } => match event {
            E::PageLoaded {
                attempt: a,
                items: more,
                total,
                next_offset,
            } => {
                if a != attempt {
                    *state = S::LoadingMore { page, offset, attempt };
                    return vec![];
                }
                let mut page = page;
                page.items.extend(more);
                page.total = total;
                page.next_offset = next_offset;
                // Still nothing readable and a continuation waits: keep paging
                // in this step (see the Loading arm), unless the offset did not
                // advance past the page just loaded, which would spin forever.
                if page.items.is_empty()
                    && let Some(off) = page.next_offset
                    && off != offset
                {
                    return start_archive_more(state, page, off, |page| S::Ready { page });
                }
                *state = S::Ready { page };
                vec![]
            }
            E::PageFailed { attempt: a } => {
                *state = if a == attempt {
                    S::Failed {
                        page,
                        failed: ArchiveFailedOp::LoadMore,
                    }
                } else {
                    S::LoadingMore { page, offset, attempt }
                };
                vec![]
            }
            E::LoadRequested => {
                let next = page.next_attempt;
                start_archive_load(state, next, 0, || S::LoadingMore { page, offset, attempt })
            }
            E::LoadMoreRequested | E::RetryRequested => {
                *state = S::LoadingMore { page, offset, attempt };
                vec![]
            }
        },
        S::Failed { page, failed } => match event {
            E::RetryRequested | E::LoadRequested => match failed {
                ArchiveFailedOp::LoadFirstPage => {
                    let next = page.next_attempt;
                    start_archive_load(state, next, 0, || S::Failed { page, failed })
                }
                ArchiveFailedOp::LoadMore => match page.next_offset {
                    Some(offset) => start_archive_more(state, page, offset, |page| S::Failed { page, failed }),
                    None => {
                        *state = S::Failed { page, failed };
                        vec![]
                    }
                },
            },
            E::LoadMoreRequested | E::PageLoaded { .. } | E::PageFailed { .. } => {
                *state = S::Failed { page, failed };
                vec![]
            }
        },
    }
}

fn start_archive_load(
    state: &mut ArchiveViewState,
    next_attempt: u64,
    offset: usize,
    restore: impl FnOnce() -> ArchiveViewState,
) -> Vec<ArchiveViewEffect> {
    match mint(next_attempt) {
        Some((attempt, after)) => {
            *state = ArchiveViewState::Loading {
                attempt,
                next_attempt: after,
            };
            vec![ArchiveViewEffect::LoadArchivePage { attempt, offset }]
        }
        None => {
            *state = restore();
            vec![]
        }
    }
}

fn start_archive_more(
    state: &mut ArchiveViewState,
    mut page: ArchivePageData,
    offset: usize,
    restore: impl FnOnce(ArchivePageData) -> ArchiveViewState,
) -> Vec<ArchiveViewEffect> {
    match mint(page.next_attempt) {
        Some((attempt, after)) => {
            page.next_attempt = after;
            *state = ArchiveViewState::LoadingMore { page, offset, attempt };
            vec![ArchiveViewEffect::LoadArchivePage { attempt, offset }]
        }
        None => {
            *state = restore(page);
            vec![]
        }
    }
}

impl TileItem for StoreFile {
    fn tile_id(&self) -> i64 {
        self.id
    }
    fn tile_owner(&self) -> i64 {
        self.owner_id
    }
    fn tile_title(&self) -> &str {
        &self.title
    }
    fn tile_badge(&self) -> Option<&'static Icon> {
        match self.kind.as_str() {
            // `ente-feature-gallery/src/item.rs:22-31` maps the same store names.
            "video" => Some(&icons::PLAY_CIRCLE_OUTLINE),
            "livephoto" => Some(&icons::ALBUM_OUTLINED),
            _ => None,
        }
    }
    fn tile_overlay(&self, _now_micros: i64) -> Option<String> {
        None
    }
}

impl PageView for ArchiveViewState {
    type Item = StoreFile;
    type Event = ArchiveViewEvent;
    type Effect = ArchiveViewEffect;
    const OFFERS_EMPTY_TRASH: bool = false;
    fn update(state: &mut Self, event: Self::Event) -> Vec<Self::Effect> {
        step_archive_view(state, event)
    }
    fn items(&self) -> &[Self::Item] {
        match self {
            Self::Loading { .. } => &[],
            Self::Ready { page } | Self::LoadingMore { page, .. } | Self::Failed { page, .. } => &page.items,
        }
    }
    fn total(&self) -> u64 {
        match self {
            Self::Loading { .. } => 0,
            Self::Ready { page } | Self::LoadingMore { page, .. } | Self::Failed { page, .. } => page.total,
        }
    }
    fn page_print(&self) -> (usize, u64, Option<usize>) {
        match self {
            Self::Loading { .. } => (0, 0, None),
            Self::Ready { page } | Self::LoadingMore { page, .. } | Self::Failed { page, .. } => {
                (page.items.len(), page.total, page.next_offset)
            }
        }
    }
    fn first_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }
    fn settling_empty(&self) -> bool {
        matches!(self, Self::LoadingMore { page, .. } if page.items.is_empty())
    }
    fn more_event(&self) -> Option<Self::Event> {
        match self {
            Self::Ready { page } if page.next_offset.is_some() => Some(Self::Event::LoadMoreRequested),
            _ => None,
        }
    }
    fn retry_event(&self) -> Option<Self::Event> {
        match self {
            Self::Failed { .. } => Some(Self::Event::RetryRequested),
            _ => None,
        }
    }
    fn error(&self) -> Option<&'static str> {
        match self {
            Self::Failed { .. } => Some("Couldn't load Archive."),
            _ => None,
        }
    }
    fn empty_event(&self) -> Option<Self::Event> {
        None
    }
    fn empty_confirmed() -> Option<Self::Event> {
        None
    }
    fn empty_dismissed() -> Option<Self::Event> {
        None
    }
    fn confirming_empty(&self) -> bool {
        false
    }
    fn busy_status(&self) -> Option<&'static str> {
        match self {
            Self::LoadingMore { .. } => Some("Loading more…"),
            _ => None,
        }
    }
}
