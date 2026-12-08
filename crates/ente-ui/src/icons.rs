//! Vector icons and artwork the shell draws, tinted with `.color()` unless they name their own
//! colours. Sources and licences: THIRD_PARTY_NOTICES.md.
//!
//! - Rail and header glyphs: Hugeicons free set (`@hugeicons/core-free-icons` 4.4.0, MIT), the
//!   names ente's PhotosNavigationShell.tsx, SearchBar.tsx and sections/registry.ts import, drawn
//!   at `strokeWidth={1.8}` as `HugeiconsIcon` draws them there.
//! - Navigation-panel toggle: ente's own inline SVG (PhotosNavigationShell.tsx
//!   `NormalHeaderContents`).
//! - Back-to-top chevron: `@mui/icons-material` `KeyboardArrowUp` (MIT), as FileList.tsx uses.
//! - Grid tile badges: `@mui/icons-material` 9.5.0 `PlayCircleOutlineOutlined` and
//!   `AlbumOutlined` (MIT), as FileList.tsx draws its video/live-photo overlay.
//! - Wordmark: web/packages/base/components/ente-wordmark.ts (AGPL-3.0, as this repository).
//! - Empty-state duck: web/apps/photos/public/images/empty-album/duck.svg (AGPL-3.0).
//! - Empty-library artwork: web/apps/photos/public/images/empty-state/ente_empty_state_figma.svg
//!   (AGPL-3.0).
//! - Empty-library buttons: Hugeicons `ImageAdd02Icon` (MIT) and MUI `FileDownloadOutlined` (MIT),
//!   as GalleryEmptyState.tsx draws them.
//! - Login screens: Hugeicons `ViewIcon`, `ViewOffSlashIcon`, `AlertCircleIcon` and `Tick02Icon`
//!   (MIT), as the auth `TextField.tsx`, `Message.tsx` and `AuthPageShell.tsx` draw them.

use rune::Icon;

/// A 24-unit Hugeicons glyph.
const fn hugeicon(name: &'static str, body: &'static str) -> Icon {
    Icon { name, view: 24.0, body }
}

/// Hugeicons `Home01Icon`.
pub static HOME: Icon = hugeicon(
    "ente-home",
    r#"<path d="M3 11.9896V14.5C3 17.7998 3 19.4497 4.02513 20.4749C5.05025 21.5 6.70017 21.5 10 21.5H14C17.2998 21.5 18.9497 21.5 19.9749 20.4749C21 19.4497 21 17.7998 21 14.5V11.9896C21 10.3083 21 9.46773 20.6441 8.74005C20.2882 8.01237 19.6247 7.49628 18.2976 6.46411L16.2976 4.90855C14.2331 3.30285 13.2009 2.5 12 2.5C10.7991 2.5 9.76689 3.30285 7.70242 4.90855L5.70241 6.46411C4.37533 7.49628 3.71179 8.01237 3.3559 8.74005C3 9.46773 3 10.3083 3 11.9896Z" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/>"#,
);

/// Hugeicons `Search01Icon`.
pub static SEARCH: Icon = hugeicon(
    "ente-search",
    r#"<path d="M17 17L21 21" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/><path d="M19 11C19 6.58172 15.4183 3 11 3C6.58172 3 3 6.58172 3 11C3 15.4183 6.58172 19 11 19C15.4183 19 19 15.4183 19 11Z" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/>"#,
);

/// Hugeicons `DashboardSquare01Icon`.
pub static ALBUMS: Icon = hugeicon(
    "ente-albums",
    r#"<path d="M13.6903 19.4567C13.5 18.9973 13.5 18.4149 13.5 17.25C13.5 16.0851 13.5 15.5027 13.6903 15.0433C13.944 14.4307 14.4307 13.944 15.0433 13.6903C15.5027 13.5 16.0851 13.5 17.25 13.5C18.4149 13.5 18.9973 13.5 19.4567 13.6903C20.0693 13.944 20.556 14.4307 20.8097 15.0433C21 15.5027 21 16.0851 21 17.25C21 18.4149 21 18.9973 20.8097 19.4567C20.556 20.0693 20.0693 20.556 19.4567 20.8097C18.9973 21 18.4149 21 17.25 21C16.0851 21 15.5027 21 15.0433 20.8097C14.4307 20.556 13.944 20.0693 13.6903 19.4567Z" stroke="currentColor" stroke-linecap="square" stroke-linejoin="round" stroke-width="1.8" fill="none"/><path d="M13.6903 8.95671C13.5 8.49728 13.5 7.91485 13.5 6.75C13.5 5.58515 13.5 5.00272 13.6903 4.54329C13.944 3.93072 14.4307 3.44404 15.0433 3.1903C15.5027 3 16.0851 3 17.25 3C18.4149 3 18.9973 3 19.4567 3.1903C20.0693 3.44404 20.556 3.93072 20.8097 4.54329C21 5.00272 21 5.58515 21 6.75C21 7.91485 21 8.49728 20.8097 8.95671C20.556 9.56928 20.0693 10.056 19.4567 10.3097C18.9973 10.5 18.4149 10.5 17.25 10.5C16.0851 10.5 15.5027 10.5 15.0433 10.3097C14.4307 10.056 13.944 9.56928 13.6903 8.95671Z" stroke="currentColor" stroke-linecap="square" stroke-linejoin="round" stroke-width="1.8" fill="none"/><path d="M3.1903 19.4567C3 18.9973 3 18.4149 3 17.25C3 16.0851 3 15.5027 3.1903 15.0433C3.44404 14.4307 3.93072 13.944 4.54329 13.6903C5.00272 13.5 5.58515 13.5 6.75 13.5C7.91485 13.5 8.49728 13.5 8.95671 13.6903C9.56928 13.944 10.056 14.4307 10.3097 15.0433C10.5 15.5027 10.5 16.0851 10.5 17.25C10.5 18.4149 10.5 18.9973 10.3097 19.4567C10.056 20.0693 9.56928 20.556 8.95671 20.8097C8.49728 21 7.91485 21 6.75 21C5.58515 21 5.00272 21 4.54329 20.8097C3.93072 20.556 3.44404 20.0693 3.1903 19.4567Z" stroke="currentColor" stroke-linecap="square" stroke-linejoin="round" stroke-width="1.8" fill="none"/><path d="M3.1903 8.95671C3 8.49728 3 7.91485 3 6.75C3 5.58515 3 5.00272 3.1903 4.54329C3.44404 3.93072 3.93072 3.44404 4.54329 3.1903C5.00272 3 5.58515 3 6.75 3C7.91485 3 8.49728 3 8.95671 3.1903C9.56928 3.44404 10.056 3.93072 10.3097 4.54329C10.5 5.00272 10.5 5.58515 10.5 6.75C10.5 7.91485 10.5 8.49728 10.3097 8.95671C10.056 9.56928 9.56928 10.056 8.95671 10.3097C8.49728 10.5 7.91485 10.5 6.75 10.5C5.58515 10.5 5.00272 10.5 4.54329 10.3097C3.93072 10.056 3.44404 9.56928 3.1903 8.95671Z" stroke="currentColor" stroke-linecap="square" stroke-linejoin="round" stroke-width="1.8" fill="none"/>"#,
);

/// Hugeicons `FavouriteIcon`.
pub static FEED: Icon = hugeicon(
    "ente-feed",
    r#"<path d="M2 8.69444C2 13.0348 7.58942 17.858 10.4107 19.9677C11.3601 20.6776 12.6399 20.6776 13.5893 19.9677C16.4106 17.858 22 13.0348 22 8.69444C22 5.82563 19.8947 3.5 17 3.5C15.5 3.5 14 4 12 6C10 4 8.5 3.5 7 3.5C4.10526 3.5 2 5.82563 2 8.69444Z" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/>"#,
);

/// Hugeicons `Link04Icon`.
pub static LINKS: Icon = hugeicon(
    "ente-links",
    r#"<path d="M10 13.229C10.1416 13.4609 10.3097 13.6804 10.5042 13.8828C11.7117 15.1395 13.5522 15.336 14.9576 14.4722C15.218 14.3121 15.4634 14.1157 15.6872 13.8828L18.9266 10.5114C20.3578 9.02184 20.3578 6.60676 18.9266 5.11718C17.4953 3.6276 15.1748 3.62761 13.7435 5.11718L13.03 5.85978" stroke="currentColor" stroke-linecap="round" stroke-width="1.8" fill="none"/><path d="M10.9703 18.14L10.2565 18.8828C8.82526 20.3724 6.50471 20.3724 5.07345 18.8828C3.64218 17.3932 3.64218 14.9782 5.07345 13.4886L8.31287 10.1172C9.74413 8.62761 12.0647 8.6276 13.4959 10.1172C13.6904 10.3195 13.8584 10.539 14 10.7708" stroke="currentColor" stroke-linecap="round" stroke-width="1.8" fill="none"/>"#,
);

/// Hugeicons `Location01Icon`.
pub static MAP: Icon = hugeicon(
    "ente-map",
    r#"<path d="M13.6177 21.367C13.1841 21.773 12.6044 22 12.0011 22C11.3978 22 10.8182 21.773 10.3845 21.367C6.41302 17.626 1.09076 13.4469 3.68627 7.37966C5.08963 4.09916 8.45834 2 12.0011 2C15.5439 2 18.9126 4.09916 20.316 7.37966C22.9082 13.4393 17.599 17.6389 13.6177 21.367Z" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M15.5 11C15.5 12.933 13.933 14.5 12 14.5C10.067 14.5 8.5 12.933 8.5 11C8.5 9.067 10.067 7.5 12 7.5C13.933 7.5 15.5 9.067 15.5 11Z" stroke="currentColor" stroke-width="1.8" fill="none"/>"#,
);

/// Hugeicons `Settings01Icon`.
pub static SETTINGS: Icon = hugeicon(
    "ente-settings",
    r#"<path d="M3.95631 10.5829L3.03254 9.07084C2.74505 8.60024 2.7389 8.00978 3.01652 7.5333L3.63533 6.47124C3.90953 6.00064 4.41721 5.71571 4.96162 5.7269L6.69131 5.76245C6.92616 5.76728 7.15379 5.68727 7.34333 5.54846C7.79531 5.21745 8.28334 4.93276 8.80042 4.70139C9.01191 4.60675 9.19222 4.45165 9.30469 4.24903L10.1203 2.77965C10.3847 2.30328 10.8865 2.00781 11.4312 2.00781H12.6937C13.2384 2.00781 13.7403 2.30329 14.0047 2.77966L14.8202 4.24902C14.9327 4.45165 15.113 4.60675 15.3245 4.70139C15.8416 4.93274 16.3296 5.2174 16.7815 5.54838C16.9711 5.68718 17.1987 5.76718 17.4336 5.76235L19.1634 5.72676C19.7078 5.71557 20.2155 6.00049 20.4897 6.47111L21.1085 7.53314C21.3862 8.00963 21.38 8.60009 21.0925 9.07068L20.1687 10.5828C20.0481 10.7803 20.002 11.0134 20.0235 11.2439C20.0707 11.7486 20.0707 12.267 20.0235 12.7717C20.002 13.0022 20.0481 13.2353 20.1687 13.4329L21.0924 14.9448C21.3799 15.4154 21.3861 16.0058 21.1084 16.4823L20.4896 17.5444C20.2154 18.015 19.7077 18.2999 19.1633 18.2887L17.4338 18.2531C17.1989 18.2483 16.9713 18.3283 16.7817 18.4671C16.3297 18.7982 15.8416 19.0829 15.3245 19.3142C15.113 19.4089 14.9327 19.564 14.8202 19.7666L14.0047 21.236C13.7403 21.7123 13.2384 22.0078 12.6937 22.0078H11.4312C10.8866 22.0078 10.3847 21.7123 10.1203 21.236L9.30468 19.7665C9.19222 19.5639 9.01191 19.4088 8.80042 19.3142C8.28329 19.0828 7.79519 18.798 7.34316 18.467C7.15362 18.3282 6.92597 18.2482 6.69111 18.253L4.96175 18.2886C4.41733 18.2998 3.90963 18.0148 3.63543 17.5442L3.01663 16.4822C2.739 16.0057 2.74515 15.4152 3.03264 14.9446L3.95631 13.4327C4.07699 13.2351 4.12309 13.002 4.10154 12.7715C4.05437 12.267 4.05438 11.7486 4.10154 11.244C4.12308 11.0135 4.07699 10.7805 3.95631 10.5829Z" stroke="currentColor" stroke-width="1.8" fill="none"/><circle cx="12.0625" cy="12.0078" r="3.5" stroke="currentColor" stroke-width="1.8" fill="none"/>"#,
);

/// Hugeicons `Upload01Icon`.
pub static UPLOAD: Icon = hugeicon(
    "ente-upload",
    r#"<path d="M2.99994 17C2.99994 17.93 2.99994 18.395 3.10216 18.7765C3.37956 19.8117 4.18821 20.6204 5.22348 20.8978C5.60498 21 6.06997 21 6.99994 21L16.9999 21C17.9299 21 18.3949 21 18.7764 20.8978C19.8117 20.6204 20.6203 19.8117 20.8977 18.7765C20.9999 18.395 20.9999 17.93 20.9999 17" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/><path d="M16.5 7.49993C16.5 7.49993 13.1858 2.99997 12 2.99996C10.8141 2.99995 7.50002 7.49996 7.50002 7.49996M12 3.99996V16" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none"/>"#,
);

/// The header's navigation-panel toggle with the panel closed (`M9 4v16M13 10l2 2-2 2`).
pub static NAV_PANEL: Icon = hugeicon(
    "ente-nav-panel",
    r#"<rect x="3" y="4" width="18" height="16" rx="3" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M9 4v16M13 10l2 2-2 2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

/// MUI `KeyboardArrowUp`.
pub static ARROW_UP: Icon = hugeicon(
    "ente-arrow-up",
    r#"<path d="M7.41 15.41 12 10.83l4.59 4.58L18 14l-6-6-6 6z" fill="currentColor"/>"#,
);

/// MUI `Star` (`@mui/icons-material` 9.5.0), the favourites badge on an album tile cover
/// (`AlbumTile.tsx:57-66`, drawn at 14 pt).
pub static STAR: Icon = hugeicon(
    "ente-star",
    r#"<path d="M12 17.27 18.18 21l-1.64-7.03L22 9.24l-7.19-.61L12 2 9.19 8.63 2 9.24l5.46 4.73L5.82 21z" fill="currentColor"/>"#,
);

/// MUI `PushPin` (`@mui/icons-material` 9.5.0), the pinned badge on an album tile cover
/// (`AlbumTile.tsx:67-73`, drawn at 14 pt).
pub static PIN: Icon = hugeicon(
    "ente-pin",
    r#"<path d="M16 9V4h1c.55 0 1-.45 1-1s-.45-1-1-1H7c-.55 0-1 .45-1 1s.45 1 1 1h1v5c0 1.66-1.34 3-3 3v2h5.97v7l1 1 1-1v-7H19v-2c-1.66 0-3-1.34-3-3z" fill="currentColor"/>"#,
);

/// MUI `Sort` (`@mui/icons-material` 9.5.0), the overview's sort trigger (20 pt; the
/// official `CollectionsSortOptions` v2 button is 38 × 38).
pub static SORT: Icon = hugeicon(
    "ente-sort",
    r#"<path d="M3 18h6v-2H3v2zM3 6v2h18V6H3zm0 7h12v-2H3v2z" fill="currentColor"/>"#,
);

/// MUI `ArrowDownward` (`@mui/icons-material` 9.5.0), the descending sort indicator
/// (`SortOptions.tsx:140-160` draws the Hugeicons up/down pair at 19 pt).
pub static ARROW_DOWN: Icon = hugeicon(
    "ente-arrow-down",
    r#"<path d="m20 12-1.41-1.41L13 16.17V4h-2v12.17l-5.58-5.59L4 12l8 8z" fill="currentColor"/>"#,
);

/// MUI `PlayCircleOutlineOutlined` (`@mui/icons-material` 9.5.0). FileList.tsx draws it in the
/// grid's file-type indicator when a video has no duration string; it is the same 20 pt size as
/// MUI's `fontSize="small"` (FileList.tsx:1471-1472).
pub static PLAY_CIRCLE_OUTLINE: Icon = hugeicon(
    "ente-play-circle-outline",
    r#"<path d="m10 16.5 6-4.5-6-4.5zM12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2m0 18c-4.41 0-8-3.59-8-8s3.59-8 8-8 8 3.59 8 8-3.59 8-8 8" fill="currentColor"/>"#,
);

/// MUI `AlbumOutlined` (`@mui/icons-material` 9.5.0), the live-photo badge at 20 pt
/// (`fontSize="small"`, FileList.tsx:1246-1249).
pub static ALBUM_OUTLINED: Icon = hugeicon(
    "ente-album-outlined",
    r#"<path d="M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2m0 18c-4.41 0-8-3.59-8-8s3.59-8 8-8 8 3.59 8 8-3.59 8-8 8m0-12.5c-2.49 0-4.5 2.01-4.5 4.5s2.01 4.5 4.5 4.5 4.5-2.01 4.5-4.5-2.01-4.5-4.5-4.5m0 5.5c-.55 0-1-.45-1-1s.45-1 1-1 1 .45 1 1-.45 1-1 1" fill="currentColor"/>"#,
);

/// The `ente` wordmark (viewBox 844×264); drawn `WORDMARK_WIDTH` square it is 20 pt tall, as
/// the header's `& svg { height: 20px }` sets it from `sm` up.
pub static WORDMARK: Icon = Icon::svg("ente-wordmark", include_str!("../assets/wordmark.svg"));
pub const WORDMARK_WIDTH: f32 = 20.0 * 844.0 / 264.0;

/// The empty-album duck (215.775×187.569), in its own colours.
pub static DUCK: Icon = Icon::svg("ente-duck", include_str!("../assets/duck.svg"));
/// The cut-paper backdrop behind the duck (275.979×204.628).
pub static DUCK_BACKDROP: Icon = Icon::svg("ente-duck-backdrop", include_str!("../assets/background.svg"));
/// The empty-library artwork (viewBox 351×305.183), in its own colours. Vendored with one
/// mechanical transform: `fill="var(--fill-0, X)"` resolved to its `X` fallback (and the same
/// for the single `stroke`), because Rune classifies colour icons by literal `fill="#` fills
/// and would otherwise draw the whole scene as a monochrome silhouette. The `style="fill:…"`
/// twins agree with the fallbacks, so the pixels match the official file.
pub static EMPTY_STATE_ART: Icon = Icon::svg("ente-empty-state", include_str!("../assets/empty-state-figma.svg"));

/// Hugeicons `ImageAdd02Icon` (`@hugeicons/core-free-icons` 4.4.0), drawn at `strokeWidth={2}`
/// as GalleryEmptyState.tsx draws its upload button's glyph.
pub static IMAGE_ADD: Icon = hugeicon(
    "ente-image-add",
    r#"<path d="M3 16L7.46967 11.5303C7.80923 11.1908 8.26978 11 8.75 11C9.23022 11 9.69077 11.1908 10.0303 11.5303L14 15.5M15.5 17L14 15.5M21 16L18.5303 13.5303C18.1908 13.1908 17.7302 13 17.25 13C16.7698 13 16.3092 13.1908 15.9697 13.5303L14 15.5" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2" fill="none"/><path d="M12 2.5C7.77027 2.5 5.6554 2.5 4.25276 3.69797C4.05358 3.86808 3.86808 4.05358 3.69797 4.25276C2.5 5.6554 2.5 7.77027 2.5 12C2.5 16.2297 2.5 18.3446 3.69797 19.7472C3.86808 19.9464 4.05358 20.1319 4.25276 20.302C5.6554 21.5 7.77027 21.5 12 21.5C16.2297 21.5 18.3446 21.5 19.7472 20.302C19.9464 20.1319 20.1319 19.9464 20.302 19.7472C21.5 18.3446 21.5 16.2297 21.5 12" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2" fill="none"/><path d="M21.5 6H18M18 6H14.5M18 6V2.5M18 6V9.5" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2" fill="none"/>"#,
);

/// MUI `FileDownloadOutlined` (`@mui/icons-material` 9.5.0), the GalleryEmptyState import
/// button's glyph.
pub static DOWNLOAD: Icon = hugeicon(
    "ente-download",
    r#"<path d="M18 15v3H6v-3H4v3c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2v-3zm-1-4-1.41-1.41L13 12.17V4h-2v8.17L8.41 9.59 7 11l5 5z" fill="currentColor"/>"#,
);

/// Hugeicons `ViewIcon`: the password field's show toggle, drawn at `strokeWidth={2}` as
/// `TextField.tsx:155-163` draws it.
pub static EYE: Icon = hugeicon(
    "ente-eye",
    r#"<path d="M21.544 11.045C21.848 11.4713 22 11.6845 22 12C22 12.3155 21.848 12.5287 21.544 12.955C20.1779 14.8706 16.6892 19 12 19C7.31078 19 3.8221 14.8706 2.45604 12.955C2.15201 12.5287 2 12.3155 2 12C2 11.6845 2.15201 11.4713 2.45604 11.045C3.8221 9.12944 7.31078 5 12 5C16.6892 5 20.1779 9.12944 21.544 11.045Z" stroke="currentColor" stroke-width="2" fill="none"/><path d="M15 12C15 10.3431 13.6569 9 12 9C10.3431 9 9 10.3431 9 12C9 13.6569 10.3431 15 12 15C13.6569 15 15 13.6569 15 12Z" stroke="currentColor" stroke-width="2" fill="none"/>"#,
);

/// Hugeicons `ViewOffSlashIcon`: the password field's hide toggle, at `strokeWidth={2}`.
pub static EYE_OFF: Icon = hugeicon(
    "ente-eye-off",
    r#"<path d="M19.439 15.439C20.3636 14.5212 21.0775 13.6091 21.544 12.955C21.848 12.5287 22 12.3155 22 12C22 11.6845 21.848 11.4713 21.544 11.045C20.1779 9.12944 16.6892 5 12 5C11.0922 5 10.2294 5.15476 9.41827 5.41827M6.74742 6.74742C4.73118 8.1072 3.24215 9.94266 2.45604 11.045C2.15201 11.4713 2 11.6845 2 12C2 12.3155 2.15201 12.5287 2.45604 12.955C3.8221 14.8706 7.31078 19 12 19C13.9908 19 15.7651 18.2557 17.2526 17.2526" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2" fill="none"/><path d="M9.85786 10C9.32783 10.53 9 11.2623 9 12.0711C9 13.6887 10.3113 15 11.9289 15C12.7377 15 13.47 14.6722 14 14.1421" stroke="currentColor" stroke-linecap="round" stroke-width="2" fill="none"/><path d="M3 3L21 21" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2" fill="none"/>"#,
);

/// Hugeicons `AlertCircleIcon`: inline error messages, at `strokeWidth={2}` as
/// `Message.tsx:50-55` draws them.
pub static ALERT_CIRCLE: Icon = hugeicon(
    "ente-alert-circle",
    r#"<circle cx="12" cy="12" r="10" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2" fill="none"/><path d="M12 8V12" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2" fill="none"/><path d="M12.125 15.75H12M12.25 15.75C12.25 15.8881 12.1381 16 12 16C11.8619 16 11.75 15.8881 11.75 15.75C11.75 15.6119 11.8619 15.5 12 15.5C12.1381 15.5 12.25 15.6119 12.25 15.75Z" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2" fill="none"/>"#,
);

/// Hugeicons `Tick02Icon`: the brand panel's bullets, at `strokeWidth={3}` as
/// `AuthPageShell.tsx:176-183` draws them.
pub static CHECK: Icon = hugeicon(
    "ente-check",
    r#"<path d="M5 14L8.5 17.5L19 6.5" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="3" fill="none"/>"#,
);
