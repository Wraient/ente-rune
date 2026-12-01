//! `--report`: one line each when the first thumbnails are painted and when the gallery
//! settles, with resident memory, for real-library checks. Off unless asked for.

use std::time::Instant;

use ente_feature_gallery::Gallery;

#[derive(Clone, Copy, Debug)]
pub enum Report {
    Off,
    Waiting { start: Instant },
    Painted { start: Instant },
    Done,
}

impl Report {
    pub fn start() -> Self {
        Report::Waiting { start: Instant::now() }
    }

    pub fn observe(&mut self, gallery: &Gallery) {
        let stats = gallery.stats();
        match *self {
            Report::Waiting { start } if stats.painted > 0 => {
                eprintln!(
                    "report: first thumbnail painted at {} ms ({} items)",
                    start.elapsed().as_millis(),
                    stats.items
                );
                *self = Report::Painted { start };
                self.observe(gallery);
            }
            Report::Painted { start } if gallery.settled() => {
                eprintln!(
                    "report: settled at {} ms: {} items, {} tiles ready, decoded cache {} KiB (peak {} KiB), rss {}",
                    start.elapsed().as_millis(),
                    stats.items,
                    stats.tiles_ready,
                    stats.cache_bytes / 1024,
                    stats.cache_peak_bytes / 1024,
                    rss().map_or("n/a".into(), |(now, peak)| format!(
                        "{} MiB (peak {} MiB)",
                        now / 1024,
                        peak / 1024
                    )),
                );
                *self = Report::Done;
            }
            _ => {}
        }
    }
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
