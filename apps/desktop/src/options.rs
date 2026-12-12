//! The app's own command-line flags; everything else is handed to Rune's tooling parser
//! (`--snap`, `--scene`, `--size`, `--theme`, `--settle`, ...).

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    /// `--fixture N`: a synthetic library of N items instead of the signed-in account.
    pub fixture: Option<usize>,
    /// `--bench [OUT.json]`: scripted headless scroll through the fixture, then exit.
    pub bench: Option<PathBuf>,
    /// `--report`: print time to first thumbnails, settle time and RSS to stderr.
    pub report: bool,
    /// `--agent`: run the headless JSON-lines driver instead of opening a window.
    pub agent: bool,
    /// `--mock`: serve the accounts API from the in-process loopback mock (no network).
    pub mock: bool,
    /// `--mock-items N`: seed the mock gallery with N deterministic fixture items.
    pub mock_items: Option<usize>,
    /// `--mock-album`: the mock serves one owned album and the upload object
    /// routes, so a `drop_files` journey can upload end to end.
    pub mock_album: bool,
    /// `--mock-trash`: the mock serves album 42 with three synced photos and the
    /// trash/archive mutation routes, so a trash journey runs end to end.
    pub mock_trash: bool,
    /// `--mock-search`: the mock serves album 42 ("Journey album") with three synced
    /// captioned photos, so a search journey runs end to end.
    pub mock_search: bool,
    /// `--profile-dir DIR`: engine data/cache/scratch under DIR instead of the profile.
    pub profile_dir: Option<PathBuf>,
    /// `--run-dir DIR`: evidence directory for the transcript, snaps and dumps.
    pub run_dir: Option<PathBuf>,
    /// `--size WxH`: viewport in points (agent mode only; default 1170x800).
    pub agent_size: Option<(f32, f32)>,
    /// `--scale S`: device pixels per point (agent mode only; default 1).
    pub agent_scale: Option<f32>,
    /// `--theme light|dark`: appearance (agent mode only; default dark).
    pub agent_dark: Option<bool>,
    /// `--clock real`: pace agent frames by wall time instead of the virtual
    /// clock (real-account smoke runs; agent mode only).
    pub clock_real: bool,
    /// Arguments for Rune.
    pub rune: Vec<String>,
}

pub const USAGE: &str = "ente-desktop [--fixture N] [--bench [OUT.json]] [--report] [--agent [--mock [--mock-items N] [--mock-album] [--mock-trash] [--mock-search] | --profile-dir DIR] [--run-dir DIR] [--clock virtual|real] [--size WxH] [--scale S] [--theme light|dark]] [rune flags; --scene/--snap use --fixture or an empty synthetic gallery, never the account engine; --help lists them]";

impl Options {
    /// Whether Rune's forwarded flags select a named scene or a headless run (`--snap`,
    /// `--tree`, ...), which must never start the account engine when `--fixture` is omitted.
    pub fn is_scene_or_headless(&self) -> bool {
        let mut has_native = false;
        let mut has_headless_if_not_native = false;
        let mut expects_value = false;
        for arg in &self.rune {
            if expects_value {
                expects_value = false;
                continue;
            }
            let flag = arg.split_once('=').map_or(arg.as_str(), |(k, _)| k);
            let took_inline = arg.contains('=');
            match flag {
                "--native" => has_native = true,
                "--scene" | "--snap" | "--tree" | "--html" | "--video" | "--strip" | "--desktop" | "--list-scenes"
                | "--first-pixels" | "--list-windows" => return true,
                "--script" | "--trace" | "--frames" | "--duration" | "--out" => {
                    has_headless_if_not_native = true;
                    expects_value = !took_inline;
                }
                "--at" | "--size" | "--scale" | "--theme" | "--scroll-bars" | "--font-smoothing" | "--start"
                | "--fps" | "--tree-at" | "--html-template" | "--html-widths" | "--crop" | "--cols" | "--every"
                | "--window" | "--cpu-boot" | "--cpu-boot-threads" | "--variant" | "--keys-theme"
                | "--window-script" | "--snap-on-patch" | "--hot-control" => {
                    expects_value = !took_inline;
                }
                _ => {}
            }
        }
        !has_native && has_headless_if_not_native
    }
}

const MAX_FIXTURE: usize = 10_000_000;

type Args = std::iter::Peekable<std::vec::IntoIter<String>>;

/// Parse a `--flag N` item count for `--fixture` and `--mock-items` alike.
fn parse_count(args: &mut Args, flag: &str) -> Result<usize, String> {
    let n = args.next().ok_or(format!("{flag} needs an item count"))?;
    let count: usize = n.parse().map_err(|_| format!("{flag}: `{n}` is not a count"))?;
    if count > MAX_FIXTURE {
        return Err(format!("{flag}: `{n}` exceeds maximum ({MAX_FIXTURE})"));
    }
    Ok(count)
}

/// Parse a `--flag DIR` directory for `--profile-dir` and `--run-dir` alike. A value
/// that looks like another option is a missing argument, not a directory.
fn parse_dir(args: &mut Args, flag: &str) -> Result<PathBuf, String> {
    let dir = args.next().ok_or(format!("{flag} needs a directory"))?;
    if dir.starts_with("--") {
        return Err(format!("{flag} needs a directory, not another option"));
    }
    Ok(PathBuf::from(dir))
}

/// Parse an agent `--size WxH` viewport; Rune's own `--size` flag is forwarded untouched.
fn parse_agent_size(size: &str) -> Result<(f32, f32), String> {
    let (w, h) = size.split_once('x').ok_or(format!("--size: `{size}` is not WxH"))?;
    let w: f32 = w.parse().map_err(|_| format!("--size: `{size}` is not WxH"))?;
    let h: f32 = h.parse().map_err(|_| format!("--size: `{size}` is not WxH"))?;
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return Err(format!("--size: `{size}` is not a positive WxH"));
    }
    Ok((w, h))
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut out = Options::default();
    let collected: Vec<String> = args.into_iter().collect();
    // `--size`/`--scale`/`--theme` belong to Rune's tooling parser except in `--agent`
    // mode, where the driver builds its own headless runtime and consumes them.
    let agent_mode = collected.iter().any(|arg| arg == "--agent");
    let mut saw_clock = false;
    let mut args = collected.into_iter().peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fixture" => {
                out.fixture = Some(parse_count(&mut args, "--fixture")?);
            }
            "--bench" => {
                let path = match args.peek() {
                    Some(next) if !next.starts_with("--") => args.next().unwrap_or_default(),
                    _ => "bench/out/results.json".into(),
                };
                out.bench = Some(PathBuf::from(path));
            }
            "--report" => out.report = true,
            "--agent" => out.agent = true,
            "--mock" => {
                out.mock = true;
            }
            "--mock-items" => {
                out.mock_items = Some(parse_count(&mut args, "--mock-items")?);
            }
            "--mock-album" => out.mock_album = true,
            "--mock-trash" => out.mock_trash = true,
            "--mock-search" => out.mock_search = true,
            "--clock" => {
                let which = args.next().ok_or("--clock needs virtual or real")?;
                match which.as_str() {
                    // Default driver pacing: frames back-to-back on virtual time.
                    // Last `--clock` wins, so clear a previous `real`.
                    "virtual" => out.clock_real = false,
                    // Real-account smoke runs pace frames by wall time.
                    "real" => out.clock_real = true,
                    other => return Err(format!("--clock `{other}` needs virtual or real")),
                }
                saw_clock = true;
            }
            "--profile-dir" => {
                out.profile_dir = Some(parse_dir(&mut args, "--profile-dir")?);
            }
            "--run-dir" => {
                out.run_dir = Some(parse_dir(&mut args, "--run-dir")?);
            }
            "--size" if agent_mode => {
                let size = args.next().ok_or("--size needs WxH")?;
                out.agent_size = Some(parse_agent_size(&size)?);
            }
            "--scale" if agent_mode => {
                let scale = args.next().ok_or("--scale needs a factor")?;
                let factor: f32 = scale
                    .parse()
                    .map_err(|_| format!("--scale: `{scale}` is not a number"))?;
                if !factor.is_finite() || factor <= 0.0 {
                    return Err(format!("--scale: `{scale}` is not a positive number"));
                }
                out.agent_scale = Some(factor);
            }
            "--theme" if agent_mode => {
                let theme = args.next().ok_or("--theme needs light or dark")?;
                out.agent_dark = Some(match theme.as_str() {
                    "dark" => true,
                    "light" => false,
                    _ => return Err(format!("--theme: `{theme}` is not light or dark")),
                });
            }
            // `ente://` launch links are delivered by Rune itself (`App::on_open_url`
            // reads the process arguments, `crates/rune/src/open_url/instance.rs:189`
            // at the pinned rev); forwarding one would hand Rune's tooling parser a
            // positional argument. The scheme compares without case, as browsers
            // emit it lowercased but the OS passes it through as clicked.
            arg if arg
                .get(..7)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ente://")) => {}
            _ => out.rune.push(arg),
        }
    }
    // Agent-only flags are meaningless without the driver: Rune would silently
    // ignore them, so fail loudly instead of running the wrong session.
    if !out.agent {
        if out.mock {
            return Err("--mock needs --agent".into());
        }
        if out.mock_items.is_some() {
            return Err("--mock-items needs --agent".into());
        }
        if out.mock_album || out.mock_trash || out.mock_search {
            let flag = if out.mock_trash {
                "--mock-trash"
            } else if out.mock_search {
                "--mock-search"
            } else {
                "--mock-album"
            };
            return Err(format!("{flag} needs --agent"));
        }
        if out.profile_dir.is_some() {
            return Err("--profile-dir needs --agent".into());
        }
        if out.run_dir.is_some() {
            return Err("--run-dir needs --agent".into());
        }
        if saw_clock {
            return Err("--clock needs --agent".into());
        }
    }
    if out.mock_trash && !out.mock {
        return Err("--mock-trash needs --mock".into());
    }
    if out.mock_trash && (out.mock_album || out.mock_items.is_some()) {
        return Err("--mock-trash cannot combine with --mock-album or --mock-items".into());
    }
    if out.mock_search && !out.mock {
        return Err("--mock-search needs --mock".into());
    }
    if out.mock_search && (out.mock_album || out.mock_trash || out.mock_items.is_some()) {
        return Err("--mock-search cannot combine with --mock-album, --mock-trash or --mock-items".into());
    }
    if out.mock_album && !out.mock {
        // Without --mock the flag would silently do nothing while the
        // session runs against the production endpoint/profile.
        return Err("--mock-album needs --mock".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn app_flags_are_taken_and_the_rest_go_to_rune() {
        let o = parse(args("--snap a.png --fixture 10000 --scene gallery --report")).unwrap();
        assert_eq!(o.fixture, Some(10_000));
        assert!(o.report);
        assert_eq!(o.rune, args("--snap a.png --scene gallery"));
    }

    #[test]
    fn ente_links_are_not_forwarded_to_rune() {
        // Rune delivers launch links itself (`App::on_open_url`); forwarding one
        // would hand its tooling parser a positional argument.
        let o = parse(args("ente://app/passkeys/finish?x=1 --scene gallery")).unwrap();
        assert_eq!(o.rune, args("--scene gallery"));
        let upper = parse(args("ENTE://app/passkeys/finish --scene gallery")).unwrap();
        assert_eq!(upper.rune, args("--scene gallery"));
    }

    #[test]
    fn bench_output_is_optional() {
        assert_eq!(
            parse(args("--bench")).unwrap().bench,
            Some("bench/out/results.json".into())
        );
        assert_eq!(parse(args("--bench out.json")).unwrap().bench, Some("out.json".into()));
        let o = parse(args("--bench --fixture 5")).unwrap();
        assert_eq!((o.bench, o.fixture), (Some("bench/out/results.json".into()), Some(5)));
    }

    #[test]
    fn mock_album_needs_mock() {
        assert_eq!(
            parse(args("--agent --mock-album")).unwrap_err(),
            "--mock-album needs --mock"
        );
        assert!(parse(args("--agent --mock --mock-album")).unwrap().mock_album);
    }

    #[test]
    fn bad_counts_are_errors() {
        assert!(parse(args("--fixture")).is_err());
        assert!(parse(args("--fixture many")).is_err());
        assert!(parse(args("--fixture 18446744073709551615")).is_err());
    }

    #[test]
    fn scene_and_headless_flags_are_detected() {
        assert!(
            parse(args("--scene gallery --snap a.png"))
                .unwrap()
                .is_scene_or_headless()
        );
        assert!(parse(args("--scene=gallery")).unwrap().is_scene_or_headless());
        assert!(parse(args("--snap a.png")).unwrap().is_scene_or_headless());
        assert!(parse(args("--frames 10")).unwrap().is_scene_or_headless());
        assert!(!parse(args("--native --frames 10")).unwrap().is_scene_or_headless());
        assert!(!parse(args("")).unwrap().is_scene_or_headless());
    }

    #[test]
    fn agent_only_flags_need_agent() {
        // Each driver flag without `--agent` is an error, not a silent no-op.
        for flag in [
            "--mock",
            "--mock-items 600",
            "--profile-dir /tmp/p",
            "--run-dir /tmp/r",
            "--clock virtual",
            "--clock real",
        ] {
            assert!(parse(args(flag)).is_err(), "{flag} without --agent must fail");
        }
        // With `--agent` they parse; `--mock-items` still needs `--mock` downstream.
        assert!(parse(args("--agent --mock --clock virtual")).unwrap().mock);
        assert!(parse(args("--agent --mock-items 600 --mock")).unwrap().mock_items == Some(600));
    }
}
