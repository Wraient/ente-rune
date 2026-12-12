//! Album visibility menu. The page owner supplies a fresh attempt on selection,
//! forwards Change to page::step, and sends the same settlement to both machines.
//! Dismissal leaves a dispatched write with the page. Retire on page exit.
use crate::page::Header;
use ente_sync::{AlbumSection, LibraryVisibility, MutateFailure};
use ente_ui::{
    icons,
    tokens::{Palette, type_},
};
use rune::{Align, Color, El, HasPopup, Icon, Shadow, Side, col, el, icon, row, text};

pub const TRIGGER: &str = "album-more";
const PANEL: &str = "album-more-menu";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Archive,
    Unarchive,
    Hide,
    Unhide,
}

impl Action {
    // Official 82415edd web/apps/photos/src/components/collections/CollectionHeader.tsx:427-441,486-503.
    fn target(self) -> LibraryVisibility {
        match self {
            Self::Archive => LibraryVisibility::Archived,
            Self::Unarchive | Self::Unhide => LibraryVisibility::Visible,
            Self::Hide => LibraryVisibility::Hidden,
        }
    }

    fn row(self) -> (&'static str, &'static str, &'static Icon) {
        match self {
            Self::Archive => ("album-archive", "Archive album", &icons::DOWNLOAD),
            Self::Unarchive => ("album-unarchive", "Unarchive album", &icons::UPLOAD),
            Self::Hide => ("album-hide", "Hide album", &icons::EYE_OFF),
            Self::Unhide => ("album-unhide", "Unhide album", &icons::EYE),
        }
    }
}

// Official 82415edd web/apps/photos/src/components/collections/CollectionHeader.tsx:523-583,597-628,660-697.
// Archive precedes Hide. A hidden sharee can still archive, a hidden owner cannot.
fn actions(header: &Header) -> impl Iterator<Item = Action> {
    use Action::*;
    let rows = match header.section {
        AlbumSection::Normal => [Archive, Hide],
        AlbumSection::Archived => [Unarchive, Hide],
        AlbumSection::Hidden => [Archive, Unhide],
    };
    rows.into_iter().filter(|action| header.allows(action.target()))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuState {
    #[default]
    Closed,
    Open,
    Busy {
        attempt: u64,
    },
    Failed,
}

pub enum MenuEvent<'a> {
    Open(&'a Header),
    Pick(&'a Header, Action, u64),
    Close,
    Changed(u64, Result<(), MutateFailure>),
    Retire,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MenuEffect {
    Rebuild,
    FocusTrigger,
    Change(LibraryVisibility, u64),
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut MenuState, event: MenuEvent<'_>) -> Vec<MenuEffect> {
    use MenuEffect as Fx;
    use MenuEvent as E;
    use MenuState as S;
    match (*state, event) {
        (S::Closed, E::Open(header)) if actions(header).next().is_some() => {
            *state = S::Open;
            vec![Fx::Rebuild]
        }
        (S::Open | S::Failed, E::Pick(header, action, attempt)) if actions(header).any(|a| a == action) => {
            *state = S::Busy { attempt };
            vec![Fx::Change(action.target(), attempt), Fx::Rebuild]
        }
        (S::Busy { attempt }, E::Changed(answer, result)) if attempt == answer => match result {
            Ok(()) => {
                *state = S::Closed;
                vec![Fx::Rebuild, Fx::FocusTrigger]
            }
            Err(_) => {
                *state = S::Failed;
                vec![Fx::Rebuild]
            }
        },
        (S::Open | S::Busy { .. } | S::Failed, E::Close) => {
            *state = S::Closed;
            vec![Fx::Rebuild, Fx::FocusTrigger]
        }
        (S::Open | S::Busy { .. } | S::Failed, E::Retire) => {
            *state = S::Closed;
            vec![Fx::Rebuild]
        }
        (S::Closed, E::Open(_) | E::Close | E::Retire | E::Pick(..) | E::Changed(..))
        | (S::Open | S::Busy { .. } | S::Failed, E::Open(_) | E::Pick(..) | E::Changed(..)) => vec![],
    }
}

static MORE: Icon = Icon {
    name: "album-more",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M4 12a2 2 0 1 0 4 0a2 2 0 1 0-4 0M10 12a2 2 0 1 0 4 0a2 2 0 1 0-4 0M16 12a2 2 0 1 0 4 0a2 2 0 1 0-4 0"/>"#,
};

#[derive(Clone, Copy)]
pub enum Input {
    Open,
    Pick(Action),
    Close,
}

/// Route a Rune press against the current header. The host allocates attempts
/// only for picks and forwards the returned event to the ready page.
pub fn input(
    menu: &mut MenuState,
    header: &Header,
    input: Input,
    next_attempt: impl FnOnce() -> u64,
    tx: &mut rune::Tx,
) -> Option<crate::page::AlbumPageEvent> {
    let event = match input {
        Input::Open => MenuEvent::Open(header),
        Input::Pick(action) => MenuEvent::Pick(header, action, next_attempt()),
        Input::Close => MenuEvent::Close,
    };
    let mut change = None;
    for effect in step(menu, event) {
        match effect {
            MenuEffect::FocusTrigger => tx.focus(TRIGGER, true),
            MenuEffect::Change(target, attempt) => change = Some(crate::page::AlbumPageEvent::Change(target, attempt)),
            MenuEffect::Rebuild => {}
        }
    }
    change
}

/// Append to the header when the page is ready or changing. The host rechecks
/// the live page before admission and runs FocusTrigger only while still mounted.
// Official 82415edd web/apps/photos/src/components/collections/CollectionHeader.tsx:796-825.
pub fn view<S: 'static>(
    header: &Header,
    state: MenuState,
    p: &Palette,
    send: fn(&mut S, Input, &mut rune::Tx),
) -> Option<El> {
    actions(header).next()?;
    let trigger = el()
        .key(TRIGGER)
        .role("button")
        .label("More options")
        .has_popup(HasPopup::Menu)
        .controls(PANEL)
        .expanded(state != MenuState::Closed)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.0, 2.0, p.accent)
        .size(40.0, 40.0)
        .radius(20.0)
        .hover_fill(p.fill_faint)
        .center()
        .child(icon(&MORE, 24.0).color(p.text))
        .on_press_tx(move |s, tx| send(s, Input::Open, tx));
    let root = row().child(trigger);
    if state == MenuState::Closed {
        return Some(root);
    }
    let mut panel = col()
        .key(PANEL)
        .role("menu")
        .labelled_by(TRIGGER)
        .anchored(TRIGGER, Side::Bottom, Align::End, 4.0)
        .modal_tx(true, move |s, tx| send(s, Input::Close, tx))
        .focus_group()
        .focusable(true)
        .tab_index(-1)
        .shrink()
        .w(240.0)
        .padding(6.0)
        .radius(16.0)
        .fill(p.elevated)
        .box_shadow(Shadow {
            y: 12.0,
            blur: 32.0,
            spread: -8.0,
            color: Color::BLACK.alpha(0.24),
            ..Shadow::default()
        });
    let busy = matches!(state, MenuState::Busy { .. });
    let color = if busy { p.text_faint } else { p.text };
    for action in actions(header) {
        let (key, label, glyph) = action.row();
        panel = panel.child(
            row()
                .key(key)
                .role("menuitem")
                .label(label)
                .focusable(true)
                .press_on_return()
                .focus_ring(1.0, 2.0, p.accent)
                .disabled(busy)
                .h(44.0)
                .w_full()
                .items_center()
                .px(12.0)
                .gap(12.0)
                .radius(10.0)
                .hover_fill(p.fill_faint_hover)
                .child(icon(glyph, 20.0).color(color))
                .child(text(label).font(type_::SMALL).color(color))
                .on_press_tx(move |s, tx| send(s, Input::Pick(action), tx)),
        );
    }
    // CollectionHeader.tsx:266-280 shows progress and reports a failed write.
    let status = match state {
        MenuState::Busy { .. } => Some(("status", "Updating album…", p.text_muted)),
        MenuState::Failed => Some(("alert", "Couldn’t update album", p.danger)),
        MenuState::Open | MenuState::Closed => None,
    };
    if let Some((role, message, color)) = status {
        panel = panel.child(
            row()
                .role(role)
                .label(message)
                .px(12.0)
                .h(36.0)
                .items_center()
                .child(text(message).font(type_::SMALL).color(color)),
        );
    }
    Some(root.child(panel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::{self, AlbumPageEffect, AlbumPageEvent, AlbumPageState, Window};
    use MenuEffect as Fx;
    use MenuEvent as E;
    use MenuState as S;
    use ente_sync::{AlbumSort, CollectionKind, MutateRequest, Share, ShareRole};
    use rune::{App, AppSpec, Env, Key, KeyEvent, Tx};

    fn header(section: AlbumSection, share: Share) -> Header {
        Header {
            id: 8,
            section,
            kind: CollectionKind::Album,
            share,
            name: "Trip".into(),
            sort_by: AlbumSort::Date,
            cover_file_id: None,
            file_count: 0,
        }
    }

    #[test]
    fn visibility_round_trips_dispatch_the_page_write() {
        use AlbumSection::*;
        use LibraryVisibility as V;
        for share in [
            Share::Owned,
            Share::Incoming {
                role: ShareRole::Viewer,
            },
        ] {
            for (section, key, label, visibility) in [
                (Normal, "album-archive", "Archive album", V::Archived),
                (Archived, "album-unarchive", "Unarchive album", V::Visible),
                (Normal, "album-hide", "Hide album", V::Hidden),
                (Hidden, "album-unhide", "Unhide album", V::Visible),
            ] {
                let mut rt = runtime(section, share);
                click(&mut rt, TRIGGER);
                assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some(label)));
                click(&mut rt, key);
                let [AlbumPageEvent::Change(target, ticket)] = rt.state.changes.as_slice() else {
                    panic!("missing change for {label}");
                };
                let h = header(section, share);
                let attempt = 7;
                let mut page = AlbumPageState::Ready(Window {
                    header: h,
                    offset: 0,
                    tiles: Box::new([]),
                });
                assert_eq!(
                    page::step(&mut page, AlbumPageEvent::Change(*target, *ticket)),
                    [AlbumPageEffect::Write(MutateRequest::SetCollectionVisibility {
                        attempt,
                        collection: 8,
                        visibility
                    })]
                );
                assert_eq!(
                    step(&mut rt.state.menu, E::Changed(attempt, Ok(()))),
                    [Fx::Rebuild, Fx::FocusTrigger]
                );
                assert_eq!(rt.state.menu, S::Closed);
            }
        }
    }

    #[test]
    fn hidden_sharee_can_archive_but_owner_cannot_and_quick_links_have_no_trigger() {
        let mut menu = S::Closed;
        let mut h = header(AlbumSection::Hidden, Share::Owned);
        step(&mut menu, E::Open(&h));
        assert!(step(&mut menu, E::Pick(&h, Action::Archive, 1)).is_empty());
        assert!(step(&mut menu, E::Pick(&h, Action::Unarchive, 2)).is_empty());
        h.share = Share::Incoming {
            role: ShareRole::Collaborator,
        };
        assert_eq!(
            step(&mut menu, E::Pick(&h, Action::Archive, 3)),
            [Fx::Change(LibraryVisibility::Archived, 3), Fx::Rebuild]
        );
        assert_eq!(step(&mut menu, E::Retire), [Fx::Rebuild]);
        assert!(step(&mut menu, E::Changed(3, Ok(()))).is_empty());
        h.share = Share::Owned;
        h.kind = CollectionKind::Quicklink;
        assert!(step(&mut menu, E::Open(&h)).is_empty());
        assert!(view(&h, menu, &Palette::light(), |_: &mut (), _, _| {}).is_none());
    }

    #[test]
    fn failed_write_can_retry_and_stale_replies_go_quiet() {
        let h = header(AlbumSection::Normal, Share::Owned);
        let mut menu = S::Closed;
        step(&mut menu, E::Open(&h));
        step(&mut menu, E::Pick(&h, Action::Archive, 11));
        assert!(step(&mut menu, E::Pick(&h, Action::Hide, 12)).is_empty());
        assert_eq!(
            step(&mut menu, E::Changed(11, Err(MutateFailure::Transient))),
            [Fx::Rebuild]
        );
        assert_eq!(menu, S::Failed);
        assert_eq!(
            step(&mut menu, E::Pick(&h, Action::Archive, 13)),
            [Fx::Change(LibraryVisibility::Archived, 13), Fx::Rebuild]
        );
        for _ in 0..1000 {
            assert!(step(&mut menu, E::Changed(11, Ok(()))).is_empty());
        }
        assert_eq!(menu, S::Busy { attempt: 13 });
        assert_eq!(step(&mut menu, E::Changed(13, Ok(()))), [Fx::Rebuild, Fx::FocusTrigger]);
    }

    struct Host {
        header: Header,
        menu: S,
        changes: Vec<AlbumPageEvent>,
    }

    fn send(host: &mut Host, input: Input, tx: &mut Tx) {
        if let Some(change) = super::input(&mut host.menu, &host.header, input, || 7, tx) {
            host.changes.push(change);
        }
    }

    fn runtime(section: AlbumSection, share: Share) -> rune::Runtime<Host> {
        ente_ui::fonts::register();
        let size = (500.0, 350.0);
        let spec = AppSpec::new(
            "Album menu",
            size,
            || Host {
                header: header(AlbumSection::Normal, Share::Owned),
                menu: S::Closed,
                changes: vec![],
            },
            |s, _| {
                col()
                    .w_full()
                    .h_full()
                    .child(view(&s.header, s.menu, &Palette::light(), send).unwrap_or_else(el))
            },
        );
        let mut rt = App::new(spec).headless_runtime(size, Env::new(false, 1.0));
        rt.state.header = header(section, share);
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut rune::Runtime<Host>, key: &str) {
        let Some((x, y)) = rt.find(key) else {
            panic!("missing {key}")
        };
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn escape_and_outside_click_return_focus_and_busy_rows_cannot_resubmit() {
        let mut rt = runtime(AlbumSection::Normal, Share::Owned);
        click(&mut rt, TRIGGER);
        assert_eq!(rt.presented_focus_key(), Some("album-archive"));
        rt.key(KeyEvent::from(Key::Escape));
        rt.frame(0.0);
        assert_eq!(rt.presented_focus_key(), Some(TRIGGER));
        click(&mut rt, TRIGGER);
        click(&mut rt, "album-hide");
        assert_eq!(rt.state.menu, S::Busy { attempt: 7 });
        click(&mut rt, "album-archive");
        assert_eq!(rt.state.menu, S::Busy { attempt: 7 });
        assert_eq!(rt.state.changes.len(), 1);
        rt.pointer_down(460.0, 300.0);
        rt.pointer_up(460.0, 300.0);
        rt.frame(0.0);
        assert_eq!(rt.state.menu, S::Closed);
        assert_eq!(rt.presented_focus_key(), Some(TRIGGER));
    }
}
