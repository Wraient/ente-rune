//! Hidden-gate and hidden-operations types ([`crate::step`]); official flow at rev
//! `82415edd`: entering Hidden re-authenticates when the last authentication is over
//! five minutes old (`helpers.ts:35-55`, `use-album-actions.ts:54-63`); Hide acts at
//! once (`SelectedFileOptions.tsx:229`, `utils/file/index.ts:110-118`); Unhide opens
//! the destination selector (`SelectedFileOptions.tsx:231-237`); album hide/unhide
//! act at once (`CollectionHeader.tsx:486-502`).

use ente_sync::{MutateReply, SourcedFile};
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

/// The dialog's phase. `Verifying` disables the field and both buttons until the engine's
/// `PasswordVerified` answers (`SingleInputForm.tsx` disables while `isSubmitting`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HiddenPasswordPhase {
    #[default]
    Editing,
    Verifying,
}

/// Password dialog state. The buffer is Rune's secure [`TextEdit`] (wiped, masked, no a11y text,
/// OS secure keyboard; `rune-edit/src/secure.rs:50-86`) and lives only here, never in a gate
/// state/event/effect.
pub struct HiddenPasswordState {
    pub(crate) edit: TextEdit,
    pub(crate) shown: HiddenPasswordShown,
    pub(crate) hint: HiddenPasswordHint,
    pub(crate) phase: HiddenPasswordPhase,
}

impl Default for HiddenPasswordState {
    fn default() -> Self {
        Self {
            edit: TextEdit::new("").secure(),
            shown: HiddenPasswordShown::Hidden,
            hint: HiddenPasswordHint::None,
            phase: HiddenPasswordPhase::Editing,
        }
    }
}

impl HiddenPasswordState {
    /// Preset the secure buffer (fixture scenes and tests only; real typing goes through Rune).
    pub fn set_password(&mut self, password: &str) {
        self.edit.replace_text(password);
        self.hint = HiddenPasswordHint::None;
        self.phase = HiddenPasswordPhase::Editing;
    }

    pub fn hint(&self) -> HiddenPasswordHint {
        self.hint
    }

    pub fn shown(&self) -> HiddenPasswordShown {
        self.shown
    }

    pub fn phase(&self) -> HiddenPasswordPhase {
        self.phase
    }

    pub fn is_verifying(&self) -> bool {
        self.phase == HiddenPasswordPhase::Verifying
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiddenPasswordEvent {
    Edited,
    ToggleShown,
    /// Submit under the gate's live attempt; sends a zeroizing copy and keeps the typed text
    /// for correction, as official's form value survives a failed verify.
    Submitted {
        attempt: u64,
    },
    /// The engine's `PasswordVerified` answer for the live attempt.
    Answered {
        ok: bool,
    },
    Dismissed,
    /// A new prompt opens: empty the buffer, hide the value and clear the phase.
    Reset,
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
