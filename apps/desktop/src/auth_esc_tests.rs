//! App-level `Esc` routing pins (`auth_esc` in `lib.rs`).
//!
//! Three properties the shell contract needs: one `Esc` dispatches exactly one
//! `Back`, a held-key repeat dispatches none, and `Esc` while `Root::Main` is
//! active leaves the parked auth machine alone. Each pins its guard: the
//! exactly-once test uses `PasskeyWaiting --Back--> SecondFactor --Back-->
//! Email`, where a double-dispatch would land on `Email`; the repeat test fails
//! without the `!tx.key_repeat()` guard; the root test fails without the
//! `Root::Auth` gate.

use super::*;
use rune::Env;

fn fixture_passkey(url: &str) -> ente_sync::auth::PasskeyUrl {
    match ente_sync::auth::PasskeyUrl::parse(url.into()) {
        Some(url) => url,
        None => panic!("fixture passkey url"),
    }
}

fn headless_auth_rt() -> rune::Runtime<State> {
    ente_ui::fonts::register();
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        rune: vec![
            "--scene".into(),
            "auth-booting".into(),
            "--snap".into(),
            "out.png".into(),
        ],
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    rt.frame(0.0);
    rt
}

fn passkey_prior() -> ente_feature_auth::SecondFactorOptions {
    use ente_feature_auth::{FlowPurpose, SecondFactorMethods, SecondFactorOptions};
    SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::Both {
            passkey_url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=x"),
        },
    }
}

#[test]
fn escape_dispatches_back_exactly_once() {
    // `PasskeyWaiting --Back--> SecondFactor --Back--> Email`: one `Esc`
    // must stop at `SecondFactor`. A double-dispatch (two `Back`s per key)
    // would land on `Email`, so this pins exactly-once routing.
    use ente_feature_auth::{AuthState, PasskeyPhase};
    let mut rt = headless_auth_rt();
    let prior = passkey_prior();
    rt.state.auth = LoginView::new(AuthState::PasskeyWaiting {
        prior: prior.clone(),
        phase: PasskeyPhase::Waiting,
    });
    rt.frame(1.0 / 60.0);
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    match rt.state.auth.auth() {
        AuthState::SecondFactor(opts) => assert_eq!(opts, &prior),
        other => panic!("one Escape on PasskeyWaiting must stop at SecondFactor, got {other:?}"),
    }
}

#[test]
fn held_escape_repeat_is_ignored() {
    // A held `Esc` (OS auto-repeat, `Tx::key_repeat`) must not dispatch
    // `Back`: without the repeat guard a held key would cascade through
    // screens.
    use ente_feature_auth::{AuthState, PasskeyPhase};
    let mut rt = headless_auth_rt();
    let prior = passkey_prior();
    rt.state.auth = LoginView::new(AuthState::PasskeyWaiting {
        prior: prior.clone(),
        phase: PasskeyPhase::Waiting,
    });
    rt.frame(1.0 / 60.0);
    rt.repeat_key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    match rt.state.auth.auth() {
        AuthState::PasskeyWaiting { prior: got, phase } => {
            assert_eq!(got, &prior);
            assert_eq!(*phase, PasskeyPhase::Waiting);
        }
        other => panic!("held Escape must leave PasskeyWaiting alone, got {other:?}"),
    }
}

#[test]
fn escape_on_main_root_ignores_auth() {
    // `Esc` while `Root::Main` is active must not touch the auth machine:
    // without the root gate it would dispatch `Back` into the parked
    // `LoginView`.
    use ente_feature_auth::AuthState;
    let mut rt = headless_auth_rt();
    rt.state.auth = LoginView::new(AuthState::SignedIn(ente_feature_auth::SignedInSession {
        user_id: 7,
        resumed: true,
        storage: None,
    }));
    let main = rt.state.auth.auth().clone();
    rt.frame(1.0 / 60.0);
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.auth.auth(), &main);
    assert_eq!(rt.state.root(), Root::Main);
}
