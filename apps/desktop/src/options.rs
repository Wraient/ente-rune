//! The app's own command-line flags; everything else is handed to Rune's tooling parser
//! (`--snap`, `--scene`, `--size`, `--theme`, `--settle`, ...).

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// `--fixture N`: a synthetic library of N items instead of the signed-in account.
    pub fixture: Option<usize>,
    /// `--bench [OUT.json]`: scripted headless scroll through the fixture, then exit.
    pub bench: Option<PathBuf>,
    /// `--report`: print time to first thumbnails, settle time and RSS to stderr.
    pub report: bool,
    /// Arguments for Rune.
    pub rune: Vec<String>,
}

pub const USAGE: &str = "ente-desktop [--fixture N] [--bench [OUT.json]] [--report] [rune flags; --scene/--snap use --fixture or an empty synthetic gallery, never the account engine; --help lists them]";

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

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut out = Options::default();
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fixture" => {
                let n = args.next().ok_or("--fixture needs an item count")?;
                let count: usize = n.parse().map_err(|_| format!("--fixture: `{n}` is not a count"))?;
                if count > MAX_FIXTURE {
                    return Err(format!("--fixture: `{n}` exceeds maximum ({MAX_FIXTURE})"));
                }
                out.fixture = Some(count);
            }
            "--bench" => {
                let path = match args.peek() {
                    Some(next) if !next.starts_with("--") => args.next().unwrap_or_default(),
                    _ => "bench/out/results.json".into(),
                };
                out.bench = Some(PathBuf::from(path));
            }
            "--report" => out.report = true,
            _ => out.rune.push(arg),
        }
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
}
