//! The auth card: brand panel plus the first-factor forms (`docs/design/auth.md` §4).
//!
//! Layout, copy and control states follow the official auth UI; every builder cites its
//! source at ente rev `82415ed`. Second-factor, passkey and recovery states render a
//! minimal placeholder until PR 3b.

use ente_ui::icons;
use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{Color, El, Key, Tx, col, el, icon, row, text, text_input};

use crate::error::AuthError;
use crate::machine::{AuthEffect, AuthEvent, AuthState, EmailValidity, Field, FormSnapshot, ResendPhase};
use crate::view::{CODE_LEN, LoginView, PasswordEntry, PasswordEntryEvent, PasswordShown};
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
enum FormMode<'a> {
    Live,
    Busy,
    Failed { message: &'a str, retryable: bool },
}

/// The auth card for app state `S`, reached through `lens_mut`. `wide` selects the
/// 1024+ two-column card with the brand panel; below it the form column centres alone.
pub fn view<S: 'static>(v: &LoginView, ap: &AuthPalette, lens_mut: fn(&mut S) -> &mut LoginView, wide: bool) -> El {
    let body: El = match v.auth() {
        AuthState::Booting => splash(ap),
        AuthState::Email(field) => email_screen(v, ap, lens_mut, field.validity, FormMode::Live),
        AuthState::EmailCode { email, resend, .. } => code_screen(v, ap, lens_mut, email, *resend, FormMode::Live),
        AuthState::Password { email } => password_screen(v, ap, lens_mut, email, FormMode::Live),
        AuthState::Busy { return_to, .. } => busy_screen(v, ap, lens_mut, return_to),
        AuthState::Failed { error, return_to } => failed_screen(v, ap, lens_mut, error, return_to),
        // reason: second-factor, passkey, recovery, help, sign-out and fatal states
        // render here only as placeholders until their PRs land.
        AuthState::SecondFactor(_)
        | AuthState::PasskeyWaiting { .. }
        | AuthState::Recovery { .. }
        | AuthState::RecoveryHelp { .. }
        | AuthState::SignedIn(_)
        | AuthState::SigningOutConfirm(_)
        | AuthState::SigningOutInProgress
        | AuthState::SignOutFailed
        | AuthState::BootFailed { .. } => placeholder(ap, v.auth()),
    };
    // `Esc` triggers `Back` from anywhere on the card, even inside the email field
    // (`docs/design/auth.md` §4). The preview runs before text editing; repeats are
    // left alone so a held key cannot cascade through screens.
    let body = body.on_key_preview(move |s: &mut S, key: &rune::KeyEvent, tx: &mut Tx| {
        if key.key == Key::Escape && !tx.key_repeat() {
            let back = lens_mut(s).back_event();
            run(s, lens_mut, vec![back], tx);
            return true;
        }
        false
    });
    // The auth card is the app root while it shows, so its `on_paste` hears pastes
    // for the custom OTP and password fields (the email `text_input` pastes natively).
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

/// Dispatch `events` through the view and execute the returned effects in order:
/// `ClearSecrets` empties the buffers only after any earlier secret-consuming send
/// has read them (the wiring PR reads the buffers for each send it executes),
/// `Focus` moves keyboard focus. Engine effects have no engine yet.
fn run<S: 'static>(s: &mut S, lens_mut: fn(&mut S) -> &mut LoginView, events: Vec<AuthEvent>, tx: &mut Tx) {
    let pending = lens_mut(s).dispatch_all(events);
    for effect in pending {
        match effect {
            AuthEffect::ClearSecrets => lens_mut(s).clear_secrets(),
            AuthEffect::Focus(field) => match field {
                Field::Email => tx.focus(EMAIL_KEY, true),
                Field::Code => tx.focus(code_key(lens_mut(s).code_focus_box()), true),
                Field::Password => tx.focus(PASSWORD_KEY, true),
                // reason: no recovery field exists until PR 3b.
                Field::RecoveryKey => {}
            },
            // reason: engine commands, cooldown timers, browser opens and deep-link
            // drops belong to the wiring PR; `Redraw` needs nothing.
            AuthEffect::SendLoginStart { .. }
            | AuthEffect::SendPassword { .. }
            | AuthEffect::SendCode { .. }
            | AuthEffect::SendResend { .. }
            | AuthEffect::SendPollPasskey { .. }
            | AuthEffect::RetirePasskeyPoll { .. }
            | AuthEffect::SendPasskeyDeepLink { .. }
            | AuthEffect::SendStartAccountRecovery { .. }
            | AuthEffect::SendStartTwoFactorRecovery { .. }
            | AuthEffect::SendRecovery { .. }
            | AuthEffect::SendLogout
            | AuthEffect::OpenBrowser { .. }
            | AuthEffect::ArmResendCooldown { .. }
            | AuthEffect::DisarmResendCooldown
            | AuthEffect::RestartEngine
            | AuthEffect::Redraw
            | AuthEffect::DropDeepLink => {}
        }
    }
}

fn busy_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    return_to: &FormSnapshot,
) -> El {
    match return_to {
        FormSnapshot::Email(field) => email_screen(v, ap, lens_mut, field.validity, FormMode::Busy),
        FormSnapshot::EmailCode { email, resend, .. } => {
            code_screen(v, ap, lens_mut, email, resend.to_phase(), FormMode::Busy)
        }
        FormSnapshot::Password { email } => password_screen(v, ap, lens_mut, email, FormMode::Busy),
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
        retryable: error.retryable(),
    };
    match return_to {
        FormSnapshot::Email(field) => email_screen(v, ap, lens_mut, field.validity, mode),
        FormSnapshot::EmailCode { email, resend, .. } => code_screen(v, ap, lens_mut, email, resend.to_phase(), mode),
        FormSnapshot::Password { email } => password_screen(v, ap, lens_mut, email, mode),
        FormSnapshot::SecondFactor(_) | FormSnapshot::PasskeyWaiting { .. } | FormSnapshot::Recovery { .. } => {
            placeholder(ap, v.auth())
        }
    }
}

/// The page around the card (`AuthPageShell.tsx:204-262`).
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
            .mx(aspace::PAGE_PAD)
            .h_full()
            .max_h(aspace::CARD_H)
            .radius(aspace::CARD_RADIUS)
            .clip_rounded(aspace::CARD_RADIUS)
            .fill(ap.card)
            .child(form_column(ap, body, false))
    };
    col()
        .key("auth-root")
        .w_full()
        .h_full()
        .fill(ap.root)
        .center()
        .child(card)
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
        .child(icon(&icons::WORDMARK, 83.0).color(white))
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
fn splash(ap: &AuthPalette) -> El {
    col()
        .key("auth-splash")
        .w_full()
        .gap(24.0)
        .items_center()
        .justify_center()
        .child(icon(&icons::WORDMARK, 120.0).color(ap.text))
        .child(spinner(ap.primary))
}

/// Placeholder for states whose screens land in later PRs.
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
            text(format!("{name} screens land in PR 3b"))
                .font(atype::SUBTITLE)
                .color(ap.text_muted),
        )
}

/// The primary button's press: the screen's submit events through the view.
fn primary_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = lens_mut(s).primary_events();
        run(s, lens_mut, events, tx);
    }
}

/// One fixed event through the view, for footer links.
fn link_press<S: 'static>(
    lens_mut: fn(&mut S) -> &mut LoginView,
    event: AuthEvent,
) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![event.clone()], tx)
}

/// Local email validity copy (`LoginContents.tsx:73-81`).
fn validity_copy(validity: EmailValidity) -> Option<&'static str> {
    match validity {
        EmailValidity::Unchecked => None,
        EmailValidity::Empty => Some("Required"),
        EmailValidity::Invalid => Some("Enter a valid email"),
    }
}

impl<'a> FormMode<'a> {
    fn busy(&self) -> bool {
        matches!(self, FormMode::Busy)
    }

    fn failed(&self) -> Option<(&'a str, bool)> {
        match self {
            FormMode::Failed { message, retryable } => Some((message, *retryable)),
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
    let failed = mode.failed();
    let primary_label = match failed {
        None => "Login",
        Some((_, true)) => "Retry",
        Some((_, false)) => "Start over",
    };
    let error = match failed {
        Some((message, _)) => Some(message),
        None => validity_copy(validity),
    };
    let mut fields = col()
        .gap(aspace::FIELDS_GAP)
        .child(email_field(v, ap, lens_mut, error, busy));
    if let Some(message) = error {
        fields = fields.child(error_message(ap, "auth-error", message));
    }
    // reason: `Failed` chains `Retry` before the resubmit (`LoginView::primary_events`),
    // so the form stays editable and one click retries with the fixed address.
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
                    primary_label,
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
                ),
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
    let stroke = if error.is_some() { ap.warning } else { ap.stroke };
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
        .radius(aspace::FIELD_RADIUS)
        .fill(if busy { ap.field_disabled } else { ap.field })
        .color(if busy { ap.text_disabled } else { ap.text })
        .border(1.0, stroke)
        .focus_within_ring(1.0, -1.0, ring)
        .focusable(!busy);
    if !busy {
        input =
            input
                .on_edit(move |s: &mut S| lens_mut(s).email_edit_mut())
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
    let failed = mode.failed();
    let (primary_label, primary_disabled) = match failed {
        None if busy => ("Verify", false),
        None => ("Verify", matches!(resend, ResendPhase::Sending { .. })),
        Some((_, true)) => ("Retry", false),
        Some((_, false)) => ("Start over", false),
    };
    let mut fields = col()
        .gap(aspace::FIELDS_GAP)
        .child(code_boxes(v, ap, lens_mut, failed.is_some(), busy));
    if let Some((message, _)) = failed {
        fields = fields.child(error_message(ap, "auth-error", message));
    }
    if let ResendPhase::Failed(kind) = resend {
        fields = fields.child(error_message(ap, "auth-resend-error", kind.copy()));
    }
    let mut footer = col().gap(aspace::FOOTER_GAP).child(primary_button(
        ap,
        PRIMARY_KEY,
        primary_label,
        busy,
        primary_disabled,
        primary_press(lens_mut),
    ));
    if !busy && failed.is_none() {
        let (label, enabled) = match resend {
            ResendPhase::Ready | ResendPhase::Failed(_) => ("Resend code", true),
            ResendPhase::Sending { .. } => ("Sending...", false),
            ResendPhase::Cooldown { .. } => ("Sent!", false),
        };
        footer = footer.child(
            row()
                .gap(16.0)
                .justify_between()
                .child(text_link(
                    ap,
                    "auth-resend",
                    label,
                    enabled,
                    link_press(lens_mut, AuthEvent::ResendCode),
                ))
                .child(text_link(
                    ap,
                    "auth-change-email",
                    "Change email",
                    true,
                    link_press(lens_mut, AuthEvent::Back),
                )),
        );
    }
    col()
        .key("auth-code-screen")
        .gap(aspace::FORM_GAP)
        .child(header(
            ap,
            "Check your inbox",
            subtitle_with_email(ap, "We sent a verification code to ", email),
        ))
        .child(fields)
        .child(footer)
}

/// Six OTP boxes (`OTPField.tsx:173-206`): one focusable box per digit, each owning
/// its keys; typing advances through `code_key`.
fn code_boxes<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    error: bool,
    busy: bool,
) -> El {
    let digits: Vec<char> = v.code().expose().chars().collect();
    let mut boxes = row().gap(aspace::OTP_GAP);
    for index in 0..CODE_LEN {
        let digit = digits.get(index).map_or(String::new(), ToString::to_string);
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
            otp_box = otp_box.on_key(move |s: &mut S, key: &rune::KeyEvent, tx: &mut Tx| {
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

/// Password entry (`CredentialsForm.tsx:15-91`).
fn password_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    email: &str,
    mode: FormMode<'_>,
) -> El {
    let busy = mode.busy();
    let failed = mode.failed();
    let primary_label = match failed {
        None if busy => "Sign in",
        None => "Sign in",
        Some((_, true)) => "Retry",
        Some((_, false)) => "Start over",
    };
    let mut fields = col()
        .gap(aspace::FIELDS_GAP)
        .child(password_field(v, ap, lens_mut, failed.is_some(), busy));
    if let Some((message, _)) = failed {
        fields = fields.child(error_message(ap, "auth-error", message));
    }
    let mut footer = col().gap(aspace::FOOTER_GAP).child(primary_button(
        ap,
        PRIMARY_KEY,
        primary_label,
        busy,
        false,
        primary_press(lens_mut),
    ));
    if !busy && failed.is_none() {
        footer = footer.child(
            row()
                .gap(16.0)
                .justify_between()
                .child(text_link(
                    ap,
                    "auth-recover",
                    "Forgot password",
                    true,
                    link_press(lens_mut, AuthEvent::RecoverAccount),
                ))
                .child(text_link(
                    ap,
                    "auth-change-email",
                    "Change email",
                    true,
                    link_press(lens_mut, AuthEvent::Back),
                )),
        );
    }
    col()
        .key("auth-password-screen")
        .gap(aspace::FORM_GAP)
        .child(header(
            ap,
            "Enter your password",
            subtitle_with_email(ap, "Signing in as ", email),
        ))
        .child(fields)
        .child(footer)
}

/// Password field (`TextField.tsx:114-176` with `showPasswordToggle`): a custom secure
/// field over the `Secret` buffer, with caret and show/hide toggle.
fn password_field<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    error: bool,
    busy: bool,
) -> El {
    let stroke = if error { ap.warning } else { ap.stroke };
    let ring = if error { ap.warning } else { ap.primary };
    let shown = v.shown() == PasswordShown::Shown;
    let secret = v.password().expose();
    let caret = v.password_caret().min(secret.len());
    let display: String = if shown {
        secret.into()
    } else {
        "•".repeat(secret.chars().count())
    };
    // Split the display string at the caret so layout positions the caret bar; the
    // caret byte index is a char boundary in both the masked and shown forms.
    let caret_chars = secret[..caret].chars().count();
    let caret_at = if shown {
        caret
    } else {
        display
            .char_indices()
            .nth(caret_chars)
            .map_or(display.len(), |(at, _)| at)
    };
    let mut content = row().gap(0.0).items_center().grow(1.0).min_w(0.0);
    content = content.child(text(display[..caret_at].to_string()).font(atype::BODY).color(if busy {
        ap.text_disabled
    } else {
        ap.text
    }));
    if v.entry() == PasswordEntry::Editing && !busy {
        content = content.child(el().w(2.0).h(20.0).fill(ap.text));
    }
    content = content.child(text(display[caret_at..].to_string()).font(atype::BODY).color(if busy {
        ap.text_disabled
    } else {
        ap.text
    }));
    let toggle_icon = if shown { &icons::EYE_OFF } else { &icons::EYE };
    let mut toggle = el()
        .key("auth-password-toggle")
        .role("button")
        .label("Show or hide password")
        .focusable(!busy)
        .keyboard_focus_only()
        .focus_ring(1.0, 2.0, ap.primary)
        .size(20.0, 20.0)
        .center()
        // reason: the toggle keeps field focus on click (`TextField.tsx:93-97`
        // `preventDefault`), like Rune's pointer-transparent buttons.
        .child(icon(toggle_icon, 20.0).color(ap.text_faint));
    if !busy {
        toggle = toggle.on_press(move |s: &mut S| lens_mut(s).toggle_password());
    }
    let mut field = row()
        .key(PASSWORD_KEY)
        .role("textbox")
        .label("Password")
        .focusable(!busy)
        .w_full()
        .h(aspace::FIELD_H)
        .px(aspace::FIELD_PAD_X)
        .gap(8.0)
        .items_center()
        .radius(aspace::FIELD_RADIUS)
        .fill(if busy { ap.field_disabled } else { ap.field })
        .border(1.0, stroke)
        .focus_within_ring(1.0, -1.0, ring)
        .child(content)
        .child(toggle);
    if !busy {
        field = field
            .on_key(move |s: &mut S, key: &rune::KeyEvent, tx: &mut Tx| {
                let consumed = !matches!(key.key, Key::Tab) && lens_mut(s).entry() == PasswordEntry::Editing;
                if consumed {
                    let events = lens_mut(s).password_key(key);
                    if !events.is_empty() {
                        run(s, lens_mut, events, tx);
                    }
                }
                consumed
            })
            .on_focus_change(move |s: &mut S, focused: bool, _tx: &mut Tx| {
                lens_mut(s).password_focus_event(if focused {
                    PasswordEntryEvent::Focused
                } else {
                    PasswordEntryEvent::Blurred
                });
            });
    }
    col()
        .gap(9.0)
        .child(text("Password").font(atype::MINI).color(ap.text_muted))
        .child(field)
}
