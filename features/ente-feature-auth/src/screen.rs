//! The auth shell: brand panel plus the form column (`docs/design/auth.md` §4).
//!
//! Layout and copy follow the official auth UI; every builder cites its source at
//! ente rev `82415ed`. Booting renders the splash alone on the page background — no
//! card, so a resumed session never flashes the login card on its way to the gallery
//! (anti-flash, `docs/design/auth.md` §2). Every other state renders a placeholder
//! until its screen lands (email/code in PR B, password in PR C).

use ente_ui::icons;
use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{Color, El, Key, KeyEvent, Tx, col, el, icon, row, text};

use crate::machine::{AuthEffect, AuthEvent, AuthState, Field};
use crate::view::{CODE_LEN, LoginView};
use crate::widgets::spinner;

/// Focus keys, so `Focus(Field)` effects land on the right control once the fields
/// land (PR B/C).
pub const EMAIL_KEY: &str = "auth-email";
pub const PASSWORD_KEY: &str = "auth-password";
pub const PRIMARY_KEY: &str = "auth-primary";

/// The OTP box keys: `auth-code-0` … `auth-code-5` (PR B).
pub fn code_key(index: usize) -> String {
    format!("auth-code-{}", index.min(CODE_LEN - 1))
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
    let body: El = placeholder(ap, v.auth());
    // `Esc` triggers `Back` from anywhere on the card, even inside the email field
    // (`docs/design/auth.md` §4). The preview runs before text editing; repeats are
    // left alone so a held key cannot cascade through screens.
    let body = body.on_key_preview(esc_to_back(lens_mut));
    shell(ap, wide, body)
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
        run_effects(view.dispatch_all(vec![back]), tx);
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
/// `Focus` moves keyboard focus; engine effects have no engine yet.
fn run<S: 'static>(s: &mut S, lens_mut: fn(&mut S) -> &mut LoginView, events: Vec<AuthEvent>, tx: &mut Tx) {
    let pending = lens_mut(s).dispatch_all(events);
    run_effects(pending, tx);
}

/// Run shell effects returned by [`LoginView::dispatch`]: `Focus` moves keyboard
/// focus; engine effects have no engine yet. Shared by the card preview and the
/// app-level `Esc` fallback so both execute the same effects.
fn run_effects(pending: Vec<AuthEffect>, tx: &mut Tx) {
    for effect in pending {
        match effect {
            // reason: no secret buffers until PR B/C; unreachable from the
            // splash/placeholder UI, which emits no secret-consuming sends.
            AuthEffect::ClearSecrets => {}
            AuthEffect::Focus(field) => match field {
                Field::Email => tx.focus(EMAIL_KEY, true),
                // reason: no code boxes until PR B; `Back` from `Booting` emits no
                // effects, so this arm is unreachable from the PR A UI.
                Field::Code => tx.focus(code_key(0), true),
                Field::Password => tx.focus(PASSWORD_KEY, true),
                // reason: no recovery field exists until its PR lands.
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
