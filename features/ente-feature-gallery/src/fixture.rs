//! `--fixture N`: a deterministic synthetic library for snapshots and benches. No network, no
//! credentials; thumbnails come from `ente_media::synthetic` by item id.

use jiff::civil::Date;
use jiff::{Span, Timestamp, tz::TimeZone};

use crate::FileKind;
use crate::Gallery;
use crate::Item;
use crate::dates::Calendar;
use crate::machine::{Model, Source};
use crate::scrubber::ScrollLive;
use crate::services::Services;
use ente_media::synthetic::mix;

/// The fixed "now" of fixture runs, so labels ("Today", year suffixes) never drift.
pub fn calendar() -> Calendar {
    let now: Timestamp = "2026-12-01T12:00:00Z".parse().unwrap_or(Timestamp::UNIX_EPOCH);
    Calendar::new(TimeZone::UTC, now)
}

/// Days covered: ten years back from today.
const DAYS: i64 = 3653;

/// `n` items spread over ten years, newest first, clustered like a camera roll: most days empty,
/// some with a photo or two, a few bursts (trips, events).
pub fn library(n: usize, calendar: &Calendar) -> Vec<Item> {
    let weights: Vec<u64> = (0..DAYS)
        .map(|d| match mix(d as u64 ^ 0x5eed) % 100 {
            0..45 => 0,
            45..75 => 1 + mix(d as u64) % 2,
            75..90 => 3 + mix(d as u64) % 4,
            _ => 7 + mix(d as u64) % 14,
        })
        .collect();
    let total: u64 = weights.iter().sum::<u64>().max(1);
    let today = calendar.today();
    let mut items = Vec::with_capacity(n);
    let mut before = 0u64;
    for (d, w) in weights.iter().enumerate() {
        // Items whose cumulative position falls in this day's share of the weight.
        let start = (before as u128 * n as u128 / total as u128) as usize;
        before += w;
        let end = (before as u128 * n as u128 / total as u128) as usize;
        let day: Date = today.checked_sub(Span::new().days(d as i64)).unwrap_or(today);
        for _ in start..end {
            let id = (n - items.len()) as i64;
            // The synthetic library is ordered newest first with descending ids, so the id is
            // a valid stable sort key for restoring a removed item into that order.
            items.push(Item {
                id,
                owner_id: 0,
                creation_time: id,
                day,
                kind: FileKind::Image,
            });
        }
    }
    // Rounding can leave a remainder; it lands on the oldest day.
    let oldest = items.last().map_or(today, |i| i.day);
    while items.len() < n {
        let id = (n - items.len()) as i64;
        items.push(Item {
            id,
            owner_id: 0,
            creation_time: id,
            day: oldest,
            kind: FileKind::Image,
        });
    }
    items
}

/// [`library`] with kinds cycling image, video, image, live photo: enough badges on every
/// mounted row for the `gallery-video-badges` scene without changing the plain fixture.
fn mixed_library(n: usize, calendar: &Calendar) -> Vec<Item> {
    let mut items = library(n, calendar);
    for (index, item) in items.iter_mut().enumerate() {
        item.kind = match index % 4 {
            1 => FileKind::Video,
            3 => FileKind::LivePhoto,
            _ => FileKind::Image,
        };
    }
    items
}

impl Gallery {
    /// The same deterministic library as [`Gallery::fixture`], with every fourth tile a video
    /// and every fourth a live photo, for the badge scene and tests. Existing scenes keep
    /// [`Gallery::fixture`] so their pixels (and baselines) stay unchanged.
    pub fn fixture_mixed(n: usize) -> Self {
        let calendar = calendar();
        let items = mixed_library(n, &calendar);
        Self {
            model: Model::new(Source::Fixture, calendar, items),
            scroll: ScrollLive::default(),
            services: Services::new(),
            opened: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_count_sorted_newest_first_and_deterministic() {
        let c = calendar();
        let a = library(10_000, &c);
        assert_eq!(a.len(), 10_000);
        assert!(a.windows(2).all(|w| w[0].day >= w[1].day));
        assert_eq!(a, library(10_000, &c));
        let ids: std::collections::HashSet<_> = a.iter().map(|i| i.id).collect();
        assert_eq!(ids.len(), a.len(), "ids are unique");
    }

    #[test]
    fn spans_about_ten_years_with_grouped_days() {
        let c = calendar();
        let a = library(10_000, &c);
        let span = a[0].day.until(a[a.len() - 1].day).unwrap().get_days().abs();
        assert!((3000..=3653).contains(&span), "{span} days");
        let distinct: std::collections::HashSet<_> = a.iter().map(|i| i.day).collect();
        assert!(
            distinct.len() > 1000 && distinct.len() < 3000,
            "{} days",
            distinct.len()
        );
    }

    #[test]
    fn small_libraries_work() {
        let c = calendar();
        assert!(library(0, &c).is_empty());
        assert_eq!(library(3, &c).len(), 3);
    }

    #[test]
    fn mixed_library_cycles_both_badge_kinds_on_the_same_timeline() {
        let c = calendar();
        let plain = library(12, &c);
        let mixed = mixed_library(12, &c);
        assert!(plain.iter().all(|item| item.kind == FileKind::Image));
        assert_eq!(
            mixed.iter().map(|item| item.kind).collect::<Vec<_>>(),
            [
                FileKind::Image,
                FileKind::Video,
                FileKind::Image,
                FileKind::LivePhoto,
                FileKind::Image,
                FileKind::Video,
                FileKind::Image,
                FileKind::LivePhoto,
                FileKind::Image,
                FileKind::Video,
                FileKind::Image,
                FileKind::LivePhoto,
            ]
        );
        assert!(
            mixed
                .iter()
                .map(|item| (item.id, item.day))
                .eq(plain.iter().map(|item| (item.id, item.day))),
            "mixed kinds keep the plain fixture's ids and days"
        );
    }
}
