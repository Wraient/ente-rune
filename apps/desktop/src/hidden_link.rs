//! Shell wiring for the Hidden section (slice H3): the sidebar entry through
//! the re-authentication gate, serialized hide/unhide mutations (the trash
//! link's one-in-flight slot, replies routed to their issuer), section paging
//! over `Query::Hidden` / `Query::Albums { Hidden }` / `AlbumFiles`, and the
//! hidden-mode Move to trash through the gallery file-ops machine. The
//! feature machines own every transition (`docs/design/hidden.md`); this
//! module only moves effects, queries and replies between them and the
//! engine, as `trash_link.rs` does for Trash/Archive.
//!
//! Official at rev `82415edd`: the sidebar's Hidden shortcut
//! (`web/apps/photos/src/components/gallery/sections/albums/AlbumsNavigation.tsx:165-176`,
//! ordered before Archive and Trash) re-authenticates when the last
//! authentication is over five minutes old and aborts the navigation on
//! failure (`helpers.ts:35-55`); inside Hidden it never re-prompts
//! (`use-album-actions.ts:54-63`). The gallery Hide action groups by each
//! file's viewed collection and moves exactly that membership
//! (`collection.ts:1326-1346`); the gallery timeline carries no collection,
//! so the shell resolves each selected file's source album from its
//! `FileDetails` answer before admitting the hide.

use std::collections::VecDeque;

use ente_feature_hidden::screen::{HiddenAlbum, HiddenBody, HiddenItem, HiddenScreen};
use ente_feature_hidden::{
    HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenOpsEffect, HiddenOpsEvent, HiddenOpsState,
    HiddenPasswordEffect, hidden_albums,
};
use ente_feature_trash::FileOpsEvent;
use ente_sync::{
    AccountRequest, AlbumSection, AlbumSummary, CollectionKind, Command, EngineHandle, MutateRefusal, MutateReply,
    MutateRequest, Query, QueryAnswer, QueryFailure, QueryOwner, QueryRequest, QueryTicket,
};

use crate::trash_link::user_id;
use crate::{Section, State};

/// Hidden page size (producer returns real offsets; 200 keeps first paint short).
pub(crate) const HIDDEN_PAGE: usize = 200;

/// Failure copy for a load the engine could not answer (the view's alert line).
const LOAD_FAILED: &str = "Couldn't load Hidden.";

/// One query the link sent and still owes an answer for.
#[derive(Clone, Debug, PartialEq)]
enum PendingKind {
    Albums {
        offset: usize,
    },
    HiddenFiles {
        offset: usize,
    },
    AlbumFiles {
        album: HiddenAlbum,
        offset: usize,
    },
    /// Source-album resolution for one gallery Hide selection file.
    FileDetails {
        file: ente_feature_gallery::selection::SelectionFile,
    },
}

/// What the showing section is still paging in. `Idle` once its body is set.
#[derive(Clone, Debug, PartialEq)]
enum Load {
    Idle,
    Overview {
        files: Vec<ente_store::File>,
        albums: Vec<AlbumSummary>,
        albums_done: bool,
        files_done: bool,
    },
    Album {
        album: HiddenAlbum,
        files: Vec<ente_store::File>,
    },
}

/// Source-album resolution behind one gallery Hide press: the gallery's
/// selection carries no collection, so each file's `FileDetails` answer
/// supplies its (first non-hidden) album, one query in flight at a time.
#[derive(Clone, Debug, PartialEq)]
enum HideResolve {
    Idle,
    Resolving {
        queue: VecDeque<ente_feature_gallery::selection::SelectionFile>,
        resolved: Vec<ente_feature_hidden::SelectionFile>,
        in_flight: Option<QueryTicket>,
    },
}

/// Shell-side link state: query owner/tickets, the load in flight, the
/// default-hidden album id its answers named, and hide resolution. Screen
/// thumbnails are not fed yet (ledger gap, as on Trash/Archive).
#[derive(Default)]
pub(crate) struct HiddenLink {
    owner: Option<QueryOwner>,
    generation: u64,
    next_ticket: u64,
    pending: Vec<(QueryTicket, PendingKind)>,
    load: Load,
    default_hidden: Option<i64>,
    hide: HideResolve,
}

impl HiddenLink {
    /// A gallery Hide is still resolving its files' source albums (the
    /// selection bar stays disabled until the ops machine admits it).
    pub(crate) fn is_resolving_hide(&self) -> bool {
        matches!(self.hide, HideResolve::Resolving { .. })
    }
}

/// The gallery bar's action availability: disabled while any mutation the
/// shared serializer or the hidden ops machine holds is in flight.
pub(crate) fn bar_actions(s: &State) -> ente_feature_gallery::selection::SelectionActions {
    use ente_feature_gallery::selection::SelectionActions;
    if matches!(s.gallery_ops, ente_feature_trash::FileOpsState::Pending { .. })
        || matches!(s.hidden.ops, HiddenOpsState::Pending { .. })
        || s.hidden_link.is_resolving_hide()
    {
        SelectionActions::Pending
    } else {
        SelectionActions::Ready
    }
}

impl Default for Load {
    fn default() -> Self {
        Load::Idle
    }
}

impl Default for HideResolve {
    fn default() -> Self {
        HideResolve::Idle
    }
}

fn now_micros(s: &State) -> i64 {
    (s.now)().as_microsecond()
}

/// Adopt the engine; work left pending by the old one is refused (its one
/// terminal answer) and its queries forgotten.
pub(crate) fn link_engine(s: &mut State, engine: &EngineHandle) {
    s.hidden_link.owner = Some(engine.query_owner());
    s.hidden_link.generation = engine.worker_generation();
    s.hidden_link.next_ticket = 0;
    s.hidden_link.pending.clear();
    s.hidden_link.load = Load::Idle;
    s.hidden_link.default_hidden = None;
    s.hidden_link.hide = HideResolve::Idle;
    refuse_pending(s);
}

/// Sign-out forgets the gate's authentication window and drops every owed
/// answer; a fresh screen mounts on the next entry.
pub(crate) fn signed_out(s: &mut State) {
    refuse_pending(s);
    let user = s.hidden.user_id;
    s.hidden = HiddenScreen::new(user);
    s.hidden_link.pending.clear();
    s.hidden_link.load = Load::Idle;
    s.hidden_link.hide = HideResolve::Idle;
}

/// A machine left `Pending` by a dead engine gets its refused reply; the
/// serializer side is cleared by `trash_link::refuse_pending` (its slot is
/// shared) before this runs on the link/sign-out paths.
pub(crate) fn refuse_pending(s: &mut State) {
    if let HiddenOpsState::Pending { attempt, .. } = s.hidden.ops {
        s.hidden.push_ops(HiddenOpsEvent::EngineReply(MutateReply::Refused {
            attempt,
            reason: MutateRefusal::Closed,
        }));
    }
    let _ = s.hidden.update_gate(HiddenGateEvent::SessionEnded);
}

/// Run gate effects: a prompt opens the section on a loading body (the
/// dialog draws over it, official aborts navigation until it answers);
/// entry reloads the overview unless the press came from inside Hidden with
/// its body already loaded.
fn apply_gate_effects(s: &mut State, effects: Vec<HiddenGateEffect>, reload: bool) -> bool {
    let mut changed = false;
    for effect in effects {
        match effect {
            HiddenGateEffect::RequestReauth { .. } => {
                s.section = Section::Hidden;
                s.hidden.set_body(HiddenBody::Loading);
                changed = true;
            }
            HiddenGateEffect::EnterHidden => {
                s.section = Section::Hidden;
                changed = true;
                if reload || matches!(s.hidden.body, HiddenBody::Loading | HiddenBody::Failed { .. }) {
                    start_overview(s);
                }
            }
        }
    }
    changed
}

/// The sidebar's Hidden entry (`AlbumsNavigation.tsx:165` at `82415edd`):
/// inside Hidden the gate trusts `already_inside` only while unlocked
/// inside its five-minute window; from outside it prompts.
pub(crate) fn go_to_hidden(s: &mut State) -> bool {
    let already_inside = s.section == Section::Hidden;
    let now = now_micros(s);
    let effects = s.hidden.update_gate(HiddenGateEvent::EnterRequested {
        now_micros: now,
        already_inside,
    });
    apply_gate_effects(s, effects, !already_inside)
}

/// One `Event::PasswordVerified` answer mapped back to the gate; a failed
/// answer leaves the prompt open for another try (the screen's hint).
pub(crate) fn on_password_verified(s: &mut State, attempt: u64, ok: bool) -> bool {
    if !matches!(s.hidden.gate, HiddenGateState::Prompting { .. }) {
        return false;
    }
    let now = now_micros(s);
    let effects = s.hidden.update_gate(HiddenGateEvent::ReauthAnswered {
        attempt,
        ok,
        now_micros: now,
    });
    // A success enters Hidden fresh; a failure only moves the dialog's hint.
    apply_gate_effects(s, effects, true) || matches!(s.hidden.gate, HiddenGateState::Prompting { .. })
}

/// Send one page/details query; `false` when no engine owns it or the send
/// was refused (the caller fails that page/resolution now).
fn send_query(s: &mut State, kind: PendingKind, query: Query) -> bool {
    let (Some(engine), Some(owner)) = (s.engine().cloned(), s.hidden_link.owner) else {
        return false;
    };
    s.hidden_link.next_ticket = s.hidden_link.next_ticket.saturating_add(1).max(1);
    let ticket = QueryTicket {
        generation: s.hidden_link.generation,
        attempt: s.hidden_link.next_ticket,
    };
    if engine
        .send(Command::Query(QueryRequest { owner, ticket, query }))
        .is_err()
    {
        return false;
    }
    s.hidden_link.pending.push((ticket, kind));
    true
}

/// Begin (or restart) the overview load: hidden-items files page one and
/// the hidden-albums list page one, in parallel.
fn start_overview(s: &mut State) {
    s.hidden.set_body(HiddenBody::Loading);
    s.hidden_link.load = Load::Overview {
        files: Vec::new(),
        albums: Vec::new(),
        albums_done: false,
        files_done: false,
    };
    let albums_sent = send_query(
        s,
        PendingKind::Albums { offset: 0 },
        Query::Albums {
            section: AlbumSection::Hidden,
            limit: HIDDEN_PAGE,
            offset: 0,
        },
    );
    let files_sent = send_query(
        s,
        PendingKind::HiddenFiles { offset: 0 },
        Query::Hidden {
            limit: HIDDEN_PAGE,
            offset: 0,
        },
    );
    if !albums_sent || !files_sent {
        fail_load(s);
    }
}

/// Begin one hidden album's file list (`album-files.ts:41-50` at `82415edd`).
fn start_album(s: &mut State, album: HiddenAlbum) {
    s.hidden.set_body(HiddenBody::Loading);
    s.hidden_link.load = Load::Album {
        files: Vec::new(),
        album: album.clone(),
    };
    let collection = album.id;
    if !send_query(
        s,
        PendingKind::AlbumFiles { album, offset: 0 },
        Query::AlbumFiles {
            collection,
            limit: HIDDEN_PAGE,
            offset: 0,
        },
    ) {
        fail_load(s);
    }
}

/// The load produced no body: the section's retryable failure line.
fn fail_load(s: &mut State) {
    s.hidden_link.load = Load::Idle;
    s.hidden.set_body(HiddenBody::Failed { message: LOAD_FAILED });
}

/// Set the overview body once both pages are in. Overview items are the
/// default-hidden album's members (official `hiddenItems`
/// pseudo-collection), so each carries that album's id as the membership an
/// Unhide moves; a legacy own-hidden file (no default membership) resolves
/// to the same id and its unhide fails retryably in the engine rather than
/// guessing a source album the replica answer does not name.
fn finish_overview(s: &mut State, files: Vec<ente_store::File>, albums: Vec<AlbumSummary>) {
    let collection_id = s.hidden_link.default_hidden.unwrap_or(0);
    let items: Vec<HiddenItem> = files
        .into_iter()
        .map(|file| HiddenItem { file, collection_id })
        .collect();
    let total = items.len() as u64;
    s.hidden.set_body(HiddenBody::Overview {
        items,
        total,
        albums: hidden_albums(&albums),
    });
}

/// One owned query answer; `None` for another consumer's (caller falls through).
pub(crate) fn on_query_answer(
    s: &mut State,
    owner: QueryOwner,
    ticket: QueryTicket,
    _query: Query,
    result: Result<QueryAnswer, QueryFailure>,
) -> Option<bool> {
    if s.hidden_link.owner != Some(owner) {
        return None;
    }
    let Some(at) = s.hidden_link.pending.iter().position(|(t, _)| *t == ticket) else {
        return Some(false);
    };
    let kind = s.hidden_link.pending.remove(at).1;
    let changed = match kind {
        PendingKind::Albums { offset } => on_albums_page(s, offset, result),
        PendingKind::HiddenFiles { offset } => on_hidden_page(s, offset, result),
        PendingKind::AlbumFiles { album, offset } => on_album_page(s, album, offset, result),
        PendingKind::FileDetails { file } => on_details(s, file, result),
    };
    Some(changed)
}

fn on_albums_page(s: &mut State, offset: usize, result: Result<QueryAnswer, QueryFailure>) -> bool {
    let Ok(QueryAnswer::Albums(list)) = result else {
        fail_load(s);
        return true;
    };
    for summary in &list.albums {
        if summary.kind == CollectionKind::Hidden {
            s.hidden_link.default_hidden = Some(summary.id);
        }
    }
    let load = std::mem::replace(&mut s.hidden_link.load, Load::Idle);
    let Load::Overview {
        files,
        mut albums,
        files_done,
        ..
    } = load
    else {
        return false;
    };
    debug_assert_eq!(albums.len(), offset);
    albums.extend(list.albums);
    match list.next_offset {
        Some(next) => {
            s.hidden_link.load = Load::Overview {
                files,
                albums,
                albums_done: false,
                files_done,
            };
            if !send_query(
                s,
                PendingKind::Albums { offset: next },
                Query::Albums {
                    section: AlbumSection::Hidden,
                    limit: HIDDEN_PAGE,
                    offset: next,
                },
            ) {
                fail_load(s);
            }
            true
        }
        None => {
            if files_done {
                finish_overview(s, files, albums);
                true
            } else {
                s.hidden_link.load = Load::Overview {
                    files,
                    albums,
                    albums_done: true,
                    files_done,
                };
                true
            }
        }
    }
}

fn on_hidden_page(s: &mut State, offset: usize, result: Result<QueryAnswer, QueryFailure>) -> bool {
    let Ok(QueryAnswer::Files(page)) = result else {
        fail_load(s);
        return true;
    };
    let load = std::mem::replace(&mut s.hidden_link.load, Load::Idle);
    let Load::Overview {
        mut files,
        albums,
        albums_done,
        ..
    } = load
    else {
        return false;
    };
    debug_assert_eq!(files.len(), offset);
    let page_len = page.len();
    files.extend(page);
    if page_len >= HIDDEN_PAGE {
        let next = offset + page_len;
        s.hidden_link.load = Load::Overview {
            files,
            albums,
            albums_done,
            files_done: false,
        };
        if !send_query(
            s,
            PendingKind::HiddenFiles { offset: next },
            Query::Hidden {
                limit: HIDDEN_PAGE,
                offset: next,
            },
        ) {
            fail_load(s);
        }
        return true;
    }
    if albums_done {
        finish_overview(s, files, albums);
    } else {
        s.hidden_link.load = Load::Overview {
            files,
            albums,
            albums_done,
            files_done: true,
        };
    }
    true
}

fn on_album_page(s: &mut State, album: HiddenAlbum, offset: usize, result: Result<QueryAnswer, QueryFailure>) -> bool {
    let Ok(QueryAnswer::Files(page)) = result else {
        fail_load(s);
        return true;
    };
    let load = std::mem::replace(&mut s.hidden_link.load, Load::Idle);
    let Load::Album { mut files, .. } = load else {
        return false;
    };
    debug_assert_eq!(files.len(), offset);
    let page_len = page.len();
    files.extend(page);
    if page_len >= HIDDEN_PAGE {
        let next = offset + page_len;
        s.hidden_link.load = Load::Album {
            album: album.clone(),
            files,
        };
        let collection = album.id;
        if !send_query(
            s,
            PendingKind::AlbumFiles { album, offset: next },
            Query::AlbumFiles {
                collection,
                limit: HIDDEN_PAGE,
                offset: next,
            },
        ) {
            fail_load(s);
        }
        return true;
    }
    let items: Vec<HiddenItem> = files
        .into_iter()
        .map(|file| HiddenItem {
            file,
            collection_id: album.id,
        })
        .collect();
    s.hidden.set_body(HiddenBody::Album { album, items });
    true
}

/// One hide-resolution answer: the file joins the resolved set under its
/// first non-hidden album (the membership the gallery viewed it through);
/// an unreadable or album-less file is skipped, never guessed.
fn on_details(
    s: &mut State,
    file: ente_feature_gallery::selection::SelectionFile,
    result: Result<QueryAnswer, QueryFailure>,
) -> bool {
    let HideResolve::Resolving {
        resolved, in_flight, ..
    } = &mut s.hidden_link.hide
    else {
        return false;
    };
    *in_flight = None;
    if let Ok(QueryAnswer::FileDetails(details)) = result
        && let Some(collection) = details.albums.first().copied()
    {
        resolved.push(ente_feature_hidden::SelectionFile {
            id: file.id,
            owner_id: file.owner_id,
            collection_id: collection,
        });
    }
    true
}

/// The gallery Hide intent: begin resolving each selected file's source
/// album; the ops machine admits the hide once every answer is in.
pub(crate) fn hide_requested(s: &mut State, files: Vec<ente_feature_gallery::selection::SelectionFile>) -> bool {
    if files.is_empty() || !matches!(s.hidden_link.hide, HideResolve::Idle) {
        return false;
    }
    s.hidden_link.hide = HideResolve::Resolving {
        queue: files.into(),
        resolved: Vec::new(),
        in_flight: None,
    };
    true
}

/// Step the hidden ops machine and run its send effects through the shared
/// serializer (`trash_link`'s slot; a reply routes back only here).
fn ops_event(s: &mut State, event: HiddenOpsEvent) -> bool {
    let effects = s.hidden.update_ops(event);
    submit_effects(s, &effects)
}

fn submit_effects(s: &mut State, effects: &[HiddenOpsEffect]) -> bool {
    let mut changed = false;
    for effect in effects {
        let request = match effect {
            HiddenOpsEffect::HideFiles { attempt, files } => MutateRequest::HideFiles {
                attempt: *attempt,
                files: files.clone(),
            },
            HiddenOpsEffect::UnhideFiles {
                attempt,
                collection,
                files,
            } => MutateRequest::UnhideFiles {
                attempt: *attempt,
                collection: *collection,
                files: files.clone(),
            },
            // Nothing was sent and the machine stayed Idle (its own pin);
            // the event carries no user-visible state to report.
            HiddenOpsEffect::OversizedSelection => continue,
        };
        changed |= crate::trash_link::submit_hidden(s, request);
    }
    changed
}

/// Send every queued password verify; a refused send (or no engine) answers
/// its gate attempt `ok: false` at once (exactly one terminal answer).
fn drain_password(s: &mut State) -> bool {
    let mut changed = false;
    for effect in std::mem::take(&mut s.hidden.outbox_password) {
        let HiddenPasswordEffect::VerifyPassword { attempt, password } = effect;
        changed = true;
        let sent = s.engine().cloned().is_some_and(|e| {
            e.send(Command::Account(AccountRequest::VerifyPassword { attempt, password }))
                .is_ok()
        });
        if !sent {
            let now = now_micros(s);
            let _ = s.hidden.update_gate(HiddenGateEvent::ReauthAnswered {
                attempt,
                ok: false,
                now_micros: now,
            });
        }
    }
    changed
}

/// Advance hide resolution: send the next file's details query, or admit
/// the hide once the queue drains.
fn advance_hide(s: &mut State) -> bool {
    let hide = std::mem::replace(&mut s.hidden_link.hide, HideResolve::Idle);
    let HideResolve::Resolving {
        mut queue,
        resolved,
        in_flight,
    } = hide
    else {
        s.hidden_link.hide = hide;
        return false;
    };
    if in_flight.is_some() {
        s.hidden_link.hide = HideResolve::Resolving {
            queue,
            resolved,
            in_flight,
        };
        return false;
    }
    match queue.pop_front() {
        Some(file) => {
            // The ticket is minted inside send_query; recover it from the
            // pending tail so the in-flight marker names this query.
            let before = s.hidden_link.pending.len();
            let sent = send_query(
                s,
                PendingKind::FileDetails { file },
                Query::FileDetails { file: file.id },
            );
            if !sent {
                s.hidden_link.hide = HideResolve::Idle;
                return true;
            }
            let ticket = s.hidden_link.pending[before].0;
            s.hidden_link.hide = HideResolve::Resolving {
                queue,
                resolved,
                in_flight: Some(ticket),
            };
            true
        }
        None => {
            s.hidden_link.hide = HideResolve::Idle;
            let user = user_id(s).unwrap_or(s.hidden.user_id);
            ops_event(
                s,
                HiddenOpsEvent::HideFilesRequested {
                    files: resolved,
                    user_id: user,
                },
            )
        }
    }
}

/// A replica sync committed: reload the showing Hidden body from page one
/// (hide/unhide land here, as they do for Trash/Archive).
pub(crate) fn on_sync_done(s: &mut State) -> bool {
    if s.section != Section::Hidden || s.engine().is_none() {
        return false;
    }
    match s.hidden.body.open_album() {
        Some(album) => {
            let album = album.clone();
            start_album(s, album);
        }
        None => start_overview(s),
    }
    true
}

/// Per-poll tick: live user/clock, selector destinations, outboxes, gate
/// exit on navigation away, hide resolution.
pub(crate) fn tick(s: &mut State) -> bool {
    let mut changed = false;
    if let Some(user) = user_id(s) {
        s.hidden.user_id = user;
    }
    // Navigation away closes a live prompt; the authentication keeps its
    // window (`ExitRequested`, gate machine).
    if s.section != Section::Hidden && matches!(s.hidden.gate, HiddenGateState::Prompting { .. }) {
        let _ = s.hidden.update_gate(HiddenGateEvent::ExitRequested);
        changed = true;
    }
    // Fixture scenes stage outboxes no engine will read (their pending and
    // verifying bodies must render as staged, as on Trash/Archive).
    if s.engine().is_none() {
        return changed;
    }
    let ops = std::mem::take(&mut s.hidden.outbox_ops);
    changed |= submit_effects(s, &ops);
    changed |= drain_password(s);
    for nav in std::mem::take(&mut s.hidden.outbox_nav) {
        changed = true;
        match nav {
            ente_feature_hidden::HiddenNavEffect::OpenAlbum { id } => {
                if let Some(album) = s.hidden.body.albums().iter().find(|a| a.id == id).cloned() {
                    start_album(s, album);
                }
            }
            ente_feature_hidden::HiddenNavEffect::Back => start_overview(s),
        }
    }
    for action in std::mem::take(&mut s.hidden.outbox_actions) {
        changed = true;
        match action {
            ente_feature_hidden::HiddenActionEffect::MoveToTrash { files } => {
                let files: Vec<ente_feature_trash::SelectionFile> = files
                    .into_iter()
                    .map(|f| ente_feature_trash::SelectionFile {
                        id: f.id,
                        owner_id: f.owner_id,
                    })
                    .collect();
                changed |= crate::trash_link::step_gallery_ops(
                    s,
                    FileOpsEvent::MoveToTrashRequested {
                        files,
                        user_id: s.hidden.user_id,
                    },
                );
            }
        }
    }
    if matches!(s.hidden.ops, HiddenOpsState::ChoosingDestination { .. }) {
        let options = crate::upload_shell::album_options(s);
        s.hidden.destinations = options
            .into_iter()
            .map(|o| ente_feature_hidden::Destination { id: o.id, name: o.name })
            .collect();
    }
    changed |= advance_hide(s);
    changed
}

/// Readiness: fixture scenes ready at once; live Hidden settles when its
/// body is set and no page query or mutation is outstanding.
pub(crate) fn section_ready(s: &State) -> bool {
    if s.engine().is_none() {
        return true;
    }
    !matches!(s.hidden_link.load, Load::Overview { .. } | Load::Album { .. })
        && !matches!(s.hidden.body, HiddenBody::Loading)
        && !s
            .hidden_link
            .pending
            .iter()
            .any(|(_, kind)| !matches!(kind, PendingKind::FileDetails { .. }))
}

fn hidden_scene_apply<const I: usize>(s: &mut State) {
    s.section = Section::Hidden;
    s.hidden = ente_feature_hidden::fixture::hidden_scene(ente_feature_hidden::fixture::SCENES[I]);
}

/// Every hidden fixture scene for `--scene` registration (names pinned to
/// the fixture list by index).
pub(crate) fn scenes() -> Vec<crate::Scene> {
    use ente_feature_hidden::fixture::SCENES;
    macro_rules! run {
        ($f:ident, $names:expr, [$($i:tt),+]) => { vec![$(( $names[$i], $f::<$i> as fn(&mut crate::State) ),)+] };
    }
    run!(hidden_scene_apply, SCENES, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12])
}
