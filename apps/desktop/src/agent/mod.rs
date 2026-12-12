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
pub(crate) mod agent_flows_tests;
#[cfg(test)]
pub(crate) mod agent_tests;
mod driver;
mod protocol;
#[cfg(test)]
mod protocol_tests;
mod pump;
mod seed;
#[cfg(test)]
mod trash_journey_tests;
mod upload;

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
/// One `BufReader` owns stdin for the whole session: a fresh buffer per line
/// would over-read and discard the next command.
fn run_loop(session: &mut Driver, transcript: &std::sync::Mutex<std::fs::File>) -> Result<i32, String> {
    let stdin = std::io::stdin();
    let mut reader = std::io::BufReader::new(stdin.lock());
    let mut state = RunLoopState::Reading { failed: false };
    loop {
        let line = read_bounded_line(&mut reader).map_err(|e| format!("read stdin: {e}"))?;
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
                // A closed pipe (the client went away) ends the run quietly, never with a
                // broken-pipe panic; any other write failure aborts loudly so a short
                // write (for example stdout on a full disk) cannot exit 0 behind a
                // missing reply. The evidence stays in the run dir either way.
                write_event(quit_and_ok, reply_ok(&reply), &write_reply(&reply))?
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
/// Reads through the caller's `BufRead` without re-buffering, so bytes after the
/// newline stay for the next call.
fn read_bounded_line(reader: &mut impl std::io::BufRead) -> std::io::Result<Option<String>> {
    // A command is a small object; anything larger is a malformed pipe, not input.
    const MAX_LINE_BYTES: usize = 1024 * 1024;
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let buffered = reader.fill_buf()?;
        if buffered.is_empty() {
            if bytes.is_empty() {
                return Ok(None);
            }
            break;
        }
        let newline = buffered.iter().position(|&b| b == b'\n');
        let take = match newline {
            Some(pos) => pos + 1,
            None => buffered.len(),
        };
        if bytes.len() + take > MAX_LINE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "command line too long",
            ));
        }
        bytes.extend_from_slice(&buffered[..take]);
        reader.consume(take);
        if newline.is_some() {
            break;
        }
    }
    let line = String::from_utf8(bytes)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "command is not UTF-8"))?;
    if line.is_empty() {
        return Ok(None);
    }
    Ok(Some(line))
}

/// Whether the reply counts as success.
fn reply_ok(reply: &serde_json::Value) -> bool {
    reply.get("ok").and_then(serde_json::Value::as_bool).unwrap_or(false)
}

/// Map a `write_reply` outcome to the next run-loop event. Only a closed pipe
/// ends quietly; any other write failure aborts loudly so finalization still
/// runs and the process exits nonzero.
pub(crate) fn write_event(quit_and_ok: bool, ok: bool, result: &std::io::Result<()>) -> Result<RunLoopEvent, String> {
    match result {
        Ok(()) => Ok(RunLoopEvent::Executed {
            done: quit_and_ok,
            failed: !ok,
        }),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(RunLoopEvent::Executed {
            done: true,
            failed: !ok,
        }),
        Err(e) => Err(format!("write stdout: {e}")),
    }
}

/// Print one reply; `Err` carries the OS error for `write_event` to classify.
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
