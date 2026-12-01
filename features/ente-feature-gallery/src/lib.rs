//! The Photos "All" timeline: a date-grouped, virtualized thumbnail grid over the real library
//! (through `ente_sync::Engine`) or a synthetic `--fixture` library.
//!
//! Shape: [`machine`] holds the explicit state machines and the pure `step`; [`services`] runs
//! their effects; [`view`] draws the model; [`Gallery`] ties them together for the app.

#![forbid(unsafe_code)]

pub mod dates;
pub mod fixture;
pub mod layout;
pub mod machine;
pub mod services;
pub mod view;

use jiff::civil::Date;
use rune::{Tx, Waker};

use dates::Calendar;
use machine::{FeedState, GalleryEvent, JumpState, Model, Source, TileState, step};
use services::Services;

/// One timeline entry: a file id and the local day it was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: i64,
    pub day: Date,
}

/// What the app shell shows in the content area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    /// The timeline grid (possibly still empty while the first page loads).
    Grid,
    /// No session; sign-in arrives in S3.
    SignedOut,
    /// Waiting for the engine before anything can be shown.
    Starting,
    Failed(String),
}

/// Numbers for benches and real-data checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub items: usize,
    pub rows: usize,
    pub tiles_ready: usize,
    pub tiles_loading: usize,
    pub cache_bytes: usize,
    pub cache_peak_bytes: usize,
    pub painted: u64,
    pub generation: u64,
}

pub struct Gallery {
    pub model: Model,
    services: Services,
}

impl Gallery {
    /// A synthetic library of `n` items (deterministic; no network or credentials).
    pub fn fixture(n: usize) -> Self {
        let calendar = fixture::calendar();
        let items = fixture::library(n, &calendar);
        Self {
            model: Model::new(Source::Fixture, calendar, items),
            services: Services::new(),
        }
    }

    /// The signed-in user's library; the engine starts in [`Gallery::start`].
    pub fn library(calendar: Calendar) -> Self {
        Self {
            model: Model::new(Source::Engine, calendar, Vec::new()),
            services: Services::new(),
        }
    }

    /// Starts background work with the window's waker (`AppSpec::setup`).
    pub fn start(&mut self, waker: &Waker) {
        let events = self.services.start(self.model.source, waker);
        for event in events {
            self.handle(event, None);
        }
    }

    /// Steps the model and runs the effects (and anything they bounce back). True when the view
    /// must run again.
    pub fn handle(&mut self, event: GalleryEvent, mut tx: Option<&mut Tx>) -> bool {
        let mut rebuild = false;
        let mut queue = vec![event];
        while let Some(event) = queue.pop() {
            let effects = step(&mut self.model, event);
            let (changed, more) = self.services.run(effects, tx.as_deref_mut());
            rebuild |= changed;
            queue.extend(more);
        }
        rebuild
    }

    /// `AppSpec::poll`: applies background results. False when nothing visible changed (decoded
    /// pixels reach their tiles without a view run).
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut rebuild = false;
        for event in self.services.drain() {
            rebuild |= self.handle(event, Some(tx));
        }
        if self.model.jump != JumpState::Idle {
            rebuild |= self.handle(GalleryEvent::Frame, Some(tx));
        }
        rebuild
    }

    /// `App::on_rest`: drop to the idle pixel budget.
    pub fn rest(&mut self) {
        self.handle(GalleryEvent::Rest, None);
    }

    /// Scenes: open scrolled to `fraction` of the rows once they are laid out.
    pub fn jump_to(&mut self, fraction: f32) {
        self.model.jump = JumpState::Pending(fraction.clamp(0.0, 1.0));
    }

    pub fn settled(&self) -> bool {
        self.model.settled() && self.services.decoding() == 0
    }

    pub fn screen(&self) -> Screen {
        match &self.model.feed {
            FeedState::SignedOut => Screen::SignedOut,
            FeedState::Connecting => Screen::Starting,
            FeedState::DecoderUnavailable(message) => Screen::Failed(format!("decode: {message}")),
            FeedState::Failed { operation, message } if self.model.items.is_empty() => {
                Screen::Failed(format!("{operation}: {message}"))
            }
            _ => Screen::Grid,
        }
    }

    pub fn stats(&self) -> Stats {
        let m = &self.model;
        Stats {
            items: m.items.len(),
            rows: match &m.layout {
                machine::LayoutState::Measured(l) => l.rows.len(),
                machine::LayoutState::Unmeasured => 0,
            },
            tiles_ready: m.tiles.values().filter(|t| t.state == TileState::Ready).count(),
            tiles_loading: m.loading(),
            cache_bytes: m.cache.bytes(),
            cache_peak_bytes: m.cache.peak_bytes(),
            painted: self.services.painted,
            generation: m.generation,
        }
    }
}
