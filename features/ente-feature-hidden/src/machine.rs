//! Hidden-gate and hidden-operations types ([`crate::step`]); official flow at rev
//! `82415edd`: entering Hidden re-authenticates when the last authentication is over
//! five minutes old (`helpers.ts:35-55`, `use-album-actions.ts:54-63`); Hide acts at
//! once (`SelectedFileOptions.tsx:229`, `utils/file/index.ts:110-118`); Unhide opens
//! the destination selector (`SelectedFileOptions.tsx:231-237`); album hide/unhide
//! act at once (`CollectionHeader.tsx:486-502`).

use ente_store::File as StoreFile;
use ente_sync::{AlbumSummary, CollectionKind, MutateReply, SourcedFile};
use rune::TextEdit;
use zeroize::Zeroizing;

/// Next attempt plus successor; `None` at exhaustion (0 is never minted).
pub(crate) fn mint(next: u64) -> Option<(u64, u64)> {
    Some((next, next.checked_add(1)?))
}

/// One selected membership: id, owner, viewed collection (official
/// `EnteFile.collectionID`). Only owned files dispatch (`:204` filter).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionFile {
    pub id: i64,
    pub owner_id: i64,
    pub collection_id: i64,
}

/// Most memberships one hide/unhide admission accepts. The selection is
/// counted before anything is collected; oversized admissions refuse
/// whole (empty result, machine stays Idle) rather than truncating.
pub const MAX_HIDDEN_SELECTION: usize = 100_000;

/// Owned memberships of a selection, in order; `Err` when oversized (the
/// caller reports a refusal instead of silently doing nothing).
pub(crate) fn owned_files(files: &[SelectionFile], user_id: i64) -> Result<Vec<SourcedFile>, ()> {
    if files.iter().filter(|f| f.owner_id == user_id).count() > MAX_HIDDEN_SELECTION {
        return Err(());
    }
    Ok(files
        .iter()
        .filter(|f| f.owner_id == user_id)
        .map(|f| SourcedFile {
            id: f.id,
            collection: f.collection_id,
        })
        .collect())
}

/// How long an authentication opens Hidden: five minutes (`helpers.ts:45`).
pub const AUTH_WINDOW_MICROS: i64 = 5 * 60 * 1_000_000;

/// Gate on entering Hidden. Shell owns clock/dialog; no secret enters here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenGateState {
    Locked {
        next_attempt: u64,
    },
    Prompting {
        attempt: u64,
        next_attempt: u64,
    },
    /// Opened at `authenticated_at` (host-clock µs); re-entry within
    /// [`AUTH_WINDOW_MICROS`] needs no prompt.
    Unlocked {
        authenticated_at: i64,
        next_attempt: u64,
    },
}

impl Default for HiddenGateState {
    fn default() -> Self {
        Self::Locked { next_attempt: 1 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiddenGateEvent {
    /// Enter at `now_micros`; `already_inside` (official `albumMode` check,
    /// `use-album-actions.ts:59`) honored only in `Unlocked`.
    EnterRequested {
        now_micros: i64,
        already_inside: bool,
    },
    /// Dialog answered the live attempt.
    ReauthAnswered {
        attempt: u64,
        ok: bool,
        now_micros: i64,
    },
    ReauthDismissed {
        attempt: u64,
    },
    /// Navigation away: prompt closes, authentication keeps its window.
    ExitRequested,
    SessionEnded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiddenGateEffect {
    RequestReauth { attempt: u64 },
    EnterHidden,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingOp {
    HideFiles { files: Vec<SourcedFile> },
    UnhideFiles { files: Vec<SourcedFile>, destination: i64 },
}

/// Hide/unhide file ops (trash `FileOpsState` shape). Album ops deferred;
/// the engine variant stays in the contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenOpsState {
    Idle {
        next_attempt: u64,
    },
    /// Selector open under `selector`; only its echo applies (a cancelled
    /// selector can never deliver into a later selection).
    ChoosingDestination {
        files: Vec<SourcedFile>,
        selector: u64,
        next_attempt: u64,
    },
    /// Engine holds the live attempt; only its reply applies.
    Pending {
        attempt: u64,
        op: PendingOp,
        next_attempt: u64,
    },
    /// The live attempt failed; Retry re-sends the same operation afresh.
    Failed {
        op: PendingOp,
        next_attempt: u64,
    },
}

impl Default for HiddenOpsState {
    fn default() -> Self {
        Self::Idle { next_attempt: 1 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenOpsEvent {
    HideFilesRequested { files: Vec<SelectionFile>, user_id: i64 },
    UnhideFilesRequested { files: Vec<SelectionFile>, user_id: i64 },
    DestinationChosen { selector: u64, collection: i64 },
    DestinationCancelled { selector: u64 },
    EngineReply(MutateReply),
    RetryRequested,
    FailureDismissed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenOpsEffect {
    /// Selection exceeded [`MAX_HIDDEN_SELECTION`]; nothing was sent.
    OversizedSelection,
    HideFiles {
        attempt: u64,
        files: Vec<SourcedFile>,
    },
    UnhideFiles {
        attempt: u64,
        collection: i64,
        files: Vec<SourcedFile>,
    },
}

pub(crate) fn effect_for(attempt: u64, op: &PendingOp) -> HiddenOpsEffect {
    match op {
        PendingOp::HideFiles { files } => HiddenOpsEffect::HideFiles {
            attempt,
            files: files.clone(),
        },
        PendingOp::UnhideFiles { files, destination } => HiddenOpsEffect::UnhideFiles {
            attempt,
            collection: *destination,
            files: files.clone(),
        },
    }
}

/// Reply vs pending op: success, failure, or not ours. `attempt` is a
/// local ticket minted by this machine; the shell's single in-flight
/// slot delivers each reply only to its issuer, so ownership is checked
/// by routing before this classification ever runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplyClass {
    Succeeded,
    Failed,
}

pub(crate) fn classify(reply: MutateReply, attempt: u64, op: &PendingOp) -> Option<ReplyClass> {
    if reply.attempt() != attempt {
        return None;
    }
    use MutateReply as R;
    match reply {
        R::Failed { .. } | R::Refused { .. } => Some(ReplyClass::Failed),
        R::FilesHidden { .. } if matches!(op, PendingOp::HideFiles { .. }) => Some(ReplyClass::Succeeded),
        R::FilesUnhidden { .. } if matches!(op, PendingOp::UnhideFiles { .. }) => Some(ReplyClass::Succeeded),
        R::FilesHidden { .. }
        | R::FilesUnhidden { .. }
        | R::CollectionVisibilitySet { .. }
        | R::MovedToTrash { .. }
        | R::DeletedPermanently { .. }
        | R::TrashEmptied { .. }
        | R::Restored { .. }
        | R::FileVisibilitySet { .. } => None,
    }
}

/// One hidden file with the membership it was selected through (official `file.collectionID`,
/// `collection.ts:1326-1346`): Unhide moves exactly that membership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenItem {
    pub file: StoreFile,
    pub collection_id: i64,
}

/// One user-hidden album card. The default-hidden album is not a card (`reducer.ts:968-972`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenAlbum {
    pub id: i64,
    pub name: String,
    pub file_count: u64,
    pub cover: Option<i64>,
    pub owner_id: i64,
}

impl HiddenAlbum {
    /// Filters the default-hidden collection out of `Query::Albums { Hidden }` rows.
    pub(crate) fn from_summary(summary: &AlbumSummary) -> Option<Self> {
        (summary.kind != CollectionKind::Hidden).then(|| Self {
            id: summary.id,
            name: summary.name.clone(),
            file_count: summary.file_count,
            cover: summary.cover,
            owner_id: summary.owner_id,
        })
    }
}

/// One file page; `next_offset` is the continuation, absent when the list is exhausted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenPage {
    pub items: Vec<HiddenItem>,
    pub total: u64,
    pub next_offset: Option<usize>,
}

/// The overview: hidden items plus the complete hidden-album card list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenOverviewData {
    pub page: HiddenPage,
    pub albums: Vec<HiddenAlbum>,
}

/// Attempt-stamped paging for one list, as Trash/Archive draw it: a stale answer changes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageState<T> {
    Loading { attempt: u64 },
    Ready { data: T },
    LoadingMore { data: T, attempt: u64 },
    FailedFirst,
    FailedMore { data: T },
}

impl<T> PageState<T> {
    pub fn data(&self) -> Option<&T> {
        match self {
            Self::Loading { .. } | Self::FailedFirst => None,
            Self::Ready { data } | Self::LoadingMore { data, .. } | Self::FailedMore { data } => Some(data),
        }
    }

    pub(crate) fn accept(&mut self, attempt: u64, data: T) -> bool {
        match self {
            Self::Loading { attempt: live } | Self::LoadingMore { attempt: live, .. } if *live == attempt => {
                *self = Self::Ready { data };
                true
            }
            _ => false,
        }
    }

    pub(crate) fn fail(&mut self, attempt: u64) -> bool {
        let old = std::mem::replace(self, Self::FailedFirst);
        match old {
            Self::Loading { attempt: live } if live == attempt => true,
            Self::LoadingMore { data, attempt: live } if live == attempt => {
                *self = Self::FailedMore { data };
                true
            }
            other => {
                *self = other;
                false
            }
        }
    }
}

/// What the section shows: the overview or one opened hidden album (the overview rides along so
/// Back restores it without a reload).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenContent {
    Overview {
        state: PageState<HiddenOverviewData>,
    },
    Album {
        overview: HiddenOverviewData,
        album: HiddenAlbum,
        state: PageState<HiddenPage>,
    },
}

impl HiddenContent {
    pub fn items(&self) -> &[HiddenItem] {
        match self {
            Self::Overview { state } => state.data().map_or(&[], |data| &data.page.items),
            Self::Album { state, .. } => state.data().map_or(&[], |page| &page.items),
        }
    }

    pub fn albums(&self) -> &[HiddenAlbum] {
        match self {
            Self::Overview { state } => state.data().map_or(&[], |data| &data.albums),
            Self::Album { overview, .. } => &overview.albums,
        }
    }

    pub fn open_album(&self) -> Option<&HiddenAlbum> {
        match self {
            Self::Overview { .. } => None,
            Self::Album { album, .. } => Some(album),
        }
    }

    pub(crate) fn page(&self) -> Option<&HiddenPage> {
        match self {
            Self::Overview { state } => state.data().map(|data| &data.page),
            Self::Album { state, .. } => state.data(),
        }
    }
}

/// Screen machine: one attempt counter shared by the overview and album loads, so a reply can
/// never answer a page this screen no longer holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenViewState {
    pub content: HiddenContent,
    pub(crate) next_attempt: u64,
}

impl Default for HiddenViewState {
    fn default() -> Self {
        Self {
            content: HiddenContent::Overview {
                state: PageState::Loading { attempt: 1 },
            },
            next_attempt: 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenViewEvent {
    /// (Re)load the overview; the host answers both queries as one [`Self::Loaded`].
    LoadRequested,
    Loaded {
        attempt: u64,
        albums: Vec<AlbumSummary>,
        items: Vec<HiddenItem>,
        total: u64,
        next_offset: Option<usize>,
    },
    LoadMoreRequested,
    Failed {
        attempt: u64,
    },
    RetryRequested,
    OpenAlbum {
        id: i64,
    },
    AlbumLoaded {
        attempt: u64,
        items: Vec<HiddenItem>,
        total: u64,
        next_offset: Option<usize>,
    },
    AlbumLoadMoreRequested,
    AlbumFailed {
        attempt: u64,
    },
    BackRequested,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenViewEffect {
    /// `Query::Hidden` page plus the complete `Query::Albums { Hidden }` list under one attempt.
    LoadHiddenPage { attempt: u64, offset: usize },
    /// `Query::AlbumFiles` page for one hidden album.
    LoadAlbumPage {
        attempt: u64,
        collection: i64,
        offset: usize,
    },
}

pub(crate) fn take_page<T>(state: PageState<T>) -> Option<T> {
    match state {
        PageState::Ready { data } | PageState::FailedMore { data } | PageState::LoadingMore { data, .. } => Some(data),
        PageState::Loading { .. } | PageState::FailedFirst => None,
    }
}

/// Reveal state of the re-authentication password field (official `showPassword`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HiddenPasswordShown {
    #[default]
    Hidden,
    Shown,
}

/// The field's inline hint (`Required` / `Incorrect password`, `translation.json:43,1201`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HiddenPasswordHint {
    #[default]
    None,
    Required,
    Incorrect,
}

/// Password dialog state. The buffer is Rune's secure [`TextEdit`] (wiped, masked, no a11y text,
/// OS secure keyboard; `rune-edit/src/secure.rs:50-86`) and lives only here, never in a gate
/// state/event/effect.
pub struct HiddenPasswordState {
    pub(crate) edit: TextEdit,
    pub(crate) shown: HiddenPasswordShown,
    pub(crate) hint: HiddenPasswordHint,
}

impl Default for HiddenPasswordState {
    fn default() -> Self {
        Self {
            edit: TextEdit::new("").secure(),
            shown: HiddenPasswordShown::Hidden,
            hint: HiddenPasswordHint::None,
        }
    }
}

impl HiddenPasswordState {
    /// Preset the secure buffer (fixture scenes and tests only; real typing goes through Rune).
    pub fn set_password(&mut self, password: &str) {
        self.edit.replace_text(password);
        self.hint = HiddenPasswordHint::None;
    }

    pub fn hint(&self) -> HiddenPasswordHint {
        self.hint
    }

    pub fn shown(&self) -> HiddenPasswordShown {
        self.shown
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenPasswordEvent {
    Edited,
    ToggleShown,
    /// Submit under the gate's live attempt; moves the buffer out.
    Submitted {
        attempt: u64,
    },
    /// The engine's `PasswordVerified` answer for the live attempt.
    Answered {
        ok: bool,
    },
    Dismissed,
}

pub enum HiddenPasswordEffect {
    /// The shell sends `Command::Account(AccountRequest::VerifyPassword { attempt, password })`.
    VerifyPassword { attempt: u64, password: Zeroizing<String> },
}

impl std::fmt::Debug for HiddenPasswordEffect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::VerifyPassword { attempt, .. } => f
                .debug_struct("VerifyPassword")
                .field("attempt", attempt)
                .field("password", &"[REDACTED]")
                .finish(),
        }
    }
}
