//! Search and caption fixture tests for the replica reads. Synthetic rows, not a service.
use super::tests::{change_with, collection, ids, titled};
use super::*;

/// 2024-03-15T12:00:00Z and 2023-01-15T12:00:00Z in epoch microseconds. Midday UTC
/// keeps the same local month and year in every time zone, so month/year pins are
/// timezone-independent without consulting the system zone in the test.
const MAR_2024_NOON: i64 = 1_710_504_000_000_000;
const JAN_2023_NOON: i64 = 1_673_784_000_000_000;

fn text_ids(db: &Store, text: &str) -> Result<Vec<i64>> {
    Ok(ids(&db.search_files(&SearchMatch::Text(text.into()), 16, 0)?.files))
}

#[test]
fn fixture_search_text_matches_at_start_or_boundary_over_title_and_caption() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "visible")))], &[], 1)?;
    db.apply_files(
        1,
        &[
            titled(10, "IMG_2024.jpg", 300),
            titled(11, "photo2024", 200),
            titled(12, "My Holiday Photo", 100),
            titled(42, "zzz", 50),
        ],
        &[],
        2,
    )?;
    db.set_captions(&[(12, Some("sunset at the beach".into()))], None, false)?;
    // After `_`, `.` boundaries and at the start; never mid-word.
    assert_eq!(text_ids(&db, "2024")?, [10]);
    assert_eq!(text_ids(&db, "jpg")?, [10]);
    assert_eq!(text_ids(&db, "photo")?, [11, 12], "start and space boundary");
    assert_eq!(text_ids(&db, "PHO")?, [11, 12], "case-insensitive");
    assert!(text_ids(&db, "graphy")?.is_empty(), "mid-word never matches");
    assert!(text_ids(&db, "oliday")?.is_empty());
    assert_eq!(
        text_ids(&db, "IMG_2024")?,
        [10],
        "an underscore in the query is literal"
    );
    // Captions match with the same rule.
    assert_eq!(text_ids(&db, "beach")?, [12]);
    assert_eq!(text_ids(&db, "sunset")?, [12]);
    assert_eq!(text_ids(&db, "sun")?, [12], "a prefix at the caption start matches");
    assert!(text_ids(&db, "each")?.is_empty());
    // An exact numeric query also matches the file id (`worker.ts:164-167`).
    assert_eq!(text_ids(&db, "42")?, [42]);
    assert!(text_ids(&db, "4")?.is_empty(), "a numeric prefix is not an id match");
    assert!(text_ids(&db, "42x")?.is_empty());
    assert!(text_ids(&db, "  ")?.is_empty(), "an empty query matches nothing");
    Ok(())
}

#[test]
fn fixture_search_text_folds_unicode_case_and_whitespace() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Événements", "album", "visible"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[
            titled(60, "École maternelle", 300),
            titled(61, "Über dem Berg", 200),
            titled(62, "Пляж у моря", 100),
            titled(63, "Photo\u{a0}sunset", 50),
        ],
        &[],
        2,
    )?;
    db.apply_files(2, &[titled(64, "fete", 400)], &[], 3)?;
    db.set_captions(&[(62, Some("Закат на Пляже".into()))], None, false)?;
    // Both query cases fold Unicode-side against the stored capitals: an exact-case
    // query must match its own stored text, not just ASCII-folded words.
    assert_eq!(text_ids(&db, "école")?, [60]);
    assert_eq!(text_ids(&db, "École")?, [60]);
    assert_eq!(text_ids(&db, "ÉCOLE")?, [60]);
    assert_eq!(text_ids(&db, "über")?, [61]);
    assert_eq!(text_ids(&db, "Über")?, [61]);
    assert_eq!(text_ids(&db, "пляж")?, [62]);
    assert_eq!(text_ids(&db, "ПЛЯЖ")?, [62]);
    assert_eq!(text_ids(&db, "закат")?, [62], "caption folding");
    assert_eq!(text_ids(&db, "пляже")?, [62], "a folded word after a space boundary");
    assert!(text_ids(&db, "cole")?.is_empty(), "mid-word still does not match");
    assert_eq!(text_ids(&db, "sunset")?, [63], "NBSP is a JS \\s boundary");
    let found = db.search_suggestions("événements", &[])?;
    assert!(
        found
            .suggestions
            .iter()
            .any(|s| matches!(&s.matches, SearchMatch::Album { id: 2, .. })),
        "album names fold the same way: {:?}",
        found.suggestions
    );
    Ok(())
}

#[test]
fn fixture_search_suggestions_drop_empty_rows_and_keep_official_order() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Video edits", "album", "visible")))], &[], 1)?;
    let mut videos = Vec::new();
    for (id, created) in [(20, 400), (21, 300), (22, 200), (23, 100)] {
        let mut change = titled(id, &format!("Video clip {id}"), created);
        change.file.as_mut().unwrap().kind = "video".into();
        videos.push(change);
    }
    db.apply_files(1, &videos, &[], 2)?;
    db.apply_files(1, &[titled(24, "Mountain", 500)], &[], 3)?;
    let found = db.search_suggestions("video", &[])?;
    assert!(!found.truncated);
    let kinds: Vec<&SearchMatch> = found.suggestions.iter().map(|s| &s.matches).collect();
    assert_eq!(
        kinds,
        [
            &SearchMatch::Kind(FileType::Video),
            &SearchMatch::Album {
                id: 1,
                name: "Video edits".into()
            },
            &SearchMatch::Text("video".into()),
        ],
        "file type, then album, then text (worker.ts:123-136)"
    );
    let kind = &found.suggestions[0];
    assert_eq!((kind.label.as_str(), kind.count), ("Video", 4));
    assert_eq!(ids(&kind.previews), [20, 21, 22], "the first three newest are previews");
    assert_eq!(found.suggestions[1].count, 5, "the album also holds the Mountain image");
    assert_eq!(found.suggestions[2].count, 4);
    // No live photos exist, so the Live photo row its label matches is dropped.
    let found = db.search_suggestions("live", &[])?;
    assert!(
        found.suggestions.is_empty(),
        "empty rows are dropped, got {:?}",
        found.suggestions
    );
    Ok(())
}

#[test]
fn fixture_search_excludes_hidden_trash_skipped_and_own_hidden_files() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Hidden", "defaultHidden", "hidden"))),
            (3, Some(collection(3, "Secret", "album", "hidden"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[
            titled(30, "shared secret falls", 600),
            titled(31, "only hidden falls", 500),
            titled(32, "trashed falls", 400),
            titled(33, "skipped falls", 300),
            titled(34, "own hidden falls", 200),
            titled(35, "archived falls", 100),
        ],
        &[],
        2,
    )?;
    // 35 is archived (its own visibility), which search keeps.
    let mut archived = change_with(35, "archived", 100);
    archived.file.as_mut().unwrap().title = "archived falls".into();
    db.apply_files(1, &[archived], &[], 3)?;
    let mut own_hidden = change_with(34, "hidden", 200);
    own_hidden.file.as_mut().unwrap().title = "own hidden falls".into();
    db.apply_files(1, &[own_hidden], &[], 4)?;
    db.apply_files(
        2,
        &[
            titled(30, "shared secret falls", 600),
            titled(31, "only hidden falls", 500),
        ],
        &[],
        5,
    )?;
    db.apply_files(3, &[titled(31, "only hidden falls", 500)], &[], 6)?;
    db.apply_files(1, &[], &[33], 7)?;
    db.apply_trash(
        &[TrashChange {
            id: 32,
            collection_id: 1,
            removed: false,
            remote_json: "{}".into(),
            file_json: Some("{}".into()),
            collection_json: Some("{}".into()),
        }],
        8,
    )?;
    for (title, expected) in [
        ("shared", Vec::new()),
        ("only", Vec::new()),
        ("trashed", Vec::new()),
        ("skipped", Vec::new()),
        ("hidden falls", Vec::new()),
    ] {
        assert_eq!(text_ids(&db, title)?, expected, "{title} must not match");
    }
    assert_eq!(text_ids(&db, "archived")?, [35], "archived files stay searchable");
    assert_eq!(
        db.search_files(
            &SearchMatch::Album {
                id: 1,
                name: "Trip".into()
            },
            16,
            0
        )?
        .total,
        1
    );
    Ok(())
}

#[test]
fn fixture_search_album_pages_use_the_uniform_order_and_skip_hidden_albums() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(
        &[
            (1, Some(collection(1, "Trip", "album", "visible"))),
            (2, Some(collection(2, "Secret beach", "album", "hidden"))),
            (3, Some(collection(3, "Old trips", "album", "archived"))),
        ],
        &[],
        1,
    )?;
    db.apply_files(
        1,
        &[titled(40, "a", 100), titled(41, "b", 300), titled(42, "c", 200)],
        &[],
        2,
    )?;
    db.apply_files(2, &[titled(43, "Secret beach", 400)], &[], 3)?;
    db.apply_files(3, &[titled(44, "Old trips", 400)], &[], 4)?;
    let first = db.search_files(
        &SearchMatch::Album {
            id: 1,
            name: "Trip".into(),
        },
        2,
        0,
    )?;
    assert_eq!(
        (ids(&first.files), first.total, first.next_offset),
        (vec![41, 42], 3, Some(2))
    );
    let rest = db.search_files(
        &SearchMatch::Album {
            id: 1,
            name: "Trip".into(),
        },
        2,
        2,
    )?;
    assert_eq!((ids(&rest.files), rest.next_offset), (vec![40], None));
    assert_eq!(
        db.search_files(
            &SearchMatch::Album {
                id: 2,
                name: "Secret beach".into()
            },
            16,
            0
        )?
        .total,
        0,
        "a hidden album has no search results"
    );
    assert_eq!(
        db.search_files(
            &SearchMatch::Album {
                id: 3,
                name: "Old trips".into()
            },
            16,
            0
        )?
        .total,
        1,
        "an archived album is suggested and browsable"
    );
    let found = db.search_suggestions("secret", &[])?;
    assert!(
        !found
            .suggestions
            .iter()
            .any(|s| matches!(s.matches, SearchMatch::Album { .. })),
        "hidden albums are never suggested: {:?}",
        found.suggestions
    );
    let found = db.search_suggestions("old", &[])?;
    assert!(
        found
            .suggestions
            .iter()
            .any(|s| matches!(&s.matches, SearchMatch::Album { id: 3, .. })),
        "archived albums are suggested: {:?}",
        found.suggestions
    );
    Ok(())
}

#[test]
fn fixture_search_date_ranges_match_local_month_and_year() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "visible")))], &[], 1)?;
    db.apply_files(
        1,
        &[
            titled(50, "march photo", MAR_2024_NOON),
            titled(51, "january photo", JAN_2023_NOON),
        ],
        &[],
        2,
    )?;
    let dated = |date: SearchDate| search_date_ids(&db, date);
    assert_eq!(dated(SearchDate::new(None, Some(3), None).unwrap())?, [50]);
    assert_eq!(dated(SearchDate::new(Some(2024), None, None).unwrap())?, [50]);
    assert_eq!(dated(SearchDate::new(Some(2023), None, None).unwrap())?, [51]);
    assert_eq!(dated(SearchDate::new(Some(2024), Some(3), None).unwrap())?, [50]);
    assert_eq!(
        dated(SearchDate::new(None, Some(12), Some(25)).unwrap())?,
        [] as [i64; 0],
        "no file falls on a Christmas local date"
    );
    assert_eq!(
        db.search_files(
            &SearchMatch::Date(SearchDate::new(Some(2024), Some(3), None).unwrap()),
            16,
            0
        )?
        .total,
        1
    );
    Ok(())
}

fn search_date_ids(db: &Store, date: SearchDate) -> Result<Vec<i64>> {
    Ok(ids(&db.search_files(&SearchMatch::Date(date), 16, 0)?.files))
}

#[test]
fn fixture_search_suggestions_truncate_at_the_cap() -> Result<()> {
    let mut db = Store::memory()?;
    let mut albums = Vec::new();
    for id in 1..=33 {
        albums.push((id, Some(collection(id, &format!("Album {id:02}"), "album", "visible"))));
    }
    db.apply_collections(&albums, &[], 1)?;
    for id in 1..=33 {
        db.apply_files(
            id,
            &[titled(100 + id, &format!("Album {id:02} photo"), id)],
            &[],
            1 + id,
        )?;
    }
    let found = db.search_suggestions("album", &[])?;
    assert_eq!(found.suggestions.len(), MAX_SEARCH_SUGGESTIONS);
    assert!(found.truncated, "33 matching albums plus the text row pass the cap");
    assert!(
        found
            .suggestions
            .iter()
            .all(|s| matches!(s.matches, SearchMatch::Album { .. }))
    );
    Ok(())
}

#[test]
fn fixture_caption_store_batches_cursor_done_and_cap() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Trip", "album", "visible")))], &[], 1)?;
    db.apply_files(
        1,
        &[titled(50, "a", 300), titled(51, "b", 200), titled(52, "c", 100)],
        &[],
        2,
    )?;
    assert_eq!(db.caption_backfill_state()?, (0, false));
    assert_eq!(db.caption_backfill_ids(0, 2)?, [50, 51]);
    db.set_captions(&[(50, Some("hello".into())), (51, None)], Some(51), false)?;
    assert_eq!(db.file_caption(50)?, Some("hello".to_string()));
    assert_eq!(db.file_caption(51)?, None);
    assert_eq!(db.caption_backfill_state()?, (51, false));
    assert_eq!(db.caption_backfill_ids(51, 2)?, [52]);
    db.set_captions(&[], Some(52), true)?;
    assert_eq!(db.caption_backfill_state()?, (52, true));
    let big = "x".repeat(5000);
    db.set_captions(&[(52, Some(big))], None, false)?;
    assert_eq!(
        db.file_caption(52)?.unwrap().len(),
        4096,
        "stored captions are byte-capped"
    );
    Ok(())
}

/// Ignored perf probe on a synthetic 100k-row library (no service): build with
/// `cargo test -p ente-store fixture_search_perf_100k -- --ignored --nocapture`.
/// Timings print to the test log; the shapes are the queries search runs.
#[test]
#[ignore = "manual 100k-row perf measurement"]
fn fixture_search_perf_100k() -> Result<()> {
    let mut db = Store::memory()?;
    db.apply_collections(&[(1, Some(collection(1, "Library", "album", "visible")))], &[], 1)?;
    let mut build = std::time::Instant::now();
    for chunk in 0..20 {
        let mut changes = Vec::with_capacity(5000);
        for i in (chunk * 5000)..((chunk + 1) * 5000) {
            let id = i + 1;
            let mut change = titled(
                id,
                &format!("IMG_{i:06}.jpg"),
                1_600_000_000_000_000 + i * 3_600_000_000,
            );
            change.file.as_mut().unwrap().kind = ["image", "video", "livephoto"][(i % 3) as usize].into();
            changes.push(change);
        }
        db.apply_files(1, &changes, &[], 2 + chunk)?;
    }
    let mut captions = Vec::new();
    for i in (0..100_000).step_by(10) {
        captions.push((i + 1, Some(format!("beach day {i}"))));
    }
    db.set_captions(&captions, None, true)?;
    eprintln!("build 100k rows: {:?}", build.elapsed());
    fn run(label: &str, query: impl FnOnce() -> Result<SearchResults>) {
        let started = std::time::Instant::now();
        let page = query().expect("search page");
        eprintln!("{label}: {:?} (total {})", started.elapsed(), page.total);
    }
    build = std::time::Instant::now();
    run("caption text 'beach'", || {
        db.search_files(&SearchMatch::Text("beach".into()), 200, 0)
    });
    run("title boundary 'img_050000'", || {
        db.search_files(&SearchMatch::Text("img_050000".into()), 200, 0)
    });
    run("title miss 'img_999999'", || {
        db.search_files(&SearchMatch::Text("img_999999".into()), 200, 0)
    });
    run("kind video page", || {
        db.search_files(&SearchMatch::Kind(FileType::Video), 200, 50_000)
    });
    run("date month+year", || {
        db.search_files(
            &SearchMatch::Date(SearchDate::new(Some(2021), Some(3), None).unwrap()),
            200,
            0,
        )
    });
    run("date month only", || {
        db.search_files(
            &SearchMatch::Date(SearchDate::new(None, Some(3), None).unwrap()),
            200,
            0,
        )
    });
    run("album page", || {
        db.search_files(
            &SearchMatch::Album {
                id: 1,
                name: "Library".into(),
            },
            200,
            50_000,
        )
    });
    eprintln!("queries total: {:?}", build.elapsed());
    Ok(())
}
