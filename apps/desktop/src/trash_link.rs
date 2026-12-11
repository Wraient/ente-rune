//! Shell wiring for Trash and Archive (slice T4): sidebar navigation, gallery selection
//! intents into the file-ops machine, serialized mutation draining, screen paging. The
//! feature machines own every transition; this module only moves effects/requests/replies
//! between them and the engine, as `upload_link.rs` does for uploads. Screen thumbnails
//! are not fed yet (ledger gap); the gallery confirm dialog is in `trash_dialog`.

use std::collections::VecDeque;

use ente_feature_gallery::machine::{FailedPhase, FeedState, GalleryEvent};
use ente_feature_gallery::selection::{SelectionEffect, SelectionEvent};
use ente_feature_trash::machine::{
    FileOpsEffect, FileOpsEvent, FileOpsState, PendingOp, SelectionFile, TrashViewEffect,
};
use ente_feature_trash::view::{ArchiveScreen, Destination, PageView, TrashScreen, days_left_label};
use ente_feature_trash::{ArchiveViewEffect, ArchiveViewEvent, TrashViewEvent, step_file_ops};
use ente_sync::{
    Command, EngineHandle, LibraryVisibility, MutateReply, MutateRequest, Query, QueryAnswer, QueryFailure, QueryOwner,
    QueryRequest, QueryTicket,
};

use crate::sidebar::SidebarIntent;
use crate::{Section, State};

/// Trash page size (producer returns real offsets; 200 keeps first paint short).
pub(crate) const TRASH_PAGE: usize = 200;

/// Archive page size: byte-cap-safe worst case (512-byte titles) under
/// `MAX_PAGE_BYTES`, so full = probe more and short = exhausted. Pinned by test.
pub(crate) const ARCHIVE_PAGE: usize = ente_sync::MAX_PAGE_BYTES / (std::mem::size_of::<ente_store::File>() + 512);

/// Which machine issued a mutation; attempt counters are per-machine, so replies route
/// by this record, never by attempt alone (`docs/design/trash-archive.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MutateTarget {
    GalleryOps,
    TrashOps,
    ArchiveOps,
    TrashView,
}

/// Serialization phase: at most one `MutateRequest` is with the engine at any time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LinkState {
    #[default]
    Idle,
    InFlight {
        target: MutateTarget,
        attempt: u64,
    },
}

/// Inputs to the serializer machine. A reply for a stale attempt changes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkEvent {
    Submit {
        target: MutateTarget,
        request: MutateRequest,
    },
    Reply {
        attempt: u64,
    },
}

/// The serializer's pure transition; a send effect is the only way a request leaves.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn link_step(
    state: &mut LinkState,
    queue: &mut VecDeque<(MutateTarget, MutateRequest)>,
    event: LinkEvent,
) -> Vec<MutateRequest> {
    match (*state, event) {
        (LinkState::Idle, LinkEvent::Submit { target, request }) => {
            *state = LinkState::InFlight {
                target,
                attempt: request.attempt(),
            };
            vec![request]
        }
        (LinkState::InFlight { .. }, LinkEvent::Submit { target, request }) => {
            queue.push_back((target, request));
            vec![]
        }
        (LinkState::InFlight { attempt, .. }, LinkEvent::Reply { attempt: answered }) => {
            if answered != attempt {
                return vec![];
            }
            match queue.pop_front() {
                Some((target, request)) => {
                    *state = LinkState::InFlight {
                        target,
                        attempt: request.attempt(),
                    };
                    vec![request]
                }
                None => {
                    *state = LinkState::Idle;
                    vec![]
                }
            }
        }
        (LinkState::Idle, LinkEvent::Reply { .. }) => vec![],
    }
}

/// Which screen a pending page query belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PagedScreen {
    Trash,
    Archive,
}

/// One query the link sent and still owes a page answer for.
#[derive(Clone, Copy, Debug)]
struct PendingQuery {
    screen: PagedScreen,
    attempt: u64,
}

/// Section shown last tick, for mount detection (`AlbumsNavigation.tsx:171,176`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Entered {
    #[default]
    Elsewhere,
    Trash,
    Archive,
}

/// Mount transitions: `Some(screen)` exactly when this tick entered it.
pub(crate) fn entered_on_mount(prev: Entered, section: Section) -> (Entered, Option<PagedScreen>) {
    let now = match section {
        Section::Trash => Entered::Trash,
        Section::Archive => Entered::Archive,
        Section::Photos
        | Section::Search
        | Section::Albums
        | Section::Feed
        | Section::Links
        | Section::Map
        | Section::Settings => Entered::Elsewhere,
    };
    let entered = match (prev, now) {
        (Entered::Trash, Entered::Trash) | (Entered::Archive, Entered::Archive) | (_, Entered::Elsewhere) => None,
        (_, Entered::Trash) => Some(PagedScreen::Trash),
        (_, Entered::Archive) => Some(PagedScreen::Archive),
    };
    (now, entered)
}

/// Shell-side link state: serializer, page queries, screen entry. Screen thumbnails
/// are not fed yet (ledger gap; tiles draw their fill).
#[derive(Default)]
pub(crate) struct TrashLink {
    state: LinkState,
    queue: VecDeque<(MutateTarget, MutateRequest)>,
    owner: Option<QueryOwner>,
    generation: u64,
    next_ticket: u64,
    pending_queries: Vec<(QueryTicket, PendingQuery)>,
    entered: Entered,
    /// A restore/unarchive succeeded; reload All once its reconcile sync lands.
    /// Tombstones only cover removals this session saw, so a photo that left
    /// before this run would otherwise stay missing from All until restart.
    reload_gallery_on_sync: bool,
    /// A `SyncDone` arrived while that reload was pending. The tick-fired
    /// reload waits for it: firing on the reply alone would read the replica
    /// before the reconcile sync committed the restore.
    reload_sync_seen: bool,
}

impl TrashLink {
    /// Tests: arm the serializer as if `attempt` were with the engine.
    #[cfg(test)]
    pub(crate) fn test_arm_in_flight(&mut self, target: MutateTarget, attempt: u64) {
        self.state = LinkState::InFlight { target, attempt };
    }

    /// Tests: queue a mutation behind the in-flight one.
    #[cfg(test)]
    pub(crate) fn test_queue(&mut self, target: MutateTarget, request: MutateRequest) {
        self.queue.push_back((target, request));
    }
}

/// Adopt the engine; machines left pending by the old one get a refused reply.
pub(crate) fn link_engine(s: &mut State, engine: &EngineHandle) {
    s.trash_link.owner = Some(engine.query_owner());
    s.trash_link.generation = engine.worker_generation();
    s.trash_link.next_ticket = 0;
    refuse_pending(s);
}

/// Sign-out drops both screens and every owed answer; fresh screens mount on entry.
pub(crate) fn signed_out(s: &mut State) {
    s.trash = TrashScreen::new(s.trash.user_id, s.trash.now_micros);
    s.archive = ArchiveScreen::new(s.archive.user_id, s.archive.now_micros);
    s.gallery_ops = FileOpsState::default();
    refuse_pending(s);
}

fn refuse_pending(s: &mut State) {
    s.trash_link.state = LinkState::Idle;
    s.trash_link.queue.clear();
    s.trash_link.pending_queries.clear();
    s.trash_link.reload_gallery_on_sync = false;
    s.trash_link.reload_sync_seen = false;
    let refused = |attempt: u64| MutateReply::Refused {
        attempt,
        reason: ente_sync::MutateRefusal::Closed,
    };
    if let FileOpsState::Pending { attempt, .. } = s.gallery_ops {
        step_gallery_ops(s, FileOpsEvent::EngineReply(refused(attempt)));
    }
    if let FileOpsState::Pending { attempt, .. } = s.trash.ops {
        s.trash.push_ops(FileOpsEvent::EngineReply(refused(attempt)));
    }
    if let FileOpsState::Pending { attempt, .. } = s.archive.ops {
        s.archive.push_ops(FileOpsEvent::EngineReply(refused(attempt)));
    }
    if let ente_feature_trash::TrashViewState::Emptying { attempt, .. } = s.trash.view {
        s.trash.push_view(TrashViewEvent::EngineReply(refused(attempt)));
    }
}

/// The signed-in user for the owner filter: gallery record, then auth session.
fn user_id(s: &State) -> Option<i64> {
    s.gallery.model.user_id.or_else(|| match s.auth.auth() {
        ente_feature_auth::AuthState::SignedIn(session) => Some(session.user_id),
        _ => None,
    })
}

/// Map the gallery's selection type to trash's (features never depend on each other).
fn map_selection(files: &[ente_feature_gallery::selection::SelectionFile]) -> Vec<SelectionFile> {
    files
        .iter()
        .map(|f| SelectionFile {
            id: f.id,
            owner_id: f.owner_id,
        })
        .collect()
}

/// One file-ops effect as an engine mutation, attempt carried verbatim.
fn to_request(effect: &FileOpsEffect) -> MutateRequest {
    use FileOpsEffect as E;
    use MutateRequest as R;
    match effect {
        E::MoveToTrash { attempt, files } => R::MoveToTrash {
            attempt: *attempt,
            files: files.clone(),
        },
        E::DeletePermanently { attempt, files } => R::DeletePermanently {
            attempt: *attempt,
            files: files.clone(),
        },
        E::Restore {
            attempt,
            collection,
            files,
        } => R::Restore {
            attempt: *attempt,
            collection: *collection,
            files: files.clone(),
        },
        E::SetFileVisibility {
            attempt,
            files,
            visibility,
        } => R::SetFileVisibility {
            attempt: *attempt,
            files: files.clone(),
            visibility: *visibility,
        },
    }
}

/// Step the gallery-originated file-ops machine and queue its send effects.
pub(crate) fn step_gallery_ops(s: &mut State, event: FileOpsEvent) -> bool {
    let effects = step_file_ops(&mut s.gallery_ops, event);
    submit_effects(s, MutateTarget::GalleryOps, &effects)
}

fn submit_effects(s: &mut State, target: MutateTarget, effects: &[FileOpsEffect]) -> bool {
    effects
        .iter()
        .fold(false, |changed, e| changed | submit(s, target, to_request(e)))
}

fn submit(s: &mut State, target: MutateTarget, request: MutateRequest) -> bool {
    let sends = link_step(
        &mut s.trash_link.state,
        &mut s.trash_link.queue,
        LinkEvent::Submit { target, request },
    );
    send_all(s, sends)
}

/// Send every released request; a refused send (or no engine) answers its machine with
/// a refused reply at once (exactly one terminal answer) and releases the next send.
fn send_all(s: &mut State, sends: Vec<MutateRequest>) -> bool {
    let mut changed = false;
    let mut pending = VecDeque::from(sends);
    while let Some(request) = pending.pop_front() {
        changed = true;
        let sent = s
            .engine()
            .cloned()
            .is_some_and(|e| e.send(Command::Mutate(request.clone())).is_ok());
        if !sent {
            pending.extend(deliver_refused(s, request.attempt()));
        }
    }
    changed
}

fn deliver_refused(s: &mut State, attempt: u64) -> Vec<MutateRequest> {
    route_reply(
        s,
        MutateReply::Refused {
            attempt,
            reason: ente_sync::MutateRefusal::Closed,
        },
    );
    link_step(
        &mut s.trash_link.state,
        &mut s.trash_link.queue,
        LinkEvent::Reply { attempt },
    )
}

fn pump(s: &mut State) -> bool {
    let mut changed = false;
    while matches!(s.trash_link.state, LinkState::Idle)
        && let Some((target, request)) = s.trash_link.queue.pop_front()
    {
        let sends = link_step(
            &mut s.trash_link.state,
            &mut s.trash_link.queue,
            LinkEvent::Submit { target, request },
        );
        changed |= send_all(s, sends);
    }
    changed
}

/// Step one reply into a file-ops machine; true when it succeeded back to `Idle`
/// (the host then clears that machine's selection). Engine replies emit no effects.
fn ops_reply(ops: &mut FileOpsState, reply: MutateReply) -> bool {
    let was = matches!(ops, FileOpsState::Pending { .. });
    let ok = matches!(
        reply,
        MutateReply::MovedToTrash { .. }
            | MutateReply::DeletedPermanently { .. }
            | MutateReply::TrashEmptied { .. }
            | MutateReply::Restored { .. }
            | MutateReply::FileVisibilitySet { .. }
            | MutateReply::CollectionVisibilitySet { .. }
    );
    step_file_ops(ops, FileOpsEvent::EngineReply(reply));
    was && ok && matches!(ops, FileOpsState::Idle { .. })
}

/// True when this reply brings its files back into All: a restore, or a
/// visibility set to Visible. The pending op says which, because
/// `FileVisibilitySet` does not echo the visibility it applied. Read before
/// the reply steps the machine out of `Pending`.
fn returns_to_all(ops: &FileOpsState, reply: &MutateReply) -> bool {
    let FileOpsState::Pending { op, .. } = ops else {
        return false;
    };
    matches!(
        (op, reply),
        (PendingOp::Restore { .. }, MutateReply::Restored { .. })
            | (
                PendingOp::SetFileVisibility {
                    visibility: LibraryVisibility::Visible,
                    ..
                },
                MutateReply::FileVisibilitySet { .. }
            )
    )
}

/// Arm the All-reload for a fresh return-to-All success. Each success
/// re-arms the sync gate: an earlier `SyncDone` does not cover this reply's
/// own reconcile sync.
fn arm_gallery_reload(s: &mut State) {
    s.trash_link.reload_gallery_on_sync = true;
    s.trash_link.reload_sync_seen = false;
}

/// Route one terminal reply to the issuing machine. On success the file-ops machine
/// returns to `Idle` and the host clears its selection; an emptied trash reloads page
/// one through the view machine's own effect (`docs/design/trash-archive.md`).
fn route_reply(s: &mut State, reply: MutateReply) -> bool {
    let LinkState::InFlight { target, attempt } = s.trash_link.state else {
        return false;
    };
    if reply.attempt() != attempt {
        return false;
    }
    match target {
        MutateTarget::GalleryOps => {
            let back = returns_to_all(&s.gallery_ops, &reply);
            let cleared =
                ops_reply(&mut s.gallery_ops, reply) && s.gallery.selection_event(SelectionEvent::ClearRequested);
            if back && matches!(s.gallery_ops, FileOpsState::Idle { .. }) {
                arm_gallery_reload(s);
            }
            cleared || matches!(s.gallery_ops, FileOpsState::Failed { .. })
        }
        MutateTarget::TrashOps => {
            let back = returns_to_all(&s.trash.ops, &reply);
            if ops_reply(&mut s.trash.ops, reply) {
                s.trash.clear_selection();
                if back {
                    arm_gallery_reload(s);
                }
            }
            true
        }
        MutateTarget::ArchiveOps => {
            let back = returns_to_all(&s.archive.ops, &reply);
            if ops_reply(&mut s.archive.ops, reply) {
                s.archive.clear_selection();
                if back {
                    arm_gallery_reload(s);
                }
            }
            true
        }
        MutateTarget::TrashView => {
            s.trash.push_view(TrashViewEvent::EngineReply(reply));
            true
        }
    }
}

/// Send one page query; a refused send fails the page now.
fn send_query(s: &mut State, screen: PagedScreen, attempt: u64, offset: usize) -> bool {
    let (Some(engine), Some(owner)) = (s.engine().cloned(), s.trash_link.owner) else {
        return page_failed(s, screen, attempt);
    };
    s.trash_link.next_ticket = s.trash_link.next_ticket.saturating_add(1).max(1);
    let ticket = QueryTicket {
        generation: s.trash_link.generation,
        attempt: s.trash_link.next_ticket,
    };
    let query = match screen {
        PagedScreen::Trash => Query::Trash {
            limit: TRASH_PAGE,
            offset,
        },
        PagedScreen::Archive => Query::Archive {
            limit: ARCHIVE_PAGE,
            offset,
        },
    };
    if engine
        .send(Command::Query(QueryRequest { owner, ticket, query }))
        .is_err()
    {
        return page_failed(s, screen, attempt);
    }
    s.trash_link
        .pending_queries
        .push((ticket, PendingQuery { screen, attempt }));
    false
}

fn page_failed(s: &mut State, screen: PagedScreen, attempt: u64) -> bool {
    match screen {
        PagedScreen::Trash => s.trash.push_view(TrashViewEvent::PageFailed { attempt }),
        PagedScreen::Archive => s.archive.push_view(ArchiveViewEvent::PageFailed { attempt }),
    }
    true
}

/// One owned query answer; `None` for another consumer's (caller falls through).
pub(crate) fn on_query_answer(
    s: &mut State,
    owner: QueryOwner,
    ticket: QueryTicket,
    _query: Query,
    result: Result<QueryAnswer, QueryFailure>,
) -> Option<bool> {
    if s.trash_link.owner != Some(owner) {
        return None;
    }
    let Some(at) = s.trash_link.pending_queries.iter().position(|(t, _)| *t == ticket) else {
        return Some(false);
    };
    let pending = s.trash_link.pending_queries.remove(at).1;
    let changed = match (pending.screen, result) {
        (PagedScreen::Trash, Ok(QueryAnswer::Trash(list))) => {
            s.trash.push_view(TrashViewEvent::PageLoaded {
                attempt: pending.attempt,
                trash_cursor: list.trash_cursor,
                items: list.items,
                total: list.total,
                next_offset: list.next_offset,
            });
            true
        }
        (PagedScreen::Archive, Ok(QueryAnswer::Files(files))) => {
            // No total/next offset exists: a full page probes one more, a short page ends.
            let loaded = s.archive.view.items().len();
            let total = (loaded + files.len()) as u64;
            let next_offset = (files.len() >= ARCHIVE_PAGE).then_some(loaded + files.len());
            s.archive.push_view(ArchiveViewEvent::PageLoaded {
                attempt: pending.attempt,
                items: files,
                total,
                next_offset,
            });
            true
        }
        (screen, _) => page_failed(s, screen, pending.attempt),
    };
    Some(changed)
}

fn drain_trash_view(s: &mut State) -> bool {
    let mut changed = false;
    for effect in std::mem::take(&mut s.trash.outbox_view) {
        match effect {
            TrashViewEffect::LoadTrashPage { attempt, offset } => {
                changed |= send_query(s, PagedScreen::Trash, attempt, offset);
            }
            TrashViewEffect::EmptyTrash {
                attempt,
                last_updated_at,
            } => {
                changed |= submit(
                    s,
                    MutateTarget::TrashView,
                    MutateRequest::EmptyTrash {
                        attempt,
                        last_updated_at,
                    },
                );
            }
        }
    }
    changed
}

fn drain_archive_view(s: &mut State) -> bool {
    let mut changed = false;
    for effect in std::mem::take(&mut s.archive.outbox_view) {
        match effect {
            ArchiveViewEffect::LoadArchivePage { attempt, offset } => {
                changed |= send_query(s, PagedScreen::Archive, attempt, offset);
            }
        }
    }
    changed
}

/// Fire the waiting All-reload when the feed is settled `Live`. A feed that
/// is `Syncing`, loading, or sync-failed keeps the flag: its in-flight load
/// can predate the mutation's reconcile sync, so the reload fires on a later
/// poll (once that load settles `Live`) or sync instead of being consumed by
/// a stale read. One-shot: the flag clears as the reload starts.
pub(crate) fn fire_gallery_reload_if_ready(s: &mut State) -> bool {
    if s.trash_link.reload_gallery_on_sync && s.trash_link.reload_sync_seen && s.gallery.model.feed == FeedState::Live {
        s.trash_link.reload_gallery_on_sync = false;
        s.trash_link.reload_sync_seen = false;
        return s.gallery.handle(GalleryEvent::ReloadTimeline, None);
    }
    false
}

/// A replica sync committed: reload the showing screen from page one, and
/// reload All when a restore/unarchive was waiting on this sync (official
/// re-pulls after every file op, `use-selected-file-operations.ts:233` at
/// `82415edd`).
pub(crate) fn on_sync_done(s: &mut State) -> bool {
    let mut changed = match s.section {
        Section::Trash => {
            s.trash.push_view(TrashViewEvent::LoadRequested);
            true
        }
        Section::Archive => {
            s.archive.push_view(ArchiveViewEvent::LoadRequested);
            true
        }
        _ => false,
    };
    if s.trash_link.reload_gallery_on_sync {
        s.trash_link.reload_sync_seen = true;
    }
    if s.trash_link.reload_gallery_on_sync
        && matches!(
            s.gallery.model.feed,
            FeedState::Failed {
                phase: FailedPhase::SyncedTimeline,
                ..
            }
        )
    {
        s.trash_link.reload_gallery_on_sync = false;
        s.trash_link.reload_sync_seen = false;
        changed |= s.gallery.handle(GalleryEvent::ReloadTimeline, None);
    } else {
        changed |= fire_gallery_reload_if_ready(s);
    }
    changed
}

/// Refresh restore destinations from albums selector options while a choice is open.
fn refresh_destinations(s: &mut State) {
    let options = crate::upload_shell::album_options(s);
    if options.is_empty() {
        return;
    }
    let destinations: Vec<Destination> = options
        .into_iter()
        .map(|o| Destination { id: o.id, name: o.name })
        .collect();
    if matches!(s.trash.ops, FileOpsState::ChoosingDestination { .. }) {
        s.trash.destinations = destinations.clone();
    }
    if matches!(s.archive.ops, FileOpsState::ChoosingDestination { .. }) {
        s.archive.destinations = destinations;
    }
}

/// Per-poll tick: sidebar intents, screen entry, gallery intents, outboxes, pump.
pub(crate) fn tick(s: &mut State) -> bool {
    let mut changed = false;
    for intent in s.sidebar.take_intents() {
        s.section = match intent {
            SidebarIntent::GoToTrash => Section::Trash,
            SidebarIntent::GoToArchive => Section::Archive,
        };
        changed = true;
    }
    let (entered, mount) = entered_on_mount(s.trash_link.entered, s.section);
    s.trash_link.entered = entered;
    // Without an engine (fixture scenes) entry must not start a load.
    if let Some(screen) = mount.filter(|_| s.engine().is_some()) {
        changed = true;
        match screen {
            PagedScreen::Trash => s.trash.push_view(TrashViewEvent::LoadRequested),
            PagedScreen::Archive => s.archive.push_view(ArchiveViewEvent::LoadRequested),
        }
    }
    if s.engine().is_none() {
        return changed;
    }
    // Live screens track user + clock; fixture scenes keep staged values (stable labels).
    let user = user_id(s);
    if let Some(user) = user {
        s.trash.user_id = user;
        s.archive.user_id = user;
    }
    let now = (s.now)().as_microsecond();
    s.trash.set_now(now);
    s.archive.set_now(now);
    if let Some(user) = user {
        for intent in s.gallery.take_selection_intents() {
            let event = match intent {
                SelectionEffect::MoveToTrash { files } => Some(FileOpsEvent::MoveToTrashRequested {
                    files: map_selection(&files),
                    user_id: user,
                }),
                SelectionEffect::Archive { files } => Some(FileOpsEvent::ArchiveFilesRequested {
                    files: map_selection(&files),
                    user_id: user,
                }),
                SelectionEffect::Rebuild => None,
            };
            if let Some(event) = event {
                changed |= step_gallery_ops(s, event);
            }
        }
    }
    let trash_ops = std::mem::take(&mut s.trash.outbox_ops);
    changed |= submit_effects(s, MutateTarget::TrashOps, &trash_ops);
    let archive_ops = std::mem::take(&mut s.archive.outbox_ops);
    changed |= submit_effects(s, MutateTarget::ArchiveOps, &archive_ops);
    changed |= drain_trash_view(s);
    changed |= drain_archive_view(s);
    refresh_destinations(s);
    changed |= pump(s);
    // A restore reload whose sync landed while the feed was busy fires here,
    // on the first poll that finds it settled (see `fire_gallery_reload_if_ready`).
    changed |= fire_gallery_reload_if_ready(s);
    changed
}

/// Readiness: fixture scenes ready at once; live screens settle when chain rests.
pub(crate) fn section_ready(s: &State) -> bool {
    if s.engine().is_none() {
        return true;
    }
    let view_ready = match s.section {
        Section::Trash => matches!(
            s.trash.view,
            ente_feature_trash::TrashViewState::Ready { .. }
                | ente_feature_trash::TrashViewState::ConfirmingEmpty { .. }
                | ente_feature_trash::TrashViewState::Failed { .. }
        ),
        Section::Archive => matches!(
            s.archive.view,
            ente_feature_trash::ArchiveViewState::Ready { .. } | ente_feature_trash::ArchiveViewState::Failed { .. }
        ),
        _ => return true,
    };
    let screen = if s.section == Section::Trash {
        PagedScreen::Trash
    } else {
        PagedScreen::Archive
    };
    view_ready
        && !s.trash_link.pending_queries.iter().any(|(_, p)| p.screen == screen)
        && !matches!(s.trash_link.state, LinkState::InFlight { .. })
}

/// Redacted agent-driver summary fields (counts + one days-left sample).
pub(crate) fn state_json(s: &State) -> serde_json::Value {
    fn variant_name(v: impl std::fmt::Debug) -> String {
        let text = format!("{v:?}");
        match text.find([' ', '{']) {
            Some(at) => text[..at].to_string(),
            None => text,
        }
    }
    let trash_item = s.trash.view.items().first();
    serde_json::json!({
        "section": match s.section {
            Section::Photos => "Photos", Section::Search => "Search", Section::Albums => "Albums",
            Section::Feed => "Feed", Section::Links => "Links", Section::Map => "Map",
            Section::Settings => "Settings", Section::Trash => "Trash", Section::Archive => "Archive",
        },
        "gallery_selection": s.gallery.model.selection.count(),
        "trash": {
            "state": variant_name(&s.trash.view),
            "items": s.trash.view.items().len(), "total": s.trash.view.total(),
            "selected": s.trash.selection.len(),
            "days_left": trash_item.map(|i| days_left_label(i.delete_by, s.trash.now_micros)),
        },
        "archive": {
            "state": variant_name(&s.archive.view),
            "items": s.archive.view.items().len(), "total": s.archive.view.total(),
            "selected": s.archive.selection.len(),
        },
    })
}

fn trash_scene_apply<const I: usize>(s: &mut State) {
    s.section = Section::Trash;
    s.trash = ente_feature_trash::fixture::trash_scene(ente_feature_trash::fixture::SCENES_TRASH[I]);
}

fn archive_scene_apply<const I: usize>(s: &mut State) {
    s.section = Section::Archive;
    s.archive = ente_feature_trash::fixture::archive_scene(ente_feature_trash::fixture::SCENES_ARCHIVE[I]);
}

/// Every T2 scene for `--scene` registration (names pinned to the fixture lists by test).
pub(crate) fn scenes() -> Vec<crate::Scene> {
    use ente_feature_trash::fixture::{SCENES_ARCHIVE as A, SCENES_TRASH as T};
    macro_rules! run {
        ($f:ident, $names:expr, [$($i:tt),+]) => { vec![$(( $names[$i], $f::<$i> as fn(&mut crate::State) ),)+] };
    }
    let mut scenes: Vec<crate::Scene> = run!(trash_scene_apply, T, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    scenes.extend(run!(archive_scene_apply, A, [0, 1, 2, 3, 4, 5]));
    scenes
}

/// One `Event::Mutate` reply (wiring intercept): route, advance, send the next release.
/// The send runs even when routing changed the UI: `route_reply` returns `true`
/// for most successes, and short-circuiting on it would strand the released
/// request `InFlight` with nobody left to send it (`pump` only runs from `Idle`).
pub(crate) fn on_mutate(s: &mut State, reply: MutateReply) -> bool {
    let changed = route_reply(s, reply);
    let sends = link_step(
        &mut s.trash_link.state,
        &mut s.trash_link.queue,
        LinkEvent::Reply {
            attempt: reply.attempt(),
        },
    );
    let sent = send_all(s, sends);
    changed || sent
}
