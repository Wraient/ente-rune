//! The navigation sidebar: Electron's wide push panel and narrow modal drawer.
//!
//! Sources, at the recorded official rev `82415ed`:
//! - `web/apps/photos/src/components/gallery/navigation/PhotosNavigationShell.tsx:106-130`
//!   keeps two independent visibilities — the wide `navigationCollapsed` panel and the mobile
//!   drawer, which closes when the window leaves mobile — and `:265-304` gives the toggle its
//!   label, `aria-expanded` and the open/closed chevron.
//! - `web/apps/photos/src/components/gallery/navigation/GallerySectionLayout.tsx:49-57` and
//!   `NavigationSlide.tsx:21-70`: the wide panel occupies 328 pt from 72, is `inert` while
//!   closed, slides its content from `translateX(-100%)` and fades over 200/150 ms with
//!   `cubic-bezier(0.32, 0.72, 0, 1)` (`use-navigation-content-motion.ts:3-7`); reduced motion
//!   keeps only the 150 ms opacity fade.
//! - `web/apps/photos/src/components/gallery/navigation/NavigationPrimitives.tsx:182-205`: the
//!   narrow presentation is a temporary MUI Drawer from the left, a dialog with a black 0.4
//!   backdrop and no paper shadow, closed by Escape and a backdrop press.
//! - `web/packages/base/components/utils/theme.ts:17` overrides MUI's 195 ms `leavingScreen` to
//!   300 ms; MUI 9.5.0 `Slide.js` enters on 225 ms `easeOut` `cubic-bezier(0, 0, .2, 1)` and
//!   leaves on 300 ms `sharp` `cubic-bezier(.4, 0, .6, 1)`, while the drawer backdrop is a
//!   `Fade` (225/300 ms) on `easeInOut` `cubic-bezier(.4, 0, .2, 1)`.
//! - `web/apps/photos/src/components/sidebar/Sidebar.tsx:466-484` and
//!   `web/packages/base/components/mui/SidebarDrawer.tsx:14-63`: the desktop's drawer role is a
//!   440 pt left paper over a backdrop, not a phone's full-screen sheet.
//!
//! Difference: `NavigationPrimitives.tsx:195` gives the mobile navigation drawer a 100 % paper,
//! which covers its own backdrop and the shell. Here the narrow window is a resized desktop
//! window, so the drawer takes the official `SidebarDrawer` width (440, `Sidebar.tsx:472`); the
//! backdrop stays reachable and the shell stays visible, which the full-screen sheet would not.
//! The album navigation body itself is still the gallery slice's work: the panel title and the
//! placeholder are the only content until albums land.
//!
//! Motion uses Rune layout and presence animation, not hand-stepped frames. The wide panel slot
//! is always mounted at width 0 or 328; its content rides the slot's trailing edge out from under
//! the rail, the layout twin of `NavigationSlide`'s `translateX(-100%)`. The card's surface lands
//! at its new width once (Electron's layout jump) while its left edge follows the panel on the
//! same curve (Electron's `useNavigationContentMotion` transform). Reduced motion lands layout
//! at once; Rune reduces presence to its 150 ms crossfade.

use ente_ui::tokens::{Palette, radius, space, type_};
use rune::{Color, Curve, Easing, Edge, El, Icon, Live, TextStyle, Transition, col, el, icon, row, text};

use crate::{Section, State, Width};

/// The wide panel's width (`GallerySectionLayout.tsx:52`).
const PANEL_WIDTH: f32 = 328.0;
/// The narrow drawer's width (official `SidebarDrawer` max 440, `Sidebar.tsx:472`).
const DRAWER_WIDTH: f32 = 440.0;
/// Desktop `NavigationFrame` side padding (`NavigationPrimitives.tsx:86`).
const PANEL_PAD: f32 = 16.0;
/// Narrow `NavigationFrame` side padding (`NavigationPrimitives.tsx:86`).
const NARROW_PAD: f32 = 12.0;
/// Narrow `NavigationFrame` top padding (`NavigationPrimitives.tsx:86`).
const NARROW_PT: f32 = 14.0;

/// The open-state toggle glyph (`PhotosNavigationShell.tsx:300-304`, the `navigationOpen`
/// branch: `M9 4v16M15 10l-2 2 2 2`).
pub static NAV_PANEL_OPEN: Icon = Icon {
    name: "ente-nav-panel-open",
    view: 24.0,
    body: r#"<rect x="3" y="4" width="18" height="16" rx="3" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M9 4v16M15 10l-2 2 2 2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// MUI's `Close` glyph (`@mui/icons-material` Close, 24-unit path), as the mobile
/// `NavigationFrame` close button draws it at 20 pt (`NavigationPrimitives.tsx:120-123`).
static CLOSE: Icon = Icon {
    name: "ente-close",
    view: 24.0,
    body: r#"<path d="M19 6.41 17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z" fill="currentColor"/>"#,
};

/// `NavigationSlide` transform duration and curve (`use-navigation-content-motion.ts:3-7`).
pub(crate) const PANEL_MOTION: Curve = Curve::tween(0.2, Easing::cubic(0.32, 0.72, 0.0, 1.0));

/// MUI 9.5.0 Slide enter: 225 ms, `easeOut` (`Drawer.js` default `enteringScreen`).
const DRAWER_ENTER: Curve = Curve::tween(0.225, Easing::cubic(0.0, 0.0, 0.2, 1.0));
/// MUI 9.5.0 Slide exit: 300 ms from `theme.ts:17`, `sharp`.
const DRAWER_EXIT: Curve = Curve::tween(0.3, Easing::cubic(0.4, 0.0, 0.6, 1.0));
/// MUI 9.5.0 Fade on the drawer backdrop: `easeInOut`, 225/300 ms.
const FADE_IN: Curve = Curve::tween(0.225, Easing::cubic(0.4, 0.0, 0.2, 1.0));
const FADE_OUT: Curve = Curve::tween(0.3, Easing::cubic(0.4, 0.0, 0.2, 1.0));

/// Mobile navigation title: Outfit 600, 20/26 (`NavigationPrimitives.tsx:91-98`).
const NARROW_TITLE: TextStyle = TextStyle::new(20.0, 600.0).lh(26.0).family(ente_ui::fonts::OUTFIT);

/// Which presentation the window is in. Electron's `md` breakpoint is 900
/// (`PhotosNavigationShell.tsx:108`), our `Width::Wide` boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Wide,
    Narrow,
}

impl Mode {
    pub fn of(width: Width) -> Mode {
        match width {
            Width::Wide => Mode::Wide,
            Width::Medium | Width::Narrow => Mode::Narrow,
        }
    }
}

/// The two presentations' visibilities, as one state so illegal combinations — a wide window
/// with the drawer open — cannot be represented. `panel_open` is kept across widths, like
/// Electron's `navigationCollapsed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarState {
    /// A window 900 wide or more: the push panel is the only presentation.
    Wide { panel_open: bool },
    /// A window under 900: the modal drawer is the presentation, and the wide panel's state
    /// waits for the next wide layout.
    Narrow { drawer_open: bool, panel_open: bool },
}

impl Default for SidebarState {
    fn default() -> Self {
        SidebarState::Wide { panel_open: false }
    }
}

impl SidebarState {
    pub fn mode(self) -> Mode {
        match self {
            SidebarState::Wide { .. } => Mode::Wide,
            SidebarState::Narrow { .. } => Mode::Narrow,
        }
    }

    pub fn panel_open(self) -> bool {
        match self {
            SidebarState::Wide { panel_open } => panel_open,
            SidebarState::Narrow { panel_open, .. } => panel_open,
        }
    }

    pub fn drawer_open(self) -> bool {
        match self {
            SidebarState::Narrow { drawer_open, .. } => drawer_open,
            SidebarState::Wide { .. } => false,
        }
    }

    /// The active presentation's open state, for the toggle's `aria-expanded` and glyph.
    pub fn expanded(self, mode: Mode) -> bool {
        match mode {
            Mode::Wide => self.panel_open(),
            Mode::Narrow => self.drawer_open(),
        }
    }
}

/// The sidebar's persistent handles: the visibility machine and the panel content's
/// presentation offset. The offset is published by the view from the state and slides on the
/// same curve as the slot's width, so the panel's trailing edge and the card's leading edge
/// stay together through the whole transition.
pub struct Sidebar {
    pub state: SidebarState,
    offset: Live<[f32; 2]>,
    /// Navigation intents staged by entry presses, drained by the shell (T4).
    intents: Vec<SidebarIntent>,
}

/// Where a sidebar entry asks the shell to go. The Trash and Archive screens
/// land in T2/T4; until then these intents are staged here, unhandled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarIntent {
    GoToTrash,
    GoToArchive,
    /// The panel's Hidden entry (`section_hidden`, AlbumsNavigation.tsx:165):
    /// the shell runs it through the re-authentication gate.
    GoToHidden,
}

impl Default for Sidebar {
    fn default() -> Self {
        Self {
            state: SidebarState::default(),
            offset: Live::new([-PANEL_WIDTH, 0.0]),
            intents: Vec::new(),
        }
    }
}

impl Sidebar {
    /// Navigation intents staged since the last call.
    pub fn take_intents(&mut self) -> Vec<SidebarIntent> {
        std::mem::take(&mut self.intents)
    }

    /// Publish this frame's panel offset: closed rests one panel width left (under the rail);
    /// open rests at 0. Reduced motion keeps the content at its leading edge and fades it
    /// instead (`NavigationSlide.tsx:56-63`), so a closing panel fades out where it is.
    fn publish(&self, visible: bool, reduced: bool) {
        let target = if visible || reduced {
            [0.0, 0.0]
        } else {
            [-PANEL_WIDTH, 0.0]
        };
        self.offset.set(target);
    }
}

/// Inputs that enter the sidebar machine. `Toggle` carries the layout's mode, so a press that
/// arrives before the first `ModeChanged` still lands in the right presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarEvent {
    Toggle {
        mode: Mode,
    },
    Dismiss,
    ModeChanged {
        mode: Mode,
    },
    /// The panel's Trash entry (`section_trash`, AlbumsNavigation.tsx:176).
    NavigateTrash,
    /// The panel's Archive entry (`section_archive`, AlbumsNavigation.tsx:171).
    NavigateArchive,
    /// The panel's Hidden entry (`section_hidden`, AlbumsNavigation.tsx:165).
    NavigateHidden,
}

/// The total transition table. No wildcard arms: every state × event pair is written out.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut SidebarState, event: SidebarEvent) {
    match *state {
        SidebarState::Wide { panel_open } => match event {
            SidebarEvent::Toggle { mode: Mode::Wide } => {
                *state = SidebarState::Wide {
                    panel_open: !panel_open,
                };
            }
            SidebarEvent::Toggle { mode: Mode::Narrow } => {
                *state = SidebarState::Narrow {
                    drawer_open: true,
                    panel_open,
                };
            }
            SidebarEvent::Dismiss => {}
            SidebarEvent::NavigateTrash | SidebarEvent::NavigateArchive | SidebarEvent::NavigateHidden => {}
            SidebarEvent::ModeChanged { mode: Mode::Wide } => {}
            SidebarEvent::ModeChanged { mode: Mode::Narrow } => {
                *state = SidebarState::Narrow {
                    drawer_open: false,
                    panel_open,
                };
            }
        },
        SidebarState::Narrow {
            drawer_open,
            panel_open,
        } => match event {
            SidebarEvent::Toggle { mode: Mode::Narrow } => {
                *state = SidebarState::Narrow {
                    drawer_open: !drawer_open,
                    panel_open,
                };
            }
            // The layout widened before `ModeChanged` arrived: a press on the wide toggle still
            // toggles the panel, as the same press in `Wide` does.
            SidebarEvent::Toggle { mode: Mode::Wide } => {
                *state = SidebarState::Wide {
                    panel_open: !panel_open,
                };
            }
            SidebarEvent::Dismiss => {
                if drawer_open {
                    *state = SidebarState::Narrow {
                        drawer_open: false,
                        panel_open,
                    };
                }
            }
            SidebarEvent::ModeChanged { mode: Mode::Narrow } => {}
            SidebarEvent::NavigateTrash | SidebarEvent::NavigateArchive | SidebarEvent::NavigateHidden => {
                if drawer_open {
                    *state = SidebarState::Narrow {
                        drawer_open: false,
                        panel_open,
                    };
                }
            }
            SidebarEvent::ModeChanged { mode: Mode::Wide } => {
                *state = SidebarState::Wide { panel_open };
            }
        },
    }
}

/// Run a machine event. Inputs reach the sidebar only through here; the open drawer's focus
/// trap, initial focus and focus return to the opener are Rune's modal behaviour, as MUI's
/// Modal owns them for the official Drawer (`NavigationPrimitives.tsx:182-205`).
pub(crate) fn dispatch(s: &mut State, event: SidebarEvent) {
    step(&mut s.sidebar.state, event);
    match event {
        SidebarEvent::NavigateTrash => s.sidebar.intents.push(SidebarIntent::GoToTrash),
        SidebarEvent::NavigateArchive => s.sidebar.intents.push(SidebarIntent::GoToArchive),
        SidebarEvent::NavigateHidden => s.sidebar.intents.push(SidebarIntent::GoToHidden),
        SidebarEvent::Toggle { .. } | SidebarEvent::Dismiss | SidebarEvent::ModeChanged { .. } => {}
    }
}

/// The top bar's width crosses a presentation boundary: close a drawer left open, as
/// `PhotosNavigationShell.tsx:129-131` does when the window leaves mobile.
pub(crate) fn observe(s: &mut State, width: Width) {
    let mode = Mode::of(width);
    if s.sidebar.state.mode() != mode {
        dispatch(s, SidebarEvent::ModeChanged { mode });
    }
}

/// Sections with a navigation panel in Electron's registry (`hasNavigation`,
/// `sections/registry.tsx:137-204`). Search, Feed and Settings have none, so their toggle is
/// disabled, as the official button is (`PhotosNavigationShell.tsx:282`).
pub(crate) fn has_navigation(section: Section) -> bool {
    match section {
        Section::Photos
        | Section::Albums
        | Section::Links
        | Section::Map
        | Section::Trash
        | Section::Archive
        | Section::Hidden => true,
        Section::Search | Section::Feed | Section::Settings => false,
    }
}

/// The panel's heading. Home's navigation is the Albums navigation, whose title is "Albums"
/// (`AlbumsNavigation.tsx`); the other sections carry their own title.
fn panel_title(section: Section) -> &'static str {
    match section {
        Section::Photos | Section::Albums => "Albums",
        Section::Search => "Search",
        Section::Feed => "Feed",
        Section::Links => "Links",
        Section::Map => "Map",
        Section::Settings => "Settings",
        Section::Trash => "Trash",
        Section::Archive => "Archive",
        Section::Hidden => "Hidden",
    }
}

/// The wide panel slot: always in the row, 0 wide when closed, so its content can ride out from
/// under the rail. `paint_order(1)` puts it over the card and under the rail.
pub(crate) fn panel_slot(s: &State, p: &Palette, mode: Mode, reduced: bool) -> El {
    let visible = mode == Mode::Wide && s.sidebar.state.panel_open() && has_navigation(s.section);
    s.sidebar.publish(visible, reduced);
    let mut content = panel_body(s, p, false)
        .w(PANEL_WIDTH)
        .live_offset(s.sidebar.offset.smooth_with(PANEL_MOTION));
    if reduced {
        // `NavigationSlide.tsx:56-63` reduced branch: the transform stays at 0 and only
        // opacity follows open. Rune's reduced-motion policy gives that a 150 ms fade.
        content = content.opacity(if visible { 1.0 } else { 0.0 });
    }
    if !visible {
        content = content.inert();
    }
    col()
        .key("sidebar-slot")
        .w(if visible { PANEL_WIDTH } else { 0.0 })
        .h_full()
        .frame_motion(PANEL_MOTION)
        .paint_order(1)
        .child(content)
}

/// The narrow modal drawer plus its backdrop, or `None` when it is not open. Presence keeps an
/// exiting drawer drawn for its 300 ms slide, and the modal owns Escape, Tab and outside presses.
pub(crate) fn drawer(s: &State, p: &Palette, mode: Mode, window_w: f32) -> Option<El> {
    let open = mode == Mode::Narrow && s.sidebar.state.drawer_open() && has_navigation(s.section);
    open.then(|| {
        col()
            .key("sidebar-drawer")
            .role("dialog")
            .label(panel_title(s.section))
            .absolute(0.0, 0.0)
            // `SidebarDrawer.tsx:44-47` is `width: 100%; maxWidth: 440px`, so a window
            // narrower than the paper shrinks it rather than pushing Close off screen.
            .w(DRAWER_WIDTH.min(window_w))
            .h_full()
            .fill(p.shell)
            .modal(true, |s: &mut State| dispatch(s, SidebarEvent::Dismiss))
            .transition(Transition::move_edge(Edge::Leading).fade_last(0.01))
            .transition_motion(DRAWER_ENTER, DRAWER_EXIT)
            .child(panel_body(s, p, true).px(NARROW_PAD))
    })
}

/// The 0.4 black backdrop (`NavigationPrimitives.tsx:188`), faded on MUI's Fade curves.
pub(crate) fn backdrop(s: &State, mode: Mode) -> Option<El> {
    let open = mode == Mode::Narrow && s.sidebar.state.drawer_open() && has_navigation(s.section);
    open.then(|| {
        col()
            .key("sidebar-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(Color::BLACK.alpha(0.4))
            .a11y_hidden()
            .transition(Transition::opacity())
            .transition_motion(FADE_IN, FADE_OUT)
    })
}

/// The panel's header and body, shared by the wide panel and the drawer. Pixel sizes follow
/// `NavigationFrame` (`NavigationPrimitives.tsx:73-126`): a 38 pt header, 24/32 Outfit title on
/// desktop, 20/26 on narrow, 16 pt side padding on desktop and 12 on narrow.
fn panel_body(s: &State, p: &Palette, narrow: bool) -> El {
    let title = panel_title(s.section);
    let mut header = row().h(38.0).w_full().items_center().justify_between().child(
        text(title)
            .font(if narrow { NARROW_TITLE } else { type_::H3_GALLERY })
            .color(p.text),
    );
    if narrow {
        header = header.child(close_button(p));
    }
    col()
        .key(if narrow { "sidebar-drawer-body" } else { "sidebar-body" })
        .role("navigation")
        .label(title)
        .w_full()
        .h_full()
        .pt(if narrow { NARROW_PT } else { 6.0 })
        .px(if narrow { 0.0 } else { PANEL_PAD })
        .gap(16.0)
        .child(header)
        .child(
            text(format!("{title} navigation is coming in a later slice"))
                .font(type_::SMALL_LINE)
                .color(p.text_faint)
                .wrap(),
        )
        .children(shortcuts(s, p))
}

/// Hidden, Archive and Trash shortcuts for the Albums navigation (official
/// order, AlbumsNavigation.tsx:165,171,176: hiddenItems before archiveItems
/// before trash; the uncategorized entry has no screen here yet). Presses
/// stage navigation intents on the sidebar for the shell; Hidden's intent
/// runs through the re-authentication gate (`hidden_link`).
fn shortcuts(s: &State, p: &Palette) -> Option<El> {
    match s.section {
        Section::Photos | Section::Albums => Some(
            col()
                .key("sidebar-shortcuts")
                .w_full()
                .gap(4.0)
                .child(nav_entry(
                    p,
                    "sidebar-hidden",
                    "Hidden",
                    SidebarEvent::NavigateHidden,
                ))
                .child(nav_entry(
                    p,
                    "sidebar-archive",
                    "Archive",
                    SidebarEvent::NavigateArchive,
                ))
                .child(nav_entry(p, "sidebar-trash", "Trash", SidebarEvent::NavigateTrash)),
        ),
        Section::Search
        | Section::Feed
        | Section::Links
        | Section::Map
        | Section::Settings
        | Section::Trash
        | Section::Archive
        | Section::Hidden => None,
    }
}

/// One sidebar shortcut row: full-width press row in the panel's text style.
fn nav_entry(p: &Palette, key: &'static str, label: &'static str, event: SidebarEvent) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .h(40.0)
        .px(8.0)
        .items_center()
        .radius(radius::BUTTON)
        .hover_fill(p.fill_faint_hover)
        .on_press(move |s: &mut State| dispatch(s, event))
        .child(text(label).font(type_::SMALL_LINE).color(p.text))
}

/// The drawer's close button: 38 × 38, radius 12, MUI `Close` at 20 (`NavigationPrimitives.tsx:120-124`).
fn close_button(p: &Palette) -> El {
    el().key("sidebar-close")
        .role("button")
        .label("Close")
        .focusable(true)
        .focus_ring(1.0, 2.0, p.accent)
        .size(space::RAIL_BUTTON, space::RAIL_BUTTON)
        .radius(radius::BUTTON)
        .center()
        // `NavigationPrimitives.tsx:78-85`: the header IconButton sits on the navigation
        // surface (`#FFFFFF` light / `#212121` dark, the card token) and darkens 8 % on hover.
        .fill(p.card)
        .hover_fill(p.rail_button_hover)
        .on_press(|s: &mut State| dispatch(s, SidebarEvent::Dismiss))
        .child(icon(&CLOSE, 20.0).color(p.text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigate_events_stage_intents_and_close_the_narrow_drawer() {
        let mut s = State::default();
        dispatch(&mut s, SidebarEvent::NavigateTrash);
        dispatch(&mut s, SidebarEvent::NavigateArchive);
        assert_eq!(
            s.sidebar.take_intents(),
            [SidebarIntent::GoToTrash, SidebarIntent::GoToArchive]
        );
        assert!(s.sidebar.take_intents().is_empty(), "intents drain once");

        // Wide panel: navigation leaves visibility untouched.
        let mut wide = SidebarState::Wide { panel_open: true };
        step(&mut wide, SidebarEvent::NavigateTrash);
        assert_eq!(wide, SidebarState::Wide { panel_open: true });

        // Narrow: choosing a destination closes the modal drawer, panel_open kept.
        let mut narrow = SidebarState::Narrow {
            drawer_open: true,
            panel_open: true,
        };
        step(&mut narrow, SidebarEvent::NavigateArchive);
        assert_eq!(
            narrow,
            SidebarState::Narrow {
                drawer_open: false,
                panel_open: true,
            }
        );
    }
}
