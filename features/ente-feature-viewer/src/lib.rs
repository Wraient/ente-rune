//! Full-size photo viewer (S4): explicit state machine, bounded pixel cache, directional
//! neighbour prefetch, zoom/pan geometry, and keyboard/overlay controls.
//!
//! Shape: [`machine`] holds [`ViewerState`], [`ViewerEvent`], [`ViewerEffect`] and the pure
//! [`machine::step`]; [`slots`] manages per-file fetch/decode/retry/budget state;
//! [`keymap`] maps keys to actions; [`viewport`] holds pan/zoom and fullscreen control
//! transitions; `reconcile` (private) owns the prefetch window and budget admission.
//!
//! Behaviour matches the official Electron/web viewer at rev `82415ed`
//! (`web/packages/gallery/components/viewer/FileViewer.tsx`,
//! `photoswipe-core.ts`, `data-source-core.ts`, `download-progress.ts`, `FileInfo.tsx`).
//! S4 shows still images only; video and live photos report an unsupported state (PLAN D8).

#![forbid(unsafe_code)]

pub mod fit;
pub mod fit_gpu;
pub mod fixture;
pub(crate) mod icons;
pub mod image_protocol;
mod input;
pub mod keymap;
pub mod machine;
pub mod more_menu;
pub mod open;
pub mod shortcuts;
pub mod slots;
pub mod source;
pub mod view;
pub mod viewport;
pub(crate) mod window_sync;

mod reconcile;

use rune::Pixels;

pub use keymap::{KeyAction, KeyInput, Modifiers, ViewerKey, map_key};
pub use machine::{ViewerEffect, ViewerEvent, ViewerState, step};
pub use open::{OpenViewer, OverlayState, ViewerProgress, WakeTracker};
pub use slots::{
    DecodeFailure, DecodedImage, DownloadProgress, FetchFailure, FullSource, MAX_ATTEMPTS, MAX_SINGLE_IMAGE_BYTES,
    MAX_SLOTS, SlotEntry, SlotState, VIEWER_CACHE_BYTES,
};
pub use viewport::{ControlsState, ZoomState, clamp_pan, fit_scale, max_scale, pan_area, secondary_scale};

/// Whether the viewer is backed by `--fixture` synthetic items or the real `ente-sync` engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Fixture,
    Engine,
}

/// Media kind mapped from `ente_store::File::kind` (`vendor/ente/photos/src/files.rs:50-58`).
/// S4 supports still images only; videos and live photos show an unsupported state (PLAN D8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Image,
    Video,
    LivePhoto,
    Unknown,
}

impl FileKind {
    pub fn from_store_kind(kind: &str) -> Self {
        match kind {
            "image" => Self::Image,
            "video" => Self::Video,
            "livephoto" => Self::LivePhoto,
            _ => Self::Unknown,
        }
    }
}

/// Lightweight item metadata handed to the viewer from the active gallery/album slice.
#[derive(Clone, Debug)]
pub struct ViewerItem {
    pub id: i64,
    pub title: String,
    pub creation_time: i64,
    pub kind: FileKind,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub size_bytes: Option<u64>,
    /// Grid thumbnail handle shown while full-size loads (`data-source-core.ts:240-255`).
    pub thumb: Option<Pixels>,
}

/// EXIF summary extracted off the UI thread while the decoded file is read.
#[derive(Clone, Debug, PartialEq)]
pub struct ExifSummary {
    pub camera: Option<String>,
    pub lens: Option<String>,
    pub f_number: Option<String>,
    pub exposure_time: Option<String>,
    pub iso: Option<u32>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
}

/// Viewport size in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

impl Viewport {
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }

    pub fn is_valid(self) -> bool {
        self.width.is_finite() && self.height.is_finite() && self.width > 0.0 && self.height > 0.0
    }
}

/// Four-way keyboard pan direction (`W`/`A`/`S`/`D`, `photoswipe-core.ts:1546-1562`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanDir {
    Up,
    Down,
    Left,
    Right,
}

/// Zoom-limit multiplier of the fit scale (PhotoSwipe `maxZoomLevel` default: `4x`
/// of fit, `1` being the original image size). See `viewport::max_scale`.
pub const MAX_ZOOM_MULT: f32 = 4.0;

/// Zoomed-width ceiling for the `Z`/tap preset in logical points (PhotoSwipe 5.4.4
/// `ZoomLevel._getSecondary` caps the preset width at 4000 px).
pub const MAX_PRESET_WIDTH_PT: f32 = 4000.0;

/// Secondary zoom preset multiplier relative to `fit` (`Z` / tap image; the 480x640 fit to
/// 1440x1920 preset measured in `docs/reference/web-ui/README.md:52` is exactly `3x`).
pub const SECONDARY_ZOOM_MULT: f32 = 3.0;

/// Logical points panned per `W`/`A`/`S`/`D` press (`photoswipe-core.ts:1546-1562`).
pub const PAN_STEP_PT: f32 = 80.0;

/// Fullscreen UI auto-hide delay in seconds (`photoswipe-core.ts:107`).
pub const FULLSCREEN_AUTO_HIDE_SECS: f64 = 3.0;
