//! Ente Photos desktop app: the window shell (top bar, navigation rail, content card) composed
//! with the gallery feature.
//!
//! Layout follows the Electron app's `PhotosNavigationShell.tsx` (ente
//! `web/apps/photos/src/components/gallery/navigation/`) at its `sm`+ sizes, which the 1170 pt
//! desktop window uses: a 76 pt top bar over a 72 pt rail and a rounded content card inset
//! 11 pt from the window's right and bottom edges.

#![forbid(unsafe_code)]

#[cfg(any(debug_assertions, feature = "tooling"))]
pub(crate) mod agent;
mod album_menu_scenes;
mod album_page_scenes;
#[cfg(test)]
mod auth_esc_tests;
#[cfg(test)]
mod auth_link_tests;
mod auth_scenes;
#[cfg(test)]
mod auth_screen_2fa_tests;
#[cfg(test)]
mod auth_screen_recovery_tests;
#[cfg(test)]
pub(crate) mod auth_screen_tests;
mod bench;
mod boot;
#[cfg(test)]
mod boot_tests;
mod chrome;
mod hidden_link;
mod hidden_load;
#[cfg(any(test, debug_assertions, feature = "tooling"))]
mod mock_accounts_tests;
#[cfg(any(test, debug_assertions, feature = "tooling"))]
mod mock_trash_tests;
#[cfg(any(test, debug_assertions, feature = "tooling"))]
mod mock_upload_tests;
pub mod options;
mod report;
#[cfg(test)]
mod scrubber_scene_tests;
mod search_link;
#[cfg(test)]
mod shell_tests;
mod sidebar;
#[cfg(test)]
mod sidebar_tests;
#[cfg(test)]
mod sign_out_screen_tests;
mod startup;
mod trash_dialog;
mod trash_link;
#[cfg(test)]
mod trash_link_tests;
mod upload_link;
#[cfg(test)]
mod upload_link_tests;
mod upload_scenes;
mod upload_shell;
#[cfg(test)]
mod upload_shell_tests;
#[cfg(test)]
mod viewer_fullscreen_tests;
mod viewer_host;
#[cfg(test)]
mod viewer_host_detail_tests;
#[cfg(test)]
mod viewer_host_fetch_tests;
#[cfg(test)]
mod viewer_host_prefetch_tests;
#[cfg(test)]
mod viewer_host_staging_tests;
#[cfg(test)]
mod viewer_host_tests;
mod viewer_scenes;
#[cfg(test)]
mod viewer_screen_tests;
mod wiring;
#[cfg(test)]
mod wiring_tests;

pub use startup::app;

use ente_feature_viewer::fit::FitLink;
use ente_feature_viewer::fit_gpu::Texture as FitTexture;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use boot::{BootState, EngineBoot, EngineConfig};
use ente_feature_albums::Albums;
use ente_feature_auth::link::ResendTimer;
use ente_feature_auth::{AuthState, EmailField, LoginView, SignedInSession};
use ente_feature_gallery::Gallery;
use ente_feature_gallery::calendar_clock::{self, MidnightEffect, MidnightEvent, MidnightState};
#[cfg(test)]
use ente_feature_gallery::dates::Calendar;
use ente_feature_gallery::machine::GalleryEvent;
use ente_feature_gallery::scrubber::Overlays;
use ente_feature_upload::{UploadPanel, UploadUiEffect, UploadUiState};
#[cfg(test)]
use ente_sync::Config;
use ente_sync::EngineHandle;
use ente_ui::tokens::{Palette, auth::AuthPalette, radius, space, type_};
#[cfg(test)]
use options::Options;
use rune::{App, AppSpec, Cx, El, PowerEvent, Tx, Waker, col, el, text};

use report::Report;
use wiring::{app_poll, ready};

/// A top-level destination on the navigation rail; unsupported sections open the placeholder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Photos,
    Search,
    Albums,
    Feed,
    Links,
    Map,
    Settings,
    Trash,
    Archive,
    Hidden,
}

impl Section {
    fn key(self) -> &'static str {
        match self {
            Section::Photos => "rail-photos",
            Section::Search => "rail-search",
            Section::Albums => "rail-albums",
            Section::Feed => "rail-feed",
            Section::Links => "rail-links",
            Section::Map => "rail-map",
            Section::Settings => "rail-settings",
            Section::Trash => "rail-trash",
            Section::Archive => "rail-archive",
            Section::Hidden => "rail-hidden",
        }
    }

    /// The button's accessible name and tooltip (registry.ts `rail.label`, en-US strings).
    fn title(self) -> &'static str {
        match self {
            Section::Photos => "Home",
            Section::Search => "Search",
            Section::Albums => "Albums",
            Section::Feed => "Feed",
            Section::Links => "Links",
            Section::Map => "Map",
            Section::Settings => "Settings",
            Section::Trash => "Trash",
            Section::Archive => "Archive",
            Section::Hidden => "Hidden",
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            // SearchBar.tsx: `Search (${shortcut})`.
            Section::Search if cfg!(target_os = "macos") => "Search (\u{2318}K)",
            Section::Search => "Search (Ctrl+K)",
            _ => self.title(),
        }
    }
}
/// Whether the viewer screen is mounted. A mount enum rather than a mode
/// bool: `root()` derives the auth mode. A viewer opened from the grid
/// records its tile (`opener`) and unmounts when it closes, returning focus
/// there (`viewer_host`); fixture scenes mount without one and keep the
/// closed placeholder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewerMount {
    #[default]
    Hidden,
    Shown {
        opener: Option<i64>,
    },
}

type Now = Arc<dyn Fn() -> jiff::Timestamp + Send + Sync>;

/// Which top-level UI fills the window: the viewer screen while mounted (over
/// the gallery shell), else the gallery shell or the auth card derived from
/// the auth machine (`SignedIn` -> gallery).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Root {
    #[default]
    Main,
    Auth,
    Viewer,
}
pub struct State {
    pub section: Section,
    pub gallery: Gallery,
    /// The Albums overview machine and its paged query/cover services.
    pub albums: Albums,
    album_page_fixture: album_page_scenes::Fixture,
    /// The upload panel: the session machine and its effect outbox; the shell
    /// feeds it picker and drop events (`upload_shell`).
    pub upload: UploadPanel,
    /// Effects the upload machine produced that the engine link (slice U4,
    /// `upload_link.rs`) has not run yet.
    pub(crate) upload_effects: Vec<UploadUiEffect>,
    /// A file drag is over the window and the drop target accepts it.
    pub(crate) upload_drop_over: bool,
    pub auth: LoginView,
    pub viewer: ente_feature_viewer::view::ViewerView,
    menu_scene: Option<ente_feature_albums::page_menu::MenuState>,
    /// Trash/Archive screens + link; gallery file ops run on `gallery_ops`.
    pub trash: ente_feature_trash::view::TrashScreen,
    pub archive: ente_feature_trash::view::ArchiveScreen,
    pub gallery_ops: ente_feature_trash::FileOpsState,
    pub(crate) trash_link: trash_link::TrashLink,
    /// The Hidden section screen + link (`hidden_link.rs`, slice H3).
    pub hidden: ente_feature_hidden::screen::HiddenScreen,
    pub(crate) hidden_link: hidden_link::HiddenLink,
    pub search: ente_feature_search::SearchScreen,
    pub(crate) search_link: search_link::SearchLink,
    /// Whether the viewer screen is mounted (see [`ViewerMount`]).
    pub viewer_mount: ViewerMount,
    /// The viewer's pending wake.
    viewer_timer: viewer_host::ViewerTimer,
    /// The source machine's refusal-backoff timer (separate so an auto-hide cannot replace it).
    source_timer: viewer_host::ViewerTimer,
    /// Which file feeds the Fit host (`ente_feature_viewer::source`).
    viewer_source: ente_feature_viewer::source::SourceState,
    /// Delivered fetch leases by file, keeping each path alive until its decode has opened
    /// it. Pruned to the directional prefetch window every poll; closing the viewer drops all.
    fetch_leases: HashMap<i64, ente_sync::FetchedFile>,
    /// Decode attempts the host sent to the engine's viewer runner and still owes an
    /// answer: their failures decode instead of refetching. Entries are keyed by file
    /// and attempt; a failure answering the source's live fetch reaches the source
    /// machine first (decode failures never take that path).
    pending_decodes: HashSet<(i64, u64)>,
    /// Test-only record of answer-less viewer commands the host sent (cancels and
    /// closes), so journeys pin the retirement wiring without a real worker.
    #[cfg(test)]
    pub(crate) test_sent_viewer: Vec<viewer_host::TestViewerSent>,
    /// The current photo's Fit texture host, shared with the compositor (`fit_gpu`).
    pub fit: FitLink<FitTexture>,
    /// Set by the host's wakes (decode answers, ownership notices, fences); `app_poll` pumps it.
    fit_wake: Arc<AtomicBool>,
    /// The navigation sidebar's wide-panel and narrow-drawer visibilities (`sidebar.rs`).
    pub sidebar: sidebar::Sidebar,
    report: Report,
    midnight: MidnightState,
    now: Now,
    boot: BootState,
    engine_boot: EngineBoot,
    engine_config: EngineConfig,
    resend: ResendTimer,
    /// Refused poll retirements, retried every drain until admitted.
    pending_retires: Vec<ente_feature_auth::Attempt>,
    /// `ente` scheme-claim phase; the claim future is polled each frame.
    scheme_claim: SchemeClaim,
    /// This window's own handle, stored at init so the scheme claim lands on
    /// this `App` (a process-global would bind to whichever app set it first).
    app_handle: Option<rune::AppHandle<State>>,
    /// Set by `AppSpec::setup`; the boot worker receives it to wake the window.
    waker: Option<Waker>,
    /// Test-only waker sink: integration tests wait on an engine event, never a host thread.
    #[cfg(test)]
    wake_signal: Option<std::sync::mpsc::Sender<()>>,
    #[cfg(test)]
    test_event: Option<ente_sync::Event>,
    /// Test-only: an engine-sourced fetch is treated as admitted even though the
    /// fixture runtime has no engine. The test stages the engine's answer through
    /// `answer` and its progress through `progress`, so the host journey covers the
    /// wiring without a real worker.
    #[cfg(test)]
    pub(crate) test_fetch_admitted: bool,
    /// Test-only count of logout requests the shell actually submitted, so a UI test can
    /// distinguish a resubmit from the same refusal dialog merely staying mounted.
    #[cfg(test)]
    pub(crate) auth_logout_requests: u32,
}

/// `ente` scheme-claim phase: not yet offered to the OS, in flight with the
/// claim future, or settled (its outcome already recorded on the auth view).
pub(crate) enum SchemeClaim {
    NotStarted,
    Pending(std::pin::Pin<Box<rune::RegisterUrlScheme>>),
    Settled,
}

/// A named headless snapshot scene: modifies the initial state for `--snap`.
pub type Scene = (&'static str, fn(&mut State));

impl State {
    fn new(gallery: Gallery, report: Report, midnight: MidnightState, now: Now, engine_config: EngineConfig) -> Self {
        let boot = match &engine_config {
            EngineConfig::Fixture => BootState::Fixture,
            EngineConfig::Standard => BootState::Starting,
            #[cfg(test)]
            EngineConfig::Fixed(_) => BootState::Starting,
            #[cfg(test)]
            EngineConfig::Panic => BootState::Starting,
        };
        // Scenes show the fixture overview; production waits for the engine's Albums query.
        let albums = match &engine_config {
            EngineConfig::Fixture => Albums::fixture_mixed(),
            _ => Albums::loading(),
        };
        Self {
            section: Section::Photos,
            gallery,
            albums,
            album_page_fixture: Default::default(),
            upload: UploadPanel::new(),
            upload_effects: Vec::new(),
            upload_drop_over: false,
            trash: ente_feature_trash::view::TrashScreen::new(0, 0),
            archive: ente_feature_trash::view::ArchiveScreen::new(0, 0),
            gallery_ops: ente_feature_trash::FileOpsState::default(),
            trash_link: trash_link::TrashLink::default(),
            hidden: ente_feature_hidden::screen::HiddenScreen::new(0),
            hidden_link: hidden_link::HiddenLink::default(),
            search: ente_feature_search::SearchScreen::new(),
            search_link: search_link::SearchLink::default(),
            auth: LoginView::default(),
            viewer: ente_feature_viewer::view::ViewerView::default(),
            menu_scene: None,
            viewer_mount: ViewerMount::Hidden,
            viewer_timer: viewer_host::ViewerTimer::Idle,
            source_timer: viewer_host::ViewerTimer::Idle,
            viewer_source: ente_feature_viewer::source::SourceState::new(),
            fetch_leases: HashMap::new(),
            pending_decodes: HashSet::new(),
            fit: FitLink::default(),
            fit_wake: Arc::default(),
            sidebar: sidebar::Sidebar::default(),
            report,
            midnight,
            now,
            boot,
            engine_boot: EngineBoot::default(),
            engine_config,
            resend: ResendTimer::Idle,
            pending_retires: Vec::new(),
            scheme_claim: SchemeClaim::NotStarted,
            app_handle: None,
            waker: None,
            #[cfg(test)]
            wake_signal: None,
            #[cfg(test)]
            test_event: None,
            #[cfg(test)]
            test_fetch_admitted: false,
            #[cfg(test)]
            test_sent_viewer: Vec::new(),
            #[cfg(test)]
            auth_logout_requests: 0,
        }
    }
    /// The auth machine is the single owner of signed-in state: the gallery shows exactly
    /// while it is `SignedIn` (sign-out dialogs render over the auth tree in this slice).
    /// An opened viewer takes precedence and stays mounted (see `viewer_mount`).
    #[must_use]
    pub fn root(&self) -> Root {
        if matches!(self.viewer_mount, ViewerMount::Shown { .. }) {
            Root::Viewer
        } else if matches!(self.auth.auth(), AuthState::SignedIn(_)) {
            Root::Main
        } else {
            Root::Auth
        }
    }
    fn engine(&self) -> Option<&EngineHandle> {
        self.gallery.engine()
    }

    #[cfg(test)]
    fn shutdown_engine(&mut self) {
        let boot = std::mem::replace(&mut self.boot, BootState::Fixture);
        match boot {
            BootState::Resuming(engine) | BootState::Ready(engine) | BootState::Failed(engine) => {
                let _ = engine.shutdown();
            }
            BootState::Starting | BootState::Launching | BootState::Unavailable | BootState::Fixture => {}
        }
    }
}

impl Default for State {
    fn default() -> Self {
        // Scene state: a signed-in fixture so `gallery*` scenes draw the shell without an
        // engine. Production init (`app`) overrides this with `Booting` + `Starting`.
        let mut state = Self::new(
            Gallery::fixture(0),
            Report::Off,
            MidnightState::Fixed,
            Arc::new(|| jiff::Timestamp::UNIX_EPOCH),
            EngineConfig::Fixture,
        );
        state.auth = fixture_login();
        state
    }
}

/// The signed-in fixture session scenes and headless runs start from.
pub(crate) fn fixture_login() -> LoginView {
    LoginView::new(AuthState::SignedIn(SignedInSession {
        user_id: 7,
        resumed: true,
        storage: None,
    }))
}

pub fn spec() -> AppSpec<State> {
    // `--snap <png> --scene <name>`; `--theme light|dark` picks the appearance, `--size WxH`
    // the window. Scenes and headless runs use synthetic items, counted by `--fixture N`.
    let mut scenes: Vec<Scene> = vec![
        ("shell", |s| s.section = Section::Photos),
        ("gallery", |s| s.section = Section::Photos),
        ("gallery-mid", |s| {
            s.section = Section::Photos;
            s.gallery.jump_to(0.42);
        }),
        ("gallery-scrubber-hover", |s| {
            s.section = Section::Photos;
            // Scenes run on fixture(0) without --fixture; seed a multi-year library like
            // gallery-degraded does, or they render the empty welcome screen. Snapshots
            // pass --fixture 10000, so this only affects bare scene runs.
            if s.gallery.model.items.is_empty() {
                s.gallery = Gallery::fixture(600);
            }
            s.gallery.jump_to(0.5);
            s.gallery.scroll.arm_hover_preview(0.5);
        }),
        ("gallery-scrubber-focus", |s| {
            s.section = Section::Photos;
            if s.gallery.model.items.is_empty() {
                s.gallery = Gallery::fixture(600);
            }
            s.gallery.jump_to(0.5);
            s.gallery.scroll.arm_focus_preview();
        }),
        ("gallery-degraded", |s| {
            s.section = Section::Photos;
            if s.gallery.model.items.is_empty() {
                s.gallery = Gallery::fixture(30);
            }
            s.gallery.set_sync_degraded("network timeout");
        }),
        ("gallery-video-badges", |s| {
            s.section = Section::Photos;
            // The same deterministic timeline as `gallery`, with every fourth tile a video and
            // every fourth a live photo. The plain fixture stays all images so the other
            // gallery scenes and their baselines keep their pixels.
            s.gallery = Gallery::fixture_mixed(s.gallery.model.items.len().max(600));
        }),
        ("gallery-selection-none", |s| {
            s.section = Section::Photos;
            if s.gallery.model.items.is_empty() {
                s.gallery = Gallery::fixture(600);
            }
        }),
        ("gallery-selecting", |s| {
            s.section = Section::Photos;
            if s.gallery.model.items.is_empty() {
                s.gallery = Gallery::fixture(600);
            }
            s.gallery.scene_select_first(3);
        }),
        ("gallery-selection-day", |s| {
            s.section = Section::Photos;
            if s.gallery.model.items.is_empty() {
                s.gallery = Gallery::fixture(600);
            }
            s.gallery.scene_select_first_day();
        }),
        ("albums", |s| {
            s.section = Section::Albums;
            s.albums = Albums::fixture_mixed();
        }),
        ("albums-empty", |s| {
            s.section = Section::Albums;
            s.albums = Albums::fixture_empty_source();
        }),
        ("albums-loading", |s| {
            s.section = Section::Albums;
            s.albums = Albums::loading();
        }),
        ("albums-failed", |s| {
            s.section = Section::Albums;
            s.albums = Albums::loading();
            s.albums.handle(
                ente_feature_albums::machine::AlbumsEvent::AlbumsFailed {
                    attempt: 0,
                    message: "network timeout".into(),
                },
                None,
            );
        }),
        ("gallery-empty", |s| {
            s.section = Section::Photos;
            s.gallery = Gallery::fixture(0);
            s.midnight = MidnightState::Fixed;
        }),
        // The window's file-drop hint; scenes can't hold a live OS drag, so the flag the
        // drag hover sets (`upload_shell`) stands in.
        ("upload-drop", |s| {
            s.section = Section::Photos;
            s.upload_drop_over = true;
        }),
        ("gallery-loading", |s| {
            s.section = Section::Photos;
            // Deterministic skeleton: a fixture library forced into `Loading`, because the
            // app shell (not the gallery) owns the engine that a real load would wait on.
            s.gallery = Gallery::fixture(0);
            s.gallery.model.feed = ente_feature_gallery::machine::FeedState::Loading {
                purpose: ente_feature_gallery::machine::Purpose::Cached,
                offset: 0,
                pages: Vec::new(),
                prefix_end: None,
            };
            s.midnight = MidnightState::Fixed;
        }),
        ("settings", |s| s.section = Section::Settings),
        // The wide panel settles open here (scenes land their first frame at rest). The
        // drawer scene pairs with `--size 800x700`; both are also driven mid-flight by
        // scripts/scenes/sidebar-open.json and --at, see docs/parity/ledger.md.
        ("sidebar-open", |s| {
            s.sidebar.state = sidebar::SidebarState::Wide { panel_open: true };
        }),
        ("sidebar-drawer-open", |s| {
            s.sidebar.state = sidebar::SidebarState::Narrow {
                drawer_open: true,
                panel_open: false,
            };
        }),
        ("auth-booting", |s| {
            s.auth = LoginView::default();
        }),
        ("auth-shell", |s| {
            // Non-booting card: two-column with the brand panel at 1024+,
            // padded single column below (same `view` wide switch).
            s.auth = LoginView::new(AuthState::Email(EmailField::empty()));
        }),
    ];
    scenes.extend(album_page_scenes::scenes());
    scenes.extend(trash_link::scenes());
    scenes.extend(hidden_link::scenes());
    scenes.extend(search_link::scenes());
    scenes.extend(auth_scenes::scenes());
    scenes.extend(viewer_scenes::scenes());
    scenes.extend(upload_scenes::scenes());
    scenes.extend(album_menu_scenes::scenes());
    AppSpec {
        scenes: Box::leak(scenes.into_boxed_slice()),
        setup: Some(|s, waker| {
            #[cfg(test)]
            let effective: rune::Waker = if let Some(signal) = s.wake_signal.clone() {
                let rune_waker = waker.clone();
                std::sync::Arc::new(move || {
                    rune_waker();
                    let _ = signal.send(());
                })
            } else {
                waker.clone()
            };
            #[cfg(not(test))]
            let effective: rune::Waker = waker.clone();
            s.waker = Some(effective.clone());
            let fit_wake = ente_feature_viewer::fit::wake_with(s.fit_wake.clone(), effective.clone());
            s.fit.borrow_mut().wake = fit_wake;
            s.gallery.start(&effective);
            s.albums.start(&effective);
            s.report.set_waker(&effective);
        }),
        poll: Some(app_poll),
        on_key: Some(wiring::auth_esc),
        ..AppSpec::new("Ente Photos", space::WINDOW, State::default, view)
    }
}

/// Execute the gallery calendar-clock effects through Rune. The feature owns the date and
/// deadline policy; the shell samples clocks and forwards refresh/wake effects.
fn refresh_calendar(s: &mut State, event: MidnightEvent, tx: &mut Tx) -> bool {
    let now = (s.now)();
    let (next, fx) = calendar_clock::step(&s.midnight, event, &s.gallery.model.calendar, now);
    s.midnight = next;
    let mut changed = false;
    for effect in fx {
        match effect {
            MidnightEffect::RefreshDate => changed |= s.gallery.handle(GalleryEvent::RefreshDate(now), Some(tx)),
            MidnightEffect::WakeAfter(delay) => tx.wake_after(delay),
        }
    }
    changed
}

/// Set once in `configure_app` from `App::handle`; the poll claims the scheme
/// from it (requests made before `run` apply once it starts).
pub(crate) fn configure_app(app: App<State>, settle: Duration) -> App<State> {
    app.on_power(|s, event, tx| {
        if matches!(event, PowerEvent::DidWake { .. } | PowerEvent::ScreenUnlocked) {
            refresh_calendar(s, MidnightEvent::Poll { clock: tx.clock() }, tx);
        }
    })
    .on_rest(|s, _| {
        s.gallery.rest();
        false
    })
    .on_focus(wiring::window_focus)
    // `ente://app/passkeys/finish` returns from the system-browser passkey
    // ceremony (`desktop/src/main.ts:56-72,108` @82415edd: `second-instance` /
    // `open-url` forwarding); Rune delivers launch and later-launch links here
    // once `run` names the `ente` scheme and claims the single instance.
    .on_open_url(wiring::passkey_deep_link)
    .settle_ready(settle, |s| album_page_scenes::settled(s) || ready(s))
}

pub fn run() {
    let options = match options::parse(std::env::args().skip(1)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("ente-desktop: {e}\nusage: {}", options::USAGE);
            std::process::exit(2);
        }
    };
    #[cfg(any(debug_assertions, feature = "tooling"))]
    if options.agent {
        std::process::exit(agent::run(&options));
    }
    #[cfg(not(any(debug_assertions, feature = "tooling")))]
    if options.agent {
        eprintln!("ente-desktop: --agent needs a tooling or debug build");
        std::process::exit(2);
    }
    if let Some(out) = &options.bench {
        std::process::exit(bench::run(&options, out));
    }
    // Windowed launches are single-instance, like the official desktop
    // (`requestSingleInstanceLock` + `second-instance` focusing the first
    // window, `desktop/src/main.ts:42-46,62-66` @82415edd): a later launch's
    // `ente://` link reaches the running app's `on_open_url` instead of opening
    // a second window (and a second engine over the same profile). Headless
    // scene/snapshot runs never claim the instance. Rune's
    // `crates/rune/src/open_url/instance.rs` at the pinned rev.
    if !options.is_scene_or_headless() {
        rune::url_schemes(["ente"]);
        if !rune::single_instance("io.ente.rune") {
            return;
        }
        app(&options).args(options.rune.clone()).run();
        rune::release_instance();
        return;
    }
    app(&options).args(options.rune.clone()).run();
}

pub use ente_ui::tokens::Width;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let p = Palette::for_dark(dark);
    cx.help_look(chrome::help_look(dark, &p));
    if s.root() == Root::Viewer {
        let viewer = ente_feature_viewer::view::view(
            &s.viewer,
            |s: &mut State| &mut s.viewer,
            cx.touch_controls(),
            cx.is_full_screen(),
            dark,
            s.fit.borrow().show_state(),
        );
        // The gallery stays mounted under the viewer, inert, so its scroll position and mounted
        // rows survive (FileListWithViewer.tsx:218-262 keeps the list under the viewer).
        let root = stack(main(s, cx, &p).inert()).child(viewer.pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)));
        return with_drop_hint(root, s, dark, &p);
    }
    if s.root() == Root::Auth {
        // The auth tree's own root carries the width; the main shell's `root` key
        // does not exist while it shows.
        let px = cx.layout_with("auth-root", |r| r[2]).unwrap_or(space::WINDOW.0);
        let ap = AuthPalette::for_dark(dark);
        return ente_feature_auth::screen::view(
            &s.auth,
            &ap,
            |s: &mut State| &mut s.auth,
            px >= ente_ui::tokens::auth::space::TWO_COLUMN_MIN,
        );
    }
    let mut root = with_drop_hint(stack(main(s, cx, &p)), s, dark, &p);
    let window = cx.layout_with("root", |r| (r[2], r[3])).unwrap_or(space::WINDOW);
    if let Some(panel) = upload_panel(s, &p, dark, window) {
        root = root.child(panel);
    }
    if matches!(s.section, Section::Photos | Section::Hidden)
        && let Some(dialog) =
            trash_dialog::gallery_ops_dialog(s, &p).or_else(|| trash_dialog::hidden_failed_dialog(s, &p))
    {
        root = root.child(dialog);
    }
    root
}

/// The upload panel over the shell: `None` while idle (`UploadProgress.tsx:33-37` renders
/// nothing when closed). The album list feeds the choice surface only, so it is
/// mapped just while choosing (no per-frame name clones on other frames).
fn upload_panel(s: &State, p: &Palette, dark: bool, window: (f32, f32)) -> Option<El> {
    let albums = if matches!(s.upload.state(), UploadUiState::ChoosingCollection { .. }) {
        upload_shell::album_options(s)
    } else {
        Vec::new()
    };
    ente_feature_upload::view(&s.upload, &albums, p, dark, |s: &mut State| &mut s.upload, window)
}

/// One parent for the shell with or without the viewer over it, so opening and closing the
/// viewer keeps the shell's element identity (and the grid's rows and scroll offset).
///
/// It is also the window's upload drop target (`pages/gallery.tsx:56` wraps the whole shell
/// in `FullScreenDropZone`): no inner element accepts files, so drops anywhere reach it.
fn stack(main: El) -> El {
    el().key("main-stack")
        .w_full()
        .h_full()
        .on_drop_files(|s: &mut State, files, tx| upload_shell::dropped(s, files, tx))
        .accepts_drag(|s: &State, _: &[std::path::PathBuf]| upload_shell::accepts_drop(s))
        .on_drop_hover(|s: &mut State, over, _| s.upload_drop_over = over)
        .child(main)
}

/// The drop hint paints over everything, including an open viewer.
fn with_drop_hint(root: El, s: &State, dark: bool, p: &Palette) -> El {
    if s.upload_drop_over {
        root.child(upload_shell::drop_overlay(dark, p))
    } else {
        root
    }
}

/// The signed-in shell: top bar, rail, sidebar and the content card.
fn main(s: &State, cx: &mut Cx<State>, p: &Palette) -> El {
    let window = cx.layout_with("root", |r| (r[2], r[3])).unwrap_or(space::WINDOW);
    let width = Width::of(window.0);
    let reduced = cx.system_reduced_motion();
    chrome::body(s, p, width, window, reduced, card(s, p, width))
}

fn card(s: &State, p: &Palette, width: Width) -> El {
    let inset = width == Width::Wide;
    let content = match s.section {
        Section::Albums if let Some(menu) = s.menu_scene => album_menu_scenes::view(menu, p),
        Section::Photos => {
            let overlays = Overlays {
                scrubber: width == Width::Wide,
                back_to_top: width != Width::Narrow,
            };
            // The link holds one mutation in flight and the file-ops machine ignores new
            // requests while `Pending`; render the bar's actions disabled instead of letting a
            // second press do nothing. A hidden hide in flight disables the bar the same way.
            let actions = hidden_link::bar_actions(s);
            ente_feature_gallery::view::view(
                &s.gallery,
                p,
                |s: &State| &s.gallery,
                |s: &mut State| &mut s.gallery,
                overlays,
                actions,
                width,
            )
        }
        Section::Albums => album_page_scenes::view(s, p, width),
        Section::Trash => {
            ente_feature_trash::view::trash_view(&s.trash, p, |s: &State| &s.trash, |s: &mut State| &mut s.trash)
        }
        Section::Archive => ente_feature_trash::view::archive_view(
            &s.archive,
            p,
            |s: &State| &s.archive,
            |s: &mut State| &mut s.archive,
        ),
        Section::Hidden => {
            ente_feature_hidden::hidden_view(&s.hidden, p, |s: &State| &s.hidden, |s: &mut State| &mut s.hidden)
        }
        Section::Search => search_link::search_view(s, p),
        _ => col().key("placeholder").grow(1.0).min_h(0.0).w_full().center().child(
            text(format!("{}: coming in a later slice", s.section.title()))
                .font(type_::BODY)
                .color(p.text_faint),
        ),
    };
    col()
        .key("content")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .radius(radius::CARD)
        .clip_rounded(radius::CARD)
        .fill(p.card)
        .pt(if inset { space::CARD_TOP } else { space::CARD_TOP_NARROW })
        .px(if inset { space::CARD_INSET } else { 0.0 })
        .child(content)
}
