//! The window chrome around the content card: the top bar (navigation-panel toggle, wordmark,
//! Upload), the navigation rail and the sidebar, with their tooltips.
//!
//! Source: ente web/apps/photos/src/components/gallery/navigation/PhotosNavigationShell.tsx
//! (`NormalHeaderContents`, `NormalNavigationRail`, `HomeButton`, `UploadButton`), the Search
//! button in web/apps/photos/src/components/SearchBar.tsx and the rail entries in
//! web/apps/photos/src/components/gallery/sections/registry.ts. Sizes are the `sm`+ ones.

use ente_ui::icons;
use ente_ui::tokens::{Palette, radius, space, type_};
use rune::{Color, Current, El, HelpLook, Icon, Side, Tx, col, el, icon, row, spacer, text};

use crate::sidebar::{self, Mode, SidebarEvent};
use crate::{Section, State, Width};

/// MUI's tooltip as the web app shows it: `rgba(97,97,97,0.92)`, 11 pt white text, `4px 8px`,
/// radius 8, 14 pt clear of its element, after MUI's 100 ms enter delay. Rail buttons place
/// theirs to the right (`placement="right"`); the header's open under it (MUI's default).
pub fn help_look(dark: bool, p: &Palette) -> HelpLook {
    HelpLook::system(dark)
        .fill(p.tooltip)
        .ink(Color::WHITE)
        .ring(0.0, Color::TRANSPARENT)
        .radius(radius::TOOLTIP)
        .padding(space::TOOLTIP_PAD.0, space::TOOLTIP_PAD.1)
        .font(type_::TOOLTIP)
        .gap(space::TOOLTIP_GAP)
        .delay(0.1)
}

/// The wordmark's icon-box side for a header logo 18 tall under 600 and 20 tall from
/// `sm` up (ente 82415ed, web/apps/photos/src/components/gallery/navigation/
/// PhotosNavigationShell.tsx:316: `"& svg": { height: { xs: "18px", sm: "20px" } }`).
fn wordmark_side(width: Width) -> f32 {
    let height = if width == Width::Narrow { 18.0 } else { 20.0 };
    height * 844.0 / 264.0
}

/// The whole signed-in shell: the top bar, the row of rail, navigation panel and content card,
/// and the narrow drawer over them. The card is built by the caller and slides as the panel's
/// left edge moves (Electron's `useNavigationContentMotion`, `NavigationSlide.tsx:21-70`).
pub fn body(s: &State, p: &Palette, width: Width, window: (f32, f32), reduced: bool, card: El) -> El {
    let mode = Mode::of(width);
    let mut root = col()
        .key("root")
        .w_full()
        .h_full()
        .fill(p.shell)
        .child(top_bar(s, p, width, mode))
        .child(
            row()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .pr(space::CARD_MARGIN)
                .pb(space::CARD_MARGIN)
                .child(rail(s, p))
                .child(sidebar::panel_slot(s, p, mode, reduced))
                .child(
                    // The card's surface lands at its new width once (Electron lays the card
                    // out at the new width and animates a transform); only the slot's left edge
                    // moves, so the gallery's grid does not reflow during the slide.
                    row()
                        .key("content-slot")
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .frame_motion(sidebar::PANEL_MOTION)
                        .child(card.instant_changes()),
                ),
        );
    if let Some(backdrop) = sidebar::backdrop(s, mode) {
        root = root.child(backdrop);
    }
    if let Some(drawer) = sidebar::drawer(s, p, mode, window.0) {
        root = root.child(drawer);
    }
    root
}

/// The top bar: toggle at the start, the wordmark centred on the window, Upload at the end.
/// The toggle is the sidebar's trigger; Upload opens the file picker (`upload_shell`).
pub fn top_bar(s: &State, p: &Palette, width: Width, mode: Mode) -> El {
    // Equal-growth sides from a zero basis keep the wordmark on the window's centre line
    // whatever their contents' widths, as the web's absolutely centred `EnteLogoBox` sits.
    let side = || row().w(0.0).grow(1.0).items_center();
    let bar = row()
        .key("top-bar")
        .w_full()
        .h(space::TOP_BAR)
        .px(space::TOP_BAR_PADDING)
        .items_center()
        .child(side().child(nav_toggle(s, p, mode)))
        .child(
            icon(&icons::WORDMARK, wordmark_side(width))
                .key("wordmark")
                .role("image")
                .label("ente")
                .color(p.text),
        )
        .child(side().justify_end().child(upload(s, p, width)));
    // `PhotosNavigationShell.tsx:129-131`: leaving mobile closes the drawer. The top bar spans
    // the window, so its rect is the mode's source.
    bar.on_layout(|s: &mut State, r: [f32; 4]| sidebar::observe(s, Width::of(r[2])))
}

fn secondary_button(p: &Palette, key: &'static str, label: &'static str) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .size(space::RAIL_BUTTON, space::RAIL_BUTTON)
        .radius(radius::BUTTON)
        .center()
        .fill(p.rail_button)
        .hover_fill(p.rail_button_hover)
}

fn nav_toggle(s: &State, p: &Palette, mode: Mode) -> El {
    let available = sidebar::has_navigation(s.section);
    let open = available && s.sidebar.state.expanded(mode);
    let label = if open {
        "Hide navigation panel"
    } else {
        "Show navigation panel"
    };
    // `PhotosNavigationShell.tsx:265-304`: the label and `aria-expanded` follow the active
    // presentation, the chevron points out when closed and in when open, and a section without
    // navigation disables the button.
    let mut button = secondary_button(p, "nav-toggle", label)
        .expanded(open)
        .focus_ring(1.0, 2.0, p.accent)
        .child(
            icon(
                if open {
                    &sidebar::NAV_PANEL_OPEN
                } else {
                    &icons::NAV_PANEL
                },
                space::HEADER_ICON,
            )
            .color(if available { p.text } else { p.text_faint }),
        );
    if available {
        button = button
            .help(label)
            .on_press(move |s: &mut State| sidebar::dispatch(s, SidebarEvent::Toggle { mode }));
    } else {
        button = button.disabled(true);
    }
    button
}

fn upload(s: &State, p: &Palette, width: Width) -> El {
    // `PhotosNavigationShell.tsx:469`: disabled while a session runs. A finished panel also
    // holds the button until Close, which emits DismissSession (the machine ignores
    // UploadRequested outside Idle).
    let enabled = crate::upload_shell::button_enabled(&s.upload);
    let ink = if enabled { p.text } else { p.text_faint };
    let fill = if enabled { p.rail_button } else { p.fill_faint };
    let glyph = icon(&icons::UPLOAD, space::HEADER_ICON).color(ink);
    let button = (if width == Width::Narrow {
        secondary_button(p, "upload", "Upload").child(glyph)
    } else {
        row()
            .key("upload")
            .role("button")
            .label("Upload")
            .focusable(true)
            .min_w(space::UPLOAD_MIN_WIDTH)
            .h(space::UPLOAD_HEIGHT)
            .px(space::UPLOAD_PAD_X)
            .gap(space::UPLOAD_GAP)
            .items_center()
            .justify_center()
            .radius(radius::PILL)
            .child(glyph)
            .child(text("Upload").font(type_::BUTTON_SMALL).color(ink))
    })
    // MUI's disabled contained button (`palette.action.disabledBackground`/`disabled`).
    .fill(fill)
    .hover_fill(if enabled { p.rail_button_hover } else { p.fill_faint });
    if enabled {
        button.on_press_tx(|s: &mut State, tx: &mut Tx| {
            crate::upload_shell::dispatch(s, ente_feature_upload::UploadUiEvent::UploadRequested, tx);
        })
    } else {
        button.disabled(true)
    }
}

/// The rail's destinations, top to bottom, before the gap that pushes Settings down. The
/// divider follows Search. People is left out as the web leaves it out without ML.
const RAIL: [Section; 6] = [
    Section::Photos,
    Section::Search,
    Section::Albums,
    Section::Feed,
    Section::Links,
    Section::Map,
];

pub fn rail(s: &State, p: &Palette) -> El {
    let mut rail = col()
        .key("rail")
        .role("navigation")
        .label("Sections")
        .w(space::RAIL_WIDTH)
        .h_full()
        // The closed navigation panel waits at x = -328, under this rail; the rail's own fill
        // (the shell it already sat on) and paint order keep it hidden until it slides out.
        .fill(p.shell)
        .paint_order(2)
        .items_center()
        .gap(space::RAIL_GAP)
        .pt(space::RAIL_TOP)
        .pb(space::RAIL_BOTTOM);
    for section in RAIL {
        rail = rail.child(rail_button(section, s, p));
        if section == Section::Search {
            rail = rail.child(
                el().size(space::RAIL_DIVIDER.0, space::RAIL_DIVIDER.1)
                    .fill(p.rail_divider)
                    .a11y_hidden(),
            );
        }
    }
    rail.child(spacer())
        .child(rail_button(Section::Settings, s, p))
        .child(sign_out(p))
}

/// The sidebar's red Logout row (`Sidebar.tsx:858-868`): a compact rail entry that opens
/// the confirmation dialog through the auth feature. It only exists while signed in.
fn sign_out(p: &Palette) -> El {
    el().key("account-sign-out")
        .role("button")
        .label("Logout")
        .focusable(true)
        .w(64.0)
        .h(28.0)
        .center()
        .radius(radius::BUTTON)
        .fill(p.rail_button)
        .hover_fill(p.rail_button_hover)
        .focus_ring(1.0, 2.0, p.accent)
        .help("Logout")
        .help_side(Side::Right)
        .child(text("Logout").font(type_::MINI).color(p.danger))
        .on_press_tx(|s: &mut State, tx: &mut Tx| {
            ente_feature_auth::effects::dispatch_and_run(
                &mut s.auth,
                vec![ente_feature_auth::AuthEvent::RequestSignOut],
                tx,
            );
        })
}

fn rail_icon(section: Section) -> &'static Icon {
    match section {
        Section::Photos => &icons::HOME,
        Section::Search => &icons::SEARCH,
        Section::Albums => &icons::ALBUMS,
        Section::Feed => &icons::FEED,
        Section::Links => &icons::LINKS,
        Section::Map => &icons::MAP,
        Section::Settings => &icons::SETTINGS,
        // Trash/Archive/Hidden have no rail entry (sidebar destinations); arms keep the match total.
        Section::Trash | Section::Archive | Section::Hidden => &icons::ALBUMS,
    }
}

fn rail_button(section: Section, s: &State, p: &Palette) -> El {
    let active = s.section == section;
    let button = secondary_button(p, section.key(), section.title())
        .help(section.tooltip())
        .help_side(Side::Right)
        .on_press(move |s: &mut State| {
            // Rail Search opens the dialog (refused while Settings is open,
            // `SearchBar.tsx:98-110`); every other rail button just navigates.
            if section == Section::Search {
                crate::search_link::open(s);
            } else {
                s.section = section;
            }
        });
    if active {
        // `aria-pressed`: accent fill, white glyph, no hover change.
        button
            .fill(p.accent)
            .hover_fill(p.accent)
            .current(Current::Page)
            .child(icon(rail_icon(section), space::RAIL_ICON).color(p.on_accent))
    } else {
        button.child(icon(rail_icon(section), space::RAIL_ICON).color(p.text))
    }
}
