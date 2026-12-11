//! Rendering for the Hidden section and its password dialog. Data and machines live in
//! [`crate::screen`]; official citations sit at each site below.
//!
//! Official at rev `82415edd`: the overview is the default-hidden album's files plus every
//! user-hidden album as a card (`AlbumsHeader.tsx:84-149`, `AlbumsSection.tsx:92-116`); the
//! default-hidden summary is filtered from that list (`reducer.ts:968-972`); a card opens that
//! album's files (`album-files.ts:41-50`). Unhide opens the selector titled `Unhide to album`
//! (`translation.json:666`, `SelectedFileOptions.tsx:231-237`); a hidden-mode selection offers it
//! (`utils/file-actions.ts:132-141`). The gate dialog is the official `SingleInputDialog`
//! (`AuthenticateUser.tsx:63-86`): `Password` / `Authenticate` (`translation.json:38,889`),
//! current-password autofill, a 444 pt paper with a 20 pt radius (`SingleInput.styles.ts:5-26`)
//! and a secure field with an eye toggle (`SingleInputForm.tsx:146-183`).

#![forbid(unsafe_code)]

use std::borrow::Cow;

use ente_ui::icons;
use ente_ui::tokens::{Palette, radius, space, type_};
use rune::{Align, Autofill, Color, El, GrowthSpec, Icon, ScrollSpec, Tx, col, el, icon, row, text, text_input};

use crate::machine::{
    HiddenGateState, HiddenOpsEvent, HiddenOpsState, HiddenPasswordEvent, HiddenPasswordHint, HiddenPasswordShown,
};
use crate::screen::{HiddenAlbum, HiddenBody, HiddenItem, HiddenScreen, empty_state, tile_row};

/// The overview scroll viewport; only mounted rows are built (`virtual_rows`).
pub const VIEWPORT_HIDDEN: &str = "hidden-viewport";

static CLOSE: Icon = Icon {
    name: "ente-close",
    view: 24.0,
    body: r#"<path d="M19 6.41 17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z" fill="currentColor"/>"#,
};

static BACK: Icon = Icon {
    name: "ente-back",
    view: 24.0,
    body: r#"<path d="M20 11H7.83l5.59-5.59L12 4l-8 8 8 8 1.41-1.41L7.83 13H20z" fill="currentColor"/>"#,
};

/// The Hidden section for app state `S`, reached through `lens`.
pub fn hidden_view<S: 'static>(
    s: &HiddenScreen,
    p: &Palette,
    lens: fn(&S) -> &HiddenScreen,
    lens_mut: fn(&mut S) -> &mut HiddenScreen,
) -> El {
    let mut root = col()
        .key("hidden-root")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(p.bg)
        .on_layout_tx(move |s: &mut S, rect: [f32; 4], tx| {
            if !lens_mut(s).resized(rect[2]) {
                tx.live_only();
            }
        })
        .child(header(s, p, lens_mut));
    if let Some(message) = s.error() {
        let palette = *p;
        root = root.child(
            row()
                .key("hidden-error")
                .role("alert")
                .w_full()
                .px(space::GRID_PADDING)
                .py(8.0)
                .gap(12.0)
                .items_center()
                .child(text(message).font(type_::SMALL).color(palette.text_muted).truncate())
                .child(el().grow(1.0)),
        );
    }
    if s.selection.is_empty()
        && let Some(strip) = albums_strip(s, p, lens_mut)
    {
        root = root.child(strip);
    }
    root = root.child(viewport(s, p, lens, lens_mut));
    if let Some(dialog) = ops_dialog(s, p, lens_mut) {
        root = root.child(dialog);
    }
    if let HiddenGateState::Prompting { .. } = s.gate {
        root = root.child(password_dialog(s, p, lens_mut));
    }
    root
}

/// Title or selection bar: the selection bar replaces the items header, as in the gallery.
fn header<S: 'static>(s: &HiddenScreen, p: &Palette, lens_mut: fn(&mut S) -> &mut HiddenScreen) -> El {
    if !s.selection.is_empty() {
        return selection_bar(s, p, lens_mut);
    }
    if s.quiet_overview() {
        return el().key("hidden-header-quiet");
    }
    let palette = *p;
    let (title, count) = match s.body.open_album() {
        Some(album) => (album.name.clone(), album.file_count),
        None => ("Hidden items".to_owned(), s.body.total()),
    };
    let mut bar = row()
        .key("hidden-header")
        .w_full()
        .px(space::GRID_PADDING)
        .pt(12.0)
        .pb(8.0)
        .gap(12.0)
        .items_center();
    if s.body.open_album().is_some() {
        bar = bar.child(
            el().key("hidden-back")
                .role("button")
                .label("Back")
                .focusable(true)
                .size(32.0, 32.0)
                .radius(radius::BUTTON)
                .center()
                .hover_fill(p.fill_faint_hover)
                .on_press(move |s: &mut S| lens_mut(s).back())
                .child(icon(&BACK, 20.0).color(palette.text)),
        );
    }
    bar = bar.child(text(title).font(type_::H3_GALLERY).color(p.text)).child(
        text(format!("{count} items"))
            .font(type_::SMALL_LINE)
            .color(p.text_muted),
    );
    if let Some(status) = s.status() {
        bar = bar.child(
            text(status)
                .key("hidden-busy")
                .role("status")
                .font(type_::SMALL)
                .color(p.text_muted),
        );
    }
    bar
}

/// Hidden-mode selection bar: Clear, count, Unhide and Move to trash
/// (`utils/file-actions.ts:132-141`; trash reuses the shell's file-ops path).
fn selection_bar<S: 'static>(s: &HiddenScreen, p: &Palette, lens_mut: fn(&mut S) -> &mut HiddenScreen) -> El {
    let palette = *p;
    let busy = s.ops_busy();
    let owned = s.selection.iter().filter(|f| f.owner_id == s.user_id).count();
    let label = if owned == s.selection.len() {
        format!("{} selected", s.selection.len())
    } else {
        format!("{} selected ({owned} yours)", s.selection.len())
    };
    let mut bar = row()
        .key("hidden-selected")
        .w_full()
        .px(space::GRID_PADDING)
        .pt(12.0)
        .pb(8.0)
        .gap(12.0)
        .items_center()
        .child(action_button(
            "hidden-clear".to_owned(),
            "Clear",
            false,
            busy,
            palette,
            move |s: &mut S| lens_mut(s).clear_selection(),
        ))
        .child(text(label).font(type_::SMALL).color(p.text_muted).truncate());
    if let Some(status) = s.status() {
        bar = bar.child(
            text(status)
                .key("hidden-busy")
                .role("status")
                .font(type_::SMALL)
                .color(p.text_muted),
        );
    }
    bar = bar.child(el().grow(1.0)).child(action_button(
        "hidden-unhide".to_owned(),
        "Unhide",
        false,
        busy,
        palette,
        move |s: &mut S| lens_mut(s).request_unhide(),
    ));
    bar.child(action_button(
        "hidden-trash".to_owned(),
        "Move to trash",
        true,
        busy,
        palette,
        move |s: &mut S| lens_mut(s).move_to_trash(),
    ))
}

/// A quiet header/bar button: the trash and gallery bars' shared shape.
fn action_button<S: 'static>(
    key: String,
    label: &str,
    danger: bool,
    disabled: bool,
    p: Palette,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(!disabled)
        .disabled(disabled)
        .px(16.0)
        .py(8.0)
        .radius(radius::BUTTON)
        .fill(p.fill_faint)
        .focus_ring(1.0, 2.0, p.accent)
        .child(
            text(label)
                .font(type_::SMALL)
                .color(if danger { p.danger } else { p.text }),
        );
    if !disabled {
        button = button
            .hover_fill(p.fill_faint_hover)
            .press_on_return()
            .on_press(on_press);
    }
    button
}

/// Hidden-album cards (`AlbumsHeader.tsx:84-149`, `AlbumTile.tsx`): 162 pt covers in a horizontal
/// strip with the official 14/20 name and 12/16 count.
fn albums_strip<S: 'static>(s: &HiddenScreen, p: &Palette, lens_mut: fn(&mut S) -> &mut HiddenScreen) -> Option<El> {
    let albums = s.body.albums();
    if s.body.open_album().is_some() || albums.is_empty() {
        return None;
    }
    let palette = *p;
    let mut strip = row()
        .key("hidden-albums")
        .w_full()
        .h(228.0)
        .px(space::GRID_PADDING)
        .gap(16.0)
        .items_start()
        .scroll_x();
    for album in albums {
        strip = strip.child(album_card(s, &palette, album, lens_mut));
    }
    Some(
        col()
            .key("hidden-albums-section")
            .w_full()
            .pt(12.0)
            .gap(8.0)
            .child(
                text("Hidden")
                    .font(type_::DATE_HEADER)
                    .color(p.text_muted)
                    .px(space::GRID_PADDING),
            )
            .child(strip),
    )
}

fn album_card<S: 'static>(
    s: &HiddenScreen,
    p: &Palette,
    album: &HiddenAlbum,
    lens_mut: fn(&mut S) -> &mut HiddenScreen,
) -> El {
    let id = album.id;
    let mut cover = el()
        .key(format!("hidden-album-cover-{id}"))
        .size(162.0, 162.0)
        .radius(20.0)
        .fill(p.fill_faint)
        .group_opacity(1.0, 0.86);
    if let Some(cover_id) = album.cover
        && let Some(pixels) = s.thumb(cover_id)
    {
        cover = cover.pixels(pixels);
    }
    col()
        .key(format!("hidden-album-{id}"))
        .role("button")
        .label(album.name.clone())
        .focusable(true)
        .press_on_return()
        .focus_ring(1.0, 2.0, p.accent)
        .w(162.0)
        .gap(8.0)
        .hover_group_pointer()
        .on_press(move |s: &mut S| lens_mut(s).open_album(id))
        .child(cover)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .group_opacity(1.0, 0.86)
                .child(
                    text(album.name.clone())
                        .font(type_::SMALL_LINE)
                        .color(p.text)
                        .truncate(),
                )
                .child(
                    text(format!("{} items", album.file_count))
                        .font(type_::MINI)
                        .color(p.text_muted)
                        .truncate(),
                ),
        )
}

fn viewport<S: 'static>(
    s: &HiddenScreen,
    p: &Palette,
    lens: fn(&S) -> &HiddenScreen,
    lens_mut: fn(&mut S) -> &mut HiddenScreen,
) -> El {
    let inner = if !s.measured() {
        el()
    } else if s.body.is_loading() {
        skeleton_grid(s, p)
    } else if matches!(s.body, HiddenBody::Failed { .. }) {
        col().key("hidden-failed-empty").grow(1.0).min_h(0.0).w_full()
    } else if s.body.items().is_empty() && s.body.albums().is_empty() {
        empty_state(p)
    } else {
        grid(s, p, lens, lens_mut)
    };
    col()
        .key(VIEWPORT_HIDDEN)
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec { stick_bottom: false })
        .child(inner)
}

fn grid<S: 'static>(
    s: &HiddenScreen,
    p: &Palette,
    lens: fn(&S) -> &HiddenScreen,
    lens_mut: fn(&mut S) -> &mut HiddenScreen,
) -> El {
    let palette = *p;
    let tile = s.tile();
    col()
        .key("hidden-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            s.row_count(),
            tile_row(tile),
            move |s: &S, i| Cow::Owned(lens(s).row_key(i)),
            move |s: &S, i| grid_row(lens(s), &palette, i, lens_mut),
        )
        .virtual_rows_version(s.rows_version)
        .virtual_overscan(0.35, 0.2)
}

fn grid_row<S: 'static>(s: &HiddenScreen, p: &Palette, index: usize, lens_mut: fn(&mut S) -> &mut HiddenScreen) -> El {
    let mut lane = row()
        .w_full()
        .h(tile_row(s.tile()))
        .px(space::GRID_PADDING)
        .gap(4.0)
        .items_start();
    for item in &s.body.items()[s.row_range(index)] {
        lane = lane.child(tile(s, p, item, s.tile(), lens_mut));
    }
    lane
}

/// A pressable tile: press toggles selection (the checkbox mirrors `FileList.tsx:1205-1212`);
/// video and live-photo badges follow `FileList.tsx:1246-1253`.
fn tile<S: 'static>(
    s: &HiddenScreen,
    p: &Palette,
    item: &HiddenItem,
    size: f32,
    lens_mut: fn(&mut S) -> &mut HiddenScreen,
) -> El {
    let id = item.file.id;
    let selected = s.selection.iter().any(|f| f.id == id);
    let selecting = selected || !s.selection.is_empty();
    let mut t = el()
        .key(format!("hidden-tile-{id}"))
        .role("button")
        .label(item.file.title.clone())
        .focusable(true)
        .press_on_return()
        .on_press(move |s: &mut S| {
            let hidden = lens_mut(s);
            let item = hidden.body.items().iter().find(|item| item.file.id == id).cloned();
            if let Some(item) = item {
                hidden.toggle_selection(&item);
            }
        })
        .size(size, size)
        .radius(radius::TILE)
        .fill(p.fill_faint);
    if let Some(pixels) = s.thumb(id) {
        t = t.pixels(pixels);
    }
    if selecting {
        let mut check = el()
            .key(format!("hidden-check-{id}"))
            .size(20.0, 20.0)
            .radius(10.0)
            .pin(Some(6.0), Some(6.0), None, None)
            .center()
            .a11y_hidden();
        check = if selected {
            check.fill(p.accent).child(icon(&icons::CHECK, 14.0).color(p.on_accent))
        } else {
            check.border(1.5, Color::WHITE).opacity(0.9)
        };
        t = t.child(check);
    }
    let glyph = match item.file.kind.as_str() {
        "video" => Some(&icons::PLAY_CIRCLE_OUTLINE),
        "livephoto" => Some(&icons::ALBUM_OUTLINED),
        _ => None,
    };
    if let Some(glyph) = glyph {
        t = t.child(
            el().key(format!("hidden-kind-{id}"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .px(5.0)
                .py(5.0)
                .justify_end()
                .items_end()
                .clip_rounded(radius::TILE)
                .linear_gradient(
                    std::f32::consts::PI * 7.0 / 4.0,
                    [
                        (0.0, Color::BLACK.alpha(0.14)),
                        (0.3, Color::BLACK.alpha(0.05)),
                        (0.5, Color::TRANSPARENT),
                    ],
                )
                .a11y_hidden()
                .child(icon(glyph, 20.0).color(Color::WHITE)),
        );
    }
    t
}

fn skeleton_grid(s: &HiddenScreen, p: &Palette) -> El {
    let columns = s.columns();
    let tile = s.tile();
    let mut body = col().key("hidden-loading").w_full().px(space::GRID_PADDING).gap(4.0);
    for r in 0..3 {
        let mut lane = row().w_full().h(tile + 4.0).gap(4.0).items_start();
        for c in 0..columns {
            lane = lane.child(
                el().key(format!("hidden-skel-{r}-{c}"))
                    .size(tile, tile)
                    .radius(radius::TILE)
                    .fill(p.fill_faint),
            );
        }
        body = body.child(lane);
    }
    body
}

/// The ops dialogs: Unhide's destination selector and the generic failure
/// (`SelectedFileOptions.tsx:231-237`; `generic_error` / `Try again`, `translation.json:32-33,1134`).
fn ops_dialog<S: 'static>(s: &HiddenScreen, p: &Palette, lens_mut: fn(&mut S) -> &mut HiddenScreen) -> Option<El> {
    match &s.ops {
        HiddenOpsState::ChoosingDestination { selector, .. } => Some(destination_dialog(s, *selector, p, lens_mut)),
        HiddenOpsState::Failed { .. } => Some(panel(
            "hidden-ops-failed",
            "Something went wrong",
            "Something went wrong, please try again",
            "Cancel",
            "Try again",
            false,
            p,
            move |s: &mut S| lens_mut(s).push_ops(HiddenOpsEvent::FailureDismissed),
            move |s: &mut S| lens_mut(s).push_ops(HiddenOpsEvent::RetryRequested),
        )),
        HiddenOpsState::Idle { .. } | HiddenOpsState::Pending { .. } => None,
    }
}

/// `Unhide to album` selector (`translation.json:666`): rolling list bounded at 360 pt, Cancel below.
fn destination_dialog<S: 'static>(
    s: &HiddenScreen,
    selector: u64,
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut HiddenScreen,
) -> El {
    let mut list = col().key("hidden-destinations-list").w_full().gap(8.0);
    for destination in &s.destinations {
        let id = destination.id;
        let palette = *p;
        let label = destination.name.clone();
        list = list.child(action_button(
            format!("hidden-dest-{id}"),
            &label,
            false,
            false,
            palette,
            move |s: &mut S| lens_mut(s).choose_destination(selector, id),
        ));
    }
    let list = list.max_h(360.0).scroll(ScrollSpec { stick_bottom: false });
    let palette = *p;
    el().key("hidden-destinations")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.5))
        .backdrop_blur(30.0)
        .center()
        .child(
            col()
                .key("hidden-destinations-panel")
                .role("dialog")
                .label("Unhide to album")
                .modal_tx(true, move |s: &mut S, _: &mut Tx| {
                    lens_mut(s).push_ops(HiddenOpsEvent::DestinationCancelled { selector });
                })
                .w_full()
                .max_w(440.0)
                .gap(16.0)
                .padding(24.0)
                .radius(radius::DIALOG)
                .fill(p.paper2)
                .child(text("Unhide to album").font(type_::H6).color(p.text))
                .child(list)
                .child(row().gap(12.0).justify_end().child(action_button(
                    "hidden-dest-cancel".to_owned(),
                    "Cancel",
                    false,
                    false,
                    palette,
                    move |s: &mut S| lens_mut(s).push_ops(HiddenOpsEvent::DestinationCancelled { selector }),
                ))),
        )
}

/// The centered MiniDialog-shaped panel (`MiniDialog.tsx:184-210`).
#[expect(clippy::too_many_arguments)] // reason: one dialog builder's plain props; a struct would obscure the layout
fn panel<S: 'static>(
    key: &'static str,
    title: &str,
    message: &str,
    dismiss_label: &str,
    confirm_label: &str,
    danger: bool,
    p: &Palette,
    dismiss: impl Fn(&mut S) + Clone + 'static,
    confirm: impl Fn(&mut S) + 'static,
) -> El {
    let dismiss_modal = dismiss.clone();
    let dismiss_button = dismiss.clone();
    el().key(key)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.5))
        .backdrop_blur(30.0)
        .center()
        .child(
            col()
                .key(format!("{key}-panel"))
                .role("dialog")
                .label(title.to_owned())
                .modal_tx(true, move |s: &mut S, _: &mut Tx| dismiss_modal(s))
                .w_full()
                .max_w(440.0)
                .gap(16.0)
                .padding(24.0)
                .radius(radius::DIALOG)
                .fill(p.paper2)
                .child(
                    row()
                        .gap(12.0)
                        .items_center()
                        .child(icon(&icons::ALERT_CIRCLE, 28.0).color(if danger { p.danger } else { p.text_muted }))
                        .child(text(title.to_owned()).font(type_::H6).color(p.text)),
                )
                .child(text(message.to_owned()).font(type_::SMALL).color(p.text_muted).wrap())
                .child(
                    row()
                        .gap(12.0)
                        .justify_end()
                        .child(action_button(
                            format!("{key}-cancel"),
                            dismiss_label,
                            false,
                            false,
                            *p,
                            dismiss_button,
                        ))
                        .child(continue_button(
                            format!("{key}-confirm"),
                            confirm_label,
                            danger,
                            *p,
                            confirm,
                        )),
                ),
        )
}

fn continue_button<S: 'static>(
    key: String,
    label: &str,
    danger: bool,
    p: Palette,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .min_w(104.0)
        .h(44.0)
        .px(20.0)
        .radius(20.0)
        .center()
        .fill(if danger { p.danger } else { p.accent })
        .focus_ring(1.0, 2.0, p.accent)
        .child(
            text(label)
                .font(type_::BODY)
                .color(if danger { Color::WHITE } else { p.on_accent }),
        )
        .on_press(on_press)
}

/// The password re-authentication dialog (`SingleInputDialog`, `AuthenticateUser.tsx:63-86`).
fn password_dialog<S: 'static>(s: &HiddenScreen, p: &Palette, lens_mut: fn(&mut S) -> &mut HiddenScreen) -> El {
    let shown = s.password.shown() == HiddenPasswordShown::Shown;
    let verifying = s.password.is_verifying();
    let mut input = text_input(&s.password.edit, type_::BODY)
        .key("hidden-password-input")
        .label("Password")
        .single_line()
        .secure()
        .revealed(shown)
        .autofill(Autofill::CurrentPassword)
        .caret(p.text, p.accent.alpha(0.25))
        .grow(1.0)
        .min_w(0.0)
        .align_y(Align::Center)
        .color(if verifying { p.text_muted } else { p.text })
        .focusable(!verifying);
    if !verifying {
        input = input
            .on_edit(move |s: &mut S| &mut lens_mut(s).password.edit)
            .on_input_change(move |s: &mut S, _tx: &mut Tx| {
                lens_mut(s).push_password(HiddenPasswordEvent::Edited);
            })
            .on_submit(move |s: &mut S, _tx: &mut Tx| lens_mut(s).submit_password());
    }
    let mut toggle = el()
        .key("hidden-password-toggle")
        .role("button")
        .label("Show or hide password")
        .checked(shown)
        .controls("hidden-password-input")
        .focusable(!verifying)
        .disabled(verifying)
        .keyboard_focus_only()
        .preserve_focus_on_press(true)
        .press_on_return()
        .focus_ring(1.0, 2.0, p.accent)
        .size(20.0, 20.0)
        .center()
        .child(icon(if shown { &icons::EYE_OFF } else { &icons::EYE }, 20.0).color(p.text_faint));
    if !verifying {
        toggle = toggle.on_press(move |s: &mut S| lens_mut(s).push_password(HiddenPasswordEvent::ToggleShown));
    }
    let mut fields = col()
        .gap(8.0)
        .child(text("Password").font(type_::SMALL).color(p.text_muted));
    fields = fields.child(
        row()
            .key("hidden-password-box")
            .w_full()
            .h(52.0)
            .px(16.0)
            .gap(8.0)
            .items_center()
            .radius(16.0)
            .fill(p.paper2)
            .border(1.0, p.divider)
            .focus_within_ring(1.0, -1.0, p.accent)
            .child(input)
            .child(toggle),
    );
    if let Some(hint) = match s.password.hint() {
        HiddenPasswordHint::None => None,
        HiddenPasswordHint::Required => Some("Required"),
        HiddenPasswordHint::Incorrect => Some("Incorrect password"),
    } {
        fields = fields.child(text(hint).font(type_::MINI).color(p.danger));
    }
    el().key("hidden-password")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.5))
        .backdrop_blur(30.0)
        .center()
        .child(
            col()
                .key("hidden-password-panel")
                .role("dialog")
                .label("Password")
                .modal_tx(true, move |s: &mut S, _: &mut Tx| lens_mut(s).dismiss_reauth())
                .w_full()
                .max_w(444.0)
                .gap(20.0)
                .padding(20.0)
                .radius(20.0)
                .fill(p.paper)
                .border(1.0, p.divider)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .child(text("Password").font(type_::H5).color(p.text))
                        .child(
                            el().key("hidden-password-close")
                                .role("button")
                                .label("Close")
                                .focusable(true)
                                .size(38.0, 38.0)
                                .radius(radius::BUTTON)
                                .fill(p.paper2)
                                .hover_fill(p.fill_faint_hover)
                                .center()
                                .on_press(move |s: &mut S| lens_mut(s).dismiss_reauth())
                                .child(icon(&CLOSE, 18.0).color(p.text)),
                        ),
                )
                .child(fields)
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .child(submit_button(
                            "hidden-password-cancel",
                            "Cancel",
                            false,
                            verifying,
                            *p,
                            move |s: &mut S| lens_mut(s).dismiss_reauth(),
                        ))
                        .child(submit_button(
                            "hidden-password-submit",
                            if verifying { "Authenticating…" } else { "Authenticate" },
                            true,
                            verifying,
                            *p,
                            move |s: &mut S| lens_mut(s).submit_password(),
                        )),
                ),
        )
}

fn submit_button<S: 'static>(
    key: &'static str,
    label: &str,
    primary: bool,
    disabled: bool,
    p: Palette,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(!disabled)
        .disabled(disabled)
        .grow(1.0)
        .h(52.0)
        .radius(20.0)
        .center()
        .fill(if primary { p.accent } else { p.fill_faint })
        .focus_ring(1.0, 2.0, p.accent)
        .child(
            text(label)
                .font(type_::SMALL_LINE)
                .color(if primary { p.on_accent } else { p.text }),
        );
    if disabled {
        button = button.opacity(0.7);
    } else {
        button = button.press_on_return().on_press(on_press);
    }
    button
}
