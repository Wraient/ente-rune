//! Auth card scenes for headless snapshots: the email and verification-code
//! screens in their live, busy and failed presentations (the password screen's
//! scenes land in PR C).

use ente_feature_auth::{
    AuthError, AuthErrorKind, AuthState, EmailField, FlowPurpose, FormSnapshot, IdleResend, LoginView, ResendPhase,
};

use super::{Root, Scene};

/// The auth scenes, appended to the gallery ones in [`super::spec`].
pub fn scenes() -> [Scene; 12] {
    [
        ("auth-email", |s| {
            s.root = Root::Auth;
            s.auth = LoginView::email("");
        }),
        ("auth-email-busy", |s| {
            s.root = Root::Auth;
            s.auth = LoginView::new(AuthState::Busy {
                attempt: 1,
                return_to: Box::new(FormSnapshot::Email(EmailField::unchecked("user@example.com".into()))),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-email-error", |s| {
            s.root = Root::Auth;
            s.auth = LoginView::new(AuthState::Failed {
                error: AuthError::new(AuthErrorKind::NotRegistered),
                return_to: Box::new(FormSnapshot::Email(EmailField::unchecked("user@example.com".into()))),
            });
            s.auth.email_edit_mut().replace_text("user@example.com");
        }),
        ("auth-code", |s| {
            s.root = Root::Auth;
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
            s.root = Root::Auth;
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
            s.root = Root::Auth;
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
            s.root = Root::Auth;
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
            s.root = Root::Auth;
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
            s.root = Root::Auth;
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
            s.root = Root::Auth;
            let mut view = LoginView::email("");
            let events = view.primary_events();
            let _ = view.dispatch_all(events);
            s.auth = view;
        }),
        ("auth-email-invalid", |s| {
            // Submitted malformed: `Enter a valid email` under the field.
            s.root = Root::Auth;
            let mut view = LoginView::email("not-an-email");
            let events = view.primary_events();
            let _ = view.dispatch_all(events);
            s.auth = view;
        }),
        ("auth-code-incomplete", |s| {
            // Submitted incomplete: the view-owned `Required` hint under the boxes.
            s.root = Root::Auth;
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
    ]
}
