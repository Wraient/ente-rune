//! Viewer glyphs (split from `view` for the file-size cap).
//!
//! Official 82415ed web/packages/gallery/components/viewer/icons.tsx:4-9,33-38;
//! PhotoSwipe 5.4.4 default close/zoom paths; Hugeicons ArrowLeft01/ArrowRight01.
use rune::Icon;

const fn glyph(name: &'static str, body: &'static str) -> Icon {
    Icon { name, view: 24.0, body }
}

// PhotoSwipe default icons have a 32-unit viewBox.
pub(crate) static CLOSE: Icon = Icon {
    name: "viewer-close",
    view: 32.0,
    body: r#"<path d="M24 10l-2-2-6 6-6-6-2 2 6 6-6 6 2 2 6-6 6 6 2-2-6-6z" fill="currentColor"/>"#,
};
pub(crate) static ZOOM: Icon = Icon {
    name: "viewer-zoom",
    view: 32.0,
    body: r##"<path d="M17.426 19.926a6 6 0 1 1 1.5-1.5L23 22.5 21.5 24l-4.074-4.074z" fill="currentColor"/><path d="M11 16v-2h6v2zM13 12h2v6h-2z" fill="#2b2b2b"/>"##,
};
pub(crate) static ZOOM_OUT: Icon = Icon {
    name: "viewer-zoom-out",
    view: 32.0,
    body: r##"<path d="M17.426 19.926a6 6 0 1 1 1.5-1.5L23 22.5 21.5 24l-4.074-4.074z" fill="currentColor"/><path d="M11 16v-2h6v2z" fill="#2b2b2b"/>"##,
};
pub(crate) static PREV: Icon = glyph(
    "viewer-prev",
    r#"<path d="M15 6C15 6 9.00001 10.4189 9 12C8.99999 13.5812 15 18 15 18" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
);
pub(crate) static NEXT: Icon = glyph(
    "viewer-next",
    r#"<path d="M9 6C9 6 15 10.4189 15 12C15 13.5812 9 18 9 18" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
);
pub(crate) static FULLSCREEN: Icon = glyph(
    "viewer-fullscreen",
    r#"<path d="M7 14H5v5h5v-2H7zm-2-4h2V7h3V5H5zm12 7h-3v2h5v-5h-2zM14 5v2h3v3h2V5z" fill="currentColor"/>"#,
);
pub(crate) static FULLSCREEN_EXIT: Icon = glyph(
    "viewer-fullscreen-exit",
    r#"<path d="M5 16h3v3h2v-5H5zm3-8H5v2h5V5H8zm6 11h2v-3h3v-2h-5zm2-11V5h-2v5h5V8z" fill="currentColor"/>"#,
);
