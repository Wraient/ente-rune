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
mod agent_tests;
mod driver;
mod protocol;

use crate::options::Options;

pub use driver::Driver;

/// Whether the stdin/stdout command loop keeps reading. `Done` is terminal: EOF,
/// a successful `quit`, or a closed stdout all end the run quietly with code 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunLoopState {
    Reading,
    Done,
}

/// What can move the run loop. I/O and parse failures return `Err` directly
/// (fail-closed), never through this machine: only the success-path continuation
/// decision has modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunLoopEvent {
    Eof,
    EmptyLine,
    Executed { quit_and_ok: bool, write_failed: bool },
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn run_loop_step(state: &RunLoopState, event: RunLoopEvent) -> RunLoopState {
    match (*state, event) {
        (RunLoopState::Reading, RunLoopEvent::Eof) => RunLoopState::Done,
        (RunLoopState::Reading, RunLoopEvent::EmptyLine) => RunLoopState::Reading,
        (
            RunLoopState::Reading,
            RunLoopEvent::Executed {
                quit_and_ok: false,
                write_failed: false,
            },
        ) => RunLoopState::Reading,
        (
            RunLoopState::Reading,
            RunLoopEvent::Executed {
                quit_and_ok: true,
                write_failed: false,
            },
        ) => RunLoopState::Done,
        (
            RunLoopState::Reading,
            RunLoopEvent::Executed {
                quit_and_ok: false,
                write_failed: true,
            },
        ) => RunLoopState::Done,
        (
            RunLoopState::Reading,
            RunLoopEvent::Executed {
                quit_and_ok: true,
                write_failed: true,
            },
        ) => RunLoopState::Done,
        (RunLoopState::Done, RunLoopEvent::Eof) => RunLoopState::Done,
        (RunLoopState::Done, RunLoopEvent::EmptyLine) => RunLoopState::Done,
        (
            RunLoopState::Done,
            RunLoopEvent::Executed {
                quit_and_ok: false,
                write_failed: false,
            },
        ) => RunLoopState::Done,
        (
            RunLoopState::Done,
            RunLoopEvent::Executed {
                quit_and_ok: true,
                write_failed: false,
            },
        ) => RunLoopState::Done,
        (
            RunLoopState::Done,
            RunLoopEvent::Executed {
                quit_and_ok: false,
                write_failed: true,
            },
        ) => RunLoopState::Done,
        (
            RunLoopState::Done,
            RunLoopEvent::Executed {
                quit_and_ok: true,
                write_failed: true,
            },
        ) => RunLoopState::Done,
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

/// Run commands until EOF, `quit`, or the first failure; returns the process exit code.
/// The continuation decision runs through `run_loop_step`: EOF, a successful `quit`
/// and a closed stdout all reach `Done` (exit 0). I/O and parse failures return
/// `Err` directly (fail-closed), never through the machine. Between commands the
/// loop pumps no frames: idle is zero work.
fn run_loop(session: &mut Driver, transcript: &std::sync::Mutex<std::fs::File>) -> Result<i32, String> {
    let stdin = std::io::stdin();
    let mut state = RunLoopState::Reading;
    loop {
        let line = read_bounded_line(&stdin).map_err(|e| format!("read stdin: {e}"))?;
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
                    quit_and_ok,
                    write_failed,
                }
            }
        };
        state = run_loop_step(&state, event);
        if state == RunLoopState::Done {
            return Ok(0);
        }
    }
}

/// One command line, capped so a malformed pipe cannot exhaust memory before JSON
/// validation runs. `None` is clean EOF.
fn read_bounded_line(stdin: &std::io::Stdin) -> std::io::Result<Option<String>> {
    use std::io::{BufRead as _, Read as _};
    // A command is a small object; anything larger is a malformed pipe, not input.
    const MAX_LINE_BYTES: usize = 1024 * 1024;
    let mut line = String::new();
    let mut limited = stdin.lock().take(MAX_LINE_BYTES as u64 + 1);
    limited.read_line(&mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    if !line.ends_with('\n') {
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
