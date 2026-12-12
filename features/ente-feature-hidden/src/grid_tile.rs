use super::*;

/// A pressable tile: press toggles selection (the checkbox mirrors `FileList.tsx:1205-1212`);
/// video and live-photo badges follow `FileList.tsx:1246-1253`.
pub(super) fn tile<S: 'static>(
    s: &HiddenScreen,
    p: &Palette,
    item: &HiddenItem,
    pixels: Option<&rune::Pixels>,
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
        .size(s.tile(), s.tile())
        .radius(radius::TILE)
        .fill(p.fill_faint);
    if let Some(pixels) = pixels {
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
