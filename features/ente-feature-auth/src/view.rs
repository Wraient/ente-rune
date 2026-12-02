//! First-factor login screens: view state over the auth machine (`docs/design/auth.md` §4).
//!
//! `LoginView` owns the [`AuthState`] plus the typed buffers the machine must never see:
//! the OTP digits and the password live in [`Secret`]s, while the email lives in a Rune
//! `TextEdit` (the machine already holds email as a plain `String`). Input mapping is
//! pure — key and click handlers return [`AuthEvent`]s — and [`LoginView::dispatch`]
//! runs [`step`](crate::step) and applies the view-owned effects (`ClearSecrets`, email
//! resync), returning the rest for the wiring shell to execute (`Focus` now, engine
//! commands in the wiring PR).
//!
//! View-owned modes are explicit: [`PasswordShown`] and [`PasswordEntry`] are enums with
//! total `step` transitions, never `bool` flags. `LoginView` itself implements neither
//! `Debug` nor `Clone`, so the secrets it holds can never leak through either.

use rune::{Key, KeyEvent, TextEdit};

use crate::machine::{AuthEffect, AuthEvent, AuthState, FormSnapshot, ResendPhase};
use crate::secret::Secret;

/// Password visibility: the show/hide toggle (`TextField.tsx:145-164`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordShown {
    Hidden,
    Shown,
}

/// [`PasswordShown`] transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordShownEvent {
    Toggle,
}

/// [`PasswordShown`] effects: visibility flips redraw through the Rune state change, so
/// there are none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordShownEffect {}

/// Total transition for [`PasswordShown`].
pub fn step_shown(shown: &mut PasswordShown, event: PasswordShownEvent) -> Vec<PasswordShownEffect> {
    match (*shown, event) {
        (PasswordShown::Hidden, PasswordShownEvent::Toggle) => *shown = PasswordShown::Shown,
        (PasswordShown::Shown, PasswordShownEvent::Toggle) => *shown = PasswordShown::Hidden,
    }
    Vec::new()
}

/// Whether the custom password field holds keyboard focus, mirrored from Rune through
/// `on_focus_change` so the caret draws only while focused. (The OTP boxes are natively
/// focusable one by one, and the email field is a Rune `text_input` with its own caret.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordEntry {
    Idle,
    Editing,
}

/// [`PasswordEntry`] transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordEntryEvent {
    Focused,
    Blurred,
}

/// [`PasswordEntry`] effects: the caret redraws through the Rune state change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordEntryEffect {}

/// Total transition for [`PasswordEntry`].
pub fn step_entry(entry: &mut PasswordEntry, event: PasswordEntryEvent) -> Vec<PasswordEntryEffect> {
    match (*entry, event) {
        (PasswordEntry::Idle, PasswordEntryEvent::Focused) => *entry = PasswordEntry::Editing,
        (PasswordEntry::Idle, PasswordEntryEvent::Blurred) => {}
        (PasswordEntry::Editing, PasswordEntryEvent::Focused) => {}
        (PasswordEntry::Editing, PasswordEntryEvent::Blurred) => *entry = PasswordEntry::Idle,
    }
    Vec::new()
}

/// The login screens' view state: machine state plus typed buffers and view-owned modes.
pub struct LoginView {
    auth: AuthState,
    email: TextEdit,
    code: Secret,
    password: Secret,
    /// Byte index into the password; always a char boundary.
    password_caret: usize,
    shown: PasswordShown,
    entry: PasswordEntry,
}

/// OTP length (`VerifyEmailForm.tsx:17`, `/^\d{6}$/`).
pub const CODE_LEN: usize = 6;

impl LoginView {
    /// A view over any machine state with empty buffers.
    #[must_use]
    pub fn new(auth: AuthState) -> Self {
        Self {
            auth,
            email: TextEdit::new(""),
            code: Secret::new(String::new()),
            password: Secret::new(String::new()),
            password_caret: 0,
            shown: PasswordShown::Hidden,
            entry: PasswordEntry::Idle,
        }
    }

    /// An email screen with `text` already typed (scene fixture).
    #[must_use]
    pub fn email(text: &str) -> Self {
        let mut view = Self::new(AuthState::Email(crate::machine::EmailField::unchecked(text.into())));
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

    #[must_use]
    pub fn code(&self) -> &Secret {
        &self.code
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

    /// Preset the OTP buffer (scene fixture): ASCII digits only, at most six.
    pub fn set_code(&mut self, digits: &str) {
        let digits: String = digits.chars().filter(char::is_ascii_digit).take(CODE_LEN).collect();
        self.code.set(digits);
    }

    /// Preset the password buffer (scene fixture).
    pub fn set_password(&mut self, password: &str) {
        self.password.set(password.into());
        self.password_caret = self.password.expose().len();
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
    /// failures offer `Restart`.
    #[must_use]
    pub fn primary_events(&self) -> Vec<AuthEvent> {
        match &self.auth {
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
                    // reason: second-factor, passkey and recovery screens land in PR
                    // 3b; their `Failed` primary retries without resubmitting.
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
        }
    }

    /// `ResendCode` when the resend link is enabled (`VerifyEmailForm.tsx:102-107`).
    #[must_use]
    pub fn resend_event(&self) -> Option<AuthEvent> {
        match &self.auth {
            AuthState::EmailCode {
                resend: ResendPhase::Ready | ResendPhase::Failed(_),
                ..
            } => Some(AuthEvent::ResendCode),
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
            | AuthState::BootFailed { .. } => None,
        }
    }

    /// `Back` for change-email links and `Esc` (`docs/design/auth.md` §4); the machine
    /// ignores it where it does not apply.
    #[must_use]
    pub fn back_event(&self) -> AuthEvent {
        AuthEvent::Back
    }

    /// `RecoverAccount` for the password screen's forgot-password link
    /// (`CredentialsForm.tsx:37-39`).
    #[must_use]
    pub fn recover_event(&self) -> AuthEvent {
        AuthEvent::RecoverAccount
    }

    /// Flip password visibility through its machine.
    pub fn toggle_password(&mut self) {
        let _ = step_shown(&mut self.shown, PasswordShownEvent::Toggle);
    }

    /// Mirror the password field's Rune focus through its machine.
    pub fn password_focus_event(&mut self, event: PasswordEntryEvent) {
        let _ = step_entry(&mut self.entry, event);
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
                }
                focus = index.saturating_sub(1);
            }
            Key::Delete => {
                if index < self.code.expose().len() {
                    let mut next = String::with_capacity(CODE_LEN);
                    next.push_str(self.code.expose());
                    next.remove(index);
                    self.code.set(next);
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

    /// One key on the password field: printable text inserts at the caret, editing keys
    /// move or delete by char, `Enter` submits.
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

    /// Empty the OTP and password buffers. The shell runs this for `ClearSecrets`
    /// after any secret-consuming send has read them (`docs/garden/decisions.md`).
    pub fn clear_secrets(&mut self) {
        self.code.clear();
        self.password.clear();
        self.password_caret = 0;
    }

    /// Paste `text` into the focused secret field: the password at its caret while
    /// the password field holds focus, else the OTP boxes from the first empty box
    /// while a code screen shows (Rune routes paste to the tree root, which cannot
    /// see which box holds focus, so mid-code focus pastes at the end). A paste that
    /// completes the code auto-submits (`VerifyEmailForm.tsx:47-57`). Returns the
    /// submit events plus the OTP box to focus, if any.
    pub fn paste(&mut self, text: &str) -> (Vec<AuthEvent>, Option<usize>) {
        if self.entry == PasswordEntry::Editing {
            self.insert_password(text);
            return (Vec::new(), None);
        }
        if !self.on_code_form() {
            return (Vec::new(), None);
        }
        let was_complete = self.is_six_digits();
        let room = CODE_LEN.saturating_sub(self.code.expose().len());
        if room == 0 {
            return (Vec::new(), Some(CODE_LEN - 1));
        }
        let mut next = String::with_capacity(CODE_LEN);
        next.push_str(self.code.expose());
        next.extend(text.chars().filter(char::is_ascii_digit).take(room));
        self.code.set(next);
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

    /// Run one machine transition and return the shell effects in order. Only `Redraw`
    /// is consumed here (Rune redraws on the state change); notably `ClearSecrets`
    /// stays in the returned list so a secret-consuming send earlier in the same list
    /// reads the buffers before the shell clears them.
    pub fn dispatch(&mut self, event: AuthEvent) -> Vec<AuthEffect> {
        let restart = matches!(event, AuthEvent::Restart);
        let effects = crate::step::step(&mut self.auth, event);
        let mut pending = Vec::with_capacity(effects.len());
        for effect in effects {
            match effect {
                AuthEffect::Redraw => {}
                other => pending.push(other),
            }
        }
        // `Restart` lands on a fresh empty email while the `TextEdit` still holds
        // the abandoned address; the field follows the machine. Everywhere else the
        // view is the fresher copy (the user may have typed while `Failed`), so the
        // `TextEdit` wins and the next submit's `EditEmail` syncs the machine.
        if restart && matches!(&self.auth, AuthState::Email(field) if field.text.is_empty()) {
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

    fn submit_password(&self) -> AuthEvent {
        AuthEvent::SubmitPassword {
            non_empty: !self.password.is_empty(),
        }
    }

    /// A code submit from the boxes or `Enter`: plain on `EmailCode`, chained after
    /// `Retry` on `Failed`, and nothing anywhere else.
    fn submit_code_chain(&self) -> Vec<AuthEvent> {
        match &self.auth {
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
        }
    }

    /// A password submit from `Enter`: plain on `Password`, chained after `Retry` on
    /// `Failed`, and nothing anywhere else.
    fn submit_password_chain(&self) -> Vec<AuthEvent> {
        match &self.auth {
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
        }
    }

    fn insert_password(&mut self, text: &str) {
        // Pasted text may carry a trailing newline; single-line fields strip controls.
        let clean: String = text.chars().filter(|c: &char| !char::is_control(*c)).collect();
        if clean.is_empty() {
            return;
        }
        let mut next = String::with_capacity(self.password.expose().len() + clean.len());
        next.push_str(self.password.expose());
        next.insert_str(self.password_caret, &clean);
        self.password_caret += clean.len();
        self.password.set(next);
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

/// The char boundary before byte `at`.
fn prev_boundary(text: &str, at: usize) -> usize {
    text.floor_char_boundary(at.saturating_sub(1).min(text.len()))
}

/// The char boundary after byte `at`.
fn next_boundary(text: &str, at: usize) -> usize {
    let mut index = at.saturating_add(1).min(text.len());
    while !text.is_char_boundary(index) && index < text.len() {
        index += 1;
    }
    index
}

impl Default for LoginView {
    fn default() -> Self {
        Self::new(AuthState::Booting)
    }
}
