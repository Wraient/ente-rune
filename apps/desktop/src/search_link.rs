//! Shell wiring for search (slice S3, `docs/design/search.md`): rail Search and Ctrl/Cmd+K
//! open the dialog, the one 250 ms suggestions timer slot, query sends, answer routing by
//! owner/ticket, result-body replacement of the section body, exit on destination change,
//! and a `RefreshRequested` on sync while results show. The feature machine
//! (`ente-feature-search`) owns every transition; this module only moves effects, queries
//! and replies between it and the engine, as `trash_link.rs` does for Trash/Archive.
//!
//! Official at rev `82415edd`: the rail Search button or Ctrl/Cmd+K opens the modal unless
//! Settings is open (`SearchBar.tsx:86-110,120-150`); typing is debounced 250 ms
//! (`:541-546`); choosing a suggestion shows the result grid in place of the section body
//! (`sections/search/SearchSection.tsx:44-111`, `navigation-state.ts:151-168`); Home or any
//! other destination leaves search the same way (`navigation-state.ts:159-168`).

use ente_feature_search::{DialogPhase, ResultsPhase, SearchEffect, SearchEvent, SearchState};
use ente_feature_viewer::{FileKind, ViewerItem};
use ente_sync::{Command, EngineHandle, Query, QueryAnswer, QueryFailure, QueryOwner, QueryRequest, QueryTicket};

use crate::{Root, Section, State};

/// Which machine surface one sent query answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    Suggestions { attempt: u64 },
    Results { attempt: u64 },
}

impl PendingKind {
    fn is_suggestions(self) -> bool {
        matches!(self, PendingKind::Suggestions { .. })
    }
    fn attempt(self) -> u64 {
        match self {
            PendingKind::Suggestions { attempt } | PendingKind::Results { attempt } => attempt,
        }
    }
}

/// The one debounce slot: armed while typing settles, gone once its query is sent (or
/// replaced by newer typing, which re-arms it under a fresh attempt).
#[derive(Clone, Debug)]
struct TimerSlot {
    attempt: u64,
    text: String,
    due: f64,
}

/// Shell-side link state: query owner/tickets, the armed timer, the section below search,
/// and the thumbnail ids last handed to the gallery lane.
#[derive(Default)]
pub(crate) struct SearchLink {
    owner: Option<QueryOwner>,
    generation: u64,
    /// Bumped on every engine link and sign-out: an answer stamped with an older session
    /// is dropped before the reset machine sees it (its attempt counter may restart at 1).
    session: u64,
    next_ticket: u64,
    pending: Vec<(QueryTicket, PendingKind, u64)>,
    timer: Option<TimerSlot>,
    return_section: Option<Section>,
    last_thumb_ids: Vec<i64>,
}

/// Whether `ev` is the open-search chord: primary modifier plus K (the platform reports
/// Ctrl+K as `Key::Command('k')` with `cmd` set; the agent driver sends Text with `cmd`).
pub(crate) fn is_open_chord(ev: &rune::KeyEvent) -> bool {
    ev.is_command('k') || (ev.mods.cmd && matches!(&ev.key, rune::Key::Text(t) if t.eq_ignore_ascii_case("k")))
}

/// Open the search dialog (rail Search or Ctrl/Cmd+K): refused while Settings is open
/// (`SearchBar.tsx:98-110`) or outside the signed-in shell. The section search came from
/// is remembered so dismissing an empty dialog returns there.
pub(crate) fn open(s: &mut State) -> bool {
    if s.section == Section::Settings || s.root() != Root::Main {
        return false;
    }
    if s.section != Section::Search {
        s.search_link.return_section = Some(s.section);
        s.section = Section::Search;
    }
    s.search.push(SearchEvent::OpenRequested);
    true
}

/// Adopt the engine; work left pending by the old one gets its one terminal failure
/// answer and its timer is dropped.
pub(crate) fn link_engine(s: &mut State, engine: &EngineHandle) {
    s.search_link.owner = Some(engine.query_owner());
    s.search_link.generation = engine.worker_generation();
    s.search_link.next_ticket = 0;
    s.search_link.session = s.search_link.session.saturating_add(1);
    s.search_link.pending.clear();
    s.search_link.timer = None;
    s.search_link.last_thumb_ids.clear();
    refuse_live(s);
}

/// Sign-out resets the machine (attempts restart at 1) and drops every owed answer; the
/// owner identity survives so the next sign-in searches over the same engine.
pub(crate) fn signed_out(s: &mut State) {
    s.search_link.session = s.search_link.session.saturating_add(1);
    s.search_link.pending.clear();
    s.search_link.timer = None;
    s.search_link.last_thumb_ids.clear();
    s.search_link.return_section = None;
    if s.section == Section::Search {
        s.section = Section::Photos;
    }
    s.search.push(SearchEvent::SessionEnded);
}

/// Answer the machine's live attempts with one terminal failure each.
fn refuse_live(s: &mut State) {
    let (suggest_attempt, results_attempt) = match s.search.state() {
        SearchState::Composing { phase, results, .. } => {
            let suggest = match phase {
                DialogPhase::Searching { attempt } => Some(*attempt),
                DialogPhase::Empty | DialogPhase::Ready { .. } | DialogPhase::Failed { .. } => None,
            };
            let results_attempt = results.as_ref().and_then(|results| match results.phase {
                ResultsPhase::Loading { attempt } | ResultsPhase::LoadingMore { attempt } => Some(attempt),
                ResultsPhase::Ready { .. } | ResultsPhase::Failed { .. } => None,
            });
            (suggest, results_attempt)
        }
        SearchState::Showing { results, .. } => {
            let results_attempt = match results.phase {
                ResultsPhase::Loading { attempt } | ResultsPhase::LoadingMore { attempt } => Some(attempt),
                ResultsPhase::Ready { .. } | ResultsPhase::Failed { .. } => None,
            };
            (None, results_attempt)
        }
        SearchState::Idle { .. } => (None, None),
    };
    if let Some(attempt) = suggest_attempt {
        s.search.push(SearchEvent::SuggestionsAnswered {
            attempt,
            result: Err(QueryFailure::Store),
        });
    }
    if let Some(attempt) = results_attempt {
        s.search.push(SearchEvent::ResultsAnswered {
            attempt,
            result: Err(QueryFailure::Store),
        });
    }
}

/// One owned query answer; `None` for another consumer's (caller falls through). Answers
/// from a previous session (or superseded sends, whose tracking was dropped) are consumed
/// silently: the machine's attempt fence would ignore them too, but a reset machine may
/// reuse this session's attempt numbers, so the stamp check comes first.
pub(crate) fn on_query_answer(
    s: &mut State,
    owner: QueryOwner,
    ticket: QueryTicket,
    _query: Query,
    result: Result<QueryAnswer, QueryFailure>,
) -> Option<bool> {
    if s.search_link.owner != Some(owner) {
        return None;
    }
    let Some(at) = s.search_link.pending.iter().position(|(t, _, _)| *t == ticket) else {
        return Some(false);
    };
    let (_, kind, session) = s.search_link.pending.remove(at);
    if session != s.search_link.session {
        return Some(false);
    }
    let attempt = kind.attempt();
    match kind {
        PendingKind::Suggestions { .. } => {
            let result = match result {
                Ok(QueryAnswer::SearchSuggestions(suggestions)) => Ok(suggestions),
                Ok(_) => Err(QueryFailure::Store),
                Err(failure) => Err(failure),
            };
            s.search.push(SearchEvent::SuggestionsAnswered { attempt, result });
        }
        PendingKind::Results { .. } => {
            let result = match result {
                Ok(QueryAnswer::SearchResults(page)) => Ok(page),
                Ok(_) => Err(QueryFailure::Store),
                Err(failure) => Err(failure),
            };
            s.search.push(SearchEvent::ResultsAnswered { attempt, result });
        }
    }
    Some(true)
}

/// A replica sync committed: reload a showing result body from page one, so a shifted
/// offset never skips or repeats a file (`docs/design/search.md`, paging contract).
pub(crate) fn on_sync_done(s: &mut State, now: f64, tx: Option<&mut rune::Tx>) -> bool {
    if s.search.results().is_none() {
        return false;
    }
    s.search.push(SearchEvent::RefreshRequested);
    drain(s, now, tx)
}

/// Section sync: leaving search for another destination drops dialog and body; dismissing
/// an empty dialog (machine back to `Idle`) returns to the section search came from.
fn sync_section(s: &mut State) -> bool {
    let idle = matches!(s.search.state(), SearchState::Idle { .. });
    if !idle && s.section != Section::Search {
        s.search.push(SearchEvent::ExitRequested);
        s.search_link.return_section = None;
        s.search_link.last_thumb_ids.clear();
        return true;
    }
    if idle
        && s.section == Section::Search
        && let Some(section) = s.search_link.return_section.take()
    {
        s.section = section;
        return true;
    }
    false
}

/// Send one search query for `kind`; a refused send (or no engine) answers its attempt
/// with a terminal failure at once. Superseded same-kind sends are forgotten: their late
/// answers are consumed by the owner check and dropped.
fn send_query(s: &mut State, kind: PendingKind, query: Query) -> bool {
    s.search_link
        .pending
        .retain(|(_, pending, _)| pending.is_suggestions() != kind.is_suggestions());
    let attempt = kind.attempt();
    let (Some(engine), Some(owner)) = (s.engine().cloned(), s.search_link.owner) else {
        log::warn!("search: query send skipped (no engine or owner) for {kind:?}");
        return answer_failed(s, kind, attempt);
    };
    s.search_link.next_ticket = s.search_link.next_ticket.saturating_add(1).max(1);
    let ticket = QueryTicket {
        generation: s.search_link.generation,
        attempt: s.search_link.next_ticket,
    };
    if let Err(refused) = engine.send(Command::Query(QueryRequest { owner, ticket, query })) {
        log::warn!("search: query send refused for {kind:?} ({:?})", refused.reason);
        return answer_failed(s, kind, attempt);
    }
    let session = s.search_link.session;
    s.search_link.pending.push((ticket, kind, session));
    false
}

fn answer_failed(s: &mut State, kind: PendingKind, attempt: u64) -> bool {
    match kind {
        PendingKind::Suggestions { .. } => {
            s.search.push(SearchEvent::SuggestionsAnswered {
                attempt,
                result: Err(QueryFailure::Store),
            });
        }
        PendingKind::Results { .. } => {
            s.search.push(SearchEvent::ResultsAnswered {
                attempt,
                result: Err(QueryFailure::Store),
            });
        }
    }
    true
}

/// Run the search outbox: arm/replace the one timer slot, send result pages, focus the
/// input. Answers pushed for refused sends emit no effects; the loop still re-checks the
/// outbox so every queued effect is consumed in this drain.
fn drain(s: &mut State, now: f64, mut tx: Option<&mut rune::Tx>) -> bool {
    let mut changed = false;
    loop {
        let effects = s.search.take_effects();
        if effects.is_empty() {
            return changed;
        }
        for effect in effects {
            match effect {
                SearchEffect::FocusInput => {
                    if let Some(tx) = &mut tx {
                        tx.focus("search-input", true);
                    }
                    changed = true;
                }
                SearchEffect::ScheduleSuggestions {
                    attempt,
                    text,
                    delay_micros,
                } => {
                    s.search_link.timer = Some(TimerSlot {
                        attempt,
                        text,
                        due: now + delay_micros as f64 / 1_000_000.0,
                    });
                }
                SearchEffect::FetchResults { attempt, query, offset } => {
                    let page = Query::SearchResults {
                        matches: query,
                        limit: ente_feature_search::RESULTS_PAGE,
                        offset,
                    };
                    changed |= send_query(s, PendingKind::Results { attempt }, page);
                }
            }
        }
    }
}

/// Fire the armed timer when due: send the suggestions query under its ticket.
fn fire_due_timer(s: &mut State, now: f64) -> bool {
    let Some(slot) = s.search_link.timer.clone() else {
        return false;
    };
    if now < slot.due {
        return false;
    }
    s.search_link.timer = None;
    send_query(
        s,
        PendingKind::Suggestions { attempt: slot.attempt },
        Query::SearchSuggestions { text: slot.text },
    )
}

/// Thumbnail ids the search surfaces need from the gallery lane: the dialog's suggestion
/// previews plus the mounted grid window (with a small ring). Viewport-driven, like the
/// timeline's own admission: a result set far larger than the lane's entry budget still
/// gets thumbnails for the rows actually on screen as the user scrolls.
fn thumb_ids(s: &State) -> Vec<i64> {
    let mut ids = Vec::new();
    if let SearchState::Composing {
        phase: DialogPhase::Ready { suggestions, .. },
        ..
    } = s.search.state()
    {
        for suggestion in suggestions {
            ids.extend(suggestion.previews.iter().map(|file| file.id));
        }
    }
    let files = s.search.files();
    if files.is_empty() {
        return ids;
    }
    let columns = s.search.columns().max(1);
    let mounted = s.search.mounted_rows();
    let start_row = mounted.start.saturating_sub(4);
    let end_row = (mounted.end + 4).min(s.search.row_count()).max(start_row);
    let from = (start_row * columns).min(files.len());
    let to = (end_row * columns).min(files.len()).max(from);
    ids.extend(files[from..to].iter().map(|file| file.id));
    ids
}

/// Whether search currently wants gallery-lane thumbnails (the gallery retires its
/// section window otherwise, `wiring::retire_grid`).
pub(crate) fn wants_thumbs(s: &State) -> bool {
    if s.search.results().is_some() {
        return true;
    }
    matches!(
        s.search.state(),
        SearchState::Composing {
            phase: DialogPhase::Ready { suggestions, .. },
            ..
        } if !suggestions.is_empty()
    )
}

/// Hand the search surfaces' ids to the gallery thumbnail lane (when the set changed)
/// and copy decoded pixels into the search screen's bounded cache.
fn feed_thumbs(s: &mut State) -> bool {
    if s.engine().is_none() {
        return false;
    }
    let ids = thumb_ids(s);
    let mut changed = false;
    if ids != s.search_link.last_thumb_ids {
        let target_px = ente_feature_gallery::budget::target_px(s.search.tile(), 1.0);
        changed |= s.gallery.handle(
            ente_feature_gallery::machine::GalleryEvent::SectionRows {
                ids: ids.clone(),
                target_px,
            },
            None,
        );
        s.search_link.last_thumb_ids = ids.clone();
    }
    let before = s.search.thumb_count();
    for id in &ids {
        if let Some(tile) = s.gallery.model.tiles.get(id)
            && matches!(tile.state, ente_feature_gallery::tiles::TileState::Ready { .. })
        {
            let pixels = tile.pixels.clone();
            s.search.set_thumb(*id, pixels);
        }
    }
    changed || s.search.thumb_count() > before
}

/// Open the viewer over the search result list on `id` (a tile press): results can
/// hold files outside the loaded timeline, so the list is built here, not looked up
/// in the gallery. Thumbs come from the gallery lane when already decoded.
fn open_search_viewer(s: &mut State, id: i64, now: f64, tx: &mut rune::Tx) -> bool {
    let files = s.search.files().to_vec();
    let Some(index) = files.iter().position(|file| file.id == id) else {
        return false;
    };
    let items = files
        .iter()
        .map(|file| ViewerItem {
            id: file.id,
            title: file.title.clone(),
            creation_time: file.creation_time,
            kind: match file.kind.as_str() {
                "video" => FileKind::Video,
                "livephoto" => FileKind::LivePhoto,
                "image" => FileKind::Image,
                _ => FileKind::Unknown,
            },
            width: file.width,
            height: file.height,
            size_bytes: None,
            thumb: s
                .gallery
                .model
                .tiles
                .get(&file.id)
                .filter(|tile| matches!(tile.state, ente_feature_gallery::tiles::TileState::Ready { .. }))
                .map(|tile| tile.pixels.clone()),
        })
        .collect();
    crate::viewer_host::open_items(s, items, index, format!("search-tile-{id}"), now, tx)
}

/// Per-poll tick: section sync, effect draining, the debounce timer, viewer opening from
/// a result tile, and thumbnail feeding. Arming the timer alone changes no pixels: the
/// wake is scheduled with `wake_after`, so idle stays zero frames.
pub(crate) fn tick(s: &mut State, now: f64, tx: &mut rune::Tx) -> bool {
    let mut changed = sync_section(s);
    // Fixture scenes stage states no engine will read (their outboxes must render
    // as staged, as on Trash/Archive): only the section sync runs without one.
    if s.engine().is_none() {
        return changed;
    }
    changed |= drain(s, now, Some(&mut *tx));
    changed |= fire_due_timer(s, now);
    if let Some(due_slot) = &s.search_link.timer {
        tx.wake_after(std::time::Duration::from_secs_f64((due_slot.due - now).max(0.0)));
    }
    if let Some(id) = s.search.take_opened() {
        changed |= open_search_viewer(s, id, now, tx);
    }
    changed |= feed_thumbs(s);
    changed
}

/// The search body for the content card: the result grid replaces the section body
/// (`SearchSection.tsx:44-111`); the dialog draws over it while composing
/// (`SearchBar.tsx:155`, `keepMounted`).
pub(crate) fn search_view(s: &State, p: &ente_ui::tokens::Palette) -> rune::El {
    ente_feature_search::search_view(
        &s.search,
        p,
        |state: &State| &state.search,
        |state: &mut State| &mut state.search,
    )
}

fn search_scene_apply<const I: usize>(s: &mut State) {
    s.section = Section::Search;
    s.search = ente_feature_search::fixture::search_scene(ente_feature_search::fixture::SCENES[I]);
}

/// Every S2 fixture scene for `--scene` registration (names pinned to the fixture list).
pub(crate) fn scenes() -> Vec<crate::Scene> {
    use ente_feature_search::fixture::SCENES;
    macro_rules! run {
        ($f:ident, $names:expr, [$($i:tt),+]) => { vec![$(( $names[$i], $f::<$i> as fn(&mut crate::State) ),)+] };
    }
    run!(search_scene_apply, SCENES, [0, 1, 2, 3, 4])
}

#[cfg(test)]
#[path = "search_link_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "mock_search_tests.rs"]
mod mock_search_tests;
