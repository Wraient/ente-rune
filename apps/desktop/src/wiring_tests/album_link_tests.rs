//! Real Rune presses, engine, store and crypto against the loopback accounts library.
use super::*;
use ente_feature_albums::{machine::AlbumsState, page::AlbumPageState as Page, page_view::PageHost};
use ente_sync::{Command, LibraryVisibility, MutateRequest, Query, QueryAnswer};

fn with_album(test: impl FnOnce(&mut Runtime<State>, &std::sync::mpsc::Receiver<()>)) {
    once_mock_keyring();
    let dir = tempfile::tempdir().unwrap();
    let mut api = mock_accounts_tests::MockAccounts::start_with_trash_library(PASSWORD).unwrap();
    let (mut rt, wake) = signal_runtime(config(dir.path(), api.endpoint()));
    sign_in(&mut rt, &wake);
    wait_for_signal(
        &mut rt,
        &wake,
        "synced album",
        |s| matches!(s.albums.state(), AlbumsState::Ready(data) if data.albums.iter().any(|a| a.id == 42 && a.file_count == 3)),
    );
    click(&mut rt, "rail-albums");
    frame_until(
        &mut rt,
        "overview",
        |s| matches!(s.albums.state(), AlbumsState::Ready(d) if d.visible.is_some()),
    );
    click(&mut rt, "album-42");
    wait_for_signal(&mut rt, &wake, "album files", |s| {
        matches!(s.album.page(), Page::Ready(_))
    });
    rt.frame(1.0 / 60.0);
    test(&mut rt, &wake);
    rt.state.shutdown_engine();
    drop(rt);
    api.finish().unwrap();
}

#[test]
fn overview_tap_menu_back_then_archive_through_the_engine() {
    with_album(|rt, wake| {
        let Page::Ready(w) = rt.state.album.page() else {
            panic!("missing album")
        };
        assert_eq!(w.header.id, 42);
        assert_eq!(w.header.file_count, 3);
        assert_eq!(w.tiles.iter().map(|t| t.id).collect::<Vec<_>>(), [103, 102, 101]);
        assert_ne!(rt.state.album.thumbs.thumb_owner(), rt.state.gallery.thumb_owner());
        assert!(
            rt.state
                .album
                .thumbs
                .model
                .tiles
                .window
                .contains(&w.header.cover_file_id.unwrap())
        );
        for id in [101, 102, 103] {
            assert!(rt.find(&format!("album-photo-{id}")).is_some());
            assert!(rt.state.album.thumbs.model.tiles.window.contains(&id));
        }
        click(rt, "album-more");
        assert!(rt.find("album-hide").is_some());
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("album-hide").is_none());
        click(rt, "album-page-back");
        frame_until(rt, "back", |s| matches!(s.album.page(), Page::Closed));
        assert!(rt.state.album.thumbs.model.tiles.window.is_empty());
        click(rt, "album-42");
        wait_for_signal(rt, wake, "reopen", |s| matches!(s.album.page(), Page::Ready(_)));
        click(rt, "album-more");
        click(rt, "album-archive");
        wait_for_signal(rt, wake, "archive reconciliation", |s| {
            s.section == Section::Photos && matches!(s.albums.state(), AlbumsState::Empty { .. })
        });
        assert!(matches!(rt.state.album.page(), Page::Closed));
    });
}

#[test]
fn hiding_during_a_page_read_fences_the_old_answer_before_repaint() {
    with_album(|rt, wake| {
        let engine = rt.state.engine().unwrap().clone();
        // Hold the real file answer between the worker and the UI. The replica
        // changes in this interval, before the page can consume the old rows.
        rt.update(|s, tx| {
            s.album.seek(1, 0.0);
            crate::album_link::tick(s, tx.clock(), tx);
        });
        assert!(matches!(rt.state.album.page(), Page::Loading { .. }));
        let take = |predicate: fn(&EngineEvent) -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            loop {
                if let Some(event) = engine.drain_events().into_iter().find(predicate) {
                    return event;
                }
                wake.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                    .unwrap();
            }
        };
        let old = take(|event| {
            matches!(event, EngineEvent::QueryAnswer {
            query: Query::AlbumFiles { collection: 42, offset: 1, .. },
            result: Ok(QueryAnswer::Files(files)), ..
        } if files.len() == 2)
        });
        engine
            .send(Command::Mutate(MutateRequest::SetCollectionVisibility {
                attempt: 900,
                collection: 42,
                visibility: LibraryVisibility::Hidden,
            }))
            .unwrap();
        rt.state.test_event = Some(take(|event| matches!(event, EngineEvent::SyncDone(_))));
        rt.frame(1.0 / 60.0);
        assert!(matches!(rt.state.album.page(), Page::Resolving { .. } | Page::Closed));
        rt.state.test_event = Some(old);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("album-photo-102").is_none());
        assert!(rt.state.album.thumbs.model.tiles.window.is_empty());
        wait_for_signal(rt, wake, "hidden album retired", |s| {
            matches!(s.album.page(), Page::Closed)
        });
        assert_eq!(rt.state.section, Section::Albums);
    });
}

#[test]
fn host_refusal_answers_the_busy_menu_and_allows_retry() {
    with_album(|rt, wake| {
        click(rt, "album-more");
        // Disconnect only the command path between rendering the choices and
        // picking one. The serializer must still answer the live page and menu.
        let linked = std::mem::replace(&mut rt.state.gallery, Gallery::fixture(0));
        click(rt, "album-hide");
        assert!(matches!(rt.state.album.page(), Page::Ready(_)));
        let alert = |rt: &Runtime<State>| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Couldn’t update album"))
        };
        assert!(alert(rt), "host refusal left the menu busy");
        for _ in 0..1000 {
            assert!(!crate::trash_link::on_mutate(
                &mut rt.state,
                ente_sync::MutateReply::Failed {
                    attempt: 0,
                    reason: ente_sync::MutateFailure::Transient,
                }
            ));
        }
        assert!(alert(rt));
        rt.state.gallery = linked;
        click(rt, "album-hide");
        wait_for_signal(rt, wake, "retry after refusal", |s| s.section == Section::Photos);
    });
}
