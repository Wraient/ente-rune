//! The auth card: brand panel plus the first-factor forms (`docs/design/auth.md` §4).
//!
//! Layout and copy follow the official auth UI; every builder cites its source at
//! ente rev `82415ed`. Booting renders the splash alone on the page background — no
//! card, so a resumed session never flashes the login card on its way to the gallery
//! (anti-flash, `docs/design/auth.md` §2). Second-factor, passkey and recovery render
//! placeholders until PR 3b.

use ente_ui::icons;
use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{Align, Color, El, Key, KeyEvent, Tx, col, el, icon, row, text, text_input};

use crate::error::AuthError;
use crate::machine::{AuthEvent, AuthState, EmailValidity, FormSnapshot, ResendPhase};
use crate::password_screen::password_screen;
use crate::view::{CODE_LEN, CodeValidity, LoginView, ServerError};
use crate::widgets::{error_message, header, primary_button, spinner, subtitle_with_email, text_link};

/// Focus keys, so `Focus(Field)` effects land on the right control.
pub const EMAIL_KEY: &str = "auth-email";
pub const PASSWORD_KEY: &str = "auth-password";
pub const PRIMARY_KEY: &str = "auth-primary";

/// The OTP box keys: `auth-code-0` … `auth-code-5`.
pub fn code_key(index: usize) -> String {
    format!("auth-code-{}", index.min(CODE_LEN - 1))
}

/// How a first-factor form presents: live, busy, or failed.
#[derive(Clone, Copy)]
pub(crate) enum FormMode<'a> {
    Live,
    Busy,
    Failed { message: &'a str },
}

/// The auth tree for app state `S`, reached through `lens_mut`. `wide` selects the
/// 1024+ two-column card with the brand panel; below it the card fills the padded
/// page alone.
pub fn view<S: 'static>(v: &LoginView, ap: &AuthPalette, lens_mut: fn(&mut S) -> &mut LoginView, wide: bool) -> El {
    // The splash is the page, not a card: centred logo + spinner on the root
    // background, so boot never draws the brand panel or the form (`#8`).
    if matches!(v.auth(), AuthState::Booting) {
        return col()
            .key("auth-root")
            .w_full()
            .h_full()
            .fill(ap.root)
            .center()
            .child(splash(ap))
            .on_key_preview(esc_to_back(lens_mut));
    }
    if let Some(dialog) = sign_out_dialog(v, ap, lens_mut) {
        return dialog_page(ap, dialog).on_key_preview(esc_to_back(lens_mut));
    }
    let body: El = match v.auth() {
        AuthState::Email(_) => email_screen(v, ap, lens_mut, v.email_validity(), FormMode::Live),
        AuthState::EmailCode { email, resend, .. } => code_screen(v, ap, lens_mut, email, *resend, FormMode::Live),
        AuthState::Password { email } => password_screen(v, ap, lens_mut, email, FormMode::Live),
        AuthState::Busy { return_to, .. } => busy_screen(v, ap, lens_mut, return_to),
        AuthState::Failed { error, return_to } => failed_screen(v, ap, lens_mut, error, return_to),
        AuthState::BootFailed { error } => boot_failed_screen(ap, lens_mut, error),
        // reason: second-factor, passkey, recovery, help, sign-out and fatal states
        // render here only as placeholders until their PRs land.
        AuthState::Booting
        | AuthState::SecondFactor(_)
        | AuthState::PasskeyWaiting { .. }
        | AuthState::Recovery { .. }
        | AuthState::RecoveryHelp { .. }
        | AuthState::SignedIn(_)
        | AuthState::SigningOutConfirm(_)
        | AuthState::SigningOutInProgress
        | AuthState::SignOutFailed => placeholder(ap, v.auth()),
    };
    // `Esc` triggers `Back` from anywhere on the card, even inside the email field
    // (`docs/design/auth.md` §4). The preview runs before text editing; repeats are
    // left alone so a held key cannot cascade through screens.
    let body = body.on_key_preview(esc_to_back(lens_mut));
    // The auth card is the app root while it shows, so its `on_paste` hears pastes
    // for the custom OTP boxes (the email and password `text_input`s paste
    // natively into the focused field). A paste confined to a focused Rune field
    // never reaches the boxes, and a root paste never touches the fields.
    shell(ap, wide, body).on_paste(move |s: &mut S, text: &str, tx: &mut Tx| {
        let (events, focus) = lens_mut(s).paste(text);
        if !events.is_empty() {
            run(s, lens_mut, events, tx);
        }
        if let Some(next) = focus {
            tx.focus(code_key(next), true);
        }
    })
}

/// `Esc` when nothing inside the auth tree has focus: the card's
/// `on_key_preview` only runs for a focused subtree (Rune preview handlers need
/// a focused element), so screens with no `Focus` effect (`PasskeyWaiting`, a
/// non-retryable `Failed`, `BootFailed`, placeholders) or a background click
/// would otherwise swallow it. The app shell calls this from `AppSpec::on_key`
/// while `Root::Auth` is active; Rune only routes there keys no focused handler
/// consumed, and every key while nothing has focus, so this never double-fires
/// with the preview above.
#[must_use]
pub fn esc_unfocused(view: &mut LoginView, key: &KeyEvent, tx: &mut Tx) -> bool {
    if key.key == Key::Escape && !tx.key_repeat() {
        let back = view.back_event();
        let pending = view.dispatch_all(vec![back]);
        crate::effects::run_effects(view, pending, tx);
        return true;
    }
    false
}

/// `Esc` (not a repeat) dispatches `Back` through the view.
fn esc_to_back<S: 'static>(
    lens_mut: fn(&mut S) -> &mut LoginView,
) -> impl Fn(&mut S, &rune::KeyEvent, &mut Tx) -> bool {
    move |s: &mut S, key: &rune::KeyEvent, tx: &mut Tx| {
        if key.key == Key::Escape && !tx.key_repeat() {
            let back = lens_mut(s).back_event();
            run(s, lens_mut, vec![back], tx);
            return true;
        }
        false
    }
}

/// Dispatch `events` through the view and execute the returned effects in order:
/// `ClearSecrets` empties the buffers only after any earlier secret-consuming send
/// has read them (the wiring PR reads the buffers for each send it executes),
/// `Focus` moves keyboard focus. Engine effects have no engine yet.
pub(crate) fn run<S: 'static>(s: &mut S, lens_mut: fn(&mut S) -> &mut LoginView, events: Vec<AuthEvent>, tx: &mut Tx) {
    let pending = lens_mut(s).dispatch_all(events);
    crate::effects::run_effects(lens_mut(s), pending, tx);
}

fn busy_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    return_to: &FormSnapshot,
) -> El {
    match return_to {
        FormSnapshot::Email(_) => email_screen(v, ap, lens_mut, v.email_validity(), FormMode::Busy),
        FormSnapshot::EmailCode { email, resend, .. } => {
            code_screen(v, ap, lens_mut, email, resend.to_phase(), FormMode::Busy)
        }
        FormSnapshot::Password { email } => password_screen(v, ap, lens_mut, email, FormMode::Busy),
        // reason: second-factor, passkey and recovery screens land in PR 3b.
        // Their `Busy` has no form yet.
        FormSnapshot::SecondFactor(_) | FormSnapshot::PasskeyWaiting { .. } | FormSnapshot::Recovery { .. } => {
            placeholder(ap, v.auth())
        }
    }
}

fn failed_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    error: &AuthError,
    return_to: &FormSnapshot,
) -> El {
    let mode = FormMode::Failed {
        message: error.message(),
    };
    match return_to {
        FormSnapshot::Email(_) => email_screen(v, ap, lens_mut, v.email_validity(), mode),
        FormSnapshot::EmailCode { email, resend, .. } => code_screen(v, ap, lens_mut, email, resend.to_phase(), mode),
        FormSnapshot::Password { email } => password_screen(v, ap, lens_mut, email, mode),
        // reason: as above; a `Failed` over a future screen shows the placeholder.
        FormSnapshot::SecondFactor(_) | FormSnapshot::PasskeyWaiting { .. } | FormSnapshot::Recovery { .. } => {
            placeholder(ap, v.auth())
        }
    }
}

/// Fatal engine failure: only `RestartEngine` can replace the dead worker (`auth.md` §3.4).
fn boot_failed_screen<S: 'static>(ap: &AuthPalette, lens_mut: fn(&mut S) -> &mut LoginView, error: &AuthError) -> El {
    col()
        .key("auth-boot-failed")
        .w_full()
        .gap(aspace::FORM_GAP)
        .child(header(
            ap,
            "Ente couldn't start",
            text(error.message())
                .font(atype::SUBTITLE)
                .color(ap.text_muted)
                .max_w(340.0)
                .wrap(),
        ))
        .child(primary_button(
            ap,
            "auth-restart",
            "Try again",
            false,
            false,
            move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::Restart], tx),
        ))
}

/// The page around the card (`AuthPageShell.tsx:204-262`): 40 px page padding below
/// 1024 (`PageRoot`), none at 1024+ where the fixed card centres (`#7`).
fn shell(ap: &AuthPalette, wide: bool, body: El) -> El {
    let card = if wide {
        row()
            .key("auth-card")
            .w(aspace::CARD_W)
            .h_full()
            .max_h(aspace::CARD_H)
            .radius(aspace::CARD_RADIUS)
            .clip_rounded(aspace::CARD_RADIUS)
            .fill(ap.card)
            .child(brand_panel(ap))
            .child(form_column(ap, body, true))
    } else {
        row()
            .key("auth-card")
            .w_full()
            .h_full()
            .max_h(aspace::CARD_H)
            .radius(aspace::CARD_RADIUS)
            .clip_rounded(aspace::CARD_RADIUS)
            .fill(ap.card)
            .child(form_column(ap, body, false))
    };
    let root = col()
        .key("auth-root")
        .w_full()
        .h_full()
        .fill(ap.root)
        .center()
        .child(card);
    if wide { root } else { root.padding(aspace::PAGE_PAD) }
}

/// The green brand panel (`AuthPageShell.tsx:356-483`, `PhotosAuthShell.tsx:13-26`).
/// The ducky illustration is a stand-in circle until an asset lands (ledger).
fn brand_panel(ap: &AuthPalette) -> El {
    let white = Color::WHITE;
    let bullet = |copy: &'static str| {
        row()
            .gap(12.0)
            .items_center()
            .child(
                el().size(24.0, 24.0)
                    .radius(12.0)
                    .fill(white.alpha(0.14))
                    .center()
                    .child(icon(&icons::CHECK, 12.0).color(white)),
            )
            .child(text(copy).font(atype::BRAND_BULLET).color(white))
    };
    col()
        .key("auth-brand")
        .w(aspace::BRAND_W)
        .h_full()
        .padding(aspace::BRAND_PAD)
        .fill(ap.primary)
        // The wordmark is 844×264, so it draws in an 83×26 box, not the
        // w×w square `icon` lays out (`AuthPageShell.tsx:400-401`, 32 px gap
        // below at `:413`): a square box would inflate the panel's spacing.
        // Same wrap as the gallery welcome logo
        // (`features/ente-feature-gallery/src/view.rs:249-256`).
        .child(
            el().size(83.0, 26.0)
                .center()
                .child(icon(&icons::WORDMARK, 83.0).color(white)),
        )
        .child(
            col()
                .pt(32.0)
                .gap(16.0)
                .child(
                    text("Safe home for your photos")
                        .font(atype::BRAND_HEADLINE)
                        .color(white)
                        .w_full()
                        .max_w(300.0)
                        .wrap(),
                )
                .child(
                    text("End-to-end encrypted. Cross-platform. Open-source.")
                        .font(atype::BRAND_SUBTITLE)
                        .color(white.alpha(0.88))
                        .w_full()
                        .wrap(),
                ),
        )
        .child(
            col()
                .pt(24.0)
                .gap(12.0)
                .child(bullet("10 GB free forever"))
                .child(bullet("No ads, no spying"))
                .child(bullet("Independently audited")),
        )
        .child(
            col().grow(1.0).min_h(0.0).w_full().justify_end().items_center().child(
                el().size(120.0, 120.0)
                    .radius(60.0)
                    .fill(white.alpha(0.14))
                    .center()
                    .child(icon(&icons::CHECK, 48.0).color(white)),
            ),
        )
}

/// The form sheet (`AuthPageShell.tsx:297-354`).
fn form_column(ap: &AuthPalette, body: El, wide: bool) -> El {
    let sheet = col()
        .key("auth-sheet")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(ap.content)
        .items_center()
        .justify_center();
    let sheet = if wide {
        sheet.px(aspace::FORM_PAD_X).py(48.0)
    } else {
        sheet.px(24.0).py(36.0)
    };
    sheet.child(
        col()
            .w_full()
            .max_w(aspace::COLUMN_W)
            .gap(aspace::COLUMN_GAP)
            .child(body),
    )
}

/// Boot splash: centered wordmark and spinner, no form (`docs/design/auth.md` §4).
/// The 844×264 wordmark draws 120 wide in a 120×37.5 box (same wrap as the
/// brand panel above): a bare `icon` would lay out a 120×120 square and push
/// the spinner down.
fn splash(ap: &AuthPalette) -> El {
    col()
        .key("auth-splash")
        .w_full()
        .gap(24.0)
        .items_center()
        .justify_center()
        .child(
            el().size(120.0, 120.0 * 264.0 / 844.0)
                .center()
                .child(icon(&icons::WORDMARK, 120.0).color(ap.text)),
        )
        .child(spinner(ap.primary))
}

/// Placeholder for states whose screens land in later PRs.
/// Sign-out dialog phases (`docs/design/auth.md` §3.5, §4; official `Sidebar.tsx:193-206`,
/// `MiniDialog.tsx:184-210`). Rendered as the official 456 px centered dialog.
fn sign_out_dialog<S: 'static>(v: &LoginView, ap: &AuthPalette, lens_mut: fn(&mut S) -> &mut LoginView) -> Option<El> {
    let body = match v.auth() {
        AuthState::SigningOutConfirm(_) => col()
            .gap(16.0)
            .child(
                row()
                    .gap(12.0)
                    .items_center()
                    .child(icon(&icons::ALERT_CIRCLE, 28.0).color(ap.caution))
                    .child(text("Logout").font(atype::TITLE).color(ap.text)),
            )
            .child(
                text("Are you sure you want to logout?")
                    .font(atype::SUBTITLE)
                    .color(ap.text_muted)
                    .wrap(),
            )
            .child(
                row()
                    .gap(12.0)
                    .justify_end()
                    .child(dialog_button(
                        ap,
                        "auth-signout-cancel",
                        "Cancel",
                        false,
                        move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::CancelSignOut], tx),
                    ))
                    .child(dialog_button(
                        ap,
                        "auth-signout-confirm",
                        "Logout",
                        true,
                        move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::ConfirmSignOut], tx),
                    )),
            ),
        AuthState::SigningOutInProgress => col()
            .key("auth-signing-out")
            .gap(16.0)
            .child(
                row()
                    .gap(12.0)
                    .items_center()
                    .child(spinner(ap.primary))
                    .child(text("Logging out…").font(atype::TITLE).color(ap.text)),
            )
            .child(
                text("Removing this device's saved photos and session.")
                    .font(atype::SUBTITLE)
                    .color(ap.text_muted)
                    .wrap(),
            ),
        AuthState::SignOutFailed => col()
            .key("auth-signout-failed")
            .gap(16.0)
            .child(
                row()
                    .gap(12.0)
                    .items_center()
                    .child(icon(&icons::ALERT_CIRCLE, 28.0).color(ap.warning))
                    .child(text("Logout didn't finish").font(atype::TITLE).color(ap.text)),
            )
            .child(
                text("Some local data or your session may not have been removed yet.")
                    .font(atype::SUBTITLE)
                    .color(ap.text_muted)
                    .wrap(),
            )
            .child(dialog_button(
                ap,
                "auth-signout-retry",
                "Try again",
                false,
                move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::Retry], tx),
            )),
        AuthState::Booting
        | AuthState::Email(_)
        | AuthState::EmailCode { .. }
        | AuthState::Password { .. }
        | AuthState::SecondFactor(_)
        | AuthState::PasskeyWaiting { .. }
        | AuthState::Recovery { .. }
        | AuthState::RecoveryHelp { .. }
        | AuthState::Busy { .. }
        | AuthState::Failed { .. }
        | AuthState::SignedIn(_)
        | AuthState::BootFailed { .. } => return None,
    };
    Some(body)
}

fn dialog_page(ap: &AuthPalette, body: El) -> El {
    col()
        .key("auth-signout-page")
        .w_full()
        .h_full()
        .fill(ap.root)
        .center()
        .padding(40.0)
        .child(
            col()
                .key("auth-signout-dialog")
                .w_full()
                .max_w(456.0)
                .gap(24.0)
                .padding(32.0)
                .radius(24.0)
                .fill(ap.card)
                .child(body),
        )
}

fn dialog_button<S: 'static>(
    ap: &AuthPalette,
    key: &'static str,
    label: &'static str,
    danger: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .min_w(104.0)
        .h(44.0)
        .px(20.0)
        .radius(20.0)
        .center()
        .fill(if danger { ap.warning } else { ap.field })
        .border(1.0, if danger { ap.warning } else { ap.stroke })
        .hover_fill(if danger { ap.warning } else { ap.field_disabled })
        .focus_ring(1.0, 2.0, ap.primary)
        .child(
            text(label)
                .font(atype::BODY)
                .color(if danger { Color::WHITE } else { ap.text }),
        )
        .on_press_tx(on_press)
}

fn placeholder(ap: &AuthPalette, auth: &AuthState) -> El {
    let name = match auth {
        AuthState::SecondFactor(_) => "two-factor",
        AuthState::PasskeyWaiting { .. } => "passkey",
        AuthState::Recovery { .. } | AuthState::RecoveryHelp { .. } => "recovery",
        _ => "auth",
    };
    col()
        .key("auth-placeholder")
        .w_full()
        .gap(8.0)
        .child(text("Welcome back").font(atype::TITLE).color(ap.text))
        .child(
            text(format!("{name} screens land in a later PR"))
                .font(atype::SUBTITLE)
                .color(ap.text_muted),
        )
}

/// The primary button's press: the screen's submit events through the view.
pub(crate) fn primary_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = lens_mut(s).primary_events();
        run(s, lens_mut, events, tx);
    }
}

/// The resend link's press: the view's resend events (`Retry` first on `Failed`).
fn resend_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = lens_mut(s).resend_event();
        run(s, lens_mut, events, tx);
    }
}

/// The change-email link's press: `Retry` first on `Failed`, so one click
/// reaches email entry instead of only restoring the failed form.
pub(crate) fn change_email_press<S: 'static>(
    lens_mut: fn(&mut S) -> &mut LoginView,
) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = lens_mut(s).change_email_events();
        run(s, lens_mut, events, tx);
    }
}

/// The forgot-password link's press: `RecoverAccount`, chained after `Retry` on
/// `Failed` so one click recovers with the typed password cleared.
pub(crate) fn forgot_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = lens_mut(s).recover_events();
        run(s, lens_mut, events, tx);
    }
}

/// Local email validity copy (`LoginContents.tsx:73-81`).
fn validity_copy(validity: EmailValidity) -> Option<&'static str> {
    match validity {
        EmailValidity::Unchecked => None,
        EmailValidity::Empty => Some("Required"),
        EmailValidity::Invalid => Some("Enter a valid email"),
    }
}

impl FormMode<'_> {
    pub(crate) fn busy(&self) -> bool {
        matches!(self, FormMode::Busy)
    }

    pub(crate) fn failed(&self) -> Option<&str> {
        match self {
            FormMode::Failed { message } => Some(message),
            FormMode::Live | FormMode::Busy => None,
        }
    }
}

/// Email entry (`LoginForm.tsx:13-80`).
fn email_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    validity: EmailValidity,
    mode: FormMode<'_>,
) -> El {
    let busy = mode.busy();
    // reason: the button keeps the official `Login` label on error
    // (`LoginForm.tsx:58-60`); `Failed` chains `Retry` silently inside
    // [`LoginView::primary_events`], so the form stays editable and one click
    // retries with the fixed address. A dismissal hides the stale server copy
    // on the first keystroke (formik clears on the next `setFieldValue`).
    let error = match mode.failed() {
        Some(message) if v.server_error() == ServerError::Fresh => Some(message),
        _ => validity_copy(validity),
    };
    let mut fields = col()
        .gap(aspace::FIELDS_GAP)
        .child(email_field(v, ap, lens_mut, error, busy));
    if let Some(message) = error {
        fields = fields.child(error_message(ap, "auth-error", message));
    }
    col()
        .key("auth-email-screen")
        .gap(aspace::FORM_GAP)
        .child(header(
            ap,
            "Welcome back",
            text("Enter your details to continue.")
                .font(atype::SUBTITLE)
                .color(ap.text_muted),
        ))
        .child(fields)
        .child(
            col()
                .gap(aspace::FOOTER_GAP)
                .child(primary_button(
                    ap,
                    PRIMARY_KEY,
                    "Login",
                    busy,
                    false,
                    primary_press(lens_mut),
                ))
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .justify_center()
                        .child(text("Don't have an account?").font(atype::BODY).color(ap.text_muted))
                        .child(signup_link(ap)),
                )
                .child(host_line(ap)),
        )
}

/// Email field (`TextField.tsx:114-176`): label, 52 pt box, helper message.
fn email_field<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    error: Option<&str>,
    busy: bool,
) -> El {
    let stroke = if busy {
        // reason: a disabled field drops the inset ring (`TextField.tsx:218-222`
        // `boxShadow: none`); the muted fill alone marks it non-interactive.
        ap.field_disabled
    } else if error.is_some() {
        ap.warning
    } else {
        ap.stroke
    };
    let ring = if error.is_some() { ap.warning } else { ap.primary };
    let mut input = text_input(v.email_edit(), atype::BODY)
        .key(EMAIL_KEY)
        .label("Email address")
        .single_line()
        .placeholder("name@example.com", ap.text_faint)
        .caret(ap.text, ap.primary.alpha(0.25))
        .w_full()
        .h(aspace::FIELD_H)
        .px(aspace::FIELD_PAD_X)
        // The 52 pt box centres its line like an HTML `<input>`
        // (`TextField.tsx:207-212` `alignItems: center`).
        .align_y(Align::Center)
        .radius(aspace::FIELD_RADIUS)
        .fill(if busy { ap.field_disabled } else { ap.field })
        // reason: deliberate difference — official dims a disabled value to
        // `text_disabled` (`TextField.tsx:244-248`), which is `#d6d6d6` on the
        // `#dedede` fill in this theme (~1.08:1, illegible — plainly a
        // contrast bug, not copied). The busy screen confirms the address just
        // submitted, so it keeps the muted value on the muted fill
        // (`text_muted` on `field_disabled` is ~4.27:1, below WCAG AA 4.5:1
        // for 14pt normal text — not AA, but readable where official dims past
        // legibility; official never dims this far anywhere its disabled
        // content must stay readable — its OTP boxes keep full-strength text,
        // `OTPField.tsx:235-264`).
        .color(if busy { ap.text_muted } else { ap.text })
        .border(1.0, stroke)
        .focus_within_ring(1.0, -1.0, ring)
        .focusable(!busy);
    if !busy {
        input = input
            .on_edit(move |s: &mut S| lens_mut(s).email_edit_mut())
            .on_input_change(move |s: &mut S, _tx: &mut Tx| {
                lens_mut(s).email_changed();
            })
            .on_submit(move |s: &mut S, tx: &mut Tx| {
                let events = lens_mut(s).primary_events();
                run(s, lens_mut, events, tx);
            });
    }
    col()
        .gap(9.0)
        .child(text("Email address").font(atype::MINI).color(ap.text_muted))
        .child(input)
}

/// Signup link: regular weight inside the prompt (`LoginForm.tsx:67-72`). Drawn and
/// focusable, but inert until the wiring PR routes it through the app's `OpenBrowser`
/// platform boundary (`clippy.toml` forbids `Tx::open_url` from features).
fn signup_link(ap: &AuthPalette) -> El {
    el().key("auth-signup")
        .role("link")
        .label("Signup")
        .focusable(true)
        .focus_ring(1.0, 2.0, ap.primary)
        .child(text("Signup").font(atype::BODY).color(ap.link))
}

/// Fixed-endpoint host line (`LoginForm.tsx:74` `<Host>{host ?? ""}</Host>`): 12/16
/// faint with a 16 pt minimum, empty while the server UI stays deferred (ledger).
pub(crate) fn host_line(ap: &AuthPalette) -> El {
    el().key("auth-host")
        .min_h(16.0)
        .center()
        .child(text("").font(atype::MINI).color(ap.text_faint))
}

/// Email verification code (`VerifyEmailForm.tsx:66-116`).
fn code_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    email: &str,
    resend: ResendPhase,
    mode: FormMode<'_>,
) -> El {
    let busy = mode.busy();
    // reason: the button keeps the official `Verify` label on error
    // (`VerifyEmailForm.tsx:94-100`); `Failed` chains `Retry` silently inside
    // [`LoginView::primary_events`]. A dismissal hides the stale server copy
    // on the first keystroke (formik clears on the next `setFieldValue`,
    // `VerifyEmailForm.tsx:26-57`).
    let error = match mode.failed() {
        Some(message) if v.server_error() == ServerError::Fresh => Some(message),
        // reason: an incomplete submit stays on `EmailCode` (`docs/design/auth.md`
        // §3.1); the hint is the inline `Required` (`VerifyEmailForm.tsx:32-36`).
        _ if v.code_hint() == CodeValidity::Incomplete => Some("Required"),
        _ => None,
    };
    // reason: the machine disables `Verify` while a resend is in flight
    // (`SubmitCode` ignored during `Sending`, `docs/design/auth.md` §1.1), so the
    // button disables instead of taking a dead click (ledger).
    let primary_disabled = matches!(resend, ResendPhase::Sending { .. });
    let mut fields = col()
        .gap(aspace::FIELDS_GAP)
        .child(code_boxes(v, ap, lens_mut, error.is_some(), busy));
    if let Some(message) = error {
        fields = fields.child(error_message(ap, "auth-error", message));
    }
    if let ResendPhase::Failed(kind) = resend {
        fields = fields.child(error_message(ap, "auth-resend-error", kind.copy()));
    }
    // reason: the footer links render in every mode (`VerifyEmailForm.tsx:101-111`
    // renders them unconditionally); only their enablement changes. The resend link
    // follows `resend_event` alone, never a second phase match in the screen.
    let resend_enabled = !v.resend_event().is_empty();
    let resend_label = match resend {
        ResendPhase::Ready | ResendPhase::Failed(_) => "Resend code",
        ResendPhase::Sending { .. } => "Sending...",
        ResendPhase::Cooldown { .. } => "Sent!",
    };
    col()
        .key("auth-code-screen")
        .gap(aspace::FORM_GAP)
        .child(header(
            ap,
            "Check your inbox",
            subtitle_with_email(ap, "We sent a verification code to ", email),
        ))
        .child(fields)
        .child(
            col()
                .gap(aspace::FOOTER_GAP)
                .child(primary_button(
                    ap,
                    PRIMARY_KEY,
                    "Verify",
                    busy,
                    primary_disabled,
                    primary_press(lens_mut),
                ))
                .child(
                    row()
                        .gap(16.0)
                        .justify_between()
                        .child(text_link(
                            ap,
                            "auth-resend",
                            resend_label,
                            resend_enabled,
                            false,
                            resend_press(lens_mut),
                        ))
                        .child(text_link(
                            ap,
                            "auth-change-email",
                            "Change email",
                            !busy,
                            false,
                            change_email_press(lens_mut),
                        )),
                ),
        )
}

/// Six OTP boxes (`OTPField.tsx:173-206`): one focusable box per digit, each owning
/// its keys; typing advances through `code_key`. Pastes arrive at the card root.
fn code_boxes<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    error: bool,
    busy: bool,
) -> El {
    // reason: the buffer only ever holds ASCII digits (every writer filters),
    // so one byte is one digit; `get` yields `None` (empty box) instead of
    // panicking on a non-boundary, with no `Vec` copy per rebuild.
    let exposed = v.code().expose();
    let mut boxes = row().gap(aspace::OTP_GAP);
    for index in 0..CODE_LEN {
        let digit = exposed.get(index..index + 1).unwrap_or("");
        let stroke = if error { ap.warning } else { ap.stroke };
        let ring = if error { ap.warning } else { ap.primary };
        // reason: the 400 pt column gives 60 pt boxes, 71 pt tall at 44/52;
        // flex width plus `aspect_ratio` collapses to the digit height.
        let mut otp_box = el()
            .key(code_key(index))
            .role("textbox")
            .label(format!("Verification code digit {} of {CODE_LEN}", index + 1))
            .focusable(!busy)
            .grow(1.0)
            .min_w(0.0)
            .h(71.0)
            .radius(aspace::OTP_RADIUS)
            .fill(if busy { ap.field_disabled } else { ap.field })
            .border(1.0, stroke)
            .focus_within_ring(1.0, -1.0, ring)
            .center()
            .child(
                text(digit)
                    .font(atype::OTP_DIGIT)
                    .color(if busy { ap.text_disabled } else { ap.text }),
            );
        if !busy {
            // reason: command chords (copy/paste) never reach `on_key` (Rune routes
            // them to the focused field or the card's `on_paste`), so consuming
            // every other key cannot swallow a paste.
            otp_box = otp_box.on_key(move |s: &mut S, key: &KeyEvent, tx: &mut Tx| {
                let consumed = !matches!(key.key, Key::Tab);
                if consumed {
                    let (events, focus) = lens_mut(s).code_key(index, key);
                    if !events.is_empty() {
                        run(s, lens_mut, events, tx);
                    }
                    tx.focus(code_key(focus), true);
                }
                consumed
            });
        }
        boxes = boxes.child(otp_box);
    }
    col()
        .gap(16.0)
        .child(text("Verification code").font(atype::MINI).color(ap.text_muted))
        .child(boxes)
}
