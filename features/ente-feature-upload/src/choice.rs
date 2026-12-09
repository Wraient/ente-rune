//! Collection-choice surface: the "New album" entry plus the existing albums.
//!
//! `web/apps/photos/src/components/CollectionSelector.tsx:232-329` at rev
//! `82415edd`: a 600-wide dialog titled "Upload to album" (`upload_to_album`)
//! with the "New album" entry (`new_album`, `ImageAdd02Icon`) above the album
//! list. Album rows show the name and item count (`album_items_count`).

use ente_ui::icons;
use ente_ui::tokens::{Palette, radius, type_};
use rune::{Align, Color, El, Tx, col, el, icon, row, text, text_input};

use crate::machine::{ChoicePhase, UploadUiEvent};
use crate::view::{AlbumOption, FooterKind, UploadPanel, card, footer_button, header};

/// The collection-choice dialog. `phase` is the state's own choice phase; the
/// view never copies it elsewhere.
pub(crate) fn dialog<S: 'static>(
    panel: &UploadPanel,
    albums: &[AlbumOption],
    p: &Palette,
    dark: bool,
    phase: &ChoicePhase,
    lens_mut: fn(&mut S) -> &mut UploadPanel,
    w: f32,
) -> El {
    let card_w = 600.0_f32.min((w - 64.0).max(0.0));
    let mut body = card(p, dark, "upload-choice", card_w)
        .child(header::<S>(
            p,
            "Upload to album",
            UploadUiEvent::CollectionSelectorCancelled,
            lens_mut,
        ))
        .child(new_album(p, panel, phase, lens_mut));
    if albums.is_empty() {
        body = body.child(
            el().key("upload-no-albums")
                .role("status")
                .w_full()
                .py(12.0)
                .center()
                .child(
                    text("No albums yet \u{b7} name one above")
                        .font(type_::SMALL)
                        .color(p.text_muted),
                ),
        );
    } else {
        // The scroll viewport is the element carrying the `max_h` bound (see
        // `progress::rows`): an unbounded inner viewport would lay out at full
        // content height and the outer clip would hide every row past the cap
        // with no way to reach it.
        let mut list = col()
            .key("upload-albums")
            .w_full()
            .max_h(320.0)
            .min_h(0.0)
            .clip_rounded(radius::TILE)
            .scroll(rune::ScrollSpec { stick_bottom: false });
        for album in albums {
            list = list.child(album_row::<S>(p, album, lens_mut));
        }
        body = body.child(list);
    }
    body
}

/// The "New album" entry: name field plus Create, with creating/failed phases
/// (`CollectionSelector.tsx:312-314`: the first tile creates).
fn new_album<S: 'static>(
    p: &Palette,
    panel: &UploadPanel,
    phase: &ChoicePhase,
    lens_mut: fn(&mut S) -> &mut UploadPanel,
) -> El {
    let creating = matches!(phase, ChoicePhase::Creating { .. });
    let failed_name = match phase {
        ChoicePhase::Failed { name } => Some(name.clone()),
        ChoicePhase::Choosing | ChoicePhase::Creating { .. } => None,
    };
    let blank = panel.name_text().trim().is_empty();
    let mut section = col()
        .key("upload-new-album")
        .w_full()
        .gap(8.0)
        .child(
            row()
                .gap(12.0)
                .items_center()
                .child(
                    el().size(36.0, 36.0)
                        .radius(12.0)
                        .center()
                        .fill(p.fill_faint)
                        .child(icon(&icons::IMAGE_ADD, 18.0).color(p.text_muted).a11y_hidden()),
                )
                .child(text("New album").font(type_::SMALL).color(p.text)),
        )
        .child(
            text_input(panel.name_edit(), type_::BODY)
                .key("upload-album-name")
                .label("New album name")
                .single_line()
                .placeholder("Trip to the hills", p.text_faint)
                .caret(p.text, p.accent.alpha(0.25))
                .w_full()
                .h(52.0)
                .px(16.0)
                .align_y(Align::Center)
                .radius(16.0)
                .fill(p.fill_faint)
                .color(p.text)
                .border(1.0, p.divider)
                .focus_within_ring(1.0, -1.0, p.accent)
                .focusable(!creating)
                .disabled(creating)
                .on_edit(move |s: &mut S| lens_mut(s).name_edit_mut())
                .on_submit(move |s: &mut S, _tx: &mut Tx| {
                    let name = lens_mut(s).name_text().to_owned();
                    lens_mut(s).dispatch(UploadUiEvent::NewAlbumNamed { name });
                }),
        );
    if let Some(name) = failed_name {
        section = section.child(
            text(format!("Couldn't create \u{201c}{name}\u{201d}"))
                .font(type_::MINI)
                .color(p.danger),
        );
    } else if creating {
        section = section.child(
            row()
                .key("upload-creating")
                .role("status")
                .gap(8.0)
                .items_center()
                .child(dots(p.accent))
                .child(text("Creating album\u{2026}").font(type_::MINI).color(p.text_muted)),
        );
    }
    section.child(footer_button::<S>(
        p,
        "upload-album-create",
        if creating { "Creating\u{2026}" } else { "Create album" },
        FooterKind::Primary,
        !creating && !blank,
        UploadUiEvent::NewAlbumNamed {
            name: panel.name_text().to_owned(),
        },
        lens_mut,
    ))
}

fn dots(ink: Color) -> El {
    // The auth busy ring pulses three dots (`widgets.rs: spinner`); the album
    // create reuses the same pulse while the engine answers.
    static STOPS: [(f32, f32); 3] = [(0.0, 0.25), (0.5, 1.0), (1.0, 0.25)];
    let mut dots = row().role("progressbar").label("Loading").gap(5.0).items_center();
    for i in 0..3 {
        dots = dots.child(
            el().size(6.0, 6.0)
                .radius(3.0)
                .fill(ink)
                .a11y_hidden()
                .cycle(rune::Cycle {
                    period: 1.2,
                    phase: i as f32 / 3.0,
                    stops: &STOPS,
                    still: 0.6,
                    fps: rune::Cycle::DISPLAY_RATE,
                }),
        );
    }
    dots
}

fn album_row<S: 'static>(p: &Palette, album: &AlbumOption, lens_mut: fn(&mut S) -> &mut UploadPanel) -> El {
    let collection = album.id;
    let count = if album.file_count == 1 {
        "1 item".to_string()
    } else {
        format!("{n} items", n = album.file_count)
    };
    el().key(format!("upload-album-{id}", id = album.id))
        .role("button")
        .label(format!("Upload to {name}", name = album.name))
        .focusable(true)
        .press_on_return()
        .on_press(move |s: &mut S| {
            lens_mut(s).dispatch(UploadUiEvent::CollectionChosen { collection });
        })
        .w_full()
        .min_h(60.0)
        .py(8.0)
        .px(4.0)
        .radius(radius::TILE)
        .hover_fill(p.fill_faint)
        .focus_ring(1.0, 2.0, p.accent)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_center()
                .child(
                    el().size(36.0, 36.0)
                        .radius(12.0)
                        .center()
                        .fill(p.fill_faint)
                        .child(icon(&icons::ALBUMS, 18.0).color(p.text_muted).a11y_hidden()),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(album.name.clone()).font(type_::SMALL).color(p.text).truncate())
                        .child(text(count).font(type_::MINI).color(p.text_muted)),
                ),
        )
}
