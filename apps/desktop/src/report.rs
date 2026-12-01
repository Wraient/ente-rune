//! `--report`: one line each when the first thumbnails are painted and when the gallery
//! settles, with resident memory, for real-library checks. Off unless asked for.

use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use ente_feature_gallery::{Gallery, Stats};
use rune::Waker;

type RssSlot = Arc<OnceLock<Option<(u64, u64)>>>;

#[derive(Clone)]
pub enum Report {
    Off,
    Waiting { start: Instant, waker: Option<Waker> },
    Painted { start: Instant, waker: Option<Waker> },
    Sampling { sample: RssSlot, line_prefix: String },
    Done,
}

impl fmt::Debug for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Report::Off => f.write_str("Report::Off"),
            Report::Waiting { .. } => f.write_str("Report::Waiting"),
            Report::Painted { .. } => f.write_str("Report::Painted"),
            Report::Sampling { .. } => f.write_str("Report::Sampling"),
            Report::Done => f.write_str("Report::Done"),
        }
    }
}

impl Report {
    pub fn start() -> Self {
        Report::Waiting {
            start: Instant::now(),
            waker: None,
        }
    }

    pub fn set_waker(&mut self, next_waker: &Waker) {
        if let Report::Waiting { waker, .. } | Report::Painted { waker, .. } = self {
            *waker = Some(Arc::clone(next_waker));
        }
    }

    pub fn is_sampling(&self) -> bool {
        matches!(self, Report::Sampling { .. })
    }

    pub fn observe(&mut self, gallery: &Gallery) {
        self.observe_stats(&gallery.stats(), gallery.settled(), spawn_rss_sampler);
    }

    fn observe_stats(&mut self, stats: &Stats, settled: bool, spawn: impl FnOnce(&RssSlot, Option<Waker>)) {
        match self {
            Report::Off | Report::Done => {}
            Report::Waiting { start, waker } => {
                if stats.painted > 0 {
                    eprintln!(
                        "report: first thumbnail painted at {} ms ({} items)",
                        start.elapsed().as_millis(),
                        stats.items
                    );
                    *self = Report::Painted {
                        start: *start,
                        waker: waker.take(),
                    };
                    self.observe_stats(stats, settled, spawn);
                } else if settled {
                    let started = *start;
                    let woke = waker.take();
                    self.begin_sampling(started, stats, woke, spawn);
                }
            }
            Report::Painted { start, waker } => {
                if settled {
                    let started = *start;
                    let woke = waker.take();
                    self.begin_sampling(started, stats, woke, spawn);
                }
            }
            Report::Sampling { sample, line_prefix } => {
                if let Some(&measured) = sample.get() {
                    eprintln!("{}", format_settled(line_prefix, measured));
                    *self = Report::Done;
                }
            }
        }
    }

    fn begin_sampling(
        &mut self,
        start: Instant,
        stats: &Stats,
        waker: Option<Waker>,
        spawn: impl FnOnce(&RssSlot, Option<Waker>),
    ) {
        let line_prefix = format!(
            "report: settled at {} ms: {} items, {} tiles ready, decoded cache {} KiB (peak {} KiB)",
            start.elapsed().as_millis(),
            stats.items,
            stats.tiles_ready,
            stats.cache_bytes / 1024,
            stats.cache_peak_bytes / 1024,
        );
        let sample: RssSlot = Arc::new(OnceLock::new());
        *self = Report::Sampling {
            sample: Arc::clone(&sample),
            line_prefix,
        };
        spawn(&sample, waker);
    }
}

fn spawn_rss_sampler(sample: &RssSlot, waker: Option<Waker>) {
    let slot = Arc::clone(sample);
    let wake_thread = waker.clone();
    let spawned = std::thread::Builder::new()
        .name("ente-report-rss".into())
        .spawn(move || {
            let _ = slot.set(rss());
            if let Some(wake) = wake_thread {
                wake();
            }
        });
    if spawned.is_err() {
        let _ = sample.set(None);
        if let Some(wake) = waker {
            wake();
        }
    }
}

fn format_rss(measured: Option<(u64, u64)>) -> String {
    measured.map_or("n/a".into(), |(now, peak)| {
        format!("{} MiB (peak {} MiB)", now / 1024, peak / 1024)
    })
}

fn format_settled(line_prefix: &str, measured: Option<(u64, u64)>) -> String {
    format!("{line_prefix}, rss {}", format_rss(measured))
}

/// Current and peak resident set in KiB (`VmRSS`, `VmHWM`); Linux only.
pub fn rss() -> Option<(u64, u64)> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = |name: &str| {
        status
            .lines()
            .find(|l| l.starts_with(name))?
            .split_whitespace()
            .nth(1)?
            .parse::<u64>()
            .ok()
    };
    Some((field("VmRSS:")?, field("VmHWM:")?))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn stats(items: usize, painted: u64) -> Stats {
        Stats {
            items,
            rows: 1,
            tiles_ready: painted as usize,
            tiles_loading: 0,
            cache_bytes: 4096,
            cache_peak_bytes: 8192,
            painted,
            generation: 0,
        }
    }

    #[test]
    fn settled_empty_gallery_transitions_out_of_waiting_and_reports_done() {
        let mut report = Report::start();
        let mut gallery = Gallery::fixture(0);
        gallery.handle(
            ente_feature_gallery::machine::GalleryEvent::Resized {
                width: 1063.0,
                scale: 1.0,
            },
            None,
        );
        assert!(gallery.settled());
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let waker: Waker = Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        });
        report.set_waker(&waker);

        let captured = Arc::new(OnceLock::new());
        let captured_slot = Arc::clone(&captured);
        let captured_waker = Arc::new(OnceLock::new());
        let captured_waker_slot = Arc::clone(&captured_waker);

        report.observe_stats(&gallery.stats(), gallery.settled(), |slot, wk| {
            let _ = captured_slot.set(Arc::clone(slot));
            let _ = captured_waker_slot.set(wk);
        });
        assert!(
            report.is_sampling(),
            "empty settled gallery must leave Waiting: {report:?}"
        );

        // Poll again while the background RSS sample is still in flight: stays Sampling.
        report.observe_stats(&gallery.stats(), gallery.settled(), |_, _| {
            panic!("sampler must not spawn twice");
        });
        assert!(report.is_sampling());

        let slot = captured.get().expect("sampler received slot");
        let _ = slot.set(Some((2048, 3072)));
        if let Some(Some(wk)) = captured_waker.get() {
            wk();
        }
        assert_eq!(wakes.load(Ordering::Relaxed), 1);

        report.observe(&gallery);
        assert!(matches!(report, Report::Done));
        assert_eq!(
            format_settled("prefix", Some((2048, 3072))),
            "prefix, rss 2 MiB (peak 3 MiB)"
        );
    }

    #[test]
    fn painted_gallery_samples_rss_only_after_settling_and_finishes_on_delivery() {
        let mut report = Report::start();
        report.observe_stats(&stats(10, 0), false, |_, _| panic!("unexpected sample before settle"));
        assert!(matches!(report, Report::Waiting { .. }));

        report.observe_stats(&stats(10, 2), false, |_, _| panic!("unexpected sample before settle"));
        assert!(matches!(report, Report::Painted { .. }));

        let captured = Arc::new(OnceLock::new());
        let captured_slot = Arc::clone(&captured);
        report.observe_stats(&stats(10, 2), true, |slot, _| {
            let _ = captured_slot.set(Arc::clone(slot));
        });
        assert!(report.is_sampling());

        let slot = captured.get().expect("sampler received slot");
        let _ = slot.set(None);
        report.observe_stats(&stats(10, 2), true, |_, _| {});
        assert!(matches!(report, Report::Done));
    }
}
