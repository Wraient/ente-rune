//! Live overview → album route. The service owns reads and writes. The desktop
//! supplies engine identities, the gallery tile pipeline and Rune scroll offsets.
use std::{cell::Cell, rc::Rc};

use crate::{Section, State, trash_link};
use ente_feature_albums::{
    machine::AlbumsState,
    page::{AlbumPageEvent, AlbumPageState as Page, Header, Window},
    page_menu::{self, Input, MenuEvent, MenuState},
    page_service::{HiddenAccess, PageService, PageServiceEffect as Effect},
    page_view::{self, PageHost},
};
use ente_feature_gallery::{Gallery, budget::target_px, machine::GalleryEvent};
use ente_feature_hidden::{HiddenAlbum, HiddenBody, HiddenGateState, HiddenItem, view as hidden_view};
use ente_sync::{
    AlbumSection, AlbumSort, CollectionKind, Command, EngineHandle, Event, MutateFailure, MutateReply, MutateRequest,
    QueryOwner, QueryRequest, Share,
};
use ente_ui::{
    GridThumbnails,
    tokens::{Palette, Width, type_},
};
use rune::{El, Pixels, ScrollSource, Tx, col, row, text};

const VIEWPORT: &str = "album-page-viewport";

// One local window is mounted at a time. First layout (including restoration)
// cannot turn into an automatic seek. Only crossing a window edge can do that.
#[derive(Default)]
enum ScrollState {
    #[default]
    Mounting,
    Tracking {
        first: usize,
    },
    Prepending {
        anchor: usize,
    },
}

enum ScrollEvent {
    Reset,
    Visible {
        first: usize,
        end: usize,
        offset: usize,
        len: usize,
        count: u64,
    },
}

enum ScrollEffect {
    Seek(usize),
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn step(state: &mut ScrollState, event: ScrollEvent) -> Vec<ScrollEffect> {
    use ScrollState as S;
    match (&*state, event) {
        (S::Mounting | S::Tracking { .. } | S::Prepending { .. }, ScrollEvent::Reset) => {
            *state = S::Mounting;
        }
        (
            S::Tracking { first: previous },
            ScrollEvent::Visible {
                first,
                end,
                offset,
                len,
                count,
            },
        ) if first > *previous && end == len && ((offset + len) as u64) < count => {
            *state = S::Mounting;
            return vec![ScrollEffect::Seek(offset + first)];
        }
        (S::Tracking { first: previous }, ScrollEvent::Visible { first: 0, offset, .. })
            if *previous > 0 && offset > 0 =>
        {
            *state = S::Prepending { anchor: offset };
            return vec![ScrollEffect::Seek(offset.saturating_sub(128))];
        }
        (S::Mounting | S::Tracking { .. } | S::Prepending { .. }, ScrollEvent::Visible { first, .. }) => {
            *state = S::Tracking { first };
        }
    }
    vec![]
}

pub(crate) struct AlbumLink {
    service: PageService,
    owner: Option<QueryOwner>,
    pub(crate) thumbs: Gallery,
    menu: MenuState,
    menu_counter: u64,
    metrics: [f32; 2],
    overview_y: Rc<Cell<f32>>,
    page_y: Rc<Cell<f32>>,
    scroll: ScrollState,
    outbox: Vec<Effect>,
}

impl AlbumLink {
    pub(crate) fn new(gallery: &Gallery) -> Self {
        Self {
            service: PageService::new(0),
            owner: None,
            // Only SectionRows and this owner's thumbnail replies enter this
            // pipeline. No second timeline, auth subscription or sync.
            thumbs: Gallery::library(gallery.model.calendar.clone()),
            menu: MenuState::Closed,
            menu_counter: 0,
            metrics: [0.0, 1.0],
            overview_y: Default::default(),
            page_y: Default::default(),
            scroll: ScrollState::Mounting,
            outbox: Vec::new(),
        }
    }

    /// Feed the existing hidden-album snapshot through the live page service.
    pub(crate) fn hidden_scene(&mut self, items: &[HiddenItem]) {
        use ente_feature_hidden::fixture::{ALBUM_TRAVEL, hidden_album_rows};
        use ente_sync::{AlbumList, QueryAnswer};
        let albums = hidden_album_rows();
        let Some(summary) = albums.iter().find(|a| a.id == ALBUM_TRAVEL).cloned() else {
            unreachable!()
        };
        let header = Header::from_summary(AlbumSection::Hidden, summary);
        let lookup = self.service.open(header, HiddenAccess::Unlocked);
        let [Effect::Query { ticket, query }] = lookup.as_slice() else {
            unreachable!()
        };
        let list = AlbumList {
            albums,
            pseudo: vec![],
            next_offset: None,
        };
        let read = self.service.answer(*ticket, query, Ok(QueryAnswer::Albums(list)));
        let [Effect::Query { ticket, query }] = read.as_slice() else {
            unreachable!()
        };
        let files = items.iter().map(|item| item.file.clone()).collect();
        self.service.answer(*ticket, query, Ok(QueryAnswer::Files(files)));
        self.thumbs = Gallery::fixture(0);
    }

    pub(crate) fn link(&mut self, engine: &EngineHandle) {
        self.retire();
        self.service.link_engine(engine.worker_generation());
        self.owner = Some(engine.query_owner());
        self.thumbs.link_engine(engine.clone());
    }

    pub(crate) fn retire(&mut self) {
        self.service.retire();
        self.outbox.clear();
        self.clear_grid();
        self.overview_y.set(0.0);
        self.page_y.set(0.0);
        step(&mut self.scroll, ScrollEvent::Reset);
        page_menu::step(&mut self.menu, MenuEvent::Retire);
    }

    fn clear_grid(&mut self) {
        if self.thumbs.model.tiles.window.is_empty() {
            return;
        }
        self.thumbs.handle(
            GalleryEvent::SectionRows {
                ids: vec![],
                target_px: self.thumbs.model.tiles.target_px,
            },
            None,
        );
    }

    fn window(&self) -> Option<&Window> {
        match self.page() {
            Page::Ready(w) | Page::Changing { window: w, .. } => Some(w),
            _ => None,
        }
    }

    pub(super) fn seek(&mut self, offset: usize, y: f32) {
        let effects = self.service.seek(offset);
        if !effects.is_empty() {
            self.clear_grid();
            self.page_y.set(y);
            self.outbox.extend(effects);
        }
    }
}

impl GridThumbnails for AlbumLink {
    fn tile_pixels(&self, id: i64) -> Option<&Pixels> {
        self.window()?;
        self.thumbs.model.tiles.get(&id).map(|t| &t.pixels)
    }

    fn show_tiles(&mut self, mut ids: Vec<i64>, tile: f32, scale: f32) -> bool {
        if let Page::Ready(w) = self.service.page()
            && let Some(first) = ids.first().and_then(|id| w.tiles.iter().position(|t| t.id == *id))
        {
            let event = ScrollEvent::Visible {
                first,
                end: first + ids.len(),
                offset: w.offset,
                len: w.tiles.len(),
                count: w.header.file_count,
            };
            if let Some(ScrollEffect::Seek(offset)) = step(&mut self.scroll, event).pop() {
                self.seek(offset, 0.0);
                return true;
            }
        }
        let Some(window) = self.window() else { return false };
        if let Some(cover) = window.header.cover_file_id
            && !ids.contains(&cover)
        {
            ids.insert(0, cover);
        }
        self.thumbs.handle(
            GalleryEvent::SectionRows {
                ids,
                target_px: target_px(tile, scale),
            },
            None,
        )
    }
}

impl PageHost for AlbumLink {
    fn page(&self) -> &Page {
        self.service.page()
    }

    fn back(&mut self) {
        self.outbox.extend(self.service.back());
    }

    fn retry(&mut self) {
        self.outbox.extend(self.service.retry());
    }

    fn metrics(&self) -> [f32; 2] {
        self.metrics
    }

    fn resize(&mut self, metrics: [f32; 2]) -> bool {
        std::mem::replace(&mut self.metrics, metrics) != metrics
    }

    fn controls(&self, p: &Palette) -> Option<El> {
        page_menu::view(&self.window()?.header, self.menu, p, menu_input)
    }

    fn viewport(&self, content: El, p: &Palette) -> El {
        let y = self.page_y.clone();
        let content = content.on_scroll_offset(move |pos| {
            if matches!(
                pos.source,
                ScrollSource::Direct | ScrollSource::Momentum | ScrollSource::Programmatic
            ) {
                y.set(pos.offset[1].clamp(0.0, pos.max[1]));
            }
        });
        let Some(w) = self.window() else { return content };
        let next = w.offset + w.tiles.len();
        // An engine byte cap can end a page before it fills even one viewport.
        // Use the actual returned extent, never a nominal 256-item stride.
        if w.offset == 0 && next as u64 >= w.header.file_count {
            return content;
        }
        let mut nav = row().w_full().h(40.0).gap(16.0).items_center().px(24.0);
        let button = |key: &'static str, label: &'static str, offset| {
            text(label)
                .font(type_::SMALL)
                .color(p.accent)
                .key(key)
                .role("button")
                .focusable(true)
                .press_on_return()
                .on_press(move |s: &mut State| {
                    step(&mut s.album.scroll, ScrollEvent::Reset);
                    s.album.seek(offset, 0.0);
                })
        };
        if w.offset > 0 {
            nav = nav.child(button("album-previous", "Previous", w.offset.saturating_sub(256)));
        }
        nav = nav.child(
            text(format!("{}–{} of {}", w.offset + 1, next, w.header.file_count))
                .font(type_::SMALL)
                .color(p.text_muted),
        );
        if (next as u64) < w.header.file_count {
            nav = nav.child(button("album-next", "Next", next));
        }
        col().grow(1.0).min_h(0.0).w_full().child(content).child(nav)
    }
}

// web/apps/photos/src/components/gallery/sections/albums/AlbumsSection.tsx:353-421 @82415edd.
pub(crate) fn view(s: &State, p: &Palette, width: Width) -> El {
    let calendar = &s.gallery.model.calendar;
    let hidden = hidden_open(s);
    let page = page_view::view(
        &s.album,
        p,
        width,
        |s: &State| &s.album,
        |s| &mut s.album,
        |us| calendar.label(calendar.day(us)),
        hidden.then_some(hidden_photo),
    )
    .unwrap_or_else(|| crate::album_page_scenes::view(s, p, width));
    if !hidden {
        return page;
    }
    let mut root = col().grow(1.0).min_h(0.0).w_full();
    if !s.hidden.selection.is_empty() {
        root = root.child(hidden_view::selection_bar(&s.hidden, p, |s: &mut State| &mut s.hidden));
    }
    root = root.child(page);
    if let Some(dialog) = hidden_view::ops_dialog(&s.hidden, p, |s: &mut State| &mut s.hidden) {
        root = root.child(dialog);
    }
    root
}

fn hidden_photo(s: &State, id: i64, size: f32, p: &Palette) -> El {
    let Some(item) = s.hidden.body.items().iter().find(|item| item.file.id == id) else {
        return rune::el();
    };
    hidden_view::tile(&s.hidden, p, item, s.album.tile_pixels(id), size, |s: &mut State| {
        &mut s.hidden
    })
}

// 82415edd web/apps/photos/src/components/gallery/sections/albums/use-album-actions.ts:53-64
// and gallery/helpers.ts:36-55 check elapsed time only on entry from outside Hidden.
fn access(s: &State) -> HiddenAccess {
    if s.section == Section::Hidden && matches!(s.hidden.gate, HiddenGateState::Unlocked { .. }) {
        HiddenAccess::Unlocked
    } else {
        HiddenAccess::Locked
    }
}

pub(crate) fn hidden_open(s: &State) -> bool {
    access(s) == HiddenAccess::Unlocked && s.album.service.hidden_open()
}

pub(crate) fn open_hidden(s: &mut State, album: HiddenAlbum) {
    if access(s) == HiddenAccess::Locked {
        return;
    }
    let header = Header {
        id: album.id,
        name: album.name.clone(),
        file_count: album.file_count,
        cover_file_id: album.cover,
        section: AlbumSection::Hidden,
        kind: CollectionKind::Album,
        share: Share::Owned,
        sort_by: AlbumSort::Date,
    };
    s.hidden.set_body(HiddenBody::Album { album, items: vec![] });
    if let Some(waker) = &s.waker {
        s.album.thumbs.start(waker);
    }
    let effects = s.album.service.open(header, access(s));
    run(s, effects);
}

fn retire_hidden(s: &mut State) {
    s.album.retire();
    s.hidden.set_body(HiddenBody::Loading);
    if let ente_feature_hidden::HiddenOpsState::ChoosingDestination { selector, .. } = s.hidden.ops {
        s.hidden
            .push_ops(ente_feature_hidden::HiddenOpsEvent::DestinationCancelled { selector });
    }
    if access(s) == HiddenAccess::Unlocked {
        crate::hidden_load::start_overview(s);
    }
}

fn fence(s: &mut State) -> bool {
    if access(s) == HiddenAccess::Locked && s.album.service.hidden_open() {
        retire_hidden(s);
        return true;
    }
    false
}

pub(crate) fn overview(s: &State, p: &Palette, width: Width) -> El {
    let y = s.album.overview_y.clone();
    ente_feature_albums::view::view_with_scroll(
        &s.albums,
        p,
        |s: &State| &s.albums,
        |s| &mut s.albums,
        width,
        move |pos| y.set(pos.offset[1].max(0.0)),
    )
}

pub(crate) fn settled(s: &State) -> bool {
    match s.album.page() {
        Page::Closed => s.albums.settled(),
        Page::Failed { .. } => true,
        Page::Ready(_) => s.album.thumbs.model.loading() == 0,
        Page::Changing { .. } | Page::ChangingAfterSync { .. } | Page::Resolving { .. } | Page::Loading { .. } => false,
    }
}

pub(crate) fn owns(s: &State, event: &Event) -> bool {
    match event {
        Event::QueryAnswer { owner, .. } => Some(*owner) == s.album.owner,
        Event::ThumbnailReady { owner, .. }
        | Event::ThumbnailFailed { owner, .. }
        | Event::ThumbnailsOverloaded { owner, .. } => Some(*owner) == s.album.thumbs.thumb_owner(),
        _ => false,
    }
}

pub(crate) fn answer(s: &mut State, event: Event, now: f64, tx: &mut Tx) -> bool {
    if fence(s) {
        return true;
    }
    let Event::QueryAnswer {
        ticket, query, result, ..
    } = event
    else {
        s.album.thumbs.model.now = now;
        return s.album.thumbs.handle(GalleryEvent::Engine(event), Some(tx));
    };
    query_answer(s, ticket, &query, result, tx)
}

fn query_answer(
    s: &mut State,
    ticket: ente_sync::QueryTicket,
    query: &ente_sync::Query,
    result: Result<ente_sync::QueryAnswer, ente_sync::QueryFailure>,
    tx: &mut Tx,
) -> bool {
    let before = std::mem::discriminant(s.album.page());
    // Preserve only the same bounded window that the service accepts. A stale
    // answer cannot replace the Hidden selection's source memberships.
    let members = match &result {
        Ok(ente_sync::QueryAnswer::Files(files)) if hidden_open(s) => Some(files.clone()),
        _ => None,
    };
    let effects = s.album.service.answer(ticket, query, result);
    let changed = before != std::mem::discriminant(s.album.page());
    if changed && matches!(s.album.page(), Page::Ready(_)) {
        if let Some(files) = members
            && let HiddenBody::Album { album, items } = &mut s.hidden.body
        {
            *items = files
                .into_iter()
                .map(|file| HiddenItem {
                    file,
                    collection_id: album.id,
                })
                .collect();
        }
        // Rune clamps to the new content height, including after a shrinking sync.
        let calendar = &s.gallery.model.calendar;
        if let ScrollState::Prepending { anchor } = s.album.scroll
            && let Some(w) = s.album.window()
            && let Some(row) =
                page_view::anchor_row(w, s.album.metrics[0], anchor, |us| calendar.label(calendar.day(us)))
        {
            tx.scroll_key_to(row, 0.0);
        } else {
            tx.scroll_to_instant(VIEWPORT, 0.0, s.album.page_y.get());
        }
    }
    run(s, effects) || changed
}

pub(crate) fn synced(s: &mut State) -> bool {
    if matches!(s.album.page(), Page::Closed) {
        return false;
    }
    let effects = refresh(s);
    run(s, effects);
    true
}

fn refresh(s: &mut State) -> Vec<Effect> {
    // Never reuse pixels or allow an old AlbumFiles reply to publish after
    // membership changed.
    if let HiddenBody::Album { items, .. } = &mut s.hidden.body
        && s.album.service.hidden_open()
    {
        items.clear();
        s.hidden.clear_selection();
    }
    s.album.clear_grid();
    s.album.outbox.clear();
    step(&mut s.album.scroll, ScrollEvent::Reset);
    if matches!(s.album.menu, MenuState::Open) {
        page_menu::step(&mut s.album.menu, MenuEvent::Retire);
    }
    s.album.service.replica_synced(access(s))
}

pub(crate) fn tick(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = fence(s) | s.album.thumbs.poll(now, tx);
    if access(s) == HiddenAccess::Unlocked {
        if !s.album.service.hidden_open() && !matches!(s.album.page(), Page::Closed) {
            s.album.retire();
            changed = true;
        }
        while s.albums.take_open_album().is_some() {}
        let effects = std::mem::take(&mut s.album.outbox);
        return changed | run(s, effects);
    }
    if s.section != Section::Albums {
        if !matches!(s.album.page(), Page::Closed) || !s.album.outbox.is_empty() {
            s.album.retire();
        }
        while s.albums.take_open_album().is_some() {}
        return changed;
    }
    while let Some(id) = s.albums.take_open_album() {
        let AlbumsState::Ready(data) = s.albums.state() else {
            continue;
        };
        let Some(entry) = data.albums.iter().find(|entry| entry.id == id) else {
            continue;
        };
        // The overview projects only the fields shown while resolving. Role,
        // kind and order come from the fresh summary before any file or action.
        let header = Header {
            id,
            name: entry.name.clone(),
            file_count: entry.file_count,
            cover_file_id: entry.cover_file_id,
            section: AlbumSection::Normal,
            kind: CollectionKind::Album,
            share: Share::Owned,
            sort_by: AlbumSort::Date,
        };
        if let Some(waker) = &s.waker {
            s.album.thumbs.start(waker);
        }
        let effects = s.album.service.open(header, HiddenAccess::Locked);
        changed |= run(s, effects);
    }
    let effects = std::mem::take(&mut s.album.outbox);
    for effect in &effects {
        if matches!(effect, Effect::Return(_) | Effect::Retired) {
            tx.scroll_to_instant(ente_feature_albums::view::VIEWPORT, 0.0, s.album.overview_y.get());
        }
    }
    changed | run(s, effects)
}

fn run(s: &mut State, effects: Vec<Effect>) -> bool {
    let changed = !effects.is_empty();
    for effect in effects {
        match effect {
            Effect::Query { ticket, query } => {
                let sent = s.engine().zip(s.album.owner).is_some_and(|(engine, owner)| {
                    engine
                        .send(Command::Query(QueryRequest { owner, ticket, query }))
                        .is_ok()
                });
                if !sent {
                    s.album.service.refused(ticket);
                }
            }
            Effect::Return(AlbumSection::Hidden)
            | Effect::RefreshAfterChange {
                from: AlbumSection::Hidden,
                ..
            } => retire_hidden(s),
            Effect::Retired if s.section == Section::Hidden => retire_hidden(s),
            Effect::Retired | Effect::Return(_) => s.album.retire(),
            // CollectionHeader.tsx:486-503 and album-files.ts:149-184 @82415edd.
            Effect::RefreshAfterChange { .. } => {
                s.album.retire();
                s.section = Section::Photos;
            }
            Effect::ShowError(_) => {} // MenuEvent::Changed owns the alert.
            Effect::Write(request) => {
                let MutateRequest::SetCollectionVisibility { collection, .. } = request else {
                    unreachable!()
                };
                let target = trash_link::MutateTarget::Album {
                    collection,
                    menu_attempt: s.album.menu_counter,
                };
                trash_link::submit(s, target, request);
            }
        }
    }
    changed
}

fn menu_input(s: &mut State, input: Input, tx: &mut Tx) {
    let album = &mut s.album;
    let header = match album.service.page() {
        Page::Ready(w) => &w.header,
        Page::Changing { window, .. } if matches!(input, Input::Close) => &window.header,
        _ => return,
    };
    let change = page_menu::input(
        &mut album.menu,
        header,
        input,
        || {
            album.menu_counter += 1;
            album.menu_counter
        },
        tx,
    );
    if let Some(AlbumPageEvent::Change(target, attempt)) = change {
        let effects = album.service.change(target);
        if effects.is_empty() {
            page_menu::step(
                &mut album.menu,
                MenuEvent::Changed(attempt, Err(MutateFailure::Transient)),
            );
        }
        run(s, effects);
    }
}

pub(crate) fn reply(s: &mut State, collection: i64, menu_attempt: u64, reply: MutateReply) -> bool {
    // The runner already reconciles success. An interrupted PUT may also have
    // committed, even after Back. CollectionHeader.tsx:266-280 @82415edd.
    if matches!(reply, MutateReply::Failed { .. })
        && let Some(engine) = s.engine()
    {
        let _ = engine.send(Command::Sync {
            generation: s.gallery.model.tiles.generation(),
        });
    }
    if fence(s) || (s.section != Section::Albums && !hidden_open(s)) {
        s.album.retire();
        return false;
    }
    let result = match reply {
        MutateReply::CollectionVisibilitySet { collection: id, .. } if collection == id => Ok(()),
        MutateReply::Failed { reason, .. } => Err(reason),
        _ => Err(MutateFailure::Transient),
    };
    let effects = s.album.service.changed(reply.attempt(), result);
    let menu = page_menu::step(&mut s.album.menu, MenuEvent::Changed(menu_attempt, result));
    run(s, effects) || !menu.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoring_a_short_window_cannot_ping_pong_between_queries() {
        let mut scroll = ScrollState::Mounting;
        let visible = |first, end| ScrollEvent::Visible {
            first,
            end,
            offset: 240,
            len: 33,
            count: 400,
        };
        for _ in 0..1000 {
            assert!(step(&mut scroll, visible(0, 33)).is_empty());
        }
        assert!(matches!(
            step(&mut scroll, visible(15, 33)).as_slice(),
            [ScrollEffect::Seek(255)]
        ));
        assert!(step(&mut scroll, visible(5, 20)).is_empty());
        assert!(matches!(
            step(&mut scroll, visible(0, 15)).as_slice(),
            [ScrollEffect::Seek(112)]
        ));
        assert!(matches!(scroll, ScrollState::Prepending { anchor: 240 }));
        for _ in 0..1000 {
            assert!(step(&mut scroll, visible(0, 15)).is_empty());
        }
    }

    // A deterministic replica. The live service and Rune viewport
    // run normally, with only the query responses supplied by this fixture.
    fn page(s: &mut State, tx: &mut Tx, count: u64, lookup: Vec<Effect>) {
        use ente_sync::{AlbumList, AlbumSummary, QueryAnswer};
        let summary = AlbumSummary {
            id: 42,
            kind: CollectionKind::Album,
            name: "Album".into(),
            owner_id: 7,
            share: Share::Owned,
            file_count: count,
            cover: Some(1),
            latest_file: Some(1),
            updation_time: 1,
            archived: false,
            pinned: false,
            sharee_pinned: false,
            asc: false,
            sort_by: AlbumSort::FileName,
        };
        let service = &mut s.album.service;
        let lookup = if lookup.is_empty() {
            service.open(
                Header::from_summary(AlbumSection::Normal, summary.clone()),
                HiddenAccess::Locked,
            )
        } else {
            lookup
        };
        let [Effect::Query { ticket, query }] = lookup.as_slice() else {
            panic!("missing lookup")
        };
        let result = QueryAnswer::Albums(AlbumList {
            albums: vec![summary],
            pseudo: vec![],
            next_offset: None,
        });
        let read = service.answer(*ticket, query, Ok(result));
        let [Effect::Query { ticket, query }] = read.as_slice() else {
            panic!("missing read")
        };
        let files = (1..=count as i64)
            .map(|id| ente_store::File {
                id,
                owner_id: 7,
                title: format!("{id}"),
                creation_time: 1,
                kind: "image".into(),
                width: None,
                height: None,
                visibility: "visible".into(),
            })
            .collect();
        query_answer(s, *ticket, query, Ok(QueryAnswer::Files(files)), tx);
    }

    #[test]
    fn sync_restores_the_viewport_and_clamps_to_a_shorter_album() {
        let mut rt = crate::shell_tests::runtime();
        rt.update(|s, tx| {
            s.section = Section::Albums;
            page(s, tx, 150, vec![]);
        });
        for _ in 0..4 {
            rt.frame(0.016);
        }
        rt.update(|_, tx| tx.scroll_to_instant(VIEWPORT, 0.0, 1500.0));
        for _ in 0..4 {
            rt.frame(0.016);
        }
        let visible = rt.state.album.thumbs.model.tiles.window.clone();
        assert!(visible.contains(&1), "offscreen cover stays admitted");
        assert!(!visible.contains(&2), "first row scrolled away");
        for count in [150, 8] {
            let mut lookup = vec![];
            rt.update(|s, _| lookup = refresh(s));
            rt.frame(0.016);
            assert!(rt.find("album-page-loading").is_some());
            rt.update(|s, tx| page(s, tx, count, lookup));
            for _ in 0..4 {
                rt.frame(0.016);
            }
            if count == 150 {
                assert_eq!(rt.state.album.thumbs.model.tiles.window, visible);
            } else {
                assert!(rt.find("album-photo-8").is_some());
                assert!(rt.find("album-photo-1").is_some());
            }
        }
    }
}
