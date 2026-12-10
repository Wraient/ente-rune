//! Real-engine cover tests: a resumed fixture engine (`ente_sync::test_support`) answers
//! the albums query from its replica and fetches covers through the production scheduler,
//! media worker, publish, fence and pool. No hand-built thumbnail answer: held answers
//! are real engine events delivered at the boundary under test.
#![forbid(unsafe_code)]

use std::sync::Arc;

use ente_sync::auth::AuthState;
use ente_sync::{Config, Engine, Event as EngineEvent};

use super::Albums;
use super::fixture;
use super::machine::{AlbumsEvent, AlbumsState, CoverState};

/// A real engine on a throwaway profile: no session, no network (`test.invalid`).
fn engine() -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().expect("temporary profile");
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    let engine = Engine::start(config, Arc::new(|| ())).expect("engine starts");
    (dir, engine)
}

fn signed_in() -> EngineEvent {
    EngineEvent::AuthChanged(AuthState::SignedIn {
        user_id: 7,
        resumed: true,
    })
}

fn signed_out() -> EngineEvent {
    EngineEvent::AuthChanged(AuthState::SignedOut)
}

/// The fixture account's cache dir, plus a wake channel, for one real signed-in engine.
struct RealEngine {
    dir: tempfile::TempDir,
    engine: Engine,
    cache: std::path::PathBuf,
    wake: std::sync::mpsc::Receiver<()>,
}

/// Starts the real engine resumed into `user_id`'s fixture session, with the replica seeded
/// by `seed` and the album-and-cover pairs staged as decrypted cache bytes, so the media
/// worker needs no network.
fn real_engine(
    user_id: i64,
    albums: &[(i64, i64)],
    contents: impl Fn(i64) -> Vec<u8>,
    plaintext_fallback: bool,
) -> RealEngine {
    let dir = tempfile::tempdir().expect("temporary profile");
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 1 << 20,
        plaintext_session_fallback: plaintext_fallback,
    };
    let (wake_tx, wake) = std::sync::mpsc::channel();
    let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = wake_tx.send(());
    });
    let pairs = albums.to_vec();
    let started = ente_sync::test_support::start(config, waker, user_id, move |store| {
        for &(album, cover) in &pairs {
            store.apply_collections(
                &[(
                    album,
                    Some(ente_store::Collection {
                        id: album,
                        name: format!("Album {album}"),
                        kind: "album".into(),
                        visibility: "visible".into(),
                        remote_json: format!(
                            r#"{{"id":{album},"owner":{{"id":{user_id}}},"encryptedKey":"","type":"album","updationTime":{album}}}"#
                        ),
                    }),
                )],
                &[],
                album,
            )?;
            store.apply_files(
                album,
                &[ente_store::FileChange {
                    id: cover,
                    file: Some(ente_store::File {
                        owner_id: 0,
                        id: cover,
                        title: format!("{cover}.jpg"),
                        creation_time: 2,
                        kind: "image".into(),
                        width: None,
                        height: None,
                        visibility: "visible".into(),
                    }),
                    remote_json: "{}".into(),
                }],
                &[],
                2,
            )?;
        }
        Ok(())
    })
    .expect("engine starts");
    std::fs::create_dir_all(&started.cache_dir).expect("owner cache dir");
    for &(_, cover) in albums {
        std::fs::write(started.cache_dir.join(format!("{cover}.jpg")), contents(cover)).expect("cache write");
    }
    RealEngine {
        dir,
        engine: started.engine,
        cache: started.cache_dir,
        wake,
    }
}

/// Feeds the real engine's events to `albums` until `done` holds, failing on a stall. The
/// shell's pump is exactly this: drain, feed the feature, let its effects run.
fn pump_until(
    engine: &Engine,
    wake: &std::sync::mpsc::Receiver<()>,
    albums: &mut Albums,
    mut done: impl FnMut(&Albums) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !done(albums) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "the real engine did not answer in time");
        wake.recv_timeout(left).expect("the real engine stalled");
        for event in engine.drain_events() {
            albums.engine_event(&event);
        }
    }
}

/// [`pump_until`] but thumbnail answers are held back instead of fed, so a test can deliver
/// one at the exact boundary it wants to probe. `done` sees the held answers.
fn pump_holding_thumbnails(
    engine: &Engine,
    wake: &std::sync::mpsc::Receiver<()>,
    albums: &mut Albums,
    mut done: impl FnMut(&Albums, &[EngineEvent]) -> bool,
) -> Vec<EngineEvent> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut held = Vec::new();
    while !done(albums, &held) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "the real engine did not answer in time");
        wake.recv_timeout(left).expect("the real engine stalled");
        for event in engine.drain_events() {
            if matches!(
                event,
                EngineEvent::ThumbnailReady { .. } | EngineEvent::ThumbnailFailed { .. }
            ) {
                held.push(event);
            } else {
                albums.engine_event(&event);
            }
        }
    }
    held
}

fn ready_albums(albums: &Albums) -> bool {
    matches!(albums.state(), AlbumsState::Ready(_))
}

fn ready_with_no_fetches(albums: &Albums) -> bool {
    matches!(albums.state(), AlbumsState::Ready(data) if data.covers.fetching().is_empty())
}

/// A real engine resumed from its fixture session, its albums query answered from the
/// replica, its cover fetched through the scheduler and media worker, published, decoded in
/// the pool and painted. No answer is hand-built.
#[test]
fn real_engine_query_fetch_and_publish_paint_the_album_photo() {
    let real = real_engine(7, &[(1, 33)], |_| ente_media::synthetic::jpeg(11), true);
    let handle = real.engine.handle();
    let owner = handle.query_owner();
    let ui: rune::Waker = Arc::new(|| {});
    let mut albums = Albums::loading().with_manual_decoder();
    albums.start(&ui);
    albums.link_engine(handle, owner);
    pump_until(&real.engine, &real.wake, &mut albums, ready_albums);
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("the engine's album query publishes the list")
    };
    assert_eq!(data.albums.iter().map(|album| album.id).collect::<Vec<_>>(), vec![1]);
    assert_eq!(
        data.albums[0].cover_file_id,
        Some(33),
        "the cover is the album's newest file"
    );
    // The engine's own list drives admission: the visible row asks for the cover file.
    albums.handle(
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        None,
    );
    albums.handle(AlbumsEvent::VisibleRows(0..100), None);
    pump_until(&real.engine, &real.wake, &mut albums, ready_with_no_fetches);
    assert!(albums.drive_decodes() > 0, "the answered bytes decode in the pool");
    albums.poll();
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("still ready")
    };
    let (width, height, painted) = data.covers.get(&1).expect("cover").pixels.to_rgba().expect("painted");
    let expected = ente_media::decode_cover(&ente_media::synthetic::jpeg(11), 144).expect("fixture decodes");
    assert_eq!((width, height), (expected.width, expected.height));
    assert!(
        painted == expected.pixels,
        "the album's photo paints, not a placeholder"
    );
    assert!(matches!(
        data.covers.get(&1).map(|cover| &cover.state),
        Some(CoverState::Ready { .. })
    ));
    assert!(albums.settled(), "all answers in: idle draws no frames");
    real.engine.shutdown().expect("engine stops");
    drop(real.dir);
}

/// A decode failure through the real pool leaves that cover a placeholder and keeps the
/// others painted: fail closed, no timer, settled.
#[test]
fn real_engine_decode_failure_fails_the_cover_closed() {
    let real = real_engine(
        7,
        &[(1, 33), (2, 44)],
        |cover| {
            if cover == 33 {
                ente_media::synthetic::jpeg(11)
            } else {
                b"not a jpeg".to_vec()
            }
        },
        true,
    );
    let handle = real.engine.handle();
    let owner = handle.query_owner();
    let ui: rune::Waker = Arc::new(|| {});
    let mut albums = Albums::loading().with_manual_decoder();
    albums.start(&ui);
    albums.link_engine(handle, owner);
    pump_until(&real.engine, &real.wake, &mut albums, ready_albums);
    albums.handle(
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        None,
    );
    albums.handle(AlbumsEvent::VisibleRows(0..100), None);
    pump_until(&real.engine, &real.wake, &mut albums, ready_with_no_fetches);
    albums.drive_decodes();
    albums.poll();
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("still ready")
    };
    assert!(matches!(
        data.covers.get(&1).map(|cover| &cover.state),
        Some(CoverState::Ready { .. })
    ));
    assert!(
        matches!(data.covers.get(&2).map(|cover| &cover.state), Some(CoverState::Failed)),
        "a decode failure is terminal for this mount"
    );
    assert!(albums.settled(), "a failed cover arms no timer");
    real.engine.shutdown().expect("engine stops");
    drop(real.dir);
}

/// A late answer from the previous session can never stand in for the next session's
/// fetch: both sessions mint attempt 0 for the same album and file, and only the engine
/// generation fence tells them apart. This is the logout→login hazard on a shared machine.
#[test]
fn late_answer_from_the_previous_session_cannot_paint_the_new_cover() {
    let real = real_engine(7, &[(1, 33)], |_| ente_media::synthetic::jpeg(11), true);
    let handle = real.engine.handle();
    let owner = handle.query_owner();
    let ui: rune::Waker = Arc::new(|| {});
    let mut albums = Albums::loading().with_manual_decoder();
    albums.start(&ui);
    albums.link_engine(handle.clone(), owner);
    let thumb_owner = albums.thumb_owner().expect("linked");
    pump_until(&real.engine, &real.wake, &mut albums, ready_albums);
    albums.handle(
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        None,
    );
    albums.handle(AlbumsEvent::VisibleRows(0..100), None);
    // The first session's real answer is captured and held: the shell could still deliver
    // it after a sign-out queued in the same batch.
    let mut first = pump_holding_thumbnails(&real.engine, &real.wake, &mut albums, |_, held| !held.is_empty());
    assert_eq!(first.len(), 1, "the first session's cover fetched for real");
    assert!(
        matches!(first[0], EngineEvent::ThumbnailReady { .. }),
        "the cached cover publishes as a ready answer"
    );
    let old = first.remove(0);
    let fenced = handle.thumbnail_generation(thumb_owner);
    assert!(albums.engine_event(&signed_out()));
    assert!(matches!(albums.state(), AlbumsState::Loading { .. }));
    assert_eq!(
        handle.thumbnail_generation(thumb_owner),
        fenced.saturating_add(1),
        "sign-out fences the real engine past the live fetch"
    );
    // The next session's bytes differ; its ids and attempts restart at 0.
    std::fs::write(real.cache.join("33.jpg"), ente_media::synthetic::jpeg(22)).expect("cache rewrite");
    albums.engine_event(&signed_in());
    let mut next = pump_holding_thumbnails(
        &real.engine,
        &real.wake,
        &mut albums,
        |albums, _| matches!(albums.state(), AlbumsState::Ready(data) if !data.covers.fetching().is_empty()),
    );
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("the new session re-admits the cover")
    };
    let live: Vec<(i64, i64, u64)> = data.covers.fetching();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].0, 1);
    assert_eq!(live[0].1, 33);
    assert!(
        matches!(
            data.covers.get(&1).map(|cover| &cover.state),
            Some(CoverState::Fetching { engine_generation, .. }) if *engine_generation == fenced.saturating_add(1)
        ),
        "the new fetch names the fenced generation"
    );
    let old_token = match &old {
        EngineEvent::ThumbnailReady { token, .. } => *token,
        _ => panic!("the held answer is a ready thumbnail"),
    };
    assert_eq!(
        live[0].2, old_token,
        "both sessions mint token 0 for this file: only the generation fence separates them"
    );
    // The old answer names the previous generation: it matches no live fetch.
    assert!(
        !albums.engine_event(&old),
        "the previous session's answer matches nothing"
    );
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("still ready")
    };
    assert!(
        matches!(
            data.covers.get(&1).map(|cover| &cover.state),
            Some(CoverState::Fetching { .. })
        ),
        "the new fetch keeps its own attempt: the old answer did not consume it"
    );
    if next.is_empty() {
        next = pump_holding_thumbnails(&real.engine, &real.wake, &mut albums, |_, held| !held.is_empty());
    }
    for event in &next {
        albums.engine_event(event);
    }
    albums.drive_decodes();
    albums.poll();
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("still ready")
    };
    let (_, _, painted) = data.covers.get(&1).expect("cover").pixels.to_rgba().expect("painted");
    let current = ente_media::decode_cover(&ente_media::synthetic::jpeg(22), 144).expect("fixture decodes");
    let previous = ente_media::decode_cover(&ente_media::synthetic::jpeg(11), 144).expect("fixture decodes");
    assert!(painted == current.pixels, "the new session's cover paints");
    assert!(previous.pixels != current.pixels, "the fixture images differ");
    // A second sign-out fences too, even though the painted cover is no longer fetching:
    // a retired fetch can still have a queued answer naming token 0 at this generation.
    let settled_generation = handle.thumbnail_generation(thumb_owner);
    assert!(albums.engine_event(&signed_out()));
    assert_eq!(
        handle.thumbnail_generation(thumb_owner),
        settled_generation + 1,
        "sign-out fences past retired fetches as well as live ones"
    );
    real.engine.shutdown().expect("engine stops");
    drop(real.dir);
}

/// A refused whole batch (the engine's scheduler is signed out) names no attempt: every live
/// fetch fails closed instead of waiting forever for an answer that cannot come.
#[test]
fn signed_out_engine_error_fails_live_fetches_closed() {
    let dir = tempfile::tempdir().expect("temporary profile");
    let config = Config {
        endpoint: "https://test.invalid".into(),
        data_dir: dir.path().join("data"),
        cache_dir: dir.path().join("cache"),
        thumbnail_cache_bytes: 0,
        plaintext_session_fallback: false,
    };
    let (wake_tx, wake) = std::sync::mpsc::channel();
    let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = wake_tx.send(());
    });
    let engine = Engine::start(config, waker).expect("engine starts");
    let handle = engine.handle();
    let owner = handle.query_owner();
    let ui: rune::Waker = Arc::new(|| {});
    let mut albums = Albums::loading().with_manual_decoder();
    albums.start(&ui);
    albums.link_engine(handle, owner);
    // Consume the engine's own signed-out resume before the fixture list: feeding it later
    // would reset the state the test is about to build.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut resumed = false;
    while !resumed {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "the engine did not resume");
        wake.recv_timeout(left).expect("the engine stalled");
        for event in engine.drain_events() {
            resumed |= matches!(event, EngineEvent::AuthChanged(_));
            albums.engine_event(&event);
        }
    }
    let attempt = match albums.state() {
        AlbumsState::Loading { attempt, .. } => *attempt,
        _ => panic!("signed-out resume returns to Loading"),
    };
    albums.handle(
        AlbumsEvent::AlbumsLoaded {
            attempt,
            albums: fixture::mixed(),
        },
        None,
    );
    albums.handle(
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        None,
    );
    albums.handle(AlbumsEvent::VisibleRows(0..100), None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut refused = false;
    while !refused {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "the engine did not refuse the fetch");
        wake.recv_timeout(left).expect("the engine stalled");
        for event in engine.drain_events() {
            if matches!(
                event,
                EngineEvent::Error {
                    operation: ente_sync::Operation::Thumbnail,
                    ..
                }
            ) {
                refused = true;
                assert!(albums.engine_event(&event), "the refusal repaints the placeholders");
            } else {
                albums.engine_event(&event);
            }
        }
    }
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("the list stays shown")
    };
    assert!(
        data.covers.fetching().is_empty(),
        "no fetch waits for an answer that cannot come"
    );
    assert!(albums.settled(), "failures are terminal; idle draws no frames");
    engine.shutdown().expect("engine stops");
}

/// A replacement engine handle retires live attempts from the old queue (no answer can
/// arrive from it) and the next report re-admits them with fresh tokens.
#[test]
fn relinking_retires_live_fetches_and_readmits_them() {
    let (_first, engine_a) = engine();
    let (_second, engine_b) = engine();
    let owner = engine_a.handle().query_owner();
    let mut albums = Albums::loading().with_manual_decoder();
    let ui: rune::Waker = Arc::new(|| {});
    albums.start(&ui);
    albums.link_engine(engine_a.handle(), owner);
    albums.handle(
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
        None,
    );
    albums.handle(
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        None,
    );
    albums.handle(AlbumsEvent::VisibleRows(0..100), None);
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("not ready")
    };
    let mut before: Vec<(i64, i64, u64)> = data.covers.fetching();
    before.sort_unstable();
    assert!(!before.is_empty(), "visible covers fetch from the first engine");
    // One cover finishes fetching and is decoding in the local pool: the pool survives a
    // relink, so its attempt must survive too (only engine fetches retire).
    let (decoding_album, decoding_file, decoding_token) = before[0];
    let owner_a = albums.thumb_owner().expect("linked");
    // `engine_event` reports rebuilds only; the transition itself pins via the state below.
    albums.engine_event(&EngineEvent::ThumbnailReady {
        id: decoding_file,
        generation: engine_a.handle().thumbnail_generation(owner_a),
        token: decoding_token,
        jpeg: ente_media::synthetic::jpeg(decoding_file as u64),
        owner: owner_a,
    });
    assert!(matches!(
        albums.state(),
        AlbumsState::Ready(data)
            if matches!(data.covers.get(&decoding_album).map(|cover| &cover.state), Some(CoverState::Decoding { .. }))
    ));
    let replacement = engine_b.handle().query_owner();
    albums.link_engine(engine_b.handle(), replacement);
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("the shown list survives the relink")
    };
    assert!(
        matches!(
            data.covers.get(&decoding_album).map(|cover| &cover.state),
            Some(CoverState::Decoding { .. })
        ),
        "an in-flight decode keeps its attempt across the relink"
    );
    // Retired fetches re-admit at the new fence inside `link_engine` itself: the view may
    // never re-report the same range, so no further visible report is sent here.
    let mut after: Vec<(i64, i64, u64)> = data.covers.fetching();
    after.sort_unstable();
    assert_eq!(
        after.len(),
        before.len() - 1,
        "every retired fetch re-admits immediately; the decoding cover does not refetch"
    );
    for (old, new) in before[1..].iter().zip(after.iter()) {
        assert_eq!(old.0, new.0);
        assert_eq!(old.1, new.1);
        assert_ne!(old.2, new.2, "re-admission mints a fresh token");
    }
    engine_a.shutdown().expect("engine stops");
    engine_b.shutdown().expect("engine stops");
}

/// Routing only: two consumers share one engine, so an answer stamped for the gallery's
/// `ThumbOwner` must not step the albums machine, even naming a live file and token.
#[test]
fn a_foreign_owner_answer_never_steps_the_albums_machine() {
    let (_dir, engine) = engine();
    let handle = engine.handle();
    let owner = handle.query_owner();
    let foreign = handle.thumb_owner();
    let ui: rune::Waker = Arc::new(|| {});
    let mut albums = Albums::loading().with_manual_decoder();
    albums.start(&ui);
    albums.link_engine(handle.clone(), owner);
    let mine = albums.thumb_owner().expect("linked");
    assert_ne!(mine, foreign);
    albums.handle(
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
        None,
    );
    albums.handle(
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        None,
    );
    albums.handle(AlbumsEvent::VisibleRows(0..100), None);
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("not ready")
    };
    let (album, file, token) = data.covers.fetching()[0];
    let generation = handle.thumbnail_generation(mine);
    assert!(!albums.engine_event(&EngineEvent::ThumbnailReady {
        id: file,
        generation,
        token,
        jpeg: ente_media::synthetic::jpeg(file as u64),
        owner: foreign,
    }));
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("still ready")
    };
    assert!(matches!(
        data.covers.get(&album).map(|cover| &cover.state),
        Some(CoverState::Fetching { .. })
    ));
    engine.shutdown().expect("engine stops");
}

/// Two albums naming one cover file share its fetch: the scheduler keys jobs by file,
/// so each album must still reach a terminal painted state from the one answer.
#[test]
fn two_albums_sharing_one_cover_file_both_paint() {
    let real = real_engine(7, &[(1, 33), (2, 33)], |_| ente_media::synthetic::jpeg(11), true);
    let handle = real.engine.handle();
    let owner = handle.query_owner();
    let ui: rune::Waker = Arc::new(|| {});
    let mut albums = Albums::loading().with_manual_decoder();
    albums.start(&ui);
    albums.link_engine(handle, owner);
    pump_until(&real.engine, &real.wake, &mut albums, ready_albums);
    albums.handle(
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        None,
    );
    albums.handle(AlbumsEvent::VisibleRows(0..100), None);
    pump_until(&real.engine, &real.wake, &mut albums, ready_with_no_fetches);
    albums.drive_decodes();
    albums.poll();
    let expected = ente_media::decode_cover(&ente_media::synthetic::jpeg(11), 144).expect("fixture decodes");
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("still ready")
    };
    for album in [1, 2] {
        let cover = data.covers.get(&album).expect("cover");
        assert!(
            matches!(cover.state, CoverState::Ready { .. }),
            "album {album} settles painted, never wedged fetching"
        );
        assert_eq!(
            cover.pixels.to_rgba().expect("painted").2,
            expected.pixels,
            "album {album} paints the shared cover"
        );
    }
    assert!(albums.settled(), "both answers in: idle draws no frames");
    real.engine.shutdown().expect("engine stops");
    drop(real.dir);
}

/// `test_support::start` promises a resumed session even when the caller's config
/// disables the plaintext fallback the fixture was seeded through.
#[test]
fn real_engine_resumes_despite_caller_disabling_the_fallback() {
    let real = real_engine(7, &[(1, 33)], |_| ente_media::synthetic::jpeg(11), false);
    let handle = real.engine.handle();
    let owner = handle.query_owner();
    let ui: rune::Waker = Arc::new(|| {});
    let mut albums = Albums::loading().with_manual_decoder();
    albums.start(&ui);
    albums.link_engine(handle, owner);
    pump_until(&real.engine, &real.wake, &mut albums, ready_albums);
    let AlbumsState::Ready(data) = albums.state() else {
        panic!("the resumed session loads its albums")
    };
    assert_eq!(data.albums.iter().map(|album| album.id).collect::<Vec<_>>(), vec![1]);
    real.engine.shutdown().expect("engine stops");
    drop(real.dir);
}
