//! Engine-side search pieces (`docs/design/search.md`): the date parser whose rows the
//! store matcher consumes, and the one-time caption backfill sync runs after migration
//! 007. Official behaviour is `web/packages/new/photos/services/search/worker.ts` and
//! `.../search/index.ts` at rev `82415edd`.

use crate::lock;
use crate::session::Client;
use ente_core::crypto::Key;
use ente_store::{SearchDate, Store};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Official's boundary class `[\s.,!?"'_-]` (`worker.ts:66-79`): a query matches at the
/// start of a label or right after one of these characters.
const BOUNDARY_CHARS: &[char] = &[
    ' ', '\t', '\n', '\u{b}', '\u{c}', '\r',
    // The rest of JS `\s`: NBSP, ogham and en/em spaces, line/paragraph separators,
    // narrow NBSP, medium mathematical space, ideographic space and the BOM.
    '\u{a0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}',
    '\u{feff}', '.', ',', '!', '?', '"', '\'', '_', '-',
];

/// Lowercase boundary test for the fixed English labels the parser tests (the store
/// matcher has the same helper for its labels; the regex is at `worker.ts:66-79`).
fn boundary_contains(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(found) = haystack[from..].find(needle) {
        let at = from + found;
        if at == 0 {
            return true;
        }
        let Some(before) = haystack[..at].chars().next_back() else {
            return false;
        };
        if BOUNDARY_CHARS.contains(&before) {
            return true;
        }
        from = at + haystack[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Month token (full name or the abbreviations chrono-node's English parser accepts)
/// to its number and full English name for the label.
fn month_of(token: &str) -> Option<(u8, &'static str)> {
    Some(match token {
        "january" | "jan" => (1, "January"),
        "february" | "feb" => (2, "February"),
        "march" | "mar" => (3, "March"),
        "april" | "apr" => (4, "April"),
        "may" => (5, "May"),
        "june" | "jun" => (6, "June"),
        "july" | "jul" => (7, "July"),
        "august" | "aug" => (8, "August"),
        "september" | "sep" | "sept" => (9, "September"),
        "october" | "oct" => (10, "October"),
        "november" | "nov" => (11, "November"),
        "december" | "dec" => (12, "December"),
        _ => return None,
    })
}

/// The four holiday labels and dates (official `holidays()` in
/// `web/packages/new/photos/services/search/index.ts:135-140`; English label text from
/// `web/packages/base/locales/en-US/translation.json:1066-1069`).
const HOLIDAYS: &[(&str, u8, u8)] = &[
    ("Christmas", 12, 25),
    ("Christmas Eve", 12, 24),
    ("New Year", 1, 1),
    ("New Year's Eve", 12, 31),
];

/// A pure-digit token's value; ordinal tokens (`25th`, as chrono-node accepts) count too.
fn day_token_value(token: &str) -> Option<u32> {
    let digits = token
        .strip_suffix("st")
        .or_else(|| token.strip_suffix("nd"))
        .or_else(|| token.strip_suffix("rd"))
        .or_else(|| token.strip_suffix("th"))
        .unwrap_or(token);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The month-name phrase (`march`, `25 march`, `march 2024`, `march 25, 2024`): the
/// subset of official's chrono result (`worker.ts:275-346`) the design keeps. A phrase
/// with zero or several month tokens produces nothing. The label mimics the `Intl`
/// en-US formatting official uses for the same components (`worker.ts:331-343`).
fn month_name_date(lower: &str) -> Option<(SearchDate, String)> {
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    let months: Vec<(u8, &'static str)> = tokens.iter().filter_map(|t| month_of(t)).collect();
    let [(month, month_name)] = months.as_slice() else {
        return None;
    };
    let mut day: Option<u8> = None;
    let mut year: Option<u16> = None;
    for token in &tokens {
        if month_of(token).is_some() {
            continue;
        }
        if year.is_none() && token.len() == 4 && token.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(value) = token.parse::<u16>()
                && value != 0
            {
                year = Some(value);
            }
            continue;
        }
        if day.is_none()
            && let Some(value) = day_token_value(token)
            && (1..=31).contains(&value)
        {
            day = Some(value as u8);
        }
    }
    let date = SearchDate::new(year, Some(*month), day)?;
    let label = match (year, day) {
        (Some(year), Some(day)) => format!("{month_name} {day}, {year}"),
        (Some(year), None) => format!("{month_name} {year}"),
        (None, Some(day)) => format!("{month_name} {day}"),
        (None, None) => month_name.to_string(),
    };
    Some((date, label))
}

/// Date suggestions for a typed query, in official's group order (chrono phrases, then
/// the bare four-digit year, then holidays; `worker.ts:259-273,348-358`). The store
/// matcher drops rows whose dates match no file.
pub(crate) fn parse_search_dates(text: &str) -> Vec<(SearchDate, String)> {
    let trimmed = text.trim();
    let lower = trimmed.to_lowercase();
    let mut dates = Vec::new();
    if lower.is_empty() {
        return dates;
    }
    if let Some(parsed) = month_name_date(&lower) {
        dates.push(parsed);
    }
    // chrono does not parse bare years; official adds them separately (`worker.ts:348-358`).
    if trimmed.len() == 4
        && trimmed.bytes().all(|b| b.is_ascii_digit())
        && let Ok(year) = trimmed.parse::<u16>()
        && let Some(date) = SearchDate::new(Some(year), None, None)
    {
        dates.push((date, trimmed.to_string()));
    }
    for (label, month, day) in HOLIDAYS {
        if boundary_contains(&label.to_lowercase(), &lower) {
            dates.push((
                SearchDate {
                    year: None,
                    month: Some(*month),
                    day: Some(*day),
                },
                (*label).to_string(),
            ));
        }
    }
    dates
}

/// Files inspected per caption-backfill batch. Each batch decrypts on the blocking
/// pool and commits its captions with the advanced cursor in one store transaction.
pub(crate) const CAPTION_BACKFILL_BATCH: usize = 256;

/// The one-time caption backfill (`docs/design/search.md`): decrypt every retained
/// envelope left over from before migration 007 into `files.caption`. Runs on the
/// sync path (never the UI thread), in bounded batches, and is resumable: the store
/// cursor advances atomically with each batch, and once the scan reports done this
/// is a single state read. Files synced afterwards carry their caption from sync.
pub(crate) async fn caption_backfill(session: Arc<Client>, store: Arc<Mutex<Store>>) -> anyhow::Result<()> {
    while !caption_backfill_batch(&session, &store, CAPTION_BACKFILL_BATCH).await? {}
    Ok(())
}

/// One backfill batch; `true` once the scan is done (or was already done). A file whose
/// envelope cannot be decrypted keeps a NULL caption — the batch cursor still advances
/// past it, so one unreadable envelope cannot stall the scan forever.
pub(crate) async fn caption_backfill_batch(
    session: &Arc<Client>,
    store: &Arc<Mutex<Store>>,
    batch: usize,
) -> anyhow::Result<bool> {
    let (cursor, done) = lock(store).caption_backfill_state()?;
    if done {
        return Ok(true);
    }
    let ids = lock(store).caption_backfill_ids(cursor, batch)?;
    if ids.is_empty() {
        lock(store).set_captions(&[], None, true)?;
        return Ok(true);
    }
    let Some(last) = ids.last().copied() else {
        return Ok(true);
    };
    let blocking_session = session.clone();
    let blocking_store = store.clone();
    let captions =
        tokio::task::spawn_blocking(move || decrypt_captions(&blocking_session, &blocking_store, &ids)).await??;
    lock(store).set_captions(&captions, Some(last), false)?;
    Ok(false)
}

/// Decrypts the retained envelopes of `ids` on the blocking pool, caching each
/// collection key for the batch. Only the caption is kept; every failure is a
/// caption-less file, never a failed batch.
fn decrypt_captions(session: &Client, store: &Mutex<Store>, ids: &[i64]) -> anyhow::Result<Vec<(i64, Option<String>)>> {
    let mut keys: HashMap<i64, Key> = HashMap::new();
    let mut captions = Vec::with_capacity(ids.len());
    for id in ids {
        captions.push((*id, envelope_caption(session, store, &mut keys, *id)));
    }
    Ok(captions)
}

/// One file's caption through the same decrypt+interpret path sync uses
/// (`vendor/ente/photos/src/files.rs:129,148`), from its retained envelope
/// (`Store::file_envelope`); `None` when the envelope is missing or unreadable.
fn envelope_caption(session: &Client, store: &Mutex<Store>, keys: &mut HashMap<i64, Key>, id: i64) -> Option<String> {
    let (file_json, collection_json) = lock(store).file_envelope(id).ok().flatten()?;
    let remote_file: ente_collections::client::File = serde_json::from_str(&file_json).ok()?;
    let remote_collection: ente_collections::client::Collection = serde_json::from_str(&collection_json).ok()?;
    let key = match keys.get(&remote_collection.id) {
        Some(key) => Key::from_bytes(*key.as_bytes()),
        None => {
            let key = remote_collection.open_key(session).ok()?;
            let copy = Key::from_bytes(*key.as_bytes());
            keys.insert(remote_collection.id, key);
            copy
        }
    };
    let (file_key, documents) = ente_photos::files::decrypt(&remote_file, &key).ok()?;
    let interpreted = ente_photos::files::interpret(&remote_file, &file_key, &documents, session.user_id).ok()?;
    interpreted.caption
}
