//! `ente-desktop --agent`: a headless session of the real app driven over stdin/stdout.
//!
//! One JSON object per line in, one per line out. No window and no OS focus, so it runs
//! beside the user's work. The app is the real `Engine` (real network, real keyring, real
//! data dirs) unless `--mock` serves the accounts API from the in-process loopback mock.
//! Only tooling or debug builds contain this module (`lib.rs` gates it); release builds
//! without `tooling` have no `--agent` flag.
//!
//! Protocol: one JSON object per line; every reply carries `ok` and `frame`.
//! See `docs/garden/agent-driver.md` for the command table.

#[cfg(test)]
mod agent_flows_tests;
#[cfg(test)]
mod agent_tests;
mod driver;
mod protocol;
mod seed;

use crate::options::Options;

pub use driver::Driver;

/// Whether the stdin/stdout command loop keeps reading. `Reading` remembers
/// whether any reply has failed yet, so a failed `expect` (or any failed
/// command) still fails the run when stdin later closes or `quit` arrives.
/// `Done` is terminal and carries the process exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunLoopState {
    Reading { failed: bool },
    Done { code: i32 },
}

/// What can move the run loop. `Executed` collapses the reply outcome: `done`
/// when a successful `quit` or a closed stdout ends the run, `failed` when the
/// reply was `ok: false`. I/O and parse failures return `Err` directly
/// (fail-closed), never through this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunLoopEvent {
    Eof,
    EmptyLine,
    Executed { done: bool, failed: bool },
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn run_loop_step(state: &RunLoopState, event: RunLoopEvent) -> RunLoopState {
    match (*state, event) {
        (RunLoopState::Reading { failed }, RunLoopEvent::Eof) => RunLoopState::Done { code: failed as i32 },
        (RunLoopState::Reading { failed }, RunLoopEvent::EmptyLine) => RunLoopState::Reading { failed },
        (
            RunLoopState::Reading { failed },
            RunLoopEvent::Executed {
                done: false,
                failed: false,
            },
        ) => RunLoopState::Reading { failed },
        (
            RunLoopState::Reading { failed: _ },
            RunLoopEvent::Executed {
                done: false,
                failed: true,
            },
        ) => RunLoopState::Reading { failed: true },
        (
            RunLoopState::Reading { failed },
            RunLoopEvent::Executed {
                done: true,
                failed: false,
            },
        ) => RunLoopState::Done { code: failed as i32 },
        (
            RunLoopState::Reading { failed: _ },
            RunLoopEvent::Executed {
                done: true,
                failed: true,
            },
        ) => RunLoopState::Done { code: 1 },
        (RunLoopState::Done { code }, RunLoopEvent::Eof) => RunLoopState::Done { code },
        (RunLoopState::Done { code }, RunLoopEvent::EmptyLine) => RunLoopState::Done { code },
        (
            RunLoopState::Done { code },
            RunLoopEvent::Executed {
                done: false,
                failed: false,
            },
        ) => RunLoopState::Done { code },
        (
            RunLoopState::Done { code },
            RunLoopEvent::Executed {
                done: false,
                failed: true,
            },
        ) => RunLoopState::Done { code },
        (
            RunLoopState::Done { code },
            RunLoopEvent::Executed {
                done: true,
                failed: false,
            },
        ) => RunLoopState::Done { code },
        (
            RunLoopState::Done { code },
            RunLoopEvent::Executed {
                done: true,
                failed: true,
            },
        ) => RunLoopState::Done { code },
    }
}

/// Run the agent session described by `options`; returns the process exit code.
pub fn run(options: &Options) -> i32 {
    match run_inner(options) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("ente-desktop --agent: {message}");
            1
        }
    }
}

fn run_inner(options: &Options) -> Result<i32, String> {
    if options.mock_items.is_some() && !options.mock {
        return Err("--mock-items needs --mock".into());
    }
    let run_dir = protocol::make_run_dir(options.run_dir.clone())?;
    eprintln!("ente-desktop --agent: run dir {}", run_dir.display());
    let mut session = Driver::start(options, &run_dir)?;
    let transcript = protocol::open_transcript(&run_dir)?;

    // The loop only reports the run outcome; the session is always finalized below,
    // so a mid-run failure still writes final.json and shuts the engine down.
    let outcome = run_loop(&mut session, &transcript);
    if let Err(cleanup) = session.finish() {
        eprintln!("ente-desktop --agent: final dump failed: {cleanup}");
        return Err(cleanup);
    }
    outcome
}

/// Run commands until EOF, `quit`, or a closed stdout; returns the process exit
/// code. A failed reply poisons the run: the loop keeps reading (later commands
/// still run, exactly one reply per line), but EOF or `quit` afterwards exits 1.
/// The continuation decision runs through `run_loop_step`; I/O and parse
/// failures return `Err` directly (fail-closed), never through the machine.
/// Between commands the loop pumps no frames: idle is zero work.
fn run_loop(session: &mut Driver, transcript: &std::sync::Mutex<std::fs::File>) -> Result<i32, String> {
    let stdin = std::io::stdin();
    let mut state = RunLoopState::Reading { failed: false };
    loop {
        let line = read_bounded_line(&mut stdin.lock()).map_err(|e| format!("read stdin: {e}"))?;
        let event = match line {
            None => RunLoopEvent::Eof,
            Some(line) if line.trim().is_empty() => RunLoopEvent::EmptyLine,
            Some(line) => {
                let command: serde_json::Value =
                    serde_json::from_str(&line).map_err(|e| format!("bad command (one JSON object per line): {e}"))?;
                protocol::record_line(transcript, "in", &command).map_err(|e| format!("transcript: {e}"))?;
                let reply = session.execute(&command);
                let quit_and_ok = command.get("cmd").and_then(|c| c.as_str()) == Some("quit") && reply_ok(&reply);
                protocol::record_line(transcript, "out", &reply).map_err(|e| format!("transcript: {e}"))?;
                // A closed stdout (the client went away) ends the run quietly, never with a
                // broken-pipe panic; the evidence stays in the run dir.
                let write_failed = write_reply(&reply).is_err();
                RunLoopEvent::Executed {
                    done: quit_and_ok || write_failed,
                    failed: !reply_ok(&reply),
                }
            }
        };
        state = run_loop_step(&state, event);
        if let RunLoopState::Done { code } = state {
            return Ok(code);
        }
    }
}

/// One command line, capped so a malformed pipe cannot exhaust memory before JSON
/// validation runs. `None` is clean EOF. A short final line without `\n` is EOF,
/// not an attack: only a full buffer without a newline means the line was cut off.
fn read_bounded_line(reader: &mut impl std::io::BufRead) -> std::io::Result<Option<String>> {
    use std::io::{BufRead as _, Read as _};
    // A command is a small object; anything larger is a malformed pipe, not input.
    const MAX_LINE_BYTES: usize = 1024 * 1024;
    let mut line = String::new();
    // `Take` is `Read` but not `BufRead`; re-buffer it for `read_line`.
    let mut limited = std::io::BufReader::new(reader.take(MAX_LINE_BYTES as u64 + 1));
    limited.read_line(&mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    if line.len() > MAX_LINE_BYTES && !line.ends_with('\n') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "command line too long",
        ));
    }
    Ok(Some(line))
}

/// Whether the reply counts as success.
fn reply_ok(reply: &serde_json::Value) -> bool {
    reply.get("ok").and_then(serde_json::Value::as_bool).unwrap_or(false)
}

/// Print one reply; `Err` means stdout is gone and the caller exits quietly.
fn write_reply(reply: &serde_json::Value) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    writeln!(
        out,
        "{}",
        serde_json::to_string(reply).unwrap_or_else(|_| r#"{"ok":false}"#.into())
    )?;
    out.flush()
}

/// Scrub secrets from a command before the transcript (`type`/`key` text only;
/// `type_env` names the variable). Execution still sees the original value.
pub(crate) fn scrub_command(command: &serde_json::Value) -> serde_json::Value {
    let mut redacted = command.clone();
    if let Some(object) = redacted.as_object_mut() {
        let cmd = object.get("cmd").and_then(|c| c.as_str()).unwrap_or_default();
        match cmd {
            "type" => {
                object.insert("text".into(), "***".into());
            }
            "key" => {
                object.insert("name".into(), "***".into());
            }
            _ => {}
        }
    }
    redacted
}

/// Flush a line to the locked transcript sink; a failed write or flush is an error,
/// never a silent gap in the evidence.
pub(crate) fn write_line(sink: &std::sync::Mutex<std::fs::File>, line: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut file = sink
        .lock()
        .map_err(|_| std::io::Error::other("transcript lock poisoned"))?;
    writeln!(file, "{line}")?;
    file.flush()
}
