//! Standalone header fixture until AP3b mounts the menu in the live page.
use crate::{Scene, Section, State};
use ente_feature_albums::{
    Albums,
    page::Header,
    page_menu::{self, Action, Input, MenuEvent, MenuState},
};
use ente_sync::{AlbumSection, AlbumSort, CollectionKind, MutateFailure, Share};
use ente_ui::tokens::{Palette, type_};
use rune::{El, Tx, col, row, spacer, text};

fn header() -> Header {
    Header {
        id: 17,
        section: AlbumSection::Normal,
        kind: CollectionKind::Album,
        share: Share::Owned,
        sort_by: AlbumSort::Date,
        name: "Summer in Lisbon".into(),
        file_count: 0,
        cover_file_id: None,
    }
}

fn open(s: &mut State) {
    s.section = Section::Albums;
    s.albums = Albums::fixture_empty_source();
    let mut menu = MenuState::Closed;
    page_menu::step(&mut menu, MenuEvent::Open(&header()));
    s.menu_scene = Some(menu);
}

fn busy(s: &mut State) {
    open(s);
    if let Some(menu) = &mut s.menu_scene {
        page_menu::step(menu, MenuEvent::Pick(&header(), Action::Hide, 1));
    }
}

pub fn scenes() -> [Scene; 3] {
    [
        ("album-menu", open),
        ("album-menu-busy", busy),
        ("album-menu-failed", |s| {
            busy(s);
            if let Some(menu) = &mut s.menu_scene {
                page_menu::step(menu, MenuEvent::Changed(1, Err(MutateFailure::Transient)));
            }
        }),
    ]
}

fn input(s: &mut State, input: Input, tx: &mut Tx) {
    let Some(menu) = &mut s.menu_scene else { return };
    let _ = page_menu::input(menu, &header(), input, || 1, tx);
}

pub fn view(menu: MenuState, p: &Palette) -> El {
    let h = header();
    let mut bar = row()
        .w_full()
        .h(72.0)
        .px(24.0)
        .items_center()
        .child(
            col()
                .gap(2.0)
                .child(text(&h.name).font(type_::H3_GALLERY).color(p.text))
                .child(text("0 items").font(type_::SMALL_LINE).color(p.text_muted)),
        )
        .child(spacer());
    if let Some(control) = page_menu::view(&h, menu, p, input) {
        bar = bar.child(control);
    }
    col().grow(1.0).w_full().child(bar)
}
