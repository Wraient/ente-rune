use super::*;

/// A pressable tile: press toggles selection (the checkbox mirrors `FileList.tsx:1205-1212`).
/// Kind badges follow `FileList.tsx:1246-1253`; trash tiles add the `TileBottomTextOverlay`
/// (`Tiles.tsx:111-118`) with the relative delete-by label.
pub(super) fn tile<S: 'static, V: PageView>(
    s: &Screen<V>,
    prefix: &str,
    item: &V::Item,
    pixels: Option<&rune::Pixels>,
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut Screen<V>,
) -> El {
    let id = item.tile_id();
    let owner_id = item.tile_owner();
    let selected = s.selection.iter().any(|f| f.id == id);
    let selecting = selected || !s.selection.is_empty();
    let mut t = el()
        .key(format!("{prefix}-tile-{id}"))
        .role("button")
        .label(item.tile_title().to_owned())
        .focusable(true)
        .press_on_return()
        .on_press(move |s: &mut S| {
            lens_mut(s).toggle_selection(SelectionFile { id, owner_id });
        })
        .size(s.tile(), s.tile())
        .radius(radius::TILE)
        .fill(p.fill_faint);
    if let Some(thumb) = pixels {
        t = t.pixels(thumb);
    }
    if selecting {
        let mut check = el()
            .key(format!("{prefix}-check-{id}"))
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
    // The official `FileTypeIndicatorOverlay` and its white glyph (`FileList.tsx:1427-1439`): a
    // full-tile scrim with the 20 pt icon 5 pt from the bottom-right.
    if let Some(glyph) = item.tile_badge() {
        t = t.child(
            el().key(format!("{prefix}-kind-{id}"))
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
    if let Some(label) = item.tile_overlay(s.now_micros) {
        t = t.child(
            el().key(format!("{prefix}-days-{id}"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .px(6.0)
                .py(6.0)
                .justify_center()
                .items_end()
                .clip_rounded(radius::TILE)
                .linear_gradient(
                    std::f32::consts::PI,
                    [
                        (0.0, Color::TRANSPARENT),
                        (0.3, Color::TRANSPARENT),
                        (1.0, Color::BLACK.alpha(0.7)),
                    ],
                )
                .a11y_hidden()
                .child(text(label).font(type_::MINI).color(Color::WHITE)),
        );
    }
    t
}
