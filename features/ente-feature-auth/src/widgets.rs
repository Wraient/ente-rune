//! Shared auth-screen primitives: header, button, links, messages, spinner
//! (`web/packages/accounts/components/auth/` at ente rev `82415ed`).

// PR A renders only the splash (`spinner`); the rest land with their screens.
// reason: shared primitives for PR B (email/code) and PR C (password).
#![allow(dead_code)]

use ente_ui::icons;
use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{Color, Cycle, El, Span, Tx, col, el, icon, rich, row, text};

/// Screen title plus subtitle (`ScreenHeader.tsx:14-27`).
pub fn header(ap: &AuthPalette, title: &str, subtitle: El) -> El {
    col()
        .gap(8.0)
        .child(text(title).font(atype::TITLE).color(ap.text))
        .child(subtitle)
}

/// Subtitle with the address highlighted (`Trans` in `VerifyEmailForm.tsx:70-77`,
/// `CredentialsForm.tsx:26-32`).
pub fn subtitle_with_email(ap: &AuthPalette, before: &str, email: &str) -> El {
    let content = format!("{before}{email}");
    rich(
        content,
        vec![
            Span::new(before.len(), before.len() + email.len())
                .bold()
                .color(ap.text),
        ],
    )
    .font(atype::SUBTITLE)
    .color(ap.text_muted)
}

/// Primary button (`Button.tsx:63-129`): 52 tall, radius 20, spinner centred while busy.
/// While loading the button is inert like a disabled one (`Button.tsx:35,91,114-115`
/// `disabled={disabled||loading}`): not focusable, no hover fill, no default-button
/// submit and no press handler, keeping the primary fill with the spinner.
pub fn primary_button<S: 'static>(
    ap: &AuthPalette,
    key: &'static str,
    label: &str,
    loading: bool,
    disabled: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let content: El = if loading {
        spinner(Color::WHITE)
    } else {
        text(label)
            .font(atype::BODY)
            .color(if disabled { ap.text_disabled } else { Color::WHITE })
    };
    let inactive = disabled || loading;
    let button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(!inactive)
        .disabled(inactive)
        .busy(loading)
        .w_full()
        .h(aspace::BUTTON_H)
        .radius(aspace::BUTTON_RADIUS)
        .center()
        // Official `Button.tsx:114-121`: while loading the `:disabled` branch keeps
        // the primary fill (only the cursor changes); a non-loading disabled
        // button takes the muted fill.
        .fill(if loading || !disabled {
            ap.primary
        } else {
            ap.field_disabled
        })
        .focus_ring(1.0, 2.0, ap.primary)
        .child(content);
    let button = if inactive {
        button
    } else {
        button.hover_fill(ap.primary_hover).default_button()
    };
    if inactive { button } else { button.on_press_tx(on_press) }
}

/// Text link (`TextLink.tsx:30-55`); `None` renders it disabled. The weight
/// defaults to 600 (`TextLink.tsx:34,42` `regular ? 500 : 600`): pass
/// `regular` for the 500-weight Signup/Login links.
pub fn text_link<S: 'static>(
    ap: &AuthPalette,
    key: &'static str,
    label: &str,
    enabled: bool,
    regular: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let link = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(enabled)
        .focus_ring(1.0, 2.0, ap.primary)
        .child(
            text(label)
                .font(if regular { atype::BODY } else { atype::LINK })
                .color(if enabled { ap.link } else { ap.text_disabled }),
        );
    if enabled { link.on_press_tx(on_press) } else { link }
}

/// Inline error (`Message.tsx:40-60`, kind error).
pub fn error_message(ap: &AuthPalette, key: &'static str, message: &str) -> El {
    row()
        .key(key)
        .role("alert")
        .gap(4.0)
        .items_center()
        .child(icon(&icons::ALERT_CIRCLE, 14.0).color(ap.warning))
        .child(text(message).font(atype::MINI).color(ap.warning).wrap())
}

/// Three pulsing dots in `ink`.
pub fn spinner(ink: Color) -> El {
    static STOPS: [(f32, f32); 3] = [(0.0, 0.25), (0.5, 1.0), (1.0, 0.25)];
    let mut dots = row().role("progressbar").label("Loading").gap(5.0).items_center();
    for i in 0..3 {
        dots = dots.child(el().size(6.0, 6.0).radius(3.0).fill(ink).a11y_hidden().cycle(Cycle {
            period: 1.2,
            phase: i as f32 / 3.0,
            stops: &STOPS,
            still: 0.6,
            fps: Cycle::DISPLAY_RATE,
        }));
    }
    dots
}
