#![forbid(unsafe_code)]
mod common;
#[path = "cases/transitions_close.rs"]
mod transitions_close;
#[path = "cases/transitions_login.rs"]
mod transitions_login;
#[path = "cases/transitions_passkey.rs"]
mod transitions_passkey;
#[path = "cases/transitions_recovery.rs"]
mod transitions_recovery;
#[path = "cases/transitions_second.rs"]
mod transitions_second;
#[path = "cases/transitions_totp.rs"]
mod transitions_totp;
