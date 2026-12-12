//! Offline AP1 fixtures only. No engine, live routing or subscription to the overview.
use crate::{Scene, Section, State};
use ente_feature_albums::{
    Albums,
    page::{self, AlbumPageEvent as Event, AlbumPageState, Header, Tile},
    page_view::{self, PageHost},
};
use ente_media::synthetic;
use ente_sync::{AlbumSection, AlbumSort, CollectionKind, QueryFailure, QueryTicket, Share};
use ente_ui::{
    GridThumbnails,
    tokens::{Palette, Width},
};
use rune::{El, Pixels};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Fixture {
    page: AlbumPageState,
    metrics: [f32; 2],
    pixels: HashMap<i64, Pixels>,
}

pub(crate) fn scenes() -> [Scene; 5] {
    [
        ("album-page", |s| open(s, Sample::Date)),
        ("album-page-filename", |s| open(s, Sample::Filename)),
        ("album-page-loading", |s| open(s, Sample::Loading)),
        ("album-page-empty", |s| open(s, Sample::Empty)),
        ("album-page-failed", |s| open(s, Sample::Failed)),
    ]
}

/// The overview is unmounted in these scenes, so it cannot report a measured grid.
/// The page's synthetic textures are ready before the first layout.
pub(crate) fn settled(s: &State) -> bool {
    s.section == Section::Albums
        && !matches!(s.album_page_fixture.page, AlbumPageState::Closed)
        && s.album_page_fixture.metrics[0] > 0.0
}

pub(crate) fn view(s: &State, p: &Palette, width: Width) -> El {
    let calendar = &s.gallery.model.calendar;
    page_view::view(
        &s.album_page_fixture,
        p,
        width,
        |s: &State| &s.album_page_fixture,
        |s| &mut s.album_page_fixture,
        |us| calendar.label(calendar.day(us)),
    )
    .unwrap_or_else(|| ente_feature_albums::view::view(&s.albums, p, |s: &State| &s.albums, |s| &mut s.albums, width))
}

#[derive(Clone, Copy)]
enum Sample {
    Date,
    Filename,
    Loading,
    Empty,
    Failed,
}

fn open(s: &mut State, sample: Sample) {
    s.section = Section::Albums;
    s.albums = Albums::fixture_mixed();
    let f = &mut s.album_page_fixture;
    let count = if matches!(sample, Sample::Empty) { 0 } else { 24 };
    let sort_by = if matches!(sample, Sample::Filename) {
        AlbumSort::FileName
    } else {
        AlbumSort::Date
    };
    let header = summary(count, sort_by);
    let ticket = QueryTicket {
        generation: 1,
        attempt: 1,
    };
    page::step(&mut f.page, Event::Open(header, ticket));
    // Prepare the fixed 24-image (6 MiB) sample before any view or input callback.
    if count > 0 {
        f.pixels = (1..=24).map(|id| (id, pixels(id))).collect();
    }
    let answer = match sample {
        Sample::Loading => return,
        Sample::Empty => Ok(Vec::new().into_boxed_slice()),
        Sample::Failed => Err(QueryFailure::Store),
        Sample::Date | Sample::Filename => Ok(tiles(sort_by)),
    };
    page::step(&mut f.page, Event::Loaded(ticket, answer));
}

fn summary(count: u64, sort_by: AlbumSort) -> Header {
    Header {
        id: 5,
        section: AlbumSection::Normal,
        kind: CollectionKind::Album,
        share: Share::Owned,
        name: "Family trip".into(),
        file_count: count,
        cover_file_id: (count > 0).then_some(7),
        sort_by,
    }
}

fn tiles(sort: AlbumSort) -> Box<[Tile]> {
    (0..24)
        .map(|i| {
            let index = if sort == AlbumSort::FileName { (i * 7) % 24 } else { i };
            Tile {
                id: index + 1,
                creation_time: 1_764_590_400_000_000 - (index / 8) * 86_400_000_000,
            }
        })
        .collect()
}

fn pixels(id: i64) -> Pixels {
    let rgb = synthetic::rgb(id as u64);
    let rgba = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|c| [c[0], c[1], c[2], 255])
        .collect();
    let out = Pixels::new();
    out.set(synthetic::SIDE, synthetic::SIDE, rgba);
    out
}

impl GridThumbnails for Fixture {
    fn show_tiles(&mut self, _: Vec<i64>, _: f32, _: f32) -> bool {
        false
    }
    fn tile_pixels(&self, id: i64) -> Option<&Pixels> {
        self.pixels.get(&id)
    }
}

impl PageHost for Fixture {
    fn page(&self) -> &AlbumPageState {
        &self.page
    }
    fn back(&mut self) {
        page::step(&mut self.page, Event::Back);
        self.pixels.clear();
    }
    fn retry(&mut self) {
        let lookup = QueryTicket {
            generation: 1,
            attempt: 2,
        };
        let read = QueryTicket {
            generation: 1,
            attempt: 3,
        };
        page::step(&mut self.page, Event::Retry(lookup));
        page::step(
            &mut self.page,
            Event::Resolved(lookup, Ok(summary(24, AlbumSort::Date)), read),
        );
        page::step(&mut self.page, Event::Loaded(read, Ok(tiles(AlbumSort::Date))));
    }
    fn metrics(&self) -> [f32; 2] {
        self.metrics
    }
    fn resize(&mut self, metrics: [f32; 2]) -> bool {
        std::mem::replace(&mut self.metrics, metrics) != metrics
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_opens_the_window_and_back_restores_the_overview() {
        let mut rt = crate::shell_tests::runtime();
        rt.update(|s, _| open(s, Sample::Failed));
        let settle = |rt: &mut rune::Runtime<State>| {
            for _ in 0..4 {
                rt.frame(1.0 / 60.0);
            }
        };
        let press = |rt: &mut rune::Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            settle(rt);
        };
        settle(&mut rt);
        assert!(settled(&rt.state));
        press(&mut rt, "album-page-retry");
        assert!(rt.find("album-photo-1").is_some());
        assert!(rt.find("album-photo-24").is_none());
        press(&mut rt, "album-page-back");
        assert!(rt.find(ente_feature_albums::view::VIEWPORT).is_some());
        assert!(rt.find("album-page-header").is_none());
    }
}
