//! App frame pump: boot answers, engine answers, the one-shot resend timer, queued auth
//! requests and gallery work (`docs/design/auth.md` §2, §3).
//!
//! Everything here is nonblocking: the engine and its start run on their own threads and
//! wake the window. One engine event stream feeds both machines, so auth and gallery see
//! the same order.

use ente_feature_auth::effects::dispatch_and_run;
use ente_feature_auth::{AuthError, AuthErrorKind, AuthEvent};
use ente_feature_gallery::machine::GalleryEvent;
use ente_sync::{AuthTicket, Command, Event as EngineEvent, Operation};
use rune::{KeyEvent, Tx};

use crate::boot::{self, BootEvent, BootState};
use crate::{Root, Section, State, refresh_calendar};
use ente_feature_auth::link::{self as auth_link, TimerEvent};

/// Snapshot/bench readiness: the gallery must be laid out and settled while it
/// shows, but the auth tree builds no gallery, so an auth scene with a nonempty
/// fixture is ready once sampling ends instead of waiting out the settle limit.
pub(crate) fn ready(s: &State) -> bool {
    // A fixture skeleton has no engine work to settle; waiting for `settled()` would time
    // out the `gallery-loading` and `albums-loading` snapshots. An open viewer screen (or
    // the auth tree) builds no gallery layout, so those fixtures are ready once sampling ends.
    let fixture_loading = (s.gallery.model.source() == ente_feature_gallery::machine::Source::Fixture
        && matches!(
            s.gallery.model.feed,
            ente_feature_gallery::machine::FeedState::Loading { .. }
        ))
        || (matches!(s.engine_config, crate::boot::EngineConfig::Fixture)
            && matches!(
                s.albums.state(),
                ente_feature_albums::machine::AlbumsState::Loading { .. }
            ));
    let section_ready = match s.section {
        Section::Photos => s.gallery.settled(),
        Section::Albums => crate::album_link::settled(s),
        Section::Trash | Section::Archive | Section::Hidden => crate::trash_link::section_ready(s),
        _ => true,
    };
    (fixture_loading || s.root() == Root::Viewer || s.root() == Root::Auth || section_ready)
        && !s.gallery.scroll.scene_settling()
        && !s.report.is_sampling()
}

/// Whether the showing section has no background work a presented frame
/// cannot show: gallery tiles still loading or decodes in flight (Photos),
/// album queries outstanding (Albums). Auth and viewer roots have no such
/// gate, mirroring [`ready`]'s section rule without its fixture shortcut
/// (always true under the agent driver). The driver's `wait idle` needs
/// this because frame quiet plus a stable presented tree cannot see
/// in-flight thumbnail fetches: a poll can consume an answer and submit
/// its decode without asking for another frame, and decoded pixels never
/// enter the tree hash (#148).
pub(crate) fn section_settled(s: &State) -> bool {
    match s.root() {
        Root::Main => match s.section {
            Section::Photos => s.gallery.settled(),
            Section::Albums => crate::album_link::settled(s),
            Section::Trash | Section::Archive | Section::Hidden => crate::trash_link::section_ready(s),
            Section::Search | Section::Feed | Section::Links | Section::Map | Section::Settings => true,
        },
        Root::Auth | Root::Viewer => true,
    }
}

/// `Esc` while the auth tree shows and nothing inside it has focus. The card's
/// `on_key_preview` (`features/ente-feature-auth/src/screen.rs`) only runs for
/// a focused subtree, so unfocused screens would swallow it; Rune routes keys
/// no focused handler consumed here, and every key while nothing has focus
/// (rune rev `45e2375`, `crates/rune/src/runtime/input/keys.rs` `route_key`),
/// so this never double-fires with the preview. An open viewer gets keys first
/// through the same unfocused fallback; the feature owns their mapping.
pub(crate) fn auth_esc(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.root() == Root::Viewer {
        return s.viewer.key(ev, tx);
    }
    if s.root() == Root::Auth {
        return ente_feature_auth::screen::esc_unfocused(&mut s.auth, ev, tx);
    }
    // Ctrl/Cmd+K opens (or refocuses) search unless Settings is open
    // (`SearchBar.tsx:98-110`); `search_link::open` owns the refusal.
    if crate::search_link::is_open_chord(ev) {
        return crate::search_link::open(s);
    }
    // Unfocused Escape on the gallery clears its selection (G1 deferred this shell
    // route; `use-selection-shortcuts.ts:62` at `82415edd`). Focused Escape already
    // cleared it through the gallery view's key preview. The Trash and Archive
    // screens have no key preview, so their selections clear here too.
    if ev.key == rune::Key::Escape {
        match s.section {
            Section::Photos if s.gallery.model.selection.is_selecting() => {
                return s
                    .gallery
                    .selection_event(ente_feature_gallery::selection::SelectionEvent::ClearRequested);
            }
            Section::Trash if !s.trash.selection.is_empty() => {
                s.trash.clear_selection();
                return true;
            }
            Section::Archive if !s.archive.selection.is_empty() => {
                s.archive.clear_selection();
                return true;
            }
            Section::Hidden if !s.hidden.selection.is_empty() => {
                s.hidden.clear_selection();
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Window regained focus: pull while signed in, matching the official desktop
/// subscription (`web/apps/photos/src/components/gallery/hooks/use-gallery-library.ts:228-233`
/// at rev 82415edd: `subscribeMainWindowFocus` fires a silent `remotePull`).
/// A flurry of focus changes cannot stack syncs: the engine scheduler coalesces
/// requests while one runs (`SyncPhase::ReconcileQueued`, `engine.rs`).
pub(crate) fn window_focus(s: &mut State, focused: bool, _tx: &mut Tx) {
    request_sync_on_focus(s, focused);
}

/// Send the focus sync when signed in with a linked engine (the viewer root
/// included: the gallery behind it still consumes sync answers). Losing
/// focus, signed-out screens and fixture scenes send nothing: a signed-out
/// engine would answer `Sync` with a login-required error event and wake
/// the UI for nothing.
pub(crate) fn request_sync_on_focus(s: &mut State, focused: bool) {
    if !focused || !matches!(s.auth.auth(), ente_feature_auth::AuthState::SignedIn(_)) {
        return;
    }
    if let Some(engine) = s.engine() {
        let generation = s.gallery.model.tiles.generation();
        let _ = engine.send(Command::Sync { generation });
    }
}

/// `AppSpec::poll` entry point.
pub(crate) fn app_poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    poll_scheme_claim(s);
    let mut changed = false;
    // Settle the Fit host's answers without waiting for a frame; GPU work runs in render.
    if s.fit_wake.swap(false, std::sync::atomic::Ordering::AcqRel) {
        s.fit.borrow_mut().pump(None, None);
        changed = true;
    }
    if let Some(result) = s.engine_boot.poll() {
        let event = match result {
            Ok(engine) => BootEvent::Started(engine),
            Err(message) => BootEvent::StartFailed(message),
        };
        changed |= run_boot(s, event, tx);
    }
    // Launch on a presented frame, or immediately when the window is hidden: Electron keeps
    // syncing while hidden (`desktop/src/main.ts:178-186` @82415edd), and a hidden window
    // never receives a presented frame. A poll can also be Rune's same-frame follow-up, so a
    // poll count is never enough on its own (`el/tx.rs:233-236`).
    if matches!(&s.boot, BootState::Starting) {
        if !tx.window_visible() {
            changed |= run_boot(s, BootEvent::FrameDrawn, tx);
        } else {
            tx.read_presented("auth-splash", |s: &mut State, drawn, tx| {
                if drawn.is_some() {
                    let _ = run_boot(s, BootEvent::FrameDrawn, tx);
                    tx.request_poll();
                } else {
                    // The read runs before this poll's commit, so the first pass has no
                    // presented splash yet. Ask for exactly one more frame from the read
                    // itself (a one-shot, not a per-poll re-arm); the next read sees the
                    // frame that was just presented. Hidden windows never register it.
                    tx.wake_after(std::time::Duration::ZERO);
                }
            });
        }
    }
    // An engine answer handled below must see this poll's clock, not the previous poll's:
    // a retry due between the two would otherwise already look expired to the next drain.
    s.gallery.model.now = now;
    if let Some(engine) = s.engine() {
        for event in engine.drain_events() {
            // Albums owns its own `QueryOwner` and ignores every answer stamped otherwise.
            changed |= s.albums.engine_event(&event);
            changed |= engine_event(s, event, now, tx);
        }
    }
    #[cfg(test)]
    if let Some(event) = s.test_event.take() {
        changed |= s.albums.engine_event(&event);
        changed |= engine_event(s, event, now, tx);
    }
    if let Some(event) = auth_link::timer_step(&mut s.resend, TimerEvent::Poll, now) {
        dispatch_and_run(&mut s.auth, vec![event], tx);
        changed = true;
    }
    changed |= drain_auth_requests(s, now, tx);
    changed |= crate::viewer_host::poll(s, now, tx);
    changed |= s.gallery.poll(now, tx);
    changed |= s.albums.poll();
    // The panel's own view dispatches Close/Retry/Stop itself; collect its outbox, then let
    // the upload engine link (slice U4) drain `upload_effects` and answer as EngineReply.
    crate::upload_shell::collect_effects(s);
    changed |= crate::upload_shell::link_tick(s, now, tx);
    changed |= crate::trash_link::tick(s);
    changed |= crate::hidden_link::tick(s);
    changed |= crate::search_link::tick(s, now, tx);
    changed |= retire_grid(s);
    changed |= crate::album_link::tick(s, now, tx);
    changed |= refresh_calendar(
        s,
        ente_feature_gallery::calendar_clock::MidnightEvent::Poll { clock: now },
        tx,
    );
    s.report.observe(&s.gallery);
    if let Some(due) = auth_link::timer_due(&s.resend) {
        tx.wake_after(std::time::Duration::from_secs_f64((due - now).max(0.0)));
    }
    changed
}

/// Step the engine-lifetime machine and run its effects.
fn run_boot(s: &mut State, event: BootEvent, tx: &mut Tx) -> bool {
    let failure = match &event {
        BootEvent::StartFailed(failure) => Some(failure.clone()),
        _ => None,
    };
    let failed = failure.is_some();
    let effects = boot::step(&mut s.boot, event);
    let mut changed = !effects.is_empty() || failed;
    for effect in effects {
        match effect {
            boot::BootEffect::StartEngine { previous } => {
                let Some(waker) = s.waker.clone() else {
                    log::warn!("engine launch requested before setup");
                    let _ = boot::step(
                        &mut s.boot,
                        BootEvent::StartFailed(boot::BootFailure::Start("no window waker".into())),
                    );
                    boot_error(s, AuthErrorKind::EngineFatal, tx);
                    changed = true;
                    continue;
                };
                s.engine_boot.start(s.engine_config.clone(), waker, previous);
            }
            boot::BootEffect::LinkGallery(handle) => {
                s.fit.borrow_mut().spawn = engine_spawn(handle.clone());
                // Each consumer takes its own identity from the shared handle; answers echo it.
                let albums_owner = handle.query_owner();
                s.albums.link_engine(handle.clone(), albums_owner);
                crate::trash_link::link_engines(s, &handle);
                crate::search_link::link_engine(s, &handle);
                s.gallery.link_engine(handle);
                changed = true;
            }
        }
    }
    if let Some(failure) = failure {
        let kind = match failure {
            boot::BootFailure::AlreadyRunning => AuthErrorKind::AlreadyRunning,
            boot::BootFailure::Start(message) => {
                log::warn!("engine start failed: {message}");
                AuthErrorKind::EngineFatal
            }
        };
        boot_error(s, kind, tx);
    }
    changed
}

/// The engine never opened: the auth machine shows its terminal boot screen.
fn boot_error(s: &mut State, kind: AuthErrorKind, tx: &mut Tx) {
    dispatch_and_run(
        &mut s.auth,
        vec![AuthEvent::EngineError {
            attempt: None,
            error: AuthError::new(kind),
        }],
        tx,
    );
}

fn engine_event(s: &mut State, event: EngineEvent, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    // Leased viewer answers carry move-only leases and terminal replies: take them
    // here. Nothing downstream consumes them (auth and gallery ignore viewer
    // traffic), so the rest of the pump is skipped for these events.
    if let EngineEvent::Viewer(reply) = event {
        let ticket = reply.ticket();
        if let Some(answer) = reply.take() {
            changed |= crate::viewer_host::answer(s, now, ticket, answer, tx);
        }
        return changed;
    }
    if let EngineEvent::Upload(reply) = event {
        changed |= crate::upload_link::on_reply(s, reply, tx);
        return changed;
    }
    if crate::album_link::owns(s, &event) {
        return crate::album_link::answer(s, event, now, tx);
    }
    // Trash/Archive/Hidden link answers; foreign owners fall through below.
    match &event {
        EngineEvent::Mutate(reply) => {
            changed |= crate::trash_link::on_mutate(s, *reply);
            return changed;
        }
        EngineEvent::PasswordVerified { attempt, ok } => {
            changed |= crate::hidden_link::on_password_verified(s, *attempt, *ok);
            return changed;
        }
        EngineEvent::QueryAnswer {
            owner,
            ticket,
            query,
            result,
        } => {
            if let Some(answered) =
                crate::trash_link::on_query_answer(s, *owner, *ticket, query.clone(), result.clone())
            {
                changed |= answered;
                return changed;
            }
            if let Some(answered) =
                crate::hidden_load::on_query_answer(s, *owner, *ticket, query.clone(), result.clone())
            {
                changed |= answered;
                return changed;
            }
            if let Some(answered) =
                crate::search_link::on_query_answer(s, *owner, *ticket, query.clone(), result.clone())
            {
                changed |= answered;
                return changed;
            }
        }
        EngineEvent::SyncDone(_) => {
            changed |= crate::album_link::synced(s);
            changed |= crate::trash_link::on_sync_done(s);
            changed |= crate::search_link::on_sync_done(s, now, Some(&mut *tx));
        }
        EngineEvent::AuthChanged(ente_sync::auth::AuthState::SignedOut) => {
            s.album.retire();
            crate::trash_link::signed_out(s);
            crate::hidden_link::signed_out(s);
            crate::search_link::signed_out(s);
        }
        _ => {}
    }
    let boot_event = match &event {
        EngineEvent::AuthChanged(_) => Some(BootEvent::Resumed),
        EngineEvent::Error {
            operation: Operation::Engine,
            ..
        } => {
            s.album.retire();
            Some(BootEvent::WorkerLost)
        }
        _ => None,
    };
    if let Some(event) = boot_event {
        changed |= run_boot(s, event, tx);
    }
    let answers = auth_link::events(&s.auth, &event);
    if !answers.is_empty() {
        dispatch_and_run(&mut s.auth, answers, tx);
        changed = true;
    }
    if let EngineEvent::ViewerProgress { ticket, progress } = &event {
        changed |= crate::viewer_host::progress(s, now, *ticket, *progress, tx);
    }
    // The gallery consumes the same stream (timeline, sync, thumbnails); it ignores auth
    // answers. One pump keeps ordering identical for both machines.
    changed |= s.gallery.handle(GalleryEvent::Engine(event), Some(tx));
    changed |= drain_auth_requests(s, now, tx);
    changed
}

/// Send every request the view queued. A request the engine refuses becomes the attempt's
/// terminal error, so `Busy`/resend `Sending` never waits forever.
fn drain_auth_requests(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    // Retry refused fences first: a live poll must never commit unfenced.
    let pending = std::mem::take(&mut s.pending_retires);
    let refused: Vec<_> = pending.into_iter().filter(|a| !retire_passkey(s, *a)).collect();
    s.pending_retires.extend(refused);
    let mut changed = false;
    loop {
        let requests = s.auth.take_requests();
        if requests.is_empty() {
            // Pending fences keep the poll coming back until admitted.
            return changed || !s.pending_retires.is_empty();
        }
        changed = true;
        for request in requests {
            #[cfg(test)]
            if matches!(&request, ente_feature_auth::AuthRequest::Logout) {
                s.auth_logout_requests += 1;
            }
            match request {
                ente_feature_auth::AuthRequest::ArmResendCooldown { timer, secs } => {
                    let _ = auth_link::timer_step(&mut s.resend, TimerEvent::Arm { timer, secs }, now);
                }
                ente_feature_auth::AuthRequest::DisarmResendCooldown => {
                    let _ = auth_link::timer_step(&mut s.resend, TimerEvent::Disarm, now);
                }
                ente_feature_auth::AuthRequest::RestartEngine => {
                    changed |= run_boot(s, BootEvent::Restart, tx);
                }
                ente_feature_auth::AuthRequest::RetirePasskey { attempt } => {
                    if !retire_passkey(s, attempt) && !s.pending_retires.contains(&attempt) {
                        s.pending_retires.push(attempt);
                    }
                }
                ente_feature_auth::AuthRequest::OpenBrowser { url } => {
                    open_browser(tx, &url);
                }
                request => {
                    let answers = match s.engine() {
                        Some(engine) => auth_link::send(engine, request),
                        None => no_engine_answer(&request),
                    };
                    if !answers.is_empty() {
                        dispatch_and_run(&mut s.auth, answers, tx);
                    }
                }
            }
        }
    }
}

/// The one sanctioned `Tx::open_url` site (`clippy.toml`): passkey hand-off.
#[expect(clippy::disallowed_methods)] // reason: platform boundary for external URLs the shell itself opens
fn open_browser(tx: &mut Tx, url: &ente_sync::auth::PasskeyUrl) {
    if let Err(error) = tx.open_url(url) {
        log::warn!("passkey browser handoff was refused: {error}");
    }
}

/// Admit one poll retirement; `false` keeps it pending. No engine: `true`.
fn retire_passkey(s: &State, attempt: ente_feature_auth::Attempt) -> bool {
    match s.engine() {
        Some(engine) => {
            let ticket = AuthTicket {
                generation: engine.worker_generation(),
                attempt,
            };
            engine.send(Command::RetireAuth { ticket }).is_ok()
        }
        None => true,
    }
}

/// Claim the `ente` scheme with the OS, like Electron's
/// `setAsDefaultProtocolClient("ente")` (`desktop/src/main.ts:140` @82415edd), so
/// the browser finish redirect reaches `on_open_url` on macOS/Windows. Linux and
/// unbundled builds answer `Unsupported`: the waiting caption then stays on the
/// manual-check copy and the outcome is recorded on the auth view.
fn poll_scheme_claim(s: &mut State) {
    if matches!(s.scheme_claim, crate::SchemeClaim::NotStarted) {
        let Some(handle) = s.app_handle.clone() else { return };
        s.scheme_claim = crate::SchemeClaim::Pending(Box::pin(handle.register_url_scheme("ente")));
    }
    let outcome = match &mut s.scheme_claim {
        crate::SchemeClaim::Pending(claim) => Some(
            claim
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop())),
        ),
        _ => None,
    };
    match outcome {
        Some(std::task::Poll::Ready(Ok(()))) => {
            s.scheme_claim = crate::SchemeClaim::Settled;
            s.auth.set_deep_link_registered(true);
        }
        Some(std::task::Poll::Ready(Err(error))) => {
            let kind = match error {
                rune::UrlSchemeError::Invalid => "invalid",
                rune::UrlSchemeError::Unsupported(_) => "unsupported",
                rune::UrlSchemeError::Failed(_) => "failed",
            };
            log::warn!("ente:// scheme registration refused ({kind}); completion stays manual");
            s.scheme_claim = crate::SchemeClaim::Settled;
        }
        _ => {}
    }
}

/// OS deep-link intake: `ente://app/passkeys/finish` is buffered and re-polled
/// server-side; a stale link fails closed. Never log the URL.
pub(crate) fn passkey_deep_link(s: &mut State, url: &str, tx: &mut Tx) {
    let after_scheme = url
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("ente://"))
        .and_then(|_| url.get(7..));
    let route_ok = after_scheme.is_some_and(|rest| {
        rest.strip_prefix("app/passkeys/finish")
            .is_some_and(|tail| tail.is_empty() || tail.starts_with(['?', '#', '/']))
    }) && url.len() <= 8192;
    if !route_ok {
        return;
    }
    s.auth.set_deep_link(url.to_string());
    dispatch_and_run(&mut s.auth, vec![AuthEvent::PasskeyDeepLinkArrived], tx);
}

/// Scenes and headless runs have no engine: a submitted attempt still gets one terminal
/// answer instead of staying Busy.
fn no_engine_answer(request: &ente_feature_auth::AuthRequest) -> Vec<AuthEvent> {
    use ente_feature_auth::AuthRequest;
    match request {
        AuthRequest::Auth { attempt, .. } => vec![AuthEvent::EngineError {
            attempt: Some(*attempt),
            error: AuthError::new(AuthErrorKind::Transient),
        }],
        // No engine to fence against; retirement is fire-and-forget.
        AuthRequest::RetirePasskey { .. } => Vec::new(),
        AuthRequest::OpenBrowser { .. } => Vec::new(),
        // Fixture mode cannot log out: no command was admitted, so keep the session return
        // path instead of claiming cleanup failed.
        AuthRequest::Logout => vec![AuthEvent::LogoutNotAdmitted],
        // reason: the resend timer and engine restart are shell-owned.
        AuthRequest::ArmResendCooldown { .. } | AuthRequest::DisarmResendCooldown | AuthRequest::RestartEngine => {
            Vec::new()
        }
    }
}

/// Runs Fit decodes on the engine's runtime (PLAN D3). A refused command drops its job, whose
/// permit then answers the attempt.
fn engine_spawn(handle: ente_sync::EngineHandle) -> ente_feature_viewer::fit::Spawn {
    std::rc::Rc::new(move |job: ente_feature_viewer::fit::Job| {
        let command = ente_sync::Command::Blocking(ente_sync::BlockingJob::new(job));
        if let Err(refused) = handle.send(command) {
            log::warn!("viewer: engine refused a decode job ({:?})", refused.reason);
        }
    })
}

// web/apps/photos/src/components/FileList.tsx:1215-1219,1289-1305 @82415edd
// uses the same thumbnail for each collection, with Trash adding its expiry overlay.
impl ente_ui::GridThumbnails for State {
    fn show_tiles(&mut self, ids: Vec<i64>, tile: f32, scale: f32) -> bool {
        self.gallery.handle(
            GalleryEvent::SectionRows {
                ids,
                target_px: ente_feature_gallery::budget::target_px(tile, scale),
            },
            None,
        )
    }

    fn tile_pixels(&self, id: i64) -> Option<&rune::Pixels> {
        self.gallery.model.tiles.get(&id).map(|tile| &tile.pixels)
    }
}

/// Empty, loading and unmounted lists have no visible-row callback to cancel their work.
fn retire_grid(s: &mut State) -> bool {
    use ente_feature_gallery::machine::GridState;
    if s.gallery.model.grid_state != GridState::Section || s.gallery.model.tiles.window.is_empty() {
        return false;
    }
    let showing = match s.section {
        Section::Trash => s.trash.row_count() > 0,
        Section::Archive => s.archive.row_count() > 0,
        Section::Hidden => s.hidden.row_count() > 0,
        Section::Search => crate::search_link::wants_thumbs(s),
        _ => false,
    };
    !showing
        && s.gallery.handle(
            GalleryEvent::SectionRows {
                ids: Vec::new(),
                target_px: s.gallery.model.tiles.target_px,
            },
            None,
        )
}
