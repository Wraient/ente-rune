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

use std::io::BufRead;

use crate::options::Options;

pub use driver::Driver;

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
    let run_dir = driver::make_run_dir(options.run_dir.clone())?;
    eprintln!("ente-desktop --agent: run dir {}", run_dir.display());
    let mut session = Driver::start(options, &run_dir)?;
    let transcript = driver::open_transcript(&run_dir)?;

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| format!("read stdin: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let command: serde_json::Value =
            serde_json::from_str(&line).map_err(|e| format!("bad command (one JSON object per line): {e}"))?;
        driver::record_line(&transcript, "in", &command);
        let reply = session.execute(&command);
        let quit = command.get("cmd").and_then(|c| c.as_str()) == Some("quit") && reply_ok(&reply);
        driver::record_line(&transcript, "out", &reply);
        // A closed stdout (the client went away) ends the run quietly, never with a
        // broken-pipe panic; the evidence stays in the run dir.
        if write_reply(&reply).is_err() {
            session.finish();
            return Ok(0);
        }
        if quit {
            return Ok(0);
        }
    }
    session.finish();
    Ok(0)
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

/// Flush a line to the locked transcript sink.
pub(crate) fn write_line(sink: &std::sync::Mutex<std::fs::File>, line: &str) {
    use std::io::Write as _;
    if let Ok(mut file) = sink.lock() {
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
    }
}
