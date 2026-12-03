//! Email, verification-code and password screens: view state over the auth machine
//! (`docs/design/auth.md` §4).
//!
//! `LoginView` owns the [`AuthState`] plus the typed buffers the machine must never see:
//! the OTP digits and the password live in [`Secret`]s (zeroizing, redacting, never
//! `Debug`/`Clone`), while the email lives in a Rune `TextEdit` (the machine already
//! holds email as a plain `String`). Input mapping is pure — key and click handlers
//! return [`AuthEvent`]s — and [`LoginView::dispatch`] runs [`step`](crate::step) and
//! applies the view-owned effects (`ClearSecrets`, email resync), returning the rest
//! for the wiring shell to execute (`Focus` now, engine commands in the wiring PR).
//!
//! View-owned modes are explicit: [`CodeValidity`], [`PasswordValidity`],
//! [`PasswordShown`] and [`PasswordEntry`] are enums with total `step` transitions,
//! never `bool` flags. `LoginView` itself implements neither `Debug` nor `Clone`, so
//! the secrets it holds can never leak through either.

use rune::{Key, KeyEvent, TextEdit};
use zeroize::Zeroizing;

use crate::machine::{
    AuthEffect, AuthEvent, AuthState, EmailField, EmailValidity, FormSnapshot, IdleResend, ResendPhase,
};
use crate::password::{
    PasswordEntry, PasswordEntryEvent, PasswordShown, PasswordShownEvent, PasswordValidity, PasswordValidityEvent,
    next_boundary, prev_boundary, step_entry, step_password_validity, step_shown,
};
use crate::secret::Secret;

/// OTP length (`VerifyEmailForm.tsx:17`, `/^\d{6}$/`).
pub const CODE_LEN: usize = 6;

/// Whether the code form shows its local incomplete hint. The machine stays on
/// `EmailCode` for an incomplete submit (`docs/design/auth.md` §3.1, `+ inline
/// "Required" hint`), so the view tracks the attempt: armed by a submit while the
/// buffer holds fewer than six digits, cleared by the next edit (which
/// revalidates from scratch). Official formik behaves the same: `errors.code`
/// is set on submit and cleared by the next `setFieldValue`
/// (`VerifyEmailForm.tsx:26-57`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeValidity {
    Unchecked,
    Incomplete,
}

/// [`CodeValidity`] transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeValidityEvent {
    /// A digit edit, Backspace/Delete, or paste changed the buffer.
    Edited { complete: bool },
    /// A submit was attempted (primary button, `Enter`, or sixth digit).
    Submitted { complete: bool },
}

/// Total transition for [`CodeValidity`]: any edit resets to `Unchecked`
/// (official formik clears the field error on the next `setFieldValue`,
/// `VerifyEmailForm.tsx:26-57`); only an incomplete submit arms `Incomplete`.
pub fn step_validity(hint: &mut CodeValidity, event: CodeValidityEvent) {
    match (*hint, event) {
        // reason: typing the first digits never hints; only a submit attempt arms it.
        (CodeValidity::Unchecked, CodeValidityEvent::Edited { .. }) => {}
        (CodeValidity::Unchecked, CodeValidityEvent::Submitted { complete: false }) => {
            *hint = CodeValidity::Incomplete;
        }
        (CodeValidity::Unchecked, CodeValidityEvent::Submitted { complete: true }) => {}
        // reason: the next keystroke, delete or paste revalidates from scratch,
        // so a stale `Required` never survives an edit.
        (CodeValidity::Incomplete, CodeValidityEvent::Edited { .. }) => {
            *hint = CodeValidity::Unchecked;
        }
        (CodeValidity::Incomplete, CodeValidityEvent::Submitted { complete: false }) => {}
        (CodeValidity::Incomplete, CodeValidityEvent::Submitted { complete: true }) => {
            *hint = CodeValidity::Unchecked;
        }
    }
}

/// The login screens' view state: machine state plus typed buffers and view-owned modes.
pub struct LoginView {
    auth: AuthState,
    email: TextEdit,
    code: Secret,
    hint: CodeValidity,
    password: Secret,
    /// Byte index into the password; always a char boundary.
    password_caret: usize,
    shown: PasswordShown,
    entry: PasswordEntry,
    password_hint: PasswordValidity,
}

impl LoginView {
    /// A view over any machine state with empty buffers.
    #[must_use]
    pub fn new(auth: AuthState) -> Self {
        Self {
            auth,
            email: TextEdit::new(""),
            code: Secret::new(String::new()),
            hint: CodeValidity::Unchecked,
            password: Secret::new(String::new()),
            password_caret: 0,
            shown: PasswordShown::Hidden,
            entry: PasswordEntry::Idle,
            password_hint: PasswordValidity::Unchecked,
        }
    }

    /// An email screen with `text` already typed (scene fixture).
    #[must_use]
    pub fn email(text: &str) -> Self {
        let mut view = Self::new(AuthState::Email(EmailField::unchecked(text.into())));
        view.email = TextEdit::new(text);
        view
    }

    #[must_use]
    pub fn auth(&self) -> &AuthState {
        &self.auth
    }

    #[must_use]
    pub fn email_edit(&self) -> &TextEdit {
        &self.email
    }

    pub fn email_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.email
    }

    /// Effective email validity for the screens. The `TextEdit` is the fresher
    /// copy — Rune edits it in place with no post-edit hook — so a mismatch
    /// with the machine text means an unsubmitted edit, which clears a stale
    /// `Required` / `Enter a valid email` (official formik clears the field
    /// error on the next `setFieldValue`). A submit resyncs both copies via
    /// `EditEmail`, and snapshots only ever carry `Unchecked`, so the diff
    /// only ever disarms a live stale validity — focusing the field without
    /// typing changes nothing.
    #[must_use]
    pub fn email_validity(&self) -> EmailValidity {
        let field = match &self.auth {
            AuthState::Email(field) => Some(field),
            AuthState::Busy { return_to, .. } | AuthState::Failed { return_to, .. } => match return_to.as_ref() {
                FormSnapshot::Email(field) => Some(field),
                _ => None,
            },
            _ => None,
        };
        match field {
            Some(field) if self.email.text != field.text => EmailValidity::Unchecked,
            Some(field) => field.validity,
            None => EmailValidity::Unchecked,
        }
    }

    #[must_use]
    pub fn code(&self) -> &Secret {
        &self.code
    }

    #[must_use]
    pub fn code_hint(&self) -> CodeValidity {
        self.hint
    }

    /// Preset the OTP buffer (scene fixture): ASCII digits only, at most six. Fixtures
    /// never arm the hint — the screens must render clean until a submit attempt.
    pub fn set_code(&mut self, digits: &str) {
        let digits: String = digits.chars().filter(char::is_ascii_digit).take(CODE_LEN).collect();
        self.code.set(digits);
        self.hint = CodeValidity::Unchecked;
    }

    #[must_use]
    pub fn is_six_digits(&self) -> bool {
        let code = self.code.expose();
        code.len() == CODE_LEN && code.bytes().all(|b| b.is_ascii_digit())
    }

    /// The OTP box `Focus(Code)` should land on: the first empty box.
    #[must_use]
    pub fn code_focus_box(&self) -> usize {
        self.code.expose().len().min(CODE_LEN - 1)
    }

    /// The primary button's events for the current screen. `Failed` chains `Retry`
    /// before the form's own submit, so fix-and-resubmit takes one click; restart-only
    /// failures offer `Restart`. The button keeps the official label (`LoginContents.tsx:69-95`
    /// submits from the same form, whose button always reads `Login`; password keeps
    /// `Sign in`, `credentials.tsx:368`); only the events chain silently.
    #[must_use]
    pub fn primary_events(&mut self) -> Vec<AuthEvent> {
        let events = match &self.auth {
            AuthState::Email(_) => vec![self.edit_email(), AuthEvent::SubmitEmail],
            // reason: submit and resend are mutually exclusive (`docs/design/auth.md`
            // §1.1); the machine would ignore the submit, so the disabled button emits
            // nothing instead of a dead event.
            AuthState::EmailCode {
                resend: ResendPhase::Sending { .. },
                ..
            } => Vec::new(),
            AuthState::EmailCode { .. } => vec![self.submit_code()],
            AuthState::Password { .. } => vec![self.submit_password()],
            AuthState::Failed { error, return_to } if error.retryable() => {
                let mut events = vec![AuthEvent::Retry];
                match return_to.as_ref() {
                    FormSnapshot::Email(_) => {
                        events.push(self.edit_email());
                        events.push(AuthEvent::SubmitEmail);
                    }
                    FormSnapshot::EmailCode { .. } => events.push(self.submit_code()),
                    FormSnapshot::Password { .. } => events.push(self.submit_password()),
                    // reason: second-factor, passkey and recovery screens land in
                    // PR 3b. Their `Failed` primary retries without resubmitting.
                    FormSnapshot::SecondFactor(_)
                    | FormSnapshot::PasskeyWaiting { .. }
                    | FormSnapshot::Recovery { .. } => {}
                }
                events
            }
            AuthState::Failed { .. } => vec![AuthEvent::Restart],
            AuthState::Booting
            | AuthState::SecondFactor(_)
            | AuthState::PasskeyWaiting { .. }
            | AuthState::Recovery { .. }
            | AuthState::RecoveryHelp { .. }
            | AuthState::Busy { .. }
            | AuthState::SignedIn(_)
            | AuthState::SigningOutConfirm(_)
            | AuthState::SigningOutInProgress
            | AuthState::SignOutFailed
            | AuthState::BootFailed { .. } => Vec::new(),
        };
        if events.iter().any(|event| matches!(event, AuthEvent::SubmitCode { .. })) {
            self.note_submit();
        }
        if events
            .iter()
            .any(|event| matches!(event, AuthEvent::SubmitPassword { .. }))
        {
            self.note_password_submit();
        }
        events
    }

    /// The resend link's events, and its only enablement rule
    /// (`VerifyEmailForm.tsx:102-107` enables the link while `resend == "enable"`).
    /// A live code form at `Ready`/`Failed` resends directly; a retryable failure over
    /// one chains `Retry` first like the primary button, so the link stays live after
    /// an error. Empty means disabled — the screen renders the link regardless, never
    /// hiding it (`VerifyEmailForm.tsx:101-111`).
    #[must_use]
    pub fn resend_event(&self) -> Vec<AuthEvent> {
        match &self.auth {
            AuthState::EmailCode {
                resend: ResendPhase::Ready | ResendPhase::Failed(_),
                ..
            } => vec![AuthEvent::ResendCode],
            AuthState::Failed { error, return_to } if error.retryable() => match return_to.as_ref() {
                FormSnapshot::EmailCode {
                    resend: IdleResend::Ready | IdleResend::Failed(_),
                    ..
                } => vec![AuthEvent::Retry, AuthEvent::ResendCode],
                FormSnapshot::EmailCode { .. }
                | FormSnapshot::Email(_)
                | FormSnapshot::Password { .. }
                | FormSnapshot::SecondFactor(_)
                | FormSnapshot::PasskeyWaiting { .. }
                | FormSnapshot::Recovery { .. } => Vec::new(),
            },
            AuthState::Email(_)
            | AuthState::EmailCode { .. }
            | AuthState::Password { .. }
            | AuthState::SecondFactor(_)
            | AuthState::PasskeyWaiting { .. }
            | AuthState::Recovery { .. }
            | AuthState::RecoveryHelp { .. }
            | AuthState::Booting
            | AuthState::Busy { .. }
            | AuthState::Failed { .. }
            | AuthState::SignedIn(_)
            | AuthState::SigningOutConfirm(_)
            | AuthState::SigningOutInProgress
            | AuthState::SignOutFailed
            | AuthState::BootFailed { .. } => Vec::new(),
        }
    }

    /// `Back` for `Esc` (`docs/design/auth.md` §4); the machine ignores it where
    /// it does not apply. `Esc` keeps the single `Back`: it dismisses the error
    /// and stays on the failed form.
    #[must_use]
    pub fn back_event(&self) -> AuthEvent {
        AuthEvent::Back
    }

    /// The change-email link's events: `Back`, chained after `Retry` on `Failed`
    /// so one click reaches email entry even when `Back` alone would only
    /// restore the failed form (official change-email logs out to the login
    /// page, `verify.tsx:189`). Same for the password screen: `Back` from
    /// `Password` returns to email entry (`docs/design/auth.md` §3.1).
    #[must_use]
    pub fn change_email_events(&self) -> Vec<AuthEvent> {
        if matches!(self.auth, AuthState::Failed { .. }) {
            vec![AuthEvent::Retry, AuthEvent::Back]
        } else {
            vec![self.back_event()]
        }
    }

    /// The forgot-password link's events (`CredentialsForm.tsx:36-43` renders it
    /// unconditionally). A live password form recovers directly; a retryable
    /// failure over one chains `Retry` first like the primary button, so the link
    /// stays live after an error. Empty means disabled — the screen renders the
    /// link regardless, never hiding it.
    #[must_use]
    pub fn recover_events(&self) -> Vec<AuthEvent> {
        match &self.auth {
            AuthState::Password { .. } => vec![AuthEvent::RecoverAccount],
            AuthState::Failed { error, return_to }
                if error.retryable() && matches!(return_to.as_ref(), FormSnapshot::Password { .. }) =>
            {
                vec![AuthEvent::Retry, AuthEvent::RecoverAccount]
            }
            AuthState::Email(_)
            | AuthState::EmailCode { .. }
            | AuthState::SecondFactor(_)
            | AuthState::PasskeyWaiting { .. }
            | AuthState::Recovery { .. }
            | AuthState::RecoveryHelp { .. }
            | AuthState::Booting
            | AuthState::Busy { .. }
            | AuthState::Failed { .. }
            | AuthState::SignedIn(_)
            | AuthState::SigningOutConfirm(_)
            | AuthState::SigningOutInProgress
            | AuthState::SignOutFailed
            | AuthState::BootFailed { .. } => Vec::new(),
        }
    }

    /// One key on OTP box `index`: digits replace and advance, Backspace clears and
    /// steps back, arrows move (`OTPField.tsx:122-148`). Returns the events plus the
    /// box to focus next. The sixth digit auto-submits
    /// (`VerifyEmailForm.tsx:47-57`).
    pub fn code_key(&mut self, index: usize, key: &KeyEvent) -> (Vec<AuthEvent>, usize) {
        let index = index.min(CODE_LEN - 1);
        let mut focus = index;
        let mut events = Vec::new();
        match &key.key {
            Key::Text(text) => {
                if let Some(digit) = single_digit(text) {
                    let was_complete = self.is_six_digits();
                    let at = index.min(self.code.expose().len());
                    let mut next = String::with_capacity(CODE_LEN);
                    next.push_str(self.code.expose());
                    if at < next.len() {
                        next.replace_range(at..at + 1, &digit.to_string());
                    } else {
                        next.insert(at, digit);
                    }
                    self.code.set(next);
                    self.note_edited();
                    focus = (index + 1).min(CODE_LEN - 1);
                    if !was_complete && self.is_six_digits() {
                        events = self.submit_code_chain();
                    }
                }
            }
            Key::Backspace => {
                if index < self.code.expose().len() {
                    let mut next = String::with_capacity(CODE_LEN);
                    next.push_str(self.code.expose());
                    next.remove(index);
                    self.code.set(next);
                    self.note_edited();
                }
                focus = index.saturating_sub(1);
            }
            Key::Delete => {
                if index < self.code.expose().len() {
                    let mut next = String::with_capacity(CODE_LEN);
                    next.push_str(self.code.expose());
                    next.remove(index);
                    self.code.set(next);
                    self.note_edited();
                }
            }
            Key::Left => focus = index.saturating_sub(1),
            Key::Right => focus = (index + 1).min(CODE_LEN - 1),
            Key::Enter => events = self.submit_code_chain(),
            Key::Command(_)
            | Key::Up
            | Key::Down
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
            | Key::Insert
            | Key::PrintScreen
            | Key::ScrollLock
            | Key::Pause
            | Key::Tab
            | Key::Escape
            | Key::Function(_)
            | Key::ContextMenu
            | Key::Modifier { .. }
            | Key::Media(_)
            | Key::BrowserBack
            | Key::BrowserForward => {}
            // reason: `rune::Key` is `#[non_exhaustive]`; future keys must not type.
            _ => {}
        }
        (events, focus)
    }

    /// Empty all secret buffers. The shell runs this for `ClearSecrets` after any
    /// secret-consuming send has read them (`docs/garden/decisions.md`). Emptying the
    /// buffers disarms both hints, and resets password visibility to hidden: a
    /// revealed password must never stay revealed for the next login.
    pub fn clear_secrets(&mut self) {
        self.code.clear();
        self.hint = CodeValidity::Unchecked;
        self.password.clear();
        self.password_caret = 0;
        self.shown = PasswordShown::Hidden;
        self.password_hint = PasswordValidity::Unchecked;
    }

    /// Paste `text`: into the password at its caret while the password field holds
    /// focus, else into the OTP boxes from box 0 while a code screen shows (Rune
    /// routes command-paste to the tree root, which cannot see which box holds
    /// focus, so box 0 is the only focus-blind start that cannot append past the
    /// end). Returns the submit events plus the OTP box to focus, if any; a
    /// password paste never moves code focus.
    pub fn paste(&mut self, text: &str) -> (Vec<AuthEvent>, Option<usize>) {
        // reason: `entry == Editing` means the password field holds Rune focus
        // (mirrored through `on_focus_change`); Cmd/Ctrl+V arrives at the card
        // root, so the view routes it to the focused secret field here.
        if self.entry == PasswordEntry::Editing {
            self.insert_password(text);
            return (Vec::new(), None);
        }
        if !self.on_code_form() {
            return (Vec::new(), None);
        }
        let filtered: String = text.chars().filter(char::is_ascii_digit).take(CODE_LEN).collect();
        if filtered.is_empty() {
            return (Vec::new(), None);
        }
        let was_complete = self.is_six_digits();
        self.code.set(filtered);
        self.note_edited();
        let focus = self.code_focus_box();
        let events = if !was_complete && self.is_six_digits() {
            self.submit_code_chain()
        } else {
            Vec::new()
        };
        (events, Some(focus))
    }

    /// Whether the OTP boxes show and take input.
    fn on_code_form(&self) -> bool {
        matches!(&self.auth, AuthState::EmailCode { .. })
            || matches!(&self.auth, AuthState::Failed { error, return_to } if error.retryable() && matches!(return_to.as_ref(), FormSnapshot::EmailCode { .. }))
    }

    #[must_use]
    pub fn password(&self) -> &Secret {
        &self.password
    }

    #[must_use]
    pub fn password_caret(&self) -> usize {
        self.password_caret
    }

    #[must_use]
    pub fn shown(&self) -> PasswordShown {
        self.shown
    }

    #[must_use]
    pub fn entry(&self) -> PasswordEntry {
        self.entry
    }

    #[must_use]
    pub fn password_hint(&self) -> PasswordValidity {
        self.password_hint
    }

    /// Preset the password buffer (scene fixture). Fixtures never arm the hint.
    pub fn set_password(&mut self, password: &str) {
        self.password.set(password.into());
        self.password_caret = self.password.expose().len();
        self.password_hint = PasswordValidity::Unchecked;
    }

    /// Flip password visibility through its machine.
    pub fn toggle_password(&mut self) {
        let _ = step_shown(&mut self.shown, PasswordShownEvent::Toggle);
    }

    /// Mirror the password field's Rune focus through its machine.
    pub fn password_focus_event(&mut self, event: PasswordEntryEvent) {
        let _ = step_entry(&mut self.entry, event);
    }

    /// One key on the password field: printable text inserts at the caret, editing
    /// keys move or delete by char, `Enter` submits. `Enter` always emits (even when
    /// empty) so the empty submit arms `Required`; the machine gates the network
    /// send on `non_empty` (`docs/design/auth.md` §3.1).
    pub fn password_key(&mut self, key: &KeyEvent) -> Vec<AuthEvent> {
        match &key.key {
            Key::Text(text) => self.insert_password(text),
            Key::Backspace => self.delete_password_before(),
            Key::Delete => self.delete_password_at(),
            Key::Left => self.move_password_caret(-1),
            Key::Right => self.move_password_caret(1),
            Key::Home => self.password_caret = 0,
            Key::End => self.password_caret = self.password.expose().len(),
            Key::Enter => return self.submit_password_chain(),
            Key::Command(_)
            | Key::Up
            | Key::Down
            | Key::PageUp
            | Key::PageDown
            | Key::Insert
            | Key::PrintScreen
            | Key::ScrollLock
            | Key::Pause
            | Key::Tab
            | Key::Escape
            | Key::Function(_)
            | Key::ContextMenu
            | Key::Modifier { .. }
            | Key::Media(_)
            | Key::BrowserBack
            | Key::BrowserForward => {}
            // reason: `rune::Key` is `#[non_exhaustive]`; future keys must not type.
            _ => {}
        }
        Vec::new()
    }

    /// Run one machine transition and return the shell effects in order. Only `Redraw`
    /// is consumed here (Rune redraws on the state change); notably `ClearSecrets`
    /// stays in the returned list so a secret-consuming send earlier in the same list
    /// reads the buffers before the shell clears them.
    pub fn dispatch(&mut self, event: AuthEvent) -> Vec<AuthEffect> {
        // reason: the editor follows the machine only across a reset to an
        // empty email: `Restart` from anywhere, or `Back` out of another state
        // (a `Back` from a restart-only failure). While staying on `Email` the
        // view is the fresher copy (the user may have typed since the last
        // submit), so the `TextEdit` wins there and the next submit's
        // `EditEmail` syncs the machine — and plain Esc (`Back`) on `Email`
        // keeps unsubmitted typing. `Retry` must never reset, even onto an
        // empty snapshot: `primary_events` chains `Retry` before the form's
        // own submit, and wiping there would blank the busy screen while the
        // typed address is sent. Without the `Back` reset, a `Back` from a
        // restart-only failure would leave the abandoned address visible while
        // the machine holds an empty email, and the next Login would resubmit
        // the discarded address.
        let reset = matches!(event, AuthEvent::Restart)
            || (matches!(event, AuthEvent::Back) && !matches!(&self.auth, AuthState::Email(_)));
        let effects = crate::step::step(&mut self.auth, event);
        let mut pending = Vec::with_capacity(effects.len());
        for effect in effects {
            match effect {
                AuthEffect::Redraw => {}
                other => pending.push(other),
            }
        }
        if reset && matches!(&self.auth, AuthState::Email(field) if field.text.is_empty()) {
            self.email.replace_text(String::new());
        }
        pending
    }

    /// [`dispatch`](Self::dispatch) several events in order, concatenating effects.
    pub fn dispatch_all(&mut self, events: Vec<AuthEvent>) -> Vec<AuthEffect> {
        let mut pending = Vec::new();
        for event in events {
            pending.extend(self.dispatch(event));
        }
        pending
    }

    fn edit_email(&self) -> AuthEvent {
        AuthEvent::EditEmail(self.email.text.clone())
    }

    fn submit_code(&self) -> AuthEvent {
        AuthEvent::SubmitCode {
            is_six_digits: self.is_six_digits(),
        }
    }

    /// A code submit from the boxes or `Enter`: plain on `EmailCode`, chained after
    /// `Retry` on `Failed`, and nothing anywhere else — including while a resend
    /// is in flight. A submit the machine would ignore must not be emitted:
    /// it would consume the incomplete-to-complete edge without sending, so a
    /// code completed during `Sending` waits for `Ready`, where one Verify
    /// press submits it (`docs/design/auth.md` §1.1 mutual exclusion).
    fn submit_code_chain(&mut self) -> Vec<AuthEvent> {
        let events = match &self.auth {
            // reason: submit and resend are mutually exclusive (`docs/design/auth.md`
            // §1.1); the machine ignores `SubmitCode` during `Sending`, so the
            // view emits nothing instead of a dead submit.
            AuthState::EmailCode {
                resend: ResendPhase::Sending { .. },
                ..
            } => Vec::new(),
            AuthState::EmailCode { .. } => vec![self.submit_code()],
            AuthState::Failed { error, return_to }
                if error.retryable() && matches!(return_to.as_ref(), FormSnapshot::EmailCode { .. }) =>
            {
                vec![AuthEvent::Retry, self.submit_code()]
            }
            // reason: `EmailCode` is handled above; repeating it here would be
            // unreachable.
            AuthState::Email(_)
            | AuthState::Password { .. }
            | AuthState::SecondFactor(_)
            | AuthState::PasskeyWaiting { .. }
            | AuthState::Recovery { .. }
            | AuthState::RecoveryHelp { .. }
            | AuthState::Booting
            | AuthState::Busy { .. }
            | AuthState::Failed { .. }
            | AuthState::SignedIn(_)
            | AuthState::SigningOutConfirm(_)
            | AuthState::SigningOutInProgress
            | AuthState::SignOutFailed
            | AuthState::BootFailed { .. } => Vec::new(),
        };
        if events.iter().any(|event| matches!(event, AuthEvent::SubmitCode { .. })) {
            self.note_submit();
        }
        events
    }

    /// Record a code submit attempt against the incomplete hint.
    fn note_submit(&mut self) {
        let complete = self.is_six_digits();
        step_validity(&mut self.hint, CodeValidityEvent::Submitted { complete });
    }

    /// Record a buffer mutation against the incomplete hint.
    fn note_edited(&mut self) {
        let complete = self.is_six_digits();
        step_validity(&mut self.hint, CodeValidityEvent::Edited { complete });
    }

    fn submit_password(&self) -> AuthEvent {
        AuthEvent::SubmitPassword {
            non_empty: !self.password.is_empty(),
        }
    }

    /// A password submit from `Enter` or the primary button: plain on `Password`,
    /// chained after `Retry` on `Failed`, and nothing anywhere else. Empty submits
    /// still emit (to arm `Required`); the machine gates the network send.
    fn submit_password_chain(&mut self) -> Vec<AuthEvent> {
        let events = match &self.auth {
            AuthState::Password { .. } => vec![self.submit_password()],
            AuthState::Failed { error, return_to }
                if error.retryable() && matches!(return_to.as_ref(), FormSnapshot::Password { .. }) =>
            {
                vec![AuthEvent::Retry, self.submit_password()]
            }
            // reason: `Password` is handled above; repeating it here would be
            // unreachable.
            AuthState::Email(_)
            | AuthState::EmailCode { .. }
            | AuthState::SecondFactor(_)
            | AuthState::PasskeyWaiting { .. }
            | AuthState::Recovery { .. }
            | AuthState::RecoveryHelp { .. }
            | AuthState::Booting
            | AuthState::Busy { .. }
            | AuthState::Failed { .. }
            | AuthState::SignedIn(_)
            | AuthState::SigningOutConfirm(_)
            | AuthState::SigningOutInProgress
            | AuthState::SignOutFailed
            | AuthState::BootFailed { .. } => Vec::new(),
        };
        if events
            .iter()
            .any(|event| matches!(event, AuthEvent::SubmitPassword { .. }))
        {
            self.note_password_submit();
        }
        events
    }

    /// Record a password submit attempt against the empty hint.
    fn note_password_submit(&mut self) {
        let non_empty = !self.password.is_empty();
        step_password_validity(&mut self.password_hint, PasswordValidityEvent::Submitted { non_empty });
    }

    /// Record a password buffer mutation against the empty hint.
    fn note_password_edited(&mut self) {
        let non_empty = !self.password.is_empty();
        step_password_validity(&mut self.password_hint, PasswordValidityEvent::Edited { non_empty });
    }

    fn insert_password(&mut self, text: &str) {
        // Pasted text may carry a trailing newline; single-line fields strip controls.
        // The filtered copy is `Zeroizing` so the temporary leaves no plain secret
        // behind; both buffers are built with exact capacity up front (`text.len()`
        // always fits the filtered result; `next` fits the splice) and moved into
        // the `Secret` (which wraps it in `Zeroizing`), so no reallocation copies it.
        let mut filtered = Zeroizing::new(String::with_capacity(text.len()));
        filtered.extend(text.chars().filter(|c: &char| !c.is_control()));
        if filtered.is_empty() {
            return;
        }
        let mut next = String::with_capacity(self.password.expose().len() + filtered.len());
        next.push_str(self.password.expose());
        next.insert_str(self.password_caret, &filtered);
        self.password_caret += filtered.len();
        self.password.set(next);
        self.note_password_edited();
    }

    fn delete_password_before(&mut self) {
        let at = self.password_caret;
        if at == 0 {
            return;
        }
        let prev = prev_boundary(self.password.expose(), at);
        let mut next = String::with_capacity(self.password.expose().len());
        next.push_str(self.password.expose());
        next.replace_range(prev..at, "");
        self.password_caret = prev;
        self.password.set(next);
        self.note_password_edited();
    }

    fn delete_password_at(&mut self) {
        let at = self.password_caret;
        let len = self.password.expose().len();
        if at >= len {
            return;
        }
        let end = next_boundary(self.password.expose(), at);
        let mut next = String::with_capacity(len);
        next.push_str(self.password.expose());
        next.replace_range(at..end, "");
        self.password.set(next);
        self.note_password_edited();
    }

    fn move_password_caret(&mut self, by: i32) {
        let text = self.password.expose();
        self.password_caret = if by < 0 {
            prev_boundary(text, self.password_caret)
        } else {
            next_boundary(text, self.password_caret)
        };
    }
}

/// The single ASCII digit in `text`, if that is all it holds.
fn single_digit(text: &str) -> Option<char> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(digit), None) if digit.is_ascii_digit() => Some(digit),
        _ => None,
    }
}

impl Default for LoginView {
    fn default() -> Self {
        Self::new(AuthState::Booting)
    }
}
