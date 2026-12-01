//! `--bench [OUT.json]`: a scripted headless scroll through the `--fixture` library (10 000 items
//! by default), paced at 60 Hz on the wall clock so decode workers run as they would live.
//!
//! What it measures: process start → first headless frame, the UI thread's wall time per
//! `Runtime::frame` (poll, view, layout, scene build), frames over 16.6 ms, peak RSS and the
//! decoded-thumbnail cache peak. What it leaves out: GPU upload, rasterization and
//! presentation, window-system cost and vsync (there is no window); see bench/README.md.

use std::path::Path;
use std::time::{Duration, Instant};

use ente_ui::tokens::space;
use rune::{Env, Runtime};

use crate::options::Options;
use crate::report::rss;
use crate::{State, app};

const FRAME: Duration = Duration::from_micros(16_667);
const BUDGET_MS: f64 = 16.6;

struct Phase {
    name: &'static str,
    frames: Vec<f64>,
}

pub fn run(options: &Options, out: &Path) -> i32 {
    let start = Instant::now();
    let n = options.fixture.unwrap_or(10_000);
    let (w, h) = space::WINDOW;
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = app(&Options {
        fixture: Some(n),
        ..Options::default()
    })
    .headless_runtime((w, h), env);
    rt.frame(0.0);
    let first_frame_ms = ms(start.elapsed());

    let mut phases = Vec::new();
    phases.push(settle(&mut rt, "initial-load"));
    // Reading pace: 30 pt per frame (1800 pt/s) for 10 s.
    phases.push(scroll(&mut rt, "read", 600, |_| 30.0));
    // A fling to the end of the library over 10 s, then back to the top in 2 s: the decode
    // pipeline cannot keep up, so stale work must be cancelled rather than queued.
    let content = content_height(&rt);
    phases.push(scroll(&mut rt, "fling-down", 600, |_| content / 600.0));
    phases.push(scroll(&mut rt, "fling-up", 120, |_| -content / 120.0));
    phases.push(settle(&mut rt, "final-load"));

    let all: Vec<f64> = phases.iter().flat_map(|p| p.frames.iter().copied()).collect();
    let stats = rt.state.gallery.stats();
    let (rss_kib, peak_kib) = rss().unwrap_or((0, 0));
    let json = format!(
        concat!(
            "{{\n  \"fixture_items\": {},\n  \"window\": [{}, {}],\n  \"scale\": {},\n",
            "  \"cold_start_to_first_frame_ms\": {:.1},\n  \"frames\": {},\n",
            "  \"frame_ms_p50\": {:.3},\n  \"frame_ms_p95\": {:.3},\n  \"frame_ms_max\": {:.3},\n",
            "  \"frames_over_16_6ms\": {},\n  \"phases\": {{{}}},\n",
            "  \"peak_rss_mib\": {:.1},\n  \"final_rss_mib\": {:.1},\n",
            "  \"decoded_cache_peak_mib\": {:.2},\n  \"decoded_cache_final_mib\": {:.2},\n",
            "  \"tiles_painted\": {},\n  \"cancel_generations\": {},\n  \"settled\": {}\n}}\n"
        ),
        n,
        w,
        h,
        env.scale,
        first_frame_ms,
        all.len(),
        percentile(&all, 0.50),
        percentile(&all, 0.95),
        all.iter().copied().fold(0.0, f64::max),
        all.iter().filter(|&&f| f > BUDGET_MS).count(),
        phases
            .iter()
            .map(|p| format!(
                "\n    \"{}\": {{\"frames\": {}, \"p50\": {:.3}, \"p95\": {:.3}, \"over_budget\": {}}}",
                p.name,
                p.frames.len(),
                percentile(&p.frames, 0.50),
                percentile(&p.frames, 0.95),
                p.frames.iter().filter(|&&f| f > BUDGET_MS).count()
            ))
            .collect::<Vec<_>>()
            .join(",")
            + "\n  ",
        peak_kib as f64 / 1024.0,
        rss_kib as f64 / 1024.0,
        stats.cache_peak_bytes as f64 / (1024.0 * 1024.0),
        stats.cache_bytes as f64 / (1024.0 * 1024.0),
        stats.painted,
        stats.generation,
        rt.state.gallery.settled(),
    );
    print!("{json}");
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty())
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        eprintln!("bench: cannot create {}: {e}", dir.display());
        return 1;
    }
    if let Err(e) = std::fs::write(out, json) {
        eprintln!("bench: cannot write {}: {e}", out.display());
        return 1;
    }
    0
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// One frame at the next 60 Hz tick; returns its wall time in ms.
fn frame(rt: &mut Runtime<State>, next: &mut Instant) -> f64 {
    let now = Instant::now();
    if *next > now {
        std::thread::sleep(*next - now);
        *next += FRAME;
    } else {
        *next = now + FRAME;
    }
    let t = Instant::now();
    rt.frame(FRAME.as_secs_f64());
    ms(t.elapsed())
}

fn settle(rt: &mut Runtime<State>, name: &'static str) -> Phase {
    let mut frames = Vec::new();
    let mut next = Instant::now();
    while frames.len() < 600 && !rt.state.gallery.settled() {
        frames.push(frame(rt, &mut next));
    }
    Phase { name, frames }
}

fn scroll(rt: &mut Runtime<State>, name: &'static str, count: usize, dy: impl Fn(usize) -> f32) -> Phase {
    let (w, h) = space::WINDOW;
    let mut frames = Vec::with_capacity(count);
    let mut next = Instant::now();
    let before = first_visible(rt);
    for i in 0..count {
        // Rune's wheel delta is content motion: negative moves the content up (scrolls down).
        rt.wheel(w * 0.5, h * 0.5, -dy(i));
        frames.push(frame(rt, &mut next));
    }
    let after = first_visible(rt);
    eprintln!("bench: {name}: first visible row {before} -> {after}");
    Phase { name, frames }
}

fn first_visible(rt: &Runtime<State>) -> usize {
    rt.state.gallery.model.visible.as_ref().map_or(0, |r| r.start)
}

fn content_height(rt: &Runtime<State>) -> f32 {
    match &rt.state.gallery.model.layout {
        ente_feature_gallery::machine::LayoutState::Measured(l) => l.rows.iter().map(|r| r.height(&l.grid)).sum(),
        ente_feature_gallery::machine::LayoutState::Unmeasured => 0.0,
    }
}

fn percentile(sorted_or_not: &[f64], q: f64) -> f64 {
    if sorted_or_not.is_empty() {
        return 0.0;
    }
    let mut v = sorted_or_not.to_vec();
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * q).round() as usize]
}
