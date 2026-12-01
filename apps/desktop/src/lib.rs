//! Ente Photos desktop app: the window shell (navigation rail, top bar, content area).
//!
//! Layout follows the Electron app's `PhotosNavigationShell.tsx` (ente
//! `web/apps/photos/src/components/gallery/navigation/`): a rail on the left whose active button is
//! filled with the accent, and a top bar over the content. S0 uses a compact 56pt rail and 60pt top
//! bar instead of the web app's 72/76pt (docs/parity/ledger.md).

#![forbid(unsafe_code)]

use ente_ui::tokens::{Palette, radius, space, type_};
use rune::{AppSpec, Current, Cx, El, col, el, row, text};

/// A top-level destination on the navigation rail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Photos,
    Albums,
    Settings,
}

impl Section {
    fn key(self) -> &'static str {
        match self {
            Section::Photos => "rail-photos",
            Section::Albums => "rail-albums",
            Section::Settings => "rail-settings",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Section::Photos => "Photos",
            Section::Albums => "Albums",
            Section::Settings => "Settings",
        }
    }
}

#[derive(Debug, Default)]
pub struct State {
    pub section: Section,
}

pub fn spec() -> AppSpec<State> {
    AppSpec {
        // `--snap <png> --scene <name>`; `--theme light|dark` picks the appearance.
        scenes: &[
            ("shell", |s| s.section = Section::Photos),
            ("albums", |s| s.section = Section::Albums),
            ("settings", |s| s.section = Section::Settings),
        ],
        ..AppSpec::new("Ente Photos", space::WINDOW, State::default, view)
    }
}

pub fn run() {
    rune::run(spec());
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let p = Palette::for_dark(cx.system_dark());
    row().w_full().h_full().fill(p.bg).child(rail(s, &p)).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .child(top_bar(s, &p))
            .child(el().w_full().h(1.0).fill(p.divider))
            .child(content(&p)),
    )
}

fn rail(s: &State, p: &Palette) -> El {
    let top = col()
        .items_center()
        .gap(space::RAIL_GAP)
        .child(rail_button(Section::Photos, s, p))
        .child(rail_button(Section::Albums, s, p));
    col()
        .key("rail")
        .role("navigation")
        .label("Sections")
        .w(space::RAIL_WIDTH)
        .h_full()
        .items_center()
        .justify_between()
        .py(space::GRID_PADDING)
        .fill(p.paper)
        .child(top)
        .child(rail_button(Section::Settings, s, p))
}

fn rail_button(section: Section, s: &State, p: &Palette) -> El {
    let active = s.section == section;
    let glyph = &section.title()[..1];
    let mut button = el()
        .key(section.key())
        .role("button")
        .label(section.title())
        .focusable(true)
        .size(space::RAIL_BUTTON, space::RAIL_BUTTON)
        .radius(radius::BUTTON)
        .center()
        .fill(if active { p.accent } else { p.fill_faint })
        .on_press(move |s: &mut State| s.section = section)
        .child(
            text(glyph)
                .font(type_::SMALL)
                .color(if active { p.on_accent } else { p.text_muted }),
        );
    if active {
        button = button.current(Current::Page);
    }
    button
}

fn top_bar(s: &State, p: &Palette) -> El {
    row()
        .key("top-bar")
        .w_full()
        .h(space::TOP_BAR)
        .items_center()
        .px(space::GRID_PADDING)
        .child(text(s.section.title()).font(type_::H5).color(p.text))
}

fn content(p: &Palette) -> El {
    col().key("content").grow(1.0).min_h(0.0).w_full().center().child(
        text("Your library will appear here")
            .font(type_::BODY)
            .color(p.text_faint),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn pressing_a_rail_button_switches_section() {
        let env = Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = Runtime::new(State::default(), view, space::WINDOW, env);
        rt.frame(0.0);
        assert_eq!(rt.state.section, Section::Photos);

        let (x, y) = rt.find("rail-albums").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.section, Section::Albums);
    }
}
