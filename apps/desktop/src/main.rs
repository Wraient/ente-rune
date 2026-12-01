//! `ente-desktop` opens the window; `-- --snap shell.png --scene timeline` renders it headless.

#![forbid(unsafe_code)]

fn main() {
    ente_desktop::run();
}
