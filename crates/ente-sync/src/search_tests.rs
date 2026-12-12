//! Engine search tests over the encrypted-envelope fixtures (`query_fixtures.rs`):
//! synthetic worlds, not a service. The store-level matcher pins live in
//! `ente-store`'s `store_query_tests.rs`; these pin the parser, the engine query
//! assembly order, the sync caption fill and the one-time backfill.
use super::fixtures::*;
use super::*;
use crate::search::{caption_backfill, caption_backfill_batch, parse_search_dates};
use ente_store::{FileType, SearchDate, SearchMatch};
use serde_json::json;
use std::sync::Arc;

/// 2024-03-15T12:00:00Z in epoch microseconds. Midday on the 15th keeps the same
/// local month at any real-world offset, so the month pins below are zone-safe.
const MAR_2024_NOON: i64 = 1_710_504_000_000_000;

/// Local noon on a calendar day in the system zone, in epoch microseconds. Day pins
/// (like Christmas) must be built this way: no fixed UTC instant falls on the same
/// local day at every offset from UTC−12 to UTC+14.
fn local_noon_micros(year: i16, month: i8, day: i8) -> anyhow::Result<i64> {
    Ok(jiff::civil::DateTime::new(year, month, day, 12, 0, 0, 0)?
        .to_zoned_datetime(jiff::tz::TimeZone::system())?
        .timestamp()
        .as_microsecond())
}

fn date(year: Option<u16>, month: Option<u8>, day: Option<u8>) -> SearchDate {
    SearchDate::new(year, month, day).expect("valid test date")
}

#[test]
fn parser_month_year_day_phrases() {
    assert_eq!(
        parse_search_dates("march"),
        vec![(date(None, Some(3), None), "March".to_string())]
    );
    assert_eq!(
        parse_search_dates("March 2024"),
        vec![(date(Some(2024), Some(3), None), "March 2024".to_string())]
    );
    assert_eq!(
        parse_search_dates("25 march 2024"),
        vec![(date(Some(2024), Some(3), Some(25)), "March 25, 2024".to_string())]
    );
    assert_eq!(
        parse_search_dates("march 25"),
        vec![(date(None, Some(3), Some(25)), "March 25".to_string())]
    );
    assert_eq!(
        parse_search_dates("Sept 2024"),
        vec![(date(Some(2024), Some(9), None), "September 2024".to_string())]
    );
    assert_eq!(
        parse_search_dates("march 32 2024"),
        vec![(date(Some(2024), Some(3), None), "March 2024".to_string())],
        "an out-of-range day token is not a day"
    );
    assert!(
        parse_search_dates("march april").is_empty(),
        "two month names parse to nothing"
    );
    assert!(parse_search_dates("").is_empty());
    assert!(parse_search_dates("   ").is_empty());
}

#[test]
fn parser_bare_year_and_no_zero_year() {
    assert_eq!(
        parse_search_dates("2024"),
        vec![(date(Some(2024), None, None), "2024".to_string())]
    );
    assert!(parse_search_dates("0000").is_empty(), "year zero is not a search year");
    assert!(
        parse_search_dates("24").is_empty(),
        "a bare day number is not a date phrase"
    );
}

#[test]
fn parser_holidays_match_at_a_boundary_of_the_label() {
    assert_eq!(
        parse_search_dates("christmas"),
        vec![
            (date(None, Some(12), Some(25)), "Christmas".to_string()),
            (date(None, Some(12), Some(24)), "Christmas Eve".to_string()),
        ],
        "the query is a boundary prefix of both Christmas labels (worker.ts:271-273)"
    );
    assert_eq!(
        parse_search_dates("christmas eve"),
        vec![(date(None, Some(12), Some(24)), "Christmas Eve".to_string())]
    );
    assert_eq!(
        parse_search_dates("eve"),
        vec![
            (date(None, Some(12), Some(24)), "Christmas Eve".to_string()),
            (date(None, Some(12), Some(31)), "New Year's Eve".to_string()),
        ]
    );
    assert_eq!(
        parse_search_dates("new year"),
        vec![
            (date(None, Some(1), Some(1)), "New Year".to_string()),
            (date(None, Some(12), Some(31)), "New Year's Eve".to_string()),
        ]
    );
    assert!(
        parse_search_dates("mas").is_empty(),
        "a mid-word fragment is not a holiday"
    );
    assert_eq!(
        parse_search_dates("christ"),
        vec![
            (date(None, Some(12), Some(25)), "Christmas".to_string()),
            (date(None, Some(12), Some(24)), "Christmas Eve".to_string()),
        ]
    );
}

#[test]
fn fixture_engine_suggestions_keep_official_order_and_counts() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Video edits", "album", "visible", None)?;
    world.file(
        11,
        1,
        7,
        "visible",
        metadata("Video sunset", 1, 300),
        Some(json!({"caption": "beach"})),
        None,
    )?;
    world.file(12, 1, 7, "visible", metadata("Video sunrise", 1, 200), None, None)?;
    world.file(13, 1, 7, "visible", metadata("Mountain", 0, 100), None, None)?;
    let client = world.client(7);
    let QueryAnswer::SearchSuggestions(found) =
        run_query(&world, &client, Query::SearchSuggestions { text: "video".into() }).expect("suggestions")
    else {
        panic!("wrong answer");
    };
    let rows: Vec<(&SearchMatch, u64)> = found.suggestions.iter().map(|s| (&s.matches, s.count)).collect();
    assert_eq!(
        rows,
        [
            (&SearchMatch::Kind(FileType::Video), 2),
            (
                &SearchMatch::Album {
                    id: 1,
                    name: "Video edits".into()
                },
                3
            ),
            (&SearchMatch::Text("video".into()), 2),
        ]
    );
    assert_eq!(
        found.suggestions[0].previews.iter().map(|f| f.id).collect::<Vec<_>>(),
        [11, 12]
    );
    // A caption word finds the file through the text row and its result page.
    let QueryAnswer::SearchSuggestions(found) =
        run_query(&world, &client, Query::SearchSuggestions { text: "beach".into() }).expect("caption suggestions")
    else {
        panic!("wrong answer");
    };
    assert_eq!(found.suggestions.len(), 1);
    assert_eq!(found.suggestions[0].matches, SearchMatch::Text("beach".into()));
    let QueryAnswer::SearchResults(page) = run_query(
        &world,
        &client,
        Query::SearchResults {
            matches: SearchMatch::Text("beach".into()),
            limit: 10,
            offset: 0,
        },
    )
    .expect("caption page") else {
        panic!("wrong answer");
    };
    assert_eq!(page.files.iter().map(|f| f.id).collect::<Vec<_>>(), [11]);
    assert_eq!(page.total, 1);
    Ok(())
}

#[test]
fn fixture_engine_date_suggestions_match_local_dates() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    world.file(
        11,
        1,
        7,
        "visible",
        metadata("spring.jpg", 0, MAR_2024_NOON),
        None,
        None,
    )?;
    world.file(
        12,
        1,
        7,
        "visible",
        metadata("holiday.jpg", 0, local_noon_micros(2024, 12, 25)?),
        None,
        None,
    )?;
    let client = world.client(7);
    let QueryAnswer::SearchSuggestions(found) = run_query(
        &world,
        &client,
        Query::SearchSuggestions {
            text: "march 2024".into(),
        },
    )
    .expect("march") else {
        panic!("wrong answer");
    };
    assert!(
        found
            .suggestions
            .iter()
            .any(|s| s.matches == SearchMatch::Date(date(Some(2024), Some(3), None))
                && s.count == 1
                && s.label == "March 2024"),
        "{found:?}"
    );
    let QueryAnswer::SearchSuggestions(found) = run_query(
        &world,
        &client,
        Query::SearchSuggestions {
            text: "christmas".into(),
        },
    )
    .expect("christmas") else {
        panic!("wrong answer");
    };
    let christmas = found
        .suggestions
        .iter()
        .find(|s| s.label == "Christmas")
        .expect("a Christmas suggestion");
    assert_eq!(christmas.matches, SearchMatch::Date(date(None, Some(12), Some(25))));
    assert_eq!(christmas.previews.iter().map(|f| f.id).collect::<Vec<_>>(), [12]);
    Ok(())
}

#[test]
fn fixture_engine_hidden_caption_never_suggests() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Hidden", "defaultHidden", "hidden", None)?;
    world.file(
        11,
        1,
        7,
        "visible",
        metadata("photo.jpg", 0, 100),
        Some(json!({"caption": "secret beach"})),
        None,
    )?;
    let client = world.client(7);
    let QueryAnswer::SearchSuggestions(found) =
        run_query(&world, &client, Query::SearchSuggestions { text: "beach".into() }).expect("hidden caption")
    else {
        panic!("wrong answer");
    };
    assert!(
        found.suggestions.is_empty(),
        "a hidden file's caption must not leak: {found:?}"
    );
    Ok(())
}

#[test]
fn fixture_sync_fill_extracts_caption_from_the_envelope() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    world.file(
        11,
        1,
        7,
        "visible",
        metadata("photo.jpg", 0, 100),
        Some(json!({"caption": "beach day"})),
        None,
    )?;
    let remote: ente_collections::client::File = serde_json::from_str(&world.file_json[&11])?;
    let key = world.collection_key(1);
    let mut skipped = Vec::new();
    let (changes, captions) = crate::replica::file_changes_with_captions(vec![remote], &key, 7, &mut skipped)?;
    assert!(skipped.is_empty());
    assert_eq!(changes.len(), 1);
    assert_eq!(captions, vec![(11, Some("beach day".to_string()))]);
    Ok(())
}

#[test]
fn fixture_caption_backfill_is_bounded_resumable_and_runs_once() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Trip", "album", "visible", None)?;
    world.file(
        11,
        1,
        7,
        "visible",
        metadata("a.jpg", 0, 300),
        Some(json!({"caption": "first beach"})),
        None,
    )?;
    world.file(
        12,
        1,
        7,
        "visible",
        metadata("b.jpg", 0, 200),
        Some(json!({"caption": "second sunset"})),
        None,
    )?;
    world.file(13, 1, 7, "visible", metadata("c.jpg", 0, 100), None, None)?;
    // Simulate rows synced before migration 007: captions not yet filled.
    lock(&world.store).set_captions(&[(11, None), (12, None), (13, None)], None, false)?;
    let session = Arc::new(world.client(7));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let outcome: anyhow::Result<()> = runtime.block_on(async {
        // Batch of one: resumable after each committed batch.
        assert!(!caption_backfill_batch(&session, &world.store, 1).await?);
        assert_eq!(lock(&world.store).file_caption(11)?, Some("first beach".to_string()));
        assert_eq!(lock(&world.store).file_caption(12)?, None);
        assert_eq!(lock(&world.store).caption_backfill_state()?, (11, false));
        assert!(!caption_backfill_batch(&session, &world.store, 1).await?);
        assert_eq!(lock(&world.store).file_caption(12)?, Some("second sunset".to_string()));
        assert!(!caption_backfill_batch(&session, &world.store, 1).await?);
        assert_eq!(lock(&world.store).file_caption(13)?, None, "no caption in the envelope");
        assert!(
            caption_backfill_batch(&session, &world.store, 1).await?,
            "an empty batch finishes the scan"
        );
        assert_eq!(lock(&world.store).caption_backfill_state()?, (13, true));
        // Done means done: a later NULL never triggers a re-scan.
        lock(&world.store).set_captions(&[(11, None)], None, false)?;
        caption_backfill(session.clone(), world.store.clone()).await?;
        assert_eq!(lock(&world.store).file_caption(11)?, None);
        Ok(())
    });
    outcome
}
