//! Auth card scenes for headless snapshots: email, verification-code and password
//! screens in their live, busy, failed and empty presentations.

use ente_feature_auth::{
    AuthError, AuthErrorKind, AuthState, EmailField, FlowPurpose, FormSnapshot, IdleResend, LoginView, ResendPhase,
    SecondFactorMethods, SecondFactorOptions, SignOutStart, SignedInSession,
};

use super::Scene;

fn totp_options() -> SecondFactorOptions {
    SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::TotpOnly,
    }
}

/// The auth scenes, appended to the gallery ones in [`super::spec`].
pub fn scenes() -> [Scene; 29] {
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
            // The state the app reaches after Forgot password on the password screen:
            // email progress kept, the secret cleared, the fixed Unsupported message.
            s.auth = LoginView::new(AuthState::Failed {
                error: AuthError::new(AuthErrorKind::Unsupported),
                return_to: Box::new(FormSnapshot::Password {
                    email: "user@example.com".into(),
                }),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-two-factor-unsupported", |s| {
            // A passkey-only account has no TOTP field; until passkey handoff (98b) it
            // keeps the existing not-available settlement on the originating form.
            s.auth = LoginView::new(AuthState::Failed {
                error: AuthError::new(AuthErrorKind::TwoFactorUnsupported),
                return_to: Box::new(FormSnapshot::Password {
                    email: "user@example.com".into(),
                }),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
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
    ]
}
