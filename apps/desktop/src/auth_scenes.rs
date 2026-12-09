//! Auth card scenes for headless snapshots: email, verification-code and password
//! screens in their live, busy, failed and empty presentations.

use ente_feature_auth::{
    AuthError, AuthErrorKind, AuthState, EmailField, FlowPurpose, FormSnapshot, IdleResend, LoginView, PasskeyPhase,
    RecoveryKind, RecoveryOrigin, ResendPhase, SecondFactorMethods, SecondFactorOptions, SignOutStart, SignedInSession,
    TwoFactorKind,
};
use ente_sync::auth::PasskeyUrl;

use super::Scene;

fn passkey_state(phase: PasskeyPhase) -> AuthState {
    AuthState::PasskeyWaiting {
        prior: passkey_options(),
        phase,
    }
}

fn totp_options() -> SecondFactorOptions {
    SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::TotpOnly,
    }
}

#[expect(clippy::expect_used)] // reason: constant fixture URL parsed once for the scene; failure is a broken fixture, not user input
fn passkey_options() -> SecondFactorOptions {
    SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::PasskeyOnly {
            url: PasskeyUrl::parse("https://accounts.ente.io/passkeys/verify?passkeySessionID=fixture-scene".into())
                .expect("fixture passkey URL is a valid https target"),
        },
    }
}

/// The auth scenes, appended to the gallery ones in [`super::spec`].
pub fn scenes() -> [Scene; 45] {
    [
        ("auth-2fa", |s| {
            s.auth = LoginView::new(AuthState::SecondFactor(totp_options()));
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-2fa-filled", |s| {
            s.auth = LoginView::new(AuthState::SecondFactor(totp_options()));
            s.auth.email_edit_mut().replace_text("user@example.com");
            s.auth.set_code("123456");
        }),
        ("auth-2fa-error", |s| {
            // A wrong code stays in the zeroizing buffer for correction (#65).
            s.auth = LoginView::new(AuthState::Failed {
                error: AuthError::new(AuthErrorKind::IncorrectTotp),
                return_to: Box::new(FormSnapshot::SecondFactor(totp_options())),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
            s.auth.set_code("123456");
        }),
        ("auth-2fa-busy", |s| {
            // Submitting: digits stay visible while the button shows its spinner,
            // matching `OTPField`'s disabled-but-valued state (`TwoFactorForm.tsx:72-77`).
            s.auth = LoginView::new(AuthState::Busy {
                attempt: 1,
                return_to: Box::new(FormSnapshot::SecondFactor(totp_options())),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
            s.auth.set_code("123456");
        }),
        ("auth-boot-failed", |s| {
            s.auth = LoginView::new(AuthState::BootFailed {
                error: AuthError::new(AuthErrorKind::EngineFatal),
            });
        }),
        ("auth-unsupported", |s| {
            // A terminally unsupported attempt (tagged logout until #28): email
            // progress kept, the secret cleared, the fixed message.
            s.auth = LoginView::new(AuthState::Failed {
                error: AuthError::new(AuthErrorKind::Unsupported),
                return_to: Box::new(FormSnapshot::Password {
                    email: "user@example.com".into(),
                }),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-passkey-waiting", |s| {
            s.auth = LoginView::new(passkey_state(PasskeyPhase::Waiting));
        }),
        ("auth-passkey-stalled", |s| {
            s.auth = LoginView::new(passkey_state(PasskeyPhase::Stalled));
        }),
        // Via `Back` from waiting: no TOTP boxes, passkey entry primary.
        ("auth-passkey-only", |s| {
            s.auth = LoginView::new(AuthState::SecondFactor(passkey_options()));
        }),
        ("auth-signout-confirm", |s| {
            s.auth = LoginView::new(AuthState::SigningOutConfirm(SignedInSession {
                user_id: 7,
                resumed: true,
                storage: None,
            }));
        }),
        ("auth-signout-not-admitted", |s| {
            s.auth = LoginView::new(AuthState::SignOutNotAdmitted(SignedInSession {
                user_id: 7,
                resumed: true,
                storage: None,
            }));
        }),
        ("auth-signing-out", |s| {
            s.auth = LoginView::new(AuthState::SigningOutInProgress(SignOutStart::First(SignedInSession {
                user_id: 7,
                resumed: true,
                storage: None,
            })));
        }),
        ("auth-signout-failed", |s| {
            s.auth = LoginView::new(AuthState::SignOutFailed);
        }),
        ("auth-email", |s| {
            s.auth = LoginView::email("");
        }),
        ("auth-email-busy", |s| {
            s.auth = LoginView::new(AuthState::Busy {
                attempt: 1,
                return_to: Box::new(FormSnapshot::Email(EmailField::unchecked("user@example.com".into()))),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-email-error", |s| {
            s.auth = LoginView::new(AuthState::Failed {
                error: AuthError::new(AuthErrorKind::NotRegistered),
                return_to: Box::new(FormSnapshot::Email(EmailField::unchecked("user@example.com".into()))),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-code", |s| {
            s.auth = LoginView::new(AuthState::EmailCode {
                email: "user@example.com".into(),
                purpose: FlowPurpose::Login,
                resend: ResendPhase::Ready,
                wrong: 0,
            });
            // The editor still holds the typed address on the way in (it only
            // ever resets to an empty email), so an interactive `Back` shows
            // the address instead of a blank field.
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-code-busy", |s| {
            s.auth = LoginView::new(AuthState::Busy {
                attempt: 1,
                return_to: Box::new(FormSnapshot::EmailCode {
                    email: "user@example.com".into(),
                    purpose: FlowPurpose::Login,
                    resend: IdleResend::Ready,
                    wrong: 0,
                }),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-code-error", |s| {
            s.auth = LoginView::new(AuthState::Failed {
                error: AuthError::new(AuthErrorKind::IncorrectEmailCode),
                return_to: Box::new(FormSnapshot::EmailCode {
                    email: "user@example.com".into(),
                    purpose: FlowPurpose::Login,
                    resend: IdleResend::Ready,
                    wrong: 1,
                }),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-code-cooldown", |s| {
            s.auth = LoginView::new(AuthState::EmailCode {
                email: "user@example.com".into(),
                purpose: FlowPurpose::Login,
                resend: ResendPhase::Cooldown { timer: 7 },
                wrong: 0,
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
            s.auth.set_code("000");
        }),
        ("auth-code-sending", |s| {
            // Submit path disabled while a resend is in flight; boxes stay live.
            s.auth = LoginView::new(AuthState::EmailCode {
                email: "user@example.com".into(),
                purpose: FlowPurpose::Login,
                resend: ResendPhase::Sending { attempt: 3 },
                wrong: 0,
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
            s.auth.set_code("12");
        }),
        ("auth-code-resend-error", |s| {
            // The resend failure renders under the field, beside the form error.
            s.auth = LoginView::new(AuthState::EmailCode {
                email: "user@example.com".into(),
                purpose: FlowPurpose::Login,
                resend: ResendPhase::Failed(AuthErrorKind::NetworkUnavailable),
                wrong: 0,
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-email-empty", |s| {
            // Submitted empty: the local `Required` under the field.
            let mut view = LoginView::email("");
            let events = view.primary_events();
            let _ = view.dispatch_all(events);
            s.auth = view;
        }),
        ("auth-email-invalid", |s| {
            // Submitted malformed: `Enter a valid email` under the field.
            let mut view = LoginView::email("not-an-email");
            let events = view.primary_events();
            let _ = view.dispatch_all(events);
            s.auth = view;
        }),
        ("auth-code-incomplete", |s| {
            // Submitted incomplete: the view-owned `Required` hint under the boxes.
            let mut view = LoginView::new(AuthState::EmailCode {
                email: "user@example.com".into(),
                purpose: FlowPurpose::Login,
                resend: ResendPhase::Ready,
                wrong: 0,
            });
            view.email_edit_mut().replace_text("user@example.com");
            view.set_code("123");
            let events = view.primary_events();
            let _ = view.dispatch_all(events);
            s.auth = view;
        }),
        ("auth-password", |s| {
            s.auth = LoginView::new(AuthState::Password {
                email: "user@example.com".into(),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-password-shown", |s| {
            let mut view = LoginView::new(AuthState::Password {
                email: "user@example.com".into(),
            });
            view.email_edit_mut().replace_text("user@example.com");
            view.set_password("hunter2-hunter2");
            view.toggle_password();
            s.auth = view;
        }),
        ("auth-password-filled", |s| {
            // Hidden field with text, so the masked bullets show.
            let mut view = LoginView::new(AuthState::Password {
                email: "user@example.com".into(),
            });
            view.email_edit_mut().replace_text("user@example.com");
            view.set_password("hunter2-hunter2");
            s.auth = view;
        }),
        ("auth-password-busy", |s| {
            s.auth = LoginView::new(AuthState::Busy {
                attempt: 1,
                return_to: Box::new(FormSnapshot::Password {
                    email: "user@example.com".into(),
                }),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-password-error", |s| {
            s.auth = LoginView::new(AuthState::Failed {
                error: AuthError::new(AuthErrorKind::IncorrectPassword),
                return_to: Box::new(FormSnapshot::Password {
                    email: "user@example.com".into(),
                }),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-password-empty", |s| {
            // Submitted empty: the view-owned `Required` under the field.
            let mut view = LoginView::new(AuthState::Password {
                email: "user@example.com".into(),
            });
            view.email_edit_mut().replace_text("user@example.com");
            let events = view.primary_events();
            let _ = view.dispatch_all(events);
            s.auth = view;
        }),
        ("auth-recover", |s| {
            s.auth = LoginView::new(AuthState::Recovery {
                email: "user@example.com".into(),
                kind: RecoveryKind::Account,
                origin: RecoveryOrigin::Password {
                    email: "user@example.com".into(),
                },
            });
        }),
        ("auth-recover-filled", |s| {
            // Fixture: the public BIP39 test vector, not a credential; it only
            // proves the textarea wraps a full-length key.
            let mut view = LoginView::new(AuthState::Recovery {
                email: "user@example.com".into(),
                kind: RecoveryKind::Account,
                origin: RecoveryOrigin::Password {
                    email: "user@example.com".into(),
                },
            });
            view.set_recovery_key(FIXTURE_RECOVERY_KEY);
            s.auth = view;
        }),
        ("auth-recover-busy", |s| {
            // Submitting: the key stays visible for correction while the button
            // shows its spinner, matching the disabled-but-valued official
            // textarea (`RecoveryForm.tsx:104-122`).
            let mut view = LoginView::new(AuthState::Busy {
                attempt: 1,
                return_to: Box::new(FormSnapshot::Recovery {
                    email: "user@example.com".into(),
                    kind: RecoveryKind::Account,
                    origin: RecoveryOrigin::Password {
                        email: "user@example.com".into(),
                    },
                }),
            });
            view.set_recovery_key(FIXTURE_RECOVERY_KEY);
            s.auth = view;
        }),
        ("auth-recover-error", |s| {
            // A wrong key stays in the buffer for correction; the field error
            // shows under the textarea (`RecoveryForm.tsx:80-93`).
            let mut view = LoginView::new(AuthState::Failed {
                error: AuthError::new(AuthErrorKind::IncorrectRecoveryKey),
                return_to: Box::new(FormSnapshot::Recovery {
                    email: "user@example.com".into(),
                    kind: RecoveryKind::Account,
                    origin: RecoveryOrigin::Password {
                        email: "user@example.com".into(),
                    },
                }),
            });
            view.set_recovery_key(FIXTURE_RECOVERY_KEY);
            s.auth = view;
        }),
        ("auth-recover-empty", |s| {
            // Submitted empty: the view-owned `Required` under the field.
            let mut view = LoginView::new(AuthState::Recovery {
                email: "user@example.com".into(),
                kind: RecoveryKind::Account,
                origin: RecoveryOrigin::Password {
                    email: "user@example.com".into(),
                },
            });
            let events = view.primary_events();
            let _ = view.dispatch_all(events);
            s.auth = view;
        }),
        ("auth-recover-2fa", |s| {
            // Second-factor recovery (`two-factor/recover.tsx:108-114`): same form,
            // its own title and subtitle.
            s.auth = LoginView::new(AuthState::Recovery {
                email: "user@example.com".into(),
                kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
                origin: RecoveryOrigin::SecondFactor(totp_options()),
            });
        }),
        ("auth-recover-2fa-help", |s| {
            // `two-factor/recover.tsx:62-76`: the contact-support dialog over the
            // second-factor recovery form.
            s.auth = LoginView::new(AuthState::RecoveryHelp {
                kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
                return_to: Box::new(FormSnapshot::Recovery {
                    email: "user@example.com".into(),
                    kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
                    origin: RecoveryOrigin::SecondFactor(totp_options()),
                }),
            });
        }),
        ("auth-recover-help", |s| {
            s.auth = LoginView::new(AuthState::RecoveryHelp {
                kind: RecoveryKind::Account,
                return_to: Box::new(FormSnapshot::Recovery {
                    email: "user@example.com".into(),
                    kind: RecoveryKind::Account,
                    origin: RecoveryOrigin::Password {
                        email: "user@example.com".into(),
                    },
                }),
            });
        }),
        ("auth-change-password", |s| {
            s.auth = reset_view();
        }),
        ("auth-change-password-strong", |s| {
            s.auth = reset_with_password(STRONG_PASSWORD, STRONG_PASSWORD);
        }),
        ("auth-change-password-weak", |s| {
            // `Password strength: Weak` with the primary disabled
            // (`NewPasswordForm.tsx:117-124`).
            s.auth = reset_with_password("password", "password");
        }),
        ("auth-change-password-mismatch", |s| {
            let mut view = reset_with_password(STRONG_PASSWORD, "correct horse battery stapl");
            let events = view.primary_events();
            let _ = view.dispatch_all(events);
            s.auth = view;
        }),
        ("auth-change-password-busy", |s| {
            s.auth = LoginView::new(AuthState::Busy {
                attempt: 1,
                return_to: Box::new(reset_snapshot()),
            });
            fill_reset(&mut s.auth);
        }),
        ("auth-change-password-error", |s| {
            s.auth = LoginView::new(AuthState::Failed {
                error: AuthError::new(AuthErrorKind::PasswordGenerationFailed),
                return_to: Box::new(reset_snapshot()),
            });
            fill_reset(&mut s.auth);
        }),
    ]
}

/// The reset form's fixture session and shared strong password.
fn reset_session() -> SignedInSession {
    SignedInSession {
        user_id: 7,
        resumed: false,
        storage: None,
    }
}

const STRONG_PASSWORD: &str = "correct horse battery staple";

fn reset_snapshot() -> FormSnapshot {
    FormSnapshot::ChangePassword {
        email: "user@example.com".into(),
        session: reset_session(),
    }
}

fn reset_view() -> LoginView {
    LoginView::new(AuthState::ChangePassword {
        email: "user@example.com".into(),
        session: reset_session(),
    })
}

fn fill_reset(view: &mut LoginView) {
    view.set_new_password(STRONG_PASSWORD);
    view.set_confirm_password(STRONG_PASSWORD);
}

fn reset_with_password(password: &str, confirm: &str) -> LoginView {
    let mut view = reset_view();
    view.set_new_password(password);
    view.set_confirm_password(confirm);
    view
}

/// Fixture 24-word recovery key: the public BIP39 test vector (abandon × 23 +
/// art), not a credential. Scene and test fixtures only; it decrypts nothing
/// without a matching vault.
const FIXTURE_RECOVERY_KEY: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
