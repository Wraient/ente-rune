# S3 auth flow design: login / sign-out UI

Status: machine, first-factor screens, interactive login wiring, TOTP second factor,
passkey second factor, account recovery, second-factor recovery and the post-recovery
password reset implemented (slices B1, 98a, 98b, 99 and #99 reset). Owner:
`features/ente-feature-auth`.
Reference rev: ente `82415ed` (`82415edd33928745d9b0ac1b2eccbe6755d7ee7d`,
matching `vendor/ente/VENDOR.md`), verified directly against the official
`web/`, `desktop/`, and `rust/` sources.

Scope: email entry → SRP password or email OTT verify → TOTP 2FA →
passkey (system-browser handoff + manual Check status + `ente://` deep link) →
account recovery (direct or via email OTT + 2FA) & 2FA recovery (TOTP + passkey) →
post-recovery password reset → resume-at-startup → sign-out. Out of S3 scope (links out
or deferred; §8): signup, plan picker, recovery-key generation, change password/email
outside the recovery reset, sessions list, delete-account, custom-server UI, and app lock.

## 1. Behaviour reference (official app)

### 1.1 Web login flow

| Step | Official source | Behaviour |
|---|---|---|
| Root router | `web/apps/photos/src/pages/index.tsx:47-109,140-197` | Calls `updateSessionFromElectronSafeStorageIfNeeded()`; `/gallery` when `haveMasterKeyInSession()` + `savedAuthToken()` exist; `/verify` when `savedPartialLocalUser()?.email` exists; preserves `?joinAlbum=`; `TappableContainer` opens `DevSettingsDialog` after 7 background taps outside `*.ente.com/.io/.sh` |
| Auth wiring | `web/apps/photos/src/auth-page-config.ts:6-15` | Binds `decryptBox`, `PhotosAuthShell`, `PasskeyVerificationPresentation`, and post-recovery-key destination `/plan` |
| Login form | `web/packages/accounts/components/LoginContents.tsx:51-118`, `web/packages/accounts/components/auth/LoginForm.tsx:13-80` | Calls `getSRPAttributes(email)` first: if missing or `isEmailMFAEnabled`, sends login OTT (`sendOTT(email, "login")`) and routes to `/verify`; otherwise saves `srpAttributes` without sending an OTT and routes directly to `/credentials`. Validates empty (`"Required"`) and email (`"Enter a valid email"`) on submit; errors `"Email not registered"` / `"Account setup incomplete. Create account to finish setup."` |
| Signup form (out of S3) | `web/packages/accounts/components/SignUpContents.tsx:65-189`, `web/packages/accounts/components/auth/SignUpForm.tsx:17-162` | Email, password + strength, confirm password, optional referral code, ToS checkbox (no Name field) |
| Email OTT verify | `web/packages/accounts/pages/verify.tsx:49-225`, `web/packages/accounts/components/auth/VerifyEmailForm.tsx:17-127` | 6-digit OTT, `/^\d{6}$/` auto-submits; `resend` transitions `"enable" -> "sending" -> "sent"` with a 3000ms cooldown (`verify.tsx:144-149`, `VerifyEmailForm.tsx:102-106` disables resend during sending/sent, though submit stays enabled in official UI — S3 intentionally keeps them mutually exclusive, `docs/parity/ledger.md`); `"Change email"` calls `logout` → `/`. Dispatches via `useSecondFactorChoiceIfNeeded` to passkey, `/two-factor/verify`, `/credentials`, or `/generate` (incomplete signup). `email_code_expired` shows field error `"Your verification code has expired"` without auto-resending |
| SRP password | `web/packages/accounts/pages/credentials.tsx:79-380`, `web/packages/accounts/components/auth/CredentialsForm.tsx:15-91`, `VerifyMasterPasswordForm.tsx:31-93`, `services/verify-master-password.ts:25-94` | SRP (`verifySRP`) + Argon2 KEK derivation (`deriveKey`) + `decryptBox(encryptedKey)`. Stashes KEK in sessionStorage across 2FA (`credentials.tsx:185-205,257,264`) so post-2FA `/credentials` unlocks without re-prompting; validates session on reauth (`checkSessionValidity`, `credentials.tsx:109-136`); `"Forgot password"` → `/recover`, `"Change email"` → `logout` |
| Second-factor choice | `web/packages/accounts/components/utils/second-factor-choice.ts:30-68`, `components/auth/SecondFactorChoiceDialog.tsx:14-53` | When both TOTP and passkey are enabled, prompts `"Two-factor"` (`"Confirm it’s you with the second factor you set up."`) with `"Login with TOTP"` / `"Login with passkey"` |
| TOTP 2FA | `web/packages/accounts/pages/two-factor/verify.tsx:24-82`, `web/packages/accounts/components/auth/TwoFactorForm.tsx:19-109` | 6-digit TOTP, `/^\d{6}$/` auto-submits, Verify button disabled until 6 digits (`TwoFactorForm.tsx:87`), `"Lost two-factor device"` → `/two-factor/recover`, `"Change email"` → `logout`; `session_expired` calls `logout()`. S3 98a matches the form but keeps the typed code on error for correction (#65; official `resetForm()` at `TwoFactorForm.tsx:36,39` is the bug tracked there), draws `"Lost two-factor device"` inert until #99, and treats `session_expired` as restart-only (`Failed` over an empty email, the `logout()` equivalent) |
| 2FA recovery | `web/packages/accounts/pages/two-factor/recover.tsx:32-141`, `web/packages/accounts/pages/passkeys/recover.tsx:1-5`, `components/auth/RecoveryForm.tsx:66-172` | `GET /users/two-factor/recover` (`totp` or `passkey`) + `POST /users/two-factor/remove` with 24-word/hex recovery key; routes to `/credentials` on success. `two_factor_recovery_not_configured` (400 on passkey) opens `"Contact support"` (`support@ente.com`) and goes back; `"No recovery key?"` opens `"Contact support"` |
| Account recovery | `web/packages/accounts/pages/recover.tsx:25-85`, `web/packages/accounts/components/auth/RecoveryForm.tsx:23-62` | If `!user.encryptedToken && !user.token` (SRP `Password(None)` path without OTT yet), sends OTT (`sendOTT`), stashes redirect `"/recover"`, and routes via `/verify` (and 2FA if enabled) first (`recover.tsx:42-47`). Once `AuthResponse`/`keyAttributes` exist, `recoverAccount` restores `masterKey` + `token` and routes to `/change-password?op=reset` (implemented, §3.6). `"No recovery key?"` opens `"Sorry"` dialog |
| Post-recovery password reset | `web/packages/accounts/pages/change-password.tsx:31,77-88`, `components/NewPasswordForm.tsx:56-126`, `components/auth/SetPasswordForm.tsx:18-108` | `/change-password?op=reset` renders `NewPasswordForm` with the `SetPasswordForm` presentation: title `Change password`, the `auth_password_recovery_warning` subtitle, `Password` / `Confirm password` (placeholders `Choose a strong password` / `Type it once more`), the zxcvbn strength message, `Change password` disabled while weak, and `Generating encryption keys...` under the button while the Argon2 update runs. Confirm empty shows `Required`, a mismatch `Passwords don't match`; any server failure lands on the confirm field (`generic_error`, or `password_generation_failed` for `insufficient_memory`). There is no back action in the reset presentation. Success routes to the gallery |
| Recovery-key generation + plan (out of S3) | `web/packages/accounts/pages/generate.tsx:39-145`, `RecoveryKeyForm.tsx:14-64`, `web/apps/photos/src/pages/plan.tsx:16-58` | Generate + confirm-saved 24-word key, then `/plan` |
| App lock (out of S3) | `web/apps/photos/src/components/app-lock/LockScreenContents.tsx:13-152`, `web/apps/photos/src/pages/_app.tsx:249-282` | Desktop PIN / OS biometric gate |

Layout and token numbers (from `AuthPageShell.tsx`, `PhotosAuthShell.tsx`,
`styles.ts`, `ScreenHeader.tsx`, `TextField.tsx`, `OTPField.tsx`, `Button.tsx`,
`TextLink.tsx`, `AuthDialog.tsx`, and `docs/reference/web-ui/README.md`):

- Window & card: desktop window `1170 × 710` (`desktop/src/main.ts:225`,
  `crates/ente-ui/src/tokens.rs:110`); `>=1024px` card is `1032 × min(780px, 100%)`
  (`1032 × 710` in the default window, `borderRadius: 24px`, `AuthPageShell.tsx:252-257`);
  `>=1600px` expands to `1240 × min(900px, 100%)` (`496px` brand + `744px` form,
  `AuthPageShell.tsx:258-272,323`); `<640px` mobile / `640–1023px` tablet stack
  (`AuthPageShell.tsx:274-324`, `styles.ts:83-85`). S3 targets `>=1024px` two-column first
  and single centered column below `1024px`.
- Brand panel: `440px` wide at `>=1024px`, padding `44px` (`AuthPageShell.tsx:268,365`),
  green `#08c225` (`color(display-p3 0.03137 0.76078 0.1451)` wide gamut; hover
  `#069d1e`, active `#057c18`, `PhotosAuthShell.tsx:13-26`), `42px/50px` weight `600`
  Outfit headline (`AuthPageShell.tsx:428-433`), `20px/28px` weight `500` subtitle
  (`lines 444-447`), `17px/24px` check bullets (`lines 461-483`), and
  `ente-login-ducky.riv` / `/images/auth-ducky.svg` clipped to `313 × 219px`
  (`PhotosAuthShell.tsx:28,59-78`, `AuthPageShell.tsx:491-497`).
- Form sheet: `592px` wide (`padding: 48px 96px`), `400px` content column (`420px` on
  `RecoveryForm`, `recover.tsx:81`, `two-factor/recover.tsx:133`), background `#252525`
  dark / `#fff` light (`styles.ts:28,60`), outer root `#0a0a0a` dark / `#f4f4f4` light
  (`AuthPageShell.tsx:214-215`).
- Typography: `ScreenTitle` Outfit `30px/38px` `600` (`ScreenHeader.tsx:30-34`),
  `ScreenSubtitle` Inter `16px/24px` `500` (`ScreenHeader.tsx:42-45`), inputs/buttons/
  links/dialog body `authBodyTypography` Inter `14px/20px` `500` (`TextLink` `600` or
  `500` when `regular`, `styles.ts:98-102`, `TextLink.tsx:34,42`), labels/errors/host
  `authMiniTypography` `12px/16px` `500` (`styles.ts:104-108`).
- Controls: `TextField` `52px` (`minHeight: 112px` 5-row textarea for recovery key),
  `br: 16px`, fill `#1a1a1a` dark / `#fff` light, stroke `#3e3e3e` dark / `#e0e0e0`
  light, error `#f63a3a`, caution `#f08a1e`, focus `#08c225` (`TextField.tsx:205-230`,
  `styles.ts:36-79`); `OTPField` 6 boxes with `8px` gap (`aspectRatio: 44/52`, `br: 16px`,
  Outfit `clamp(20px, 6.6cqi, 30px)` `600`, `OTPField.tsx:223-265`); `Button` `52px`
  `br: 20px` (`Button.tsx:66-87`); `AuthDialog` `456px` wide, `padding: 32px`, `br: 24px`
  (`AuthDialog.tsx:67-80`).
- Motion: `shellReveal 620ms`, `brandCopyReveal 520ms`, `illustrationReveal 500ms`
  (`840ms` desktop delay), `cameraSparkle 520ms` (`1400ms` delay), easing
  `cubic-bezier(0.22, 1, 0.36, 1)` (`AuthPageShell.tsx:106-143,249,503,536`). Rune
  approximates positions and transitions without copying web CSS keyframes.

### 1.2 Passkey: system-browser handoff (decision §8 Q2)

S3 supports passkey second factor **only** via the official desktop pattern: open the
system browser, return via `ente://app/passkeys/finish` deep link and/or manual
**"Check status"**. Do not build in-app WebAuthn (Rune has no WebAuthn API and the OS
credential UI lives in the browser).

Verified official desktop behaviour (`LoginComponents.tsx:74-158`,
`PasskeyVerificationForm.tsx:19-132`): the official Electron app does **not** run a
periodic background polling timer (`setInterval` / `setTimeout`). Its `"This page
updates on its own"` status relies on the `ente://app/passkeys/finish` deep link
(`desktop/src/main.ts:140-145`), paired with a manual `"Check status"` button that
transitions `waiting` → `checking` → `pending` (stalled) on HTTP `400`.

| Official source | Behaviour to match |
|---|---|
| `web/packages/accounts/services/passkey.ts:19-63` | Builds `<accountsUrl>/passkeys/verify?clientPackage=...&passkeySessionID=...&redirect=ente%3A%2F%2Fapp%2Fpasskeys%2Ffinish` (omits `recover` on desktop because the desktop waiting card shows its own `"Recover account"` link) and opens the system browser (`window.open` → `shell.openExternal`, `desktop/src/main.ts:276-301`) |
| `web/apps/photos/src/components/auth/PasskeyVerificationForm.tsx:29-132`, `web/packages/accounts/components/LoginComponents.tsx:74-158` | Status card with `Waiting` (`"Waiting for verification..."` / `"This page updates on its own"`, `"Check status"` primary, `"Open the browser window again"` secondary), `Checking` (button spinner, secondary/links disabled), and `Stalled` (entered when a manual check gets `400` pending: caution styling, `"Still waiting"` / `"The browser window may have been closed before you finished. Open it again to retry."`, `"Open the browser window again"` promoted to primary); footer `"Recover account"` (`/passkeys/recover`) and `"Change email"` (`logout`) |
| `desktop/src/main.ts:56-72,108,121-145`, `web/apps/photos/src/pages/_app.tsx:114-120`, `web/packages/accounts/pages/passkeys/finish.tsx:24-75` | `ente://app` protocol registration (`setAsDefaultProtocolClient("ente")`), `second-instance` / `open-url` forwarding to `passkeys/finish`, verifying `passkeySessionID` matches the inflight session |
| `web/apps/accounts/src/pages/passkeys/verify.tsx:27-469` | Browser WebAuthn ceremony; marks `passkeySessionID` verified server-side then redirects to `ente://app/passkeys/finish?...` |
| `vendor/ente/accounts/src/login.rs:112-143`, `vendor/ente/accounts/src/client.rs:521-543` | `passkey_url` + `poll_passkey` (`GET /users/two-factor/passkeys/get-token`: `400` → `Ok(None)`, `404`/`410` → `SecondFactorSessionExpired`, `200` → verified `AuthResponse`) |

Headless (implemented): `crates/ente-sync` builds the challenge URL with redirect
`ente://app/passkeys/finish` (matching `services/passkey.ts:25`,
`crates/ente-sync/src/auth_backend.rs:129-147`) and executes both manual checks and
deep-link returns through `LoginFlow::poll_passkey` (`auth_backend.rs:76-83`): pending
answers `PasskeyPending` (UI `Stalled`), verified advances login, expired settles
restart-only. The shell opens the browser (`Tx::open_url`), drains
`RetireAuth` fencing, and receives `ente://` links through Rune's `App::on_open_url`
with single-instance forwarding (`apps/desktop/src/wiring.rs`, `lib.rs`); OS scheme
registration itself is installer work. In unregistered `cargo run` dev runs, manual
`"Check status"` completes login cleanly via `poll_passkey`.

### 1.3 Desktop session, logout, and endpoint reference

| Official source | Behaviour to match |
|---|---|
| `desktop/src/main/services/store.ts:16-27`, `desktop/src/main/stores/safe-storage.ts:1-16`, `desktop/src/main/ipc.ts:148-155` | Master key in OS keychain (`safeStorage.encryptString/decryptString` base64 in `safeStorage.json`); `ente-rune` uses service `io.ente.rune` (`crates/ente-sync/src/session.rs:88`) |
| `web/packages/base/session-storage.ts:70-77` | `saveMasterKeyInSessionAndSafeStore` catches failed `safeStorage` save and keeps the key in memory (`CredentialStorage::MemoryOnly`, `session.rs:405-414`); S3 surfaces `Event::SessionStorage` and asks before enabling the plaintext fallback |
| `web/apps/photos/src/components/sidebar/Sidebar.tsx:193-206`, `web/packages/base/components/MiniDialog.tsx:184-210` | Sign-out confirmation modal (`maxWidth: 440px`, `br: 24px`, centered, warning artwork, horizontal `[Cancel]` + critical `[Logout]` buttons) |
| `web/apps/photos/src/services/logout.ts:23-160`, `web/packages/accounts/services/logout.ts:12-49`, `web/packages/accounts/services/user.ts:186-203`, `desktop/src/main/services/logout.ts:10-39`, `desktop/src/main/ipc.ts:350-352` | Stop workers/exports/watchers, best-effort `POST /users/logout` (ignoring 401/network failures), clear session/local/IDB/cache/`safeStorage`, reload to `/`. S3 equivalent: durable tombstone → best-effort revoke → clear replica + cache + credentials (§3.5) |

Endpoint switching: the login form has no visible server picker (`LoginForm.tsx:13-80`).
Official Photos hides `DevSettingsDialog` behind 7 background taps on landing/login when
not on `*.ente.com/.io/.sh` (`index.tsx:140-197`, `DevSettingsDialog.tsx:21-106`,
`DevSettings.tsx:43-255`, `origins.ts:4-36`); Preferences `Custom domains`
(`Preferences.tsx:207-211,502-660`, `use-public-link-url.ts:27-30`) configures custom
public album link domains (`my.ente.com` CNAME), **not** the API server endpoint.
Per §8 Q3, S3 fixes the endpoint from `Config::endpoint` (note: `Config::standard()`
defaults to `https://api.ente.io` at `crates/ente-sync/src/lib.rs:44` while upstream
`PRODUCTION_API_ORIGIN` / `origins.ts:5` is `https://api.ente.com` at
`vendor/ente/core/src/urls.rs:1`; `AccountsClientConfig::with_origin` passes it in, and
every vault record is per-endpoint scoped at `session.rs:87-103,251-255,346-351`).

## 2. Headless side (already exists + deltas; item 2 landed separately in merged PR #27, the rest move to the wiring PR)

Engine API: `crates/ente-sync/src/lib.rs:53-132` (`Command`, `Event`,
`CredentialStorage`); runner: `crates/ente-sync/src/runner.rs`; vault:
`crates/ente-sync/src/session.rs`; UI-facing shim: `crates/ente-sync/src/auth.rs`.

Already implemented invariants:
- `Engine::start` returns immediately; resume arrives via `Event::AuthChanged`
  (`lib.rs:246`, `runner.rs:180-223`). At most one engine owns a data dir
  (`AlreadyRunning`, `lib.rs:366-393`).
- Resume never flashes the login screen: UI starts in `Booting` (§3) and leaves only
  on the first `AuthChanged` (`SignedIn { resumed: true }` → gallery, `SignedOut` →
  email). A `signed-out-*` tombstone blocks resume and finishes interrupted cleanup first
  (`runner.rs:85-90,180-188`; review-checklist 3).
- `Vault::load` fails closed: corrupt counter → error (`session.rs:126-130`); unreadable
  keyring with no usable fallback → error (`session.rs:293-306`); endpoint mismatch →
  skipped (`session.rs:159-162`). Save ordering uses epoch + generation (`session.rs:22-51`;
  review-checklist 2).
- Logout (`runner.rs:518-592`): `mark_signed_out` writes durable tombstone first;
  `POST /users/logout` runs best-effort; `finish_sign_out` clears replica, cache, and
  credentials and unmarks tombstone only if `keyring_available()`. Failure →
  `AuthState::SignOutFailed`; `Logout` retries (`auth.rs:16-19,59-60`). A refused
  `EngineHandle::send(Command::Logout)` starts nothing and reaches `SignOutNotAdmitted`,
  where the still-valid session can be kept; a refused retry after a failure stays in
  `SignOutFailed`.
- Secrets on `Command` use `Zeroizing<String>` (`lib.rs:58-60`); `AccountSecrets`,
  `AuthenticatedAccount`, `AuthResponse`, and 2FA/recovery request structs redact in
  `Debug` (`vendor/ente/accounts/src/types.rs:70-97`,
  `vendor/ente/accounts/src/models.rs:76-99,134-142,309-316,346-354,394-402`).

Engine changes (the original plan below is kept for history; the landed contract is
`docs/design/auth-execution.md` and §2.2):
1. **Attempt correlation** landed in #32 as the tagged `Command::Auth` / `AuthResult`
   envelope. `AuthChanged` stays untagged (resume, login complete, sign-out); there is no
   `attempt`/`code` field on it, and no trailing `AuthChanged(previous)` or pre-emptive
   `AuthChanged(Busy)`.
2. **`Event::SessionStorage` ordering & resume** (implemented in merged [PR #27](https://github.com/Wraient/ente-rune/pull/27)):
   Login emits `AuthChanged(SignedIn)` before `SessionStorage`. `Vault::load_with_backend`
   reports the durable backend so resume emits the same ordered pair. Storage reports
   replace older queued storage reports, avoiding loss under capacity pressure.
   `finish_login` is the production emitter tested through a fixture runner without a network;
   `resume_reports_storage_after_sign_in` exercises resume with a fixture vault.
   Pre-`SignedIn` UI states explicitly ignore out-of-order storage reports (§3.1.1).
3. **Recovery + Passkey + Resend commands** — `PollPasskey` and the `ente://` redirect
   landed in #32 by keeping the vendored `LoginFlow` and its recorded snapshot patch
   (`VENDOR.md`), not by a second runner over `ente_accounts` pub APIs. `Resend` is
   implemented, as are account recovery and second-factor recovery (#99); tagged logout
   still returns `Unsupported` and remains a later slice (#28).

### 2.1 `LoginFlow` + `lifecycle` → UI machine map (`AGENTS.md` "Upstream machines")

Upstream: `vendor/ente/accounts/src/login.rs:13-231` and
`vendor/ente/accounts/src/lifecycle.rs:227-251`.

| Upstream / official flow | UI machine transition (§3) | Notes |
|---|---|---|
| `LoginFlow::prepare` / `LoginContents.tsx:53-57` (no SRP attrs or `isEmailMFAEnabled`) → `EmailCode` | `Email --SubmitEmail--> Busy --EngineAuthChanged(EmailCode)--> EmailCode` | Sends OTT (`send_otp("login")`, `login.rs:37-64`) |
| `LoginFlow::prepare` / `LoginContents.tsx:58-62` (SRP attrs, no email MFA) → `Password` | `Email --SubmitEmail--> Busy --EngineAuthChanged(Password)--> Password` | No OTT sent |
| `verify_email` (`login.rs:88-103,152-167`) → `Password` or `SecondFactor` | `EmailCode --SubmitCode--> Busy --EngineAuthChanged(Password or SecondFactor)--> ...` | Holds `AuthResponse` when `Password` is reached here |
| `login_with_srp` (`State::Password(None)`, `login.rs:81-85`) → `SecondFactor` or `Complete` | `Password --SubmitPassword--> Busy --EngineAuthChanged(SecondFactor or SignedIn)--> ...` | Retains KEK across 2FA; `IncorrectPassword` (`error.rs:23`) |
| `unlock` (`State::Password(Some(resp))`, `login.rs:70-80`) + `setup_srp` | `Password --SubmitPassword--> Busy --EngineAuthChanged(SignedIn)--> SignedIn` | Enrols SRP with `log::warn` on failure (`login.rs:75-77`) |
| `resend_code` (`login.rs:105-110`, `verify.tsx:144-149`) | `EmailCode --ResendCode--> EmailCode(Sending) --EngineResendSent--> EmailCode(Cooldown 3s)` | `EngineError` stays in `EmailCode(Failed)` |
| `SecondFactor { totp, passkey }` (`login.rs:152-158`, `models.rs:101-116`) | `TotpOnly` / `Both` → `SecondFactor`; `PasskeyOnly` → `PasskeyWaiting` (`OpenBrowser`) | Matches `verify.tsx:107`, `credentials.tsx:261`, `SecondFactorChoiceDialog.tsx` |
| `verify_totp` (`login.rs:91-97`) → `Complete` | `SecondFactor --SubmitCode--> Busy --EngineAuthChanged(SignedIn)--> SignedIn` | `IncorrectTotp` (`error.rs:77`) |
| `passkey_url` + `poll_passkey` + deep link (`login.rs:112-143`, `PasskeyVerificationForm.tsx`) | `SecondFactor --OpenPasskey--> PasskeyWaiting --CheckPasskeyStatus--> Checking --EnginePasskeyPending / SignedIn--> Stalled / SignedIn`; `PasskeyDeepLinkArrived` → `Busy` → `SignedIn` | No 2s background polling timer (§1.2) |
| Account recovery (`recover.tsx:42-78`, `login::recover_account`, `login.rs:208-231`) | `Password --RecoverAccount--> Busy`: if `AuthResponse` already held (`Password(Some)`), → `Recovery(Account)`; if `Password(None)` (SRP), sends login OTT → `EmailCode(AccountRecovery)` → (optional 2FA) → `Recovery(Account)` → `Busy` → `SignedIn` | Solves missing `AuthResponse` on SRP path |
| 2FA recovery (`two-factor/recover.tsx:66-140`, `passkeys/recover.tsx`, `lifecycle::recover_two_factor`, `lifecycle.rs:227-251`) | `SecondFactor` / `PasskeyWaiting` `--RecoverTwoFactor(Totp or Passkey)--> Busy --EngineTwoFactorRecoveryReady--> Recovery(TwoFactor) --SubmitRecovery--> Busy` → `SignedIn` (if KEK held), `Recovery(Account)` (if in `AccountRecovery` flow), or `Password` (if came via `EmailCode`) | The engine retains the original challenge beside the envelope, so `Back` (`recover.tsx:81`) can still complete it; `TwoFactorRecoveryNotConfigured` shows its contact copy over the second-factor form |
| `Complete(account)` → `vault.save` (`runner.rs:315-346`) | `Busy --EngineAuthChanged(SignedIn)--> SignedIn`; save fail → `Failed(SaveFailed, Email)` | Save failure never resumes a partial session |

Deliberate UI additions over `LoginFlow`: `Booting` (anti-flash resume), `Email` entry
with validation, `EmailCode` 3s resend phase, `RecoveryHelp` ("No recovery key?"
dialog), `SigningOutConfirm` / `SigningOutInProgress` / `SignOutNotAdmitted` /
`SignOutFailed`, and monotonic
`Attempt` correlation (review-checklist 8).

### 2.2 App wiring (slice 1: login end to end)

Landed in `apps/desktop` with small `ente-sync` and feature additions; passkey
UI landed in 98b, account recovery and second-factor recovery in #99, and tagged
logout remains a later slice.

- **Boot (`apps/desktop/src/boot.rs`).** `BootState::{Starting, FirstFrame, Launching,
  Resuming(Engine), Ready(Engine), Failed(Engine), Unavailable, Fixture}` and a total
  `step(&mut BootState, BootEvent) -> Vec<BootEffect>`. `Starting` waits for Rune's
  presented-frame read (`Tx::read_presented("auth-splash")`), not a poll count: Rune can
  run a same-frame `request_poll` before anything is presented. A hidden window never
  presents a frame, so it launches on its first poll instead (Electron keeps syncing while
  hidden, `desktop/src/main.ts:178-186` @82415edd). The launch itself runs on a named
  worker (`EngineConfig::resolve` + `Engine::start`), never in `init`, `setup` or a
  view/input/frame callback. A failed start is terminal in the auth machine
  (`BootFailed`) and renders a real error screen with **Try again** (`RestartEngine`); a
  second instance keeps the distinct `AlreadyRunning` copy (the official desktop focuses
  the first instance instead, `desktop/src/main.ts:42-46,62-66`). `RestartEngine` joins
  the dead handle before a replacement takes the profile lock. `SignedOut`/`SignedIn` are
  not duplicated: the auth machine owns them and `State::root()` derives gallery-vs-auth
  from `AuthState::SignedIn`.
- **One engine, split handle (`crates/ente-sync`).** `Engine` owns the worker; the
  cloneable `EngineHandle` exposes `send`, `drain_events` and `worker_generation`. The
  shell owns the engine and links its handle into the gallery once, so auth and media
  share one runtime and one queue. Scenes/`--fixture`/headless runs use
  `EngineState::Off` and never open a profile.
- **Resume.** The engine's startup `AuthChanged(SignedIn { resumed: true })` maps to the
  feature's untagged `EngineAuthChanged`; `SessionStorage` follows (PR #27). A resume error
  only logs and lands on a clean login (official `web/packages/base/session-storage.ts:84-88`
  shows no failure UI either), and a dead worker into `BootFailed`.
- **Effects (`features/ente-feature-auth/src/effects.rs`, `request.rs`).** Input
  callbacks never touch the engine. `run_effects` moves each consumed secret out of its
  zeroizing buffer (password from the secure `TextEdit`, OTP from `Secret`) into the
  zeroizing `AuthCommand`, then queues an `AuthRequest`; the following `ClearSecrets`
  wipes the now-empty buffer. The app drains the queue each poll and sends
  `Command::Auth` with `AuthTicket { generation: engine.worker_generation(), attempt }`
  and an absolute 45-second deadline (the passkey poll uses its own 45-second constant),
  `RetireAuth`, or the legacy untagged `Command::Logout`. A refused enqueue is answered
  as the attempt's terminal retryable error.
- **Answers (`features/ente-feature-auth/src/link.rs`).** `AuthResult { ticket, outcome }`
  maps to the feature's attempt-carrying events; a `Challenge` rebuilds its email/purpose
  from the waiting form. Typed `Failed { kind }` outcomes keep the upstream
  error classification (the message is logged only); `Unsupported` is the terminal,
  non-retryable `AuthErrorKind::Unsupported`; `Refused` settles the attempt (`Superseded`
  is restart-only `SessionExpired`). Untagged `AuthChanged`/`SessionStorage` map to the
  existing lifecycle events; `Event::Error { operation: Engine }` is `EngineFatal` (plus
  `BootEvent::WorkerLost`). One pump feeds the same event to the gallery, which ignores
  auth answers.
- **Timer and idle.** The 3-second resend cooldown is one one-shot wake correlated by
  its arming attempt; it disarms on every exit. After sign-in and a quiet sync the app
  requests no frames; the only remaining wake is the calendar's next local midnight.
- **Second factor (slice 98a) and the rest of the auth surface.** TOTP works end to
  end: a `SecondFactor` challenge with `totp` enters the two-factor screen, and its
  `AuthCommand::Code` goes through the vendored `LoginFlow` → `verify_totp`
  (`vendor/ente/accounts/src/login.rs:107-122`, `client.rs:419-440`). A wrong code
  returns to the screen with "Incorrect code" and the typed code kept in its zeroizing
  buffer for correction (#65); `session_expired` settles as the restart-only
  `Failed` over an empty email, the equivalent of the official `logout()`. A 429
  (`TOTP_RATE_LIMITED`) keeps the 2FA session and shows the official `generic_error`
  `"Something went wrong"` with the form retryable, not the restart-only copy
  (`TwoFactorForm.tsx:37-45`, `verify.tsx:55-61`); `Enter` below six digits shows the
  inline `"Required"` (`TwoFactorForm.tsx:28-32`). A passkey-only challenge
  auto-enters `PasskeyWaiting` and opens the system browser (98b); a `Both`
  challenge shows the TOTP form with a `Login with passkey` secondary button
  instead of the official choice dialog
  (`components/auth/SecondFactorChoiceDialog.tsx:14-53`, driven by
  `components/utils/second-factor-choice.ts:30-68`: title `"Two-factor"`,
  `"Confirm it’s you with the second factor you set up."`, `"Login with TOTP"` /
  `"Login with passkey"`) — an intentional difference recorded in
  `docs/parity/ledger.md` (both factors remain one press apart, no modal first).
  `Lost two-factor device` opens second-factor recovery (`TwoFactorForm.tsx:93-99`
  → `/two-factor/recover`); `RecoverTwoFactor(Totp)` fetches the recovery envelope
  for the TOTP session, the key form decrypts it locally, and removal continues at
  the password step or signs in with a held KEK. Tagged logout remains a later
  slice (#28).
- **Logout (slice B2).** The signed-in navigation rail exposes the official red **Logout**
  row; it opens a centered confirmation dialog (`"Are you sure you want to logout?"`,
  Cancel / Logout). Confirming enters a non-cancelable `"Logging out…"` dialog and sends
  the legacy untagged `Command::Logout` to the engine thread. The engine writes the
  durable fence first, revokes best-effort, then clears replica, cache (including viewer
  plaintext) and the keyring session; only `AuthChanged(SignedOut)` returns the app to
  the login screen. A partial wipe or failed fence lands on a retryable failure dialog;
  the boot fence's `SignOutFailed` reaches the same dialog. Tagged logout and
  tombstone-side reporting remain under #28. The dialog replaces the gallery rather than
  overlaying it; both are modal and block interaction until the engine answers
  (`docs/parity/ledger.md`).

## 3. UI state machine (normative)

Lives in `features/ente-feature-auth` (depends on `ente-sync`, `ente-ui`; never on
another feature). `AGENTS.md` shape:

```rust
pub fn step(state: &mut AuthState, event: AuthEvent) -> Vec<AuthEffect>
```

`step` is pure: it never performs I/O, timers, redraws, or focus moves; the app shell
executes the returned `AuthEffect`s. No `bool`/`Option`-encoded modes (review-checklist 7).
Every async completion carries the `Attempt` it answers; stale completions (`attempt !=
expected`) change nothing (review-checklist 8). Cancellation by user navigation is not an
error and consumes no retry (review-checklist 9).

```rust
pub type Attempt = u64; // 1, 2, 3…; 0 is never issued
pub const PASSKEY_POLL_DEADLINE_SECS: u64 = 45;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailValidity { Unchecked, Empty, Invalid }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmailField { pub text: String, pub validity: EmailValidity }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowPurpose { Login, AccountRecovery }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResendPhase {
    Ready,
    Sending { attempt: Attempt },
    Cooldown { timer: Attempt }, // timer = SendResend attempt that armed this 3s window
    Failed(AuthErrorKind),
}

/// Resend status storable in `FormSnapshot`: `Sending` cannot coexist with `Busy`/`Failed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleResend {
    Ready,
    Cooldown { timer: Attempt },
    Failed(AuthErrorKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TwoFactorKind { Totp, Passkey }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryKind { Account, TwoFactor(TwoFactorKind) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecondFactorMethods {
    TotpOnly,
    PasskeyOnly { url: PasskeyUrl }, // zeroizing, Debug-redacted (ente_sync::auth)
    Both { passkey_url: PasskeyUrl },
} // invalid (totp=false, passkey=None) is unrepresentable

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecondFactorOptions {
    pub email: String,
    pub purpose: FlowPurpose,
    pub factors: SecondFactorMethods,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasskeyPhase {
    Waiting,
    /// Single active poll (`attempt`); `deep_link_queued` defers deep-link completion until it resolves.
    Checking { attempt: Attempt, deep_link_queued: bool },
    Stalled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasskeyIdlePhase { Waiting, Stalled }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryOrigin {
    Email(EmailField),
    Password { email: String },
    SecondFactor(SecondFactorOptions),
    PasskeyWaiting { prior: SecondFactorOptions, phase: PasskeyIdlePhase },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormSnapshot {
    Email(EmailField),
    EmailCode { email: String, purpose: FlowPurpose, resend: IdleResend, wrong: u32 },
    Password { email: String },
    SecondFactor(SecondFactorOptions),
    PasskeyWaiting { prior: SecondFactorOptions, phase: PasskeyPhase },
    Recovery { email: String, kind: RecoveryKind, origin: RecoveryOrigin },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignedInSession {
    pub user_id: i64,
    pub resumed: bool,
    pub storage: Option<ente_sync::CredentialStorage>, // None = awaiting SessionStorage
}

/// What an in-flight logout may return to if the engine refuses its command.
pub enum SignOutStart {
    First(SignedInSession), // nothing was admitted yet; Cancel is safe
    Retry,                  // an earlier admitted attempt may have cleaned; no Cancel
}

pub enum AuthState {
    /// Startup before engine resume answers; renders splash only (anti-flash).
    Booting,
    Email(EmailField),
    EmailCode { email: String, purpose: FlowPurpose, resend: ResendPhase, wrong: u32 },
    Password { email: String },
    SecondFactor(SecondFactorOptions),
    PasskeyWaiting { prior: SecondFactorOptions, phase: PasskeyPhase },
    Recovery { email: String, kind: RecoveryKind, origin: RecoveryOrigin },
    RecoveryHelp { kind: RecoveryKind, return_to: Box<FormSnapshot> },
    /// Submit in flight; holds `FormSnapshot` so chains stay <= 2 hops and never nest Busy.
    Busy { attempt: Attempt, return_to: Box<FormSnapshot> },
    /// Failure screen/banner. `Back` / `Retry` honour `error.is_retryable()`.
    Failed { error: AuthError, return_to: Box<FormSnapshot> },
    SignedIn(SignedInSession),
    /// Sign-out confirmation modal; keeps full `SignedInSession` for lossless Cancel.
    SigningOutConfirm(SignedInSession),
    /// Non-cancelable logout progress after user confirmed. `SignOutStart::First` keeps
    /// the session so a refused enqueue can return to it; `Retry` cannot.
    SigningOutInProgress(SignOutStart),
    /// The engine refused the first logout command: nothing ran, so the session is still
    /// valid and the user may keep it or try again.
    SignOutNotAdmitted(SignedInSession),
    /// Logout hit an error after starting; retry re-sends `Command::Logout`. No Cancel.
    SignOutFailed,
    /// Fatal engine failure at boot (vault/replica open made the engine worker exit, so
    /// no engine command can run). Terminal: the only action restarts the engine, never
    /// `Retry`. PR-1 addition (see §3.1 `BootFailed` rows and §7 status).
    BootFailed { error: AuthError },
}
```

Secrets never enter `AuthEvent`, `AuthState`, or `AuthEffect`:

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineAuthState {
    SignedOut,
    EmailCode { email: String, purpose: FlowPurpose },
    Password { email: String },
    SecondFactor(SecondFactorOptions),
    AccountRecoveryReady { email: String },
    SignedIn { user_id: i64, resumed: bool },
    SignOutFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthEvent {
    EngineAuthChanged { attempt: Option<Attempt>, state: EngineAuthState },
    EngineResendSent { attempt: Attempt },
    EnginePasskeyPending { attempt: Attempt },
    EngineTwoFactorRecoveryReady { attempt: Attempt, kind: TwoFactorKind },
    EngineError { attempt: Option<Attempt>, error: AuthError },
    SessionStorage(ente_sync::CredentialStorage),
    EditEmail(String),
    SubmitEmail,
    SubmitCode { is_six_digits: bool },     // code stays in shell Zeroizing buffer
    SubmitPassword { non_empty: bool },     // password stays in shell Zeroizing buffer
    ResendCode,
    ResendTick { timer: Attempt },          // 3s cooldown timer fired for arming attempt
    OpenPasskey,
    CheckPasskeyStatus,                     // manual "Check status" button
    PasskeyPollExpired { attempt: Attempt }, // absolute deadline fired
    // OS browser handoff, not an engine answer: no attempt by design (see §3.1).
    PasskeyDeepLinkArrived,                 // payload stays in shell Zeroizing buffer
    RecoverAccount,                         // "Forgot password" on Password
    RecoverTwoFactor(TwoFactorKind),        // "Lost two-factor device" / "Recover account"
    SubmitRecovery { non_empty: bool },     // mnemonic/hex stays in shell Zeroizing buffer
    ShowNoRecoveryKeyHelp,
    DismissHelp,
    Back,
    Retry,
    Restart,
    RequestSignOut,
    ConfirmSignOut,
    CancelSignOut,
    LogoutNotAdmitted, // `EngineHandle::send(Command::Logout)` was refused
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthEffect {
    SendLoginStart { attempt: Attempt, email: String },
    SendPassword { attempt: Attempt },      // shell reads Zeroizing password buffer
    SendCode { attempt: Attempt },          // shell reads Zeroizing code buffer
    SendResend { attempt: Attempt },
    SendPollPasskey { attempt: Attempt, deadline_secs: u64 },
    RetirePasskeyPoll { attempt: Attempt },
    SendPasskeyDeepLink { attempt: Attempt }, // shell reads Zeroizing deep-link buffer
    SendStartAccountRecovery { attempt: Attempt },
    SendStartTwoFactorRecovery { attempt: Attempt, kind: TwoFactorKind },
    SendRecovery { attempt: Attempt, kind: RecoveryKind }, // shell reads Zeroizing mnemonic
    SendLogout,
    OpenBrowser { url: PasskeyUrl }, // zeroizing, Debug-redacted
    ArmResendCooldown { timer: Attempt, secs: u64 },
    DisarmResendCooldown,
    /// Fatal boot failure: the shell drops the dead engine worker and starts a new one,
    /// which replays resume into `Booting`. Only ever emitted with `BootFailed --Restart--> Booting`.
    /// PR-1 addition (see §3.1 and §7 status).
    RestartEngine,
    Redraw,
    Focus(Field),
    DropDeepLink,                           // discard only the OS handoff payload
    ClearSecrets,                           // zeroize + clear password/code/mnemonic/deeplink buffers
}
```

Secret handoff rule (review-checklist 6 & 25): password, OTT/TOTP, recovery key, and
passkey deep-link response live in shell-owned `Zeroizing<String>` buffers, never in
`AuthEvent` / `AuthState` / `AuthEffect` (`Submit*` carries only shape booleans).
Every `Send*` effect that consumes a secret is immediately followed by `ClearSecrets` in
the same `step` return (`Vec<AuthEffect>`), so the shell feeds `Command` from the
buffer and immediately zeroizes it before waiting on the network. The one deliberate
exception is the TOTP submit (`SecondFactor --SubmitCode--> Busy`): it copies the code
into the zeroizing `AuthCommand` and keeps the view buffer for correction (#65); that
buffer is zeroized on any exit from the second-factor stage (success, non-retryable
error, `Back`, `Restart`). (Other exception: when
`PasskeyDeepLinkArrived` queues during `PasskeyWaiting(Checking)`, the latest deep-link
payload stays in its shell `Zeroizing` buffer until the in-flight poll completes — cleared
immediately on `SignedIn`/non-retryable error/exit, or consumed by the follow-up
`SendPasskeyDeepLink` + `ClearSecrets`.) Outside the UI machine (e.g., `Command` or test
harnesses), secrets must use a redacting, zeroizing wrapper (`Zeroizing<String>` / `Debug`
printing `"[REDACTED]"`), never a plain `String` in a `Debug` enum.

### 3.1 Transitions

Every transition that sends a new server command allocates `a = next_attempt()`
(`> 0`). Leaving the email-code stage (leaving `EmailCode` via `Back`/`Restart`/non-retryable
resend error, leaving `Busy { return_to: EmailCode }` for another screen, or leaving
`Failed { return_to: EmailCode }` to `Email`) always emits `DisarmResendCooldown`;
submitting a 6-digit code and retrying a retryable code error preserve live `ResendPhase`.
`Focus(...)` targets the destination form's primary field (`EmailCode`/`SecondFactor` →
`Code`, `Password` → `Password`, `Recovery` → `RecoveryKey`, `Email` → `Email`); arrivals
on `SignedIn` and the auto-entered `PasskeyWaiting` screen carry no `Focus`.
An `EngineError` whose kind is boot-fatal (`EngineFatal`, or `AlreadyRunning` when another
instance owns the profile) moves every state except `BootFailed` to `BootFailed` whatever its
attempt (first row below); all other rows spell out the
non-fatal behavior.
`PasskeyDeepLinkArrived` deliberately carries no attempt: it is an OS browser handoff,
not an answer to a machine command, and the engine verifies the passkey challenge
binding server-side (`passkeys/finish`; the runner's poll path), so a stale link from
an earlier challenge surfaces as an `EngineError` and fails closed into `Failed`
instead of signing the wrong session in.

Every transition leaving `Checking(a)` prepends `RetirePasskeyPoll { attempt: a }`
to the listed effects, including normal answers, fatal errors, resume and deadline expiry.
Retirement runs before secret clearing, new commands or browser navigation (execution contract below).

| From | Event | To | Effects |
|---|---|---|---|
| `Booting` | `EngineAuthChanged { attempt: None, state: SignedIn { user_id, resumed: true } }` | `SignedIn(SignedInSession { user_id, resumed: true, storage: None })` | `Redraw` |
| `Booting` | `EngineAuthChanged { attempt: None, state: SignedOut }` | `Email(empty)` | `Redraw`, `Focus(Email)` |
| `Booting` | `EngineAuthChanged { attempt: None, state: SignOutFailed }` | `SignOutFailed` | `Redraw` |
| any state except `BootFailed` | `EngineError { error }` where `error.is_boot_fatal()` (`EngineFatal` or `AlreadyRunning`, any `attempt`) | `BootFailed { error }` | `DisarmResendCooldown`, `ClearSecrets`, `Redraw` |
| `Booting` | `EngineError { attempt: None, error }` (any other kind) | `Failed { error, return_to: Email(empty) }` | `Redraw` |
| `Email(f)` | `EditEmail(t)` | `Email(EmailField { text: t, validity: Unchecked })` | `Redraw` |
| `Email(f)` | `SubmitEmail` (`f.text` valid) | `Busy { attempt: a, return_to: Email(valid) }` | `SendLoginStart { attempt: a, email }`, `ClearSecrets`, `Redraw` |
| `Email(f)` | `SubmitEmail` (empty or invalid) | `Email(EmailField { text, validity: Empty or Invalid })` | `Redraw`, `Focus(Email)` |
| `Email(_)` | `Restart` | `Email(empty)` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `EmailCode { email, purpose, resend, wrong }` (`resend` is `Ready` / `Cooldown` / `Failed`) | `SubmitCode { is_six_digits: true }` | `Busy { attempt: a, return_to: EmailCode { email, purpose, resend: idle, wrong } }` (mutually exclusive with `Sending`; preserves `Cooldown { timer }`) | `SendCode { attempt: a }`, `ClearSecrets`, `Redraw` |
| `EmailCode` (`resend` != `Sending`) | `SubmitCode { is_six_digits: false }` | unchanged (+ inline `"Required"` hint) | `Redraw` |
| `EmailCode { resend: Ready or Failed(_), .. }` | `ResendCode` | `EmailCode { resend: Sending { attempt: a }, .. }` | `SendResend { attempt: a }`, `Redraw` |
| `EmailCode { resend: Sending { attempt: e }, .. }` | `EngineResendSent { attempt: a }` (`a == e`) | `EmailCode { resend: Cooldown { timer: e }, .. }` | `ArmResendCooldown { timer: e, secs: 3 }`, `Redraw` |
| `EmailCode { resend: Sending { attempt: e }, .. }` | `EngineError { attempt: Some(a), error }` (`a == e`) | if `!error.is_retryable()`: `Failed { error, return_to: Email(empty) }` + `ClearSecrets` + `DisarmResendCooldown`; else `EmailCode { resend: Failed(error.kind), .. }` | `Redraw` |
| `EmailCode { resend: Cooldown { timer }, .. }` | `ResendTick { timer: t }` (`t == timer`) | `EmailCode { resend: Ready, .. }` (`t != timer` ignored) | `Redraw` |
| `EmailCode { email, .. }` | `Back` | `Email(EmailField { text: email, validity: Unchecked })` | `ClearSecrets`, `DisarmResendCooldown`, `Redraw`, `Focus(Email)` |
| `EmailCode` | `Restart` | `Email(empty)` | `ClearSecrets`, `DisarmResendCooldown`, `Redraw`, `Focus(Email)` |
| `Password { email }` | `SubmitPassword { non_empty: true }` | `Busy { attempt: a, return_to: Password { email } }` | `SendPassword { attempt: a }`, `ClearSecrets`, `Redraw` |
| `Password` | `SubmitPassword { non_empty: false }` | unchanged (+ inline `"Required"` hint) | `Redraw` |
| `Password { email }` | `RecoverAccount` | `Busy { attempt: a, return_to: Password { email } }` | `SendStartAccountRecovery { attempt: a }`, `ClearSecrets`, `Redraw` |
| `Password { email }` | `Back` | `Email(EmailField { text: email, validity: Unchecked })` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `Password` | `Restart` | `Email(empty)` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `SecondFactor(opts)` | `SubmitCode { is_six_digits: true }` (when `TotpOnly` or `Both`) | `Busy { attempt: a, return_to: SecondFactor(opts) }` | `SendCode { attempt: a }`, `Redraw` — deliberately no `ClearSecrets`: the TOTP screen keeps its zeroizing code for correction (#65) |
| `SecondFactor(opts)` | `SubmitCode { is_six_digits: false }` (when `opts.factors.accepts_code()`) | unchanged (+ inline `"Required"` hint) | `Redraw` |
| `SecondFactor(PasskeyOnly)` | `SubmitCode` / `RecoverTwoFactor(disabled)` | unchanged (stale event) | none |
| `SecondFactor(opts)` | `OpenPasskey` (when `PasskeyOnly { url }` or `Both { passkey_url }`) | `PasskeyWaiting { prior: opts, phase: Waiting }` | `OpenBrowser { url }`, `ClearSecrets`, `Redraw` |
| `SecondFactor(opts)` | `RecoverTwoFactor(kind)` (valid for `opts.factors`) | `Busy { attempt: a, return_to: SecondFactor(opts) }` | `SendStartTwoFactorRecovery { attempt: a, kind }`, `ClearSecrets`, `Redraw` |
| `SecondFactor(opts)` | `Back` | `Email(EmailField { text: opts.email, validity: Unchecked })` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `SecondFactor` | `Restart` | `Email(empty)` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `PasskeyWaiting { prior, phase: Waiting or Stalled }` | `OpenPasskey` | `PasskeyWaiting { prior, phase: Waiting }` | `OpenBrowser { url }`, `Redraw` |
| `PasskeyWaiting { prior, phase: Waiting or Stalled }` | `CheckPasskeyStatus` | `PasskeyWaiting { prior, phase: Checking { attempt: a, deep_link_queued: false } }` | `SendPollPasskey { attempt: a, deadline_secs: PASSKEY_POLL_DEADLINE_SECS }`, `Redraw` |
| `PasskeyWaiting { prior, phase: Checking { attempt: a, deep_link_queued: false } }` | `PasskeyPollExpired { attempt: a }` | `PasskeyWaiting { prior, phase: Stalled }` | `Redraw` (after retirement prefix; no payload to drop) |
| `PasskeyWaiting { prior, phase: Checking { attempt: a, deep_link_queued: true } }` | `PasskeyPollExpired { attempt: a }` | `Busy { attempt: a2, return_to: PasskeyWaiting { prior, phase: Waiting } }` | `SendPasskeyDeepLink { attempt: a2 }`, `ClearSecrets`, `Redraw` (after retirement prefix) |
| `PasskeyWaiting { prior, phase: Waiting or Stalled }` | `PasskeyDeepLinkArrived` | `Busy { attempt: a, return_to: PasskeyWaiting { prior, phase: original idle phase } }` | `SendPasskeyDeepLink { attempt: a }`, `ClearSecrets`, `Redraw` |
| `PasskeyWaiting { prior, phase: Checking { attempt: e, .. } }` | `PasskeyDeepLinkArrived` | `PasskeyWaiting { prior, phase: Checking { attempt: e, deep_link_queued: true } }` (keeps poll `e` active) | `Redraw` |
| `PasskeyWaiting { prior, phase: Checking { attempt: e, deep_link_queued: false } }` | `EnginePasskeyPending { attempt: a }` (`a == e`) | `PasskeyWaiting { prior, phase: Stalled }` | `Redraw` |
| `PasskeyWaiting { prior, phase: Checking { attempt: e, deep_link_queued: true } }` | `EnginePasskeyPending { attempt: a }` (`a == e`) | `Busy { attempt: a2, return_to: PasskeyWaiting { prior, phase: Waiting } }` (`a2 = next_attempt()`) | `SendPasskeyDeepLink { attempt: a2 }`, `ClearSecrets`, `Redraw` |
| `PasskeyWaiting { prior, phase: Checking { attempt: e, .. } }` | `EngineAuthChanged { attempt: Some(a), state }` (`a == e`) | same destination mapping as `Busy` (`SignedIn`, etc.; `SignedIn` wins over queued deep link) | `ClearSecrets`, `Redraw`, `Focus(...)` |
| `PasskeyWaiting { prior, phase: Checking { attempt: e, deep_link_queued } }` | `EngineError { attempt: Some(a), error }` (`a == e`) | if `!error.is_retryable()`: `Failed { error, return_to: Email(empty) }` + `ClearSecrets`; else if `deep_link_queued`: `Busy { attempt: a2, return_to: PasskeyWaiting { prior, phase: Waiting } }` + `SendPasskeyDeepLink { attempt: a2 }` + `ClearSecrets`; else `Failed { error, return_to: PasskeyWaiting { prior, phase: Waiting } }` + `ClearSecrets` | `Redraw` (+ noted effects) |
| `PasskeyWaiting { prior, phase: Waiting or Stalled }` | `RecoverTwoFactor(Passkey)` | `Busy { attempt: a, return_to: PasskeyWaiting { prior, phase: original idle phase } }` | `SendStartTwoFactorRecovery { attempt: a, kind: Passkey }`, `ClearSecrets`, `Redraw` |
| `PasskeyWaiting { prior, phase: Waiting or Stalled }` | `Back` | `SecondFactor(prior)` (disabled/ignored during `Checking` so no poll commits behind login UI) | `ClearSecrets`, `Redraw` |
| `PasskeyWaiting { phase: Waiting or Stalled, .. }` | `Restart` | `Email(empty)` (disabled/ignored during `Checking`) | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `Recovery { email, kind, origin }` | `SubmitRecovery { non_empty: true }` | `Busy { attempt: a, return_to: Recovery { email, kind, origin } }` | `SendRecovery { attempt: a, kind }`, `Redraw` (the typed key stays in the buffer for correction; leaving the form clears it) |
| `Recovery` | `SubmitRecovery { non_empty: false }` | unchanged (+ inline `"Required"` hint) | `Redraw` |
| `Recovery { email, kind, origin }` | `ShowNoRecoveryKeyHelp` | `RecoveryHelp { kind, return_to: Recovery { email, kind, origin } }` | `Redraw` |
| `Recovery { origin, .. }` | `Back` | restores `origin` (`Password`, `Email`, `SecondFactor`, or `PasskeyWaiting` with its captured idle phase) | `ClearSecrets`, `Redraw`, `Focus(...)` (no `Focus` for the button-only `PasskeyWaiting` origin) |
| `Recovery` | `Restart` | `Email(empty)` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `RecoveryHelp { return_to, .. }` | `DismissHelp` or `Back` | restores `Recovery` from `return_to` | `Redraw` |
| `RecoveryHelp` | `Restart` | `Email(empty)` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `Busy { attempt: e, return_to }` | `EnginePasskeyPending { attempt: Some(a) }` (`a == e`, `return_to` a `PasskeyWaiting` snapshot) | restored snapshot screen (`PasskeyWaiting` at its saved phase) | `Redraw` |
| `Busy { attempt: e, return_to }` | `EngineAuthChanged { attempt: Some(a), state }` (`a == e`) | `EmailCode(Ready)` / `Password` (only where the flow purpose is login — `Email`/`Password` snapshots, login-purpose `EmailCode`/`SecondFactor`, and `Recovery(TwoFactor, ...)` from the email-code stage or a login-purpose second factor; account recovery and dead-end origins → `Failed(Transient)`) / `SecondFactor` (`TotpOnly` or `Both`; `Focus(Code)`) / `PasskeyWaiting { phase: Waiting }` for `PasskeyOnly` (`OpenBrowser`, `ClearSecrets`) / `Recovery(Account)` (on `AccountRecoveryReady`: `origin` is `Password` unless `return_to` was a login-purpose `Email` snapshot — account recovery is admitted only on the password screen) / `SignedIn` / `Failed(SaveFailed, Email)` (on `SignedOut`) | `DisarmResendCooldown` (if `return_to` holds an armed cooldown), `ClearSecrets` (on `SignedIn`, on entering `PasskeyWaiting`, and whenever leaving a `SecondFactor` or `Recovery` snapshot for another screen — except a retryable `Failed` over the stored recovery snapshot, which keeps the key for correction), `Redraw`, `Focus(...)` |
| `Busy { attempt: e, return_to }` | `EngineTwoFactorRecoveryReady { attempt: a, kind }` (`a == e`) | `Recovery { email, kind: TwoFactor(kind), origin: from return_to }` | `DisarmResendCooldown` (if `return_to` holds an armed cooldown), `Redraw`, `Focus(RecoveryKey)` |
| `Busy { attempt: e, return_to }` | `EngineError { attempt: Some(a), error }` (`a == e`) | `Failed { error, return_to: if error.restores_form() { return_to } else { Email(empty) } }` | `ClearSecrets` (unless a retryable error over `SecondFactor` keeps its code or over `Recovery` keeps its key), `DisarmResendCooldown` (if `!error.restores_form()` and leaving `EmailCode`), `Redraw`; a retryable error over `SecondFactor` adds `Focus(Code)`, over `Recovery` adds `Focus(RecoveryKey)` |
| `Busy` (`return_to` is `EmailCode { resend: Cooldown { timer }, .. }`) | `ResendTick { timer: t }` (`t == timer`) | updates `return_to`'s `resend` to `IdleResend::Ready` (`t != timer` ignored) | none |
| `Failed { error, return_to }` | `Retry` (when `error.is_retryable()`) | restores `return_to` (for `EmailCode`, converts `IdleResend` → `ResendPhase` preserving `Cooldown { timer }`; next submit mints fresh `Attempt`) | `Redraw`, `Focus(...)` |
| `Failed { error, return_to }` | `Back` | if `error.is_retryable()` restores `return_to` (for `EmailCode`, converts `IdleResend` → `ResendPhase` preserving `Cooldown { timer }`); else `Email(empty)` | `ClearSecrets` + `DisarmResendCooldown` (if restart from `EmailCode`), `Redraw`, `Focus(...)` |
| `Failed { return_to, .. }` | `Restart` | `Email(empty)` | `ClearSecrets`, `DisarmResendCooldown` (if `return_to` was `EmailCode`), `Redraw`, `Focus(Email)` |
| `Failed` (`return_to` is `EmailCode { resend: Cooldown { timer }, .. }`) | `ResendTick { timer: t }` (`t == timer`) | updates `return_to`'s `resend` to `IdleResend::Ready` (`t != timer` ignored) | none |
| `SignedIn(s)` | `RequestSignOut` | `SigningOutConfirm(s)` | `Redraw` |
| `SignedIn(s)` | `SessionStorage(st)` (when `s.storage.is_none()`) | `SignedIn(SignedInSession { storage: Some(st), ..s })` | `Redraw` |
| `SignedIn(_)` | `EngineAuthChanged { attempt: None, state: SignedOut }` | `Email(empty)` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `SigningOutConfirm(s)` | `ConfirmSignOut` | `SigningOutInProgress(SignOutStart::First(s))` | `SendLogout`, `Redraw` |
| `SigningOutConfirm(s)` | `CancelSignOut` or `Back` | `SignedIn(s)` (restores exact `user_id`, `resumed`, `storage`) | `Redraw` |
| `SigningOutConfirm(s)` | `SessionStorage(st)` (when `s.storage.is_none()`) | `SigningOutConfirm(SignedInSession { storage: Some(st), ..s })` | `Redraw` |
| `SigningOutConfirm(_)` | `EngineAuthChanged { attempt: None, state: SignedOut }` | `Email(empty)` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `SigningOutInProgress(_)` | `EngineAuthChanged { attempt: None, state: SignedOut }` | `Email(empty)` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `SigningOutInProgress(_)` | `EngineAuthChanged { attempt: None, state: SignOutFailed }` | `SignOutFailed` | `Redraw` |
| `SigningOutInProgress(SignOutStart::First(s))` | `LogoutNotAdmitted` | `SignOutNotAdmitted(s)` | `Redraw` |
| `SigningOutInProgress(SignOutStart::Retry)` | `LogoutNotAdmitted` | `SignOutFailed` (no return to `SignedIn`) | `Redraw` |
| `SignOutNotAdmitted(s)` | `CancelSignOut` or `Back` | `SignedIn(s)` (restores the never-asked session) | `Redraw` |
| `SignOutNotAdmitted(s)` | `ConfirmSignOut` or `Retry` | `SigningOutInProgress(SignOutStart::First(s))` | `SendLogout`, `Redraw` |
| `SignOutNotAdmitted(_)` | `EngineAuthChanged { attempt: None, state: SignedOut }` | `Email(empty)` | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `SignOutNotAdmitted(_)` | `EngineAuthChanged { attempt: None, state: SignOutFailed }` | `SignOutFailed` (authoritative: cleanup began) | `Redraw` |
| `SignOutFailed` | `ConfirmSignOut` or `Retry` | `SigningOutInProgress(SignOutStart::Retry)` | `SendLogout`, `Redraw` |
| `BootFailed { error }` | `Restart` | `Booting` | `RestartEngine`, `Redraw` |
| `BootFailed { error }` | `EngineAuthChanged { attempt: None, state: SignedIn { user_id, resumed: true } }` | unchanged (dead worker cannot resume) | none |
| any pre-`SignedIn` state (`Booting`, `Email`, `EmailCode`, `Password`, `SecondFactor`, `PasskeyWaiting`, `Recovery`, `RecoveryHelp`, `Busy`, `Failed`) | `EngineAuthChanged { attempt: None, state: SignedIn { user_id, resumed: true } }` | `SignedIn(SignedInSession { user_id, resumed: true, storage: None })` (resumed wins) | `ClearSecrets`, `DisarmResendCooldown` (if leaving `EmailCode` or a `Busy`/`Failed` holding `EmailCode`), `Redraw` |

Constructor invariants (checked by property test, §6.c): `Busy.return_to`,
`Failed.return_to`, and `RecoveryHelp.return_to` are `Box<FormSnapshot>` (can never hold
`Booting`, `Busy`, `Failed`, `RecoveryHelp`, `SignedIn`, `SigningOut*`, or
`SignOutFailed`), so return chains are at most two hops by construction.

#### 3.1.1 Total transition completeness matrix (every `AuthState` × every `AuthEvent`)

Every `(AuthState, AuthEvent)` pair not producing a transition in §3.1 is **explicitly
ignored** (`state` unchanged, empty `Vec<AuthEffect>`), except ignored OS handoffs
which discard only their payload via `DropDeepLink`. All 27 `AuthEvent` variants are
accounted for on every state row. In every row below, `EngineError` in either column
means non-fatal kinds only: `EngineError` with kind `EngineFatal` is active on all states except terminal `BootFailed` per the universal §3.1 row (any attempt → `BootFailed`), so the pairs it covers
never appear in a row's ignored list.

| State | Active events (§3.1) | Explicitly ignored events (no change, no effects) |
|---|---|---|
| `Booting` | `EngineAuthChanged` (`attempt: None`, `SignedIn(resumed: true)`, `SignedOut`, `SignOutFailed`), `EngineError` (`attempt: None`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `EngineAuthChanged` (all other), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError` (`attempt: Some(_)`), `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Back`, `Retry`, `Restart`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `Email` | `EditEmail`, `SubmitEmail`, `Restart`, `EngineAuthChanged` (`attempt: None`, `SignedIn(resumed: true)`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `EngineAuthChanged` (all other), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `SessionStorage`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Back`, `Retry`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `EmailCode` | `SubmitCode` (`resend` != `Sending`), `ResendCode` (`Ready` or `Failed`), `ResendTick` (`Cooldown { timer }` with `t == timer`), `EngineResendSent` (matching `Sending`), `EngineError` (matching `Sending`), `Back`, `Restart`, `EngineAuthChanged` (`attempt: None`, `SignedIn(resumed: true)`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `SubmitCode` (while `Sending`), `EngineAuthChanged` (all other), `EngineResendSent` (non-`Sending` or wrong attempt), `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError` (non-`Sending` or wrong attempt), `ResendCode` (`Sending` or `Cooldown`), `ResendTick` (non-`Cooldown` or `t != timer`), `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitPassword`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Retry`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `Password` | `SubmitPassword`, `RecoverAccount`, `Back`, `Restart`, `EngineAuthChanged` (`attempt: None`, `SignedIn(resumed: true)`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `EngineAuthChanged` (all other), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Retry`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `SecondFactor` | `SubmitCode`, `OpenPasskey` (`PasskeyOnly` or `Both`), `RecoverTwoFactor` (matching factor), `Back`, `Restart`, `EngineAuthChanged` (`attempt: None`, `SignedIn(resumed: true)`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `EngineAuthChanged` (all other), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey` (`TotpOnly`), `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor` (disabled factor), `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Retry`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `PasskeyWaiting` | `OpenPasskey` / `CheckPasskeyStatus` / `RecoverTwoFactor` (`Passkey`) / `Back` / `Restart` (when `Waiting` or `Stalled`), `PasskeyDeepLinkArrived` (`Waiting` / `Stalled` launches check; `Checking` queues `deep_link_queued`), `EnginePasskeyPending` / `EngineAuthChanged` (`Some(a)`) / `EngineError` (`Some(a)`) matching `Checking`, `EngineAuthChanged` (`attempt: None`, `SignedIn(resumed: true)`), `PasskeyPollExpired` (matching `Checking.attempt`) | `OpenPasskey` / `CheckPasskeyStatus` / `RecoverTwoFactor` (`Passkey`) / `Back` / `Restart` while `Checking`, `RecoverTwoFactor` (`Totp`), stale or non-matching `EnginePasskeyPending` / `EngineAuthChanged` / `EngineError`, `EngineResendSent`, `EngineTwoFactorRecoveryReady`, `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `RecoverAccount`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Retry`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, stale or non-Checking `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `Recovery` | `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `Back`, `Restart`, `EngineAuthChanged` (`attempt: None`, `SignedIn(resumed: true)`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `EngineAuthChanged` (all other), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `DismissHelp`, `Retry`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `RecoveryHelp` | `DismissHelp`, `Back`, `Restart`, `EngineAuthChanged` (`attempt: None`, `SignedIn(resumed: true)`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `EngineAuthChanged` (all other), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `Retry`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `Busy` | `EngineAuthChanged` (`Some(a == attempt)`), `EnginePasskeyPending` (`Some(a == attempt)` over a `PasskeyWaiting` snapshot), `EngineTwoFactorRecoveryReady` (`a == attempt`), `EngineError` (`Some(a == attempt)`), `ResendTick` (`return_to` holds `EmailCode(Cooldown { timer })` and `t == timer`), `EngineAuthChanged` (`attempt: None`, `SignedIn(resumed: true)`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | Stale-attempt `EngineAuthChanged` / `EngineTwoFactorRecoveryReady` / `EngineError`, non-matching `ResendTick`, `EngineResendSent`, stale/non-passkey `EnginePasskeyPending`, `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Back`, `Retry`, `Restart`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `Failed` | `Retry` (if `error.is_retryable()`), `Back`, `Restart`, `ResendTick` (`return_to` holds `EmailCode(Cooldown { timer })` and `t == timer`), `EngineAuthChanged` (`attempt: None`, `SignedIn(resumed: true)`), `PasskeyDeepLinkArrived` (over a `PasskeyWaiting` snapshot: restore then re-check; otherwise effect-only `DropDeepLink`) | `Retry` (when `!error.is_retryable()`), `EngineAuthChanged` (all other), non-matching `ResendTick`, `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `SignedIn` | `RequestSignOut`, `SessionStorage` (when `storage.is_none()`), `EngineAuthChanged` (`attempt: None`, `SignedOut`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | Duplicate `SessionStorage`, `EngineAuthChanged` (all other), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Back`, `Retry`, `Restart`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `SigningOutConfirm` | `ConfirmSignOut`, `CancelSignOut`, `Back`, `SessionStorage` (when `storage.is_none()`), `EngineAuthChanged` (`attempt: None`, `SignedOut`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | Duplicate `SessionStorage`, `EngineAuthChanged` (all other), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Retry`, `Restart`, `RequestSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `SigningOutInProgress` | `EngineAuthChanged` (`attempt: None`, `SignedOut` or `SignOutFailed`), `LogoutNotAdmitted` (`First` → `SignOutNotAdmitted`; `Retry` → `SignOutFailed`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `EngineAuthChanged` (all other), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError` (e.g. non-fatal `"revoke session"`, `runner.rs:545`), `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Back`, `Retry`, `Restart`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired` |
| `SignOutFailed` | `ConfirmSignOut`, `Retry`, `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `EngineAuthChanged`, `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Back`, `Restart`, `RequestSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |
| `SignOutNotAdmitted` | `CancelSignOut`, `Back`, `ConfirmSignOut`, `Retry`, `EngineAuthChanged` (`attempt: None`, `SignedOut` or `SignOutFailed`), `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `EngineAuthChanged` (all other), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Restart`, `RequestSignOut`, `LogoutNotAdmitted`, `PasskeyPollExpired` |
| `BootFailed` | `Restart`, `PasskeyDeepLinkArrived` (effect-only `DropDeepLink`) | `EngineAuthChanged` (all), `EngineResendSent`, `EnginePasskeyPending`, `EngineTwoFactorRecoveryReady`, `EngineError`, `SessionStorage`, `EditEmail`, `SubmitEmail`, `SubmitCode`, `SubmitPassword`, `ResendCode`, `ResendTick`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverAccount`, `RecoverTwoFactor`, `SubmitRecovery`, `ShowNoRecoveryKeyHelp`, `DismissHelp`, `Back`, `Retry`, `RequestSignOut`, `ConfirmSignOut`, `CancelSignOut`, `PasskeyPollExpired`, `LogoutNotAdmitted` |

Ignored `PasskeyDeepLinkArrived` cells preserve state and emit only `DropDeepLink`,
without `Redraw`; every other ignored cell emits nothing.

### 3.2 Attempt discipline

- A crate-global atomic `next_attempt: u64` mints IDs in `step`, starting at `1` (increasing until u64 wrap; zero skipped, IDs may then repeat). **Every** `Send*`
  command that triggers server/engine work (`SendLoginStart`, `SendPassword`, `SendCode`,
  `SendResend`, `SendPollPasskey`, `SendPasskeyDeepLink`, `SendStartAccountRecovery`,
  `SendStartTwoFactorRecovery`, `SendRecovery`) allocates a fresh `Attempt > 0` —
  including after `Retry`, on `ResendCode`, and on `CheckPasskeyStatus`.
- Engine completions and timer ticks are accepted **only** when `attempt == expected`
  (or `t == timer`): against `Busy.attempt`, `EmailCode(Sending.attempt)`,
  `PasskeyWaiting(Checking.attempt)`, or `Cooldown { timer }` (in `EmailCode`, `Busy.return_to`,
  or `Failed.return_to`). Any stale completion or stale `ResendTick { timer: t }` for a
  timer the state no longer holds changes nothing (review-checklist 8).
- Resend and code submission are **mutually exclusive**: `SubmitCode` is ignored while
  `EmailCode(Sending)` is in flight (`"Verify"` disabled during ~1s resend), and
  `ResendCode` is ignored while `Busy` (`FormSnapshot::EmailCode` uses `IdleResend`, so
  `Busy` and `Failed` never hold or drive a live `Sending` sub-machine). Intentionally simpler
  than official `VerifyEmailForm.tsx:94-106`, recorded in `docs/parity/ledger.md`.
- `PasskeyWaiting(Checking { attempt, deep_link_queued })` keeps single-attempt ownership:
  `Back`, `Restart`, `OpenPasskey`, `CheckPasskeyStatus`, and `RecoverTwoFactor` are disabled
  while checking, and `PasskeyDeepLinkArrived` queues via `deep_link_queued` rather than
  replacing `attempt`. Thus no second passkey attempt runs concurrently and `Back` cannot
  orphan an in-flight poll into committing a background session.
- `Busy` has no timeout timer of its own: `http::retry` runs in `AccountsClient`
  (`client.rs:31-78,138-206,457-557`); failures surface as `EngineError`. The **only**
  armed timer in the auth machine is `ArmResendCooldown { timer, secs: 3 }`, correlated by
  `timer = Attempt`, active only while in `EmailCode` (or `Busy`/`Failed` holding an
  `EmailCode` snapshot) and disarmed (`DisarmResendCooldown`) whenever exiting the email-code
  stage (review-checklist 8, 15).

### 3.3 Resend cooldown

3 seconds (`3000ms`) after `SendResend` succeeds (`EngineResendSent`), matching official
`web/packages/accounts/pages/verify.tsx:144-149` (`"Resend code"` → `"Sending..."` →
`"Sent!"` for 3s → `"Resend code"`). `ResendCode` while `Sending` or `Cooldown` is
ignored, and `SubmitCode` while `Sending` is ignored (mutually exclusive). Submitting a code
during `Cooldown { timer }` carries that `Cooldown { timer }` as `IdleResend` data through
`Busy.return_to` and `Failed.return_to` (clearing to `Ready` only on matching
`ResendTick { timer: t }`), so returning via `Retry`/`Back` after an incorrect code never
resets the 3s cooldown early, and a stale tick from an earlier cooldown (`t != timer`) never
ends a new cooldown early. Unlike `verify.tsx:144-149` (which omits `try/catch` and can get
stuck at `"Sending..."` — a bug per `AGENTS.md`), `EmailCode` handles `EngineError` in
`Sending` so the user sees the failure inline and can retry resend immediately.

### 3.4 Error taxonomy (exhaustive over `vendor/ente/accounts/src/error.rs`)

The engine emits `Event::Error { attempt, operation, code, message }` (see §7 for which PR
lands the attempt echo). The UI shell maps `code` (exact
variants from `vendor/ente/accounts/src/error.rs`) to `AuthError` (`kind`, fixed display
copy, `is_retryable()`):

| Variant (`error.rs`) | Official UI / fixed S3 copy | `is_retryable()` | Destination (`return_to`) |
|---|---|---|---|
| `IncorrectPassword` (`:23`) | `"Incorrect password or email not registered"` (SRP) / `"Incorrect password"` (local unlock, `verify-master-password.ts:65,89`) | yes | `Failed` → `Password` |
| `IncorrectEmailVerificationCode` (`:68`) | `"Invalid verification code"` (`verify.tsx:134`), `wrong + 1` | yes | `Failed` → `EmailCode` |
| `EmailVerificationCodeExpired` (`:71`) | `"Your verification code has expired"` (`verify.tsx:136`; user clicks `"Resend code"`, no auto-resend) | yes | `Failed` → `EmailCode` |
| `EmailVerificationRateLimited` (`:74`) | `"Too many incorrect email verification attempts. Please wait and request a new code."` | yes (wait & resend / restart) | `Failed` → `EmailCode` (or `Email` if on resend) |
| `IncorrectTotp` (`:77`) | `"Incorrect code"` (`TwoFactorForm.tsx:43`); the typed code stays in its zeroizing buffer for correction (#65) | yes | `Failed` → `SecondFactor` |
| `TotpRateLimited` (`:80`) | `"Something went wrong"` (`generic_error`, `TwoFactorForm.tsx:41`); the 2FA session survives, so the form stays retryable and keeps the typed code for the retry | yes | `Failed` → `SecondFactor` |
| `SrpSessionExpired` (`:26`), `SecondFactorSessionExpired` (`:83`), `SessionInvalid` (`:89`) | `"Your session has expired, please login again to continue"` (`dialog.ts:8`) | no (restart-only) | `Failed` → `Email(empty)` |
| `TwoFactorRecoveryNotConfigured` (`:86`) | `"No recovery key is set for this factor. Drop an email to support@ente.com from your registered address."` (`two-factor/recover.tsx:87-90`) | yes (`Back`/`Retry` returns to `SecondFactor`/`PasskeyWaiting`) | `Failed` → `SecondFactor` / `PasskeyWaiting` |
| `IncorrectRecoveryKey` (`:29`), `MalformedRecoveryKey` (`:32`) | `"Incorrect recovery key"` (`recover.tsx:74`, `two-factor/recover.tsx:121`; `"Malformed recovery key"` logged) | yes | `Failed` → `Recovery` |
| `NotRegistered` (`:54`) | `"Email not registered"` (`LoginContents.tsx:87`) + signup link | yes (edit email on `Email`) | `Failed` → `Email(typed)` |
| `SignupIncomplete` (`:59`) | `"Account setup incomplete. Create account to finish setup."` (`LoginContents.tsx:90`) + signup link | yes (edit email / open web signup) | `Failed` → `Email(typed)` |
| `InsufficientMemory` (`:38`) | `"Failed to derive key (insufficient memory)"` (`verify-master-password.ts:50`) | yes | `Failed` → `return_to` |
| `Http` transport (`:8`) | `"Couldn't connect. Check your connection and try again."` | yes | `Failed` → `return_to` |
| `MissingKeyAttributes`, `InvalidKeyAttributes`, `Protocol`, `Decode`, `Serialization`, `Crypto`, `Srp`, `MissingField`, `InvalidInput`, `SessionIdsUnsupported`, unexpected API status | `"Something went wrong, please try again"` (detail logged without secrets) | yes | `Failed` → `return_to` (user may `Retry` or `Restart`) |
| Save session failure (`runner.rs:341-344`) | `"Could not save the session. Nothing was kept; please try again."` | no (restart-only) | `Failed` → `Email(empty)` |
| `AuthOutcome::Unsupported` (tagged logout in this slice; #28 — account and second-factor recovery are wired since #99) | `"This sign-in option isn't available yet. Try signing in another way."` | no (terminal) | `Failed` over the form (`Back` starts over) |
| Fatal engine failure (the worker exited — vault/replica open at boot via `Vault::new` `?` at `runner.rs:80-84`, `Store::open` `?` at `runner.rs:143-144`, `resume()` `?` at `runner.rs:93`, or any later `runner.command(command).await?` at `runner.rs:124` — reported as `Event::Error { operation: Engine }` before the thread ends at `lib.rs:337-356`) | `"The background engine isn't running. Try again to restart it."` | no (terminal: restart-only) | `BootFailed` from any state (only `Restart` → `Booting` + `RestartEngine`) |

Expiry (`SrpSessionExpired`, `SecondFactorSessionExpired`, `SessionInvalid`) errors end
the flow server-side, so `is_retryable() == false`: the UI shows `"Start over"`
(`Restart`) only, and `Back`/`Esc` routes to `Email(empty)` rather than reopening a dead
session. `TotpRateLimited` (429) is different: the vendored `LoginFlow` stays in
`State::SecondFactor`, so it is retryable and restores the TOTP form.

### 3.5 Sign-out (durable first)

1. `RequestSignOut` opens `SigningOutConfirm(session)`; nothing is written or revoked yet,
   so `CancelSignOut` / `Esc` returns cleanly to `SignedIn(session)`.
2. `ConfirmSignOut` enters `SigningOutInProgress` (non-cancelable `"Signing out…"`) and
   emits `SendLogout`. The runner writes the durable tombstone *before* revoking or
   clearing (`runner.rs:522-534`; review-checklist 3), revokes `POST /users/logout`
   best-effort (`runner.rs:535-547`), and clears replica + cache + credentials
   (`runner.rs:563-591`).
3. UI transitions to `Email(empty)` **only** on `EngineAuthChanged(SignedOut)` (never
   earlier, review-checklist 3).
4. A refused `EngineHandle::send(Command::Logout)` → `SignOutNotAdmitted`: nothing ran,
   so `"Logout didn't start"` / `"Ente couldn't start logging out. Your session is still
   active."` offers `[Keep signed in]` (restores the exact session) and `[Try again]`.
   A refused **retry** after `SignOutFailed` stays in `SignOutFailed` instead: cleanup may
   already have begun, so no Cancel is offered.
5. `EngineAuthChanged(SignOutFailed)` → `SignOutFailed`: `"Sign-out didn't finish. Some
   local data or your session may not have been removed yet. [Try again]"`.
   (Do **not** claim `"Nothing was revoked or removed"`: only a tombstone-write failure
   at `runner.rs:523-534` leaves everything untouched; a failure in `finish_sign_out`
   at `runner.rs:563-578` can occur *after* server revocation and `vault.clear()` have
   already run while replica or cache cleanup failed, with the tombstone kept so retry
   or restart finishes cleanup, `runner_tests.rs:61-120`.)

### 3.6 Post-recovery password reset (#99)

The official app does not finish account recovery in the gallery: `recover.tsx:71` saves the
recovered session and routes to `/change-password?op=reset`, and only a successful
`changePassword` (`change-password.tsx:77-88`) routes to the app home. This client mirrors
that as an explicit state.

- **Engine.** `AuthCommand::Recovery` on the account key returns
  `Output::CommitForPasswordReset`; the session is saved exactly like a login and the
  runner keeps `FlowState::PasswordReset` with the token, master key and key attributes the
  update needs. `AuthCommand::ChangePassword` calls the vendored
  `ente_accounts::lifecycle::change_password` (Sensitive KDF, the official
  `rust/bindings/wasm/lib/src/accounts/client.rs:278` `logOutOtherDevices: false`), which
  derives the new KEK, re-encrypts the unchanged master key, enrols a fresh SRP verifier and
  sends `POST /users/srp/update` with the updated key attributes. Success is
  `AuthOutcome::PasswordChanged`; `insufficient_memory` is its own typed failure, every
  other failure is the official `generic_error` over the same form. The pending reset lives
  only in memory; a crash after the save resumes the signed-in session when the session was
  persisted (keyring or opted-in plaintext fallback), while a `MemoryOnly` session is lost
  like any other login.
- **Machine.** `Busy(Recovery(Account))` + a tagged `SignedIn` answer enters
  `ChangePassword { email, session }` (a late resumed session still wins). `SubmitNewPassword`
  moves one attempt, `Busy` holds `FormSnapshot::ChangePassword`, a matching
  `EnginePasswordChanged` goes to `SignedIn` with `ClearSecrets`, and a retryable failure
  returns to the form with both secure buffers kept for correction (official formik keeps
  them). `Back` is ignored, because the reset presentation has no back action.
- **View.** Two secure `TextEdit`s with reveal toggles; the confirm hint (`Required` /
  `Passwords don't match`) is view-owned and clears on the next confirm edit; strength is
  `zxcvbn-rs` 3.1.2 with the official `<2 weak / 2 moderate / >=3 strong` bands, recomputed
  on each edit to the first field, so `Change password` is disabled exactly while weak.
  `ClearSecrets` wipes both buffers and resets visibility/strength on success or exit.
- **Scenes.** `auth-change-password`, `-strong`, `-weak`, `-mismatch`, `-busy`, `-error`
  (light and dark).

## 4. Screens

Shell for every auth state: §1.1 auth card (`1032 × min(780, window_h)`, `440px` green
`#08c225` brand panel + `592px` `#252525` dark / `#fff` light form column at `>=1024px`;
centered form column below `1024px`). Tokens: extend `crates/ente-ui/src/tokens.rs` with
auth tokens from `styles.ts:26-81` and `PhotosAuthShell.tsx:13-29` (`#0a0a0a`/`#f4f4f4`
root, `#252525`/`#fff` card, `#1a1a1a`/`#fff` fields, `#3e3e3e`/`#e0e0e0` strokes,
`#08c225`/`#069d1e`/`#057c18` auth green, `#f63a3a` warning, `#f08a1e` caution).
Brand panel uses a stand-in glyph for `ente-login-ducky.riv` until an asset lands
(`docs/parity/ledger.md`).

| State | Screen & official copy | Official match | `--scene` (light + dark) |
|---|---|---|---|
| `Booting` | Splash: centered logo/ducky + spinner, no form | New (anti-flash, §2) | `auth-booting` |
| `Email` | `"Welcome back"`, email field, `"Login"`, `"Don't have an account? Signup"` (opens browser to web app) | `LoginForm.tsx:27-77` | `auth-email` |
| `EmailCode` | `"Check your inbox"`, 6-digit boxes, auto-submit on `/^\d{6}$/` (auto-submit and `"Verify"` disabled while `resend` is `Sending`), `"Resend code"` / `"Sending..."` / `"Sent!"` (3s) + inline resend error if `Failed`, `"Change email"` → `Email` | `VerifyEmailForm.tsx:68-113` | `auth-verify` |
| `Password` | `"Enter your password"`, `"Signing in as <email>"`, masked password + show/hide toggle, `"Sign in"`, `"Forgot password"`, `"Change email"` | `CredentialsForm.tsx:24-88`, shot `01-login-password.webp` | `auth-password` |
| `SecondFactor` (TOTP / Both) | `"Two-factor"`, `"Enter the 6-digit code from your authenticator app."`, 6-digit boxes, `"Verify"` (disabled until 6 digits), `"Lost two-factor device"` (drawn inert until #99), `"Change email"`. A wrong code shows `"Incorrect code"` under the boxes and keeps the typed code for correction (#65); a retryable error returns focus to the boxes. A 429 shows the official `"Something went wrong"` and stays retryable; `Enter` below six digits shows the inline `"Required"`. This slice shows no choice dialog or `"Login with passkey"` control for `Both`; the official `SecondFactorChoiceDialog` is 98c | `TwoFactorForm.tsx:64-106`; the retention is the documented #65 improvement over `TwoFactorForm.tsx:36,39` | `auth-2fa`, `auth-2fa-filled`, `auth-2fa-error`, `auth-2fa-busy` |
| `SecondFactor` (`PasskeyOnly`, via `Back` from `PasskeyWaiting`) | No TOTP boxes; `"Login with passkey"` primary opens the browser into `PasskeyWaiting`; `"Lost two-factor device"` inert, `"Change email"` | `PasskeyVerificationForm.tsx` / `SecondFactorChoiceDialog` | `auth-passkey-only` |
| `PasskeyWaiting` (`Waiting` / `Checking` / `Stalled`) | `"Verify your passkey"`, `"We opened a browser window for <email>"`; `Waiting`: spinner + `"Waiting for verification..."` / `"This page updates on its own"`, `"Check status"` (primary) + `"Open the browser window again"` (secondary); `Checking`: button spinner, `"Check status"` / `"Open the browser window again"` / `"Recover account"` / `"Change email"` / `Back` disabled until resolved; `Stalled`: caution card `"Still waiting"` / `"The browser window may have been closed before you finished. Open it again to retry."`, `"Open the browser window again"` (primary) + `"Check status"` (secondary); `"Recover account"`, `"Change email"` | `PasskeyVerificationForm.tsx:39-131`, `LoginComponents.tsx:74-158` | `auth-passkey-waiting`, `auth-passkey-stalled`, `auth-passkey-only` (checking/busy by screen tests) |
| `Recovery` (`Account` / `TwoFactor`) | `Account`: `"Recover account"` / `"Enter the recovery key you saved when you created your account."`; `TwoFactor`: `"Recover two-factor"` / `"Enter your recovery key to regain access to your account."`; 5-row mnemonic/hex field (`420px` column), `"Recover"`, `"No recovery key?"` → `RecoveryHelp`, `"Go back"` | `RecoveryForm.tsx:23-171`, `recover.tsx`, `two-factor/recover.tsx` | `auth-recover`, `auth-recover-2fa` |
| `RecoveryHelp` | Modal over `Recovery`: `"Sorry"` (account) or `"Contact support"` (`support@ente.com`, 2FA) | `RecoveryForm.tsx:36-60`, `two-factor/recover.tsx:45-58` | `auth-recover-help` |
| `ChangePassword` | `"Change password"`, `"We don't store your password. …"`, `Password` / `Confirm password` with reveal toggles, `Password strength: Weak/Moderate/Strong`, `"Change password"` disabled while weak, `"Generating encryption keys..."` while busy, confirm `"Required"` / `"Passwords don't match"`; no back action | `SetPasswordForm.tsx:18-108`, `NewPasswordForm.tsx:56-126`, `change-password.tsx:77-88` | `auth-change-password`, `auth-change-password-strong`, `-weak`, `-mismatch`, `-busy`, `-error` |
| `Busy` | Same screen as `return_to`, inputs/links inert, button spinner | `disabled={formik.isSubmitting}` in official forms | covered by scene `busy` variants |
| `Failed` | Same screen + inline field error (`#f63a3a`) or banner; restart-only shows `"Start over"` only | Official inline errors (`VerifyEmailForm`, `TwoFactorForm`, `CredentialsForm`) | `auth-error` + field-error variants |
| `SigningOutConfirm` | Centered 440 px dialog: `"Logout"`, `"Are you sure you want to logout?"`, `[Cancel]` `[Logout]` (critical) | `Sidebar.tsx:193-206,858-868`, `MiniDialog.tsx:184-210` | `auth-signout-confirm` |
| `SigningOutInProgress` | Non-cancelable dialog: spinner + `"Logging out…"` | `MiniDialog.tsx:66-103` (`phase == "loading"`) | `auth-signing-out` |
| `SignOutNotAdmitted` | Dialog: `"Logout didn't start"` / `"Ente couldn't start logging out. Your session is still active."` + `[Keep signed in]` `[Try again]` | New (refused enqueue; nothing ran) | `auth-signout-not-admitted` |
| `SignOutFailed` | Dialog: `"Logout didn't finish. Some local data or your session may not have been removed yet."` + `[Try again]`; no Cancel once cleanup may have begun | New (required by review-checklist 3) | `auth-signout-failed` |

Keyboard: `Enter` submits (including `RecoveryForm` textarea without Shift,
`RecoveryForm.tsx:112-123`) and presses the focused dialog button through
`press_on_return`; `Esc` triggers `Back` (or `CancelSignOut` / `DismissHelp`; never
submits); `Tab` order field → primary → links. Focus moves come only from `Focus(Field)`
effects and the sign-out dialog's `on_mount`.

Missing reference shots (to capture before PR-3): `auth-email`, `auth-verify`,
`auth-2fa`, `auth-passkey`, `auth-passkey-waiting`, `auth-passkey-stalled`,
`auth-recover`, `auth-recover-2fa`, `signout-confirm`. Existing:
`01-login-password.webp` (+ `-light`) for `auth-password`.

## 5. Security rules (normative)

1. Password, OTT/TOTP, recovery key, and passkey deep-link response are `Zeroizing`
   from shell buffer to engine `Command`; `ClearSecrets` runs on every `Send*` submit
   and every exit path (`Busy → Failed`, `→ SignedIn`, `Back`, `Restart`, `Recover*`).
   The TOTP screen is the one submit that keeps its code for correction (#65): the
   engine gets a zeroizing copy, and the view buffer is zeroized on success, a
   non-retryable error, `Back`, `Restart` or any other screen arrival. The reset form
   likewise keeps both secure buffers while `Busy`/retryable `Failed` so a correctable
   failure needs no retyping, and wipes them on success or any exit.
   Never place raw secrets inside `AuthState`, `AuthEvent`, or `AuthEffect`; any secret
   wrapper outside the UI machine must be redacting and zeroizing, never `String` in a
   `Debug` enum (review-checklist 6 & 25).
2. No secret in logs, error text, snapshots, or scene fixtures (review-checklist 6):
   `AuthError` carries `kind` + fixed strings (§3.4). Fixtures use `user@example.com` /
   `000000`. Feature tests assert `format!("{:?}", event/state/effect)` never contains
   sentinel secrets.
3. Keyring failures fail closed (review-checklist 1, 5): `Vault::new` errors except
   `NoStorageAccess` / `PlatformFailure` (`session.rs:87-94`); `Vault::load` errors
   rather than signing out silently (§2). UI shows the `MemoryOnly` banner and gates
   `Config::plaintext_session_fallback` (`lib.rs:32-36`) behind explicit user opt-in.
4. `SignedOut` is emitted only after tombstone + local cleanup succeed (§3.5;
   review-checklist 3). Sign-out confirm promises only replica + cache + credentials removal.
5. No crypto, Argon2, filesystem, or network work in view/input/frame callbacks
   (review-checklist 14; PLAN D3). Idle arms zero timers (`ArmResendCooldown` disarms on
   exit from `EmailCode`, review-checklist 15).
6. Error text never echoes user input (review-checklist 6); raw serde/HTTP errors go to
   logs only (never displaying parsed token/secret fragments).

## 6. Test plan

Unit tests (`features/ente-feature-auth`, synchronous `step`, fake clock): one per §3.1
transition and §3.1.1 ignored cell, named after the behaviour, each failing without its
fix (review-checklist 17). Mandatory cases:
- Stale completion ignored (`Busy(a)` + `attempt: a-1` / `a+1`; `EmailCode(Sending(a))` +
  stale `EngineResendSent` / `EngineError`; `PasskeyWaiting(Checking(a))` + stale poll).
- `SubmitCode { is_six_digits: false }` sends nothing; `SubmitCode` while `EmailCode(Sending)`
  is ignored (mutually exclusive with resend); `ResendCode` during `Sending` / `Cooldown`
  sends nothing; `EngineError` in `EmailCode(Sending)` surfaces error and re-enables resend;
  submitting an incorrect code during `Cooldown { timer }` preserves `Cooldown { timer }`
  across `Busy -> Failed -> Retry` (updating on matching `ResendTick { timer }`), stale
  `ResendTick { timer: old }` is ignored (`old != timer`), and `DisarmResendCooldown` runs
  on exit to `Password` / `SecondFactor` / `Email`.
- `EmailCode --Back--> Email` clears code, disarms cooldown, and preserves email.
- `PasskeyWaiting(Waiting | Stalled) --Back--> SecondFactor` preserves `Both` vs
  `PasskeyOnly` and leaves the engine signed out; `Back` and `Restart` are ignored while
  `PasskeyWaiting(Checking)` is in flight (so an engine poll can never commit a session behind
  the login screen).
- `PasskeyDeepLinkArrived` during `PasskeyWaiting(Checking { attempt: e, .. })` retains
  `e`, sets `deep_link_queued: true`, clears the deep-link secret if `e` answers `SignedIn`,
  and launches `SendPasskeyDeepLink` with a fresh `Attempt` if `e` answers `EnginePasskeyPending`
  or a retryable `EngineError`.
- `Failed --Back--> Email(empty)` on restart-only errors (`SrpSessionExpired`,
  `SecondFactorSessionExpired`, `SessionInvalid`).
- TOTP: a wrong code keeps the code across `Busy -> Failed -> Retry`; a retryable
  error over `SecondFactor` emits `Focus(Code)` and no `ClearSecrets`; an expired
  session clears the code and offers only `Restart`; a password challenge after TOTP
  clears the retained code. Loopback tests cover correct → password → SignedIn,
  wrong → correction → SignedIn, expiry, double submit, and a stale answer.
- `SigningOutConfirm --CancelSignOut--> SignedIn` preserves `resumed` and `MemoryOnly`
  `storage`; `ConfirmSignOut` enters `SigningOutInProgress`.
- `ClearSecrets` emitted on every `SubmitPassword`, email-code `SubmitCode`, `SubmitRecovery`,
  and immediate/dequeued `PasskeyDeepLinkArrived` (and on `SignedIn`/error exit if queued).
  The TOTP `SubmitCode` is the deliberate exception (#65): it keeps the code for correction,
  and its retention has its own pin instead of the submit-clearing requirement.
- Account recovery from `Password` both with and without held `AuthResponse`, plus
  2FA recovery (`Totp` and `Passkey`) including `TwoFactorRecoveryNotConfigured`.
- Total-transition test iterating all 14 `AuthState` (including all 3 `PasskeyPhase`
  substates) × all 27 `AuthEvent` variants.

Property test (model-based over §3 enums, codes drawn from `{"12345", "123456",
"abcdef"}` to hit 6-digit branches, review-checklist 20). Invariants after every event:
- (a) Resend cooldown (`Cooldown { timer }`) is armed **only** in `EmailCode` or when
  `Busy.return_to` / `Failed.return_to` holds `EmailCode { resend: IdleResend::Cooldown { timer }, .. }`;
  leaving the email-code stage for any other screen always emits `DisarmResendCooldown`;
  `ResendTick { timer: t }` with `t != timer` is always a no-op; `Busy`/`Failed` never hold
  `ResendPhase::Sending`; no periodic passkey poll is armed. Poll expiry is selected by the worker; all engine commands receive runner-owned deadlines (see #28).
- (b) Every `Send*` that allocates an attempt (`SendLoginStart`, `SendPassword`,
  `SendCode`, `SendResend`, `SendPollPasskey`, `SendPasskeyDeepLink`,
  `SendStartAccountRecovery`, `SendStartTwoFactorRecovery`, `SendRecovery`) carries a
  strictly increasing `Attempt > 0`, never reused (even across `Retry`, `ResendCode`,
  `CheckPasskeyStatus`, and dequeued `SendPasskeyDeepLink`).
- (c) `Busy.return_to`, `Failed.return_to`, and `RecoveryHelp.return_to` are `FormSnapshot`
  values; navigation depth is bounded (`<= 2` hops).
- (d) `SignedIn` is reachable only via `EngineAuthChanged(SignedIn)` or `CancelSignOut`
  from `SigningOutConfirm`, never directly from form input.
- (e) `OpenBrowser { url }` only emits when `SecondFactorMethods` contains a passkey URL.
- (f) Expectations use literals / independent oracle, deterministic fake clock, zero sleeps
  (review-checklist 18, 19).
- (g) Single active passkey check & no orphaned commit: in `PasskeyWaiting(Checking { attempt,
  deep_link_queued })`, `OpenPasskey`, `CheckPasskeyStatus`, `RecoverTwoFactor`, `Back`, and
  `Restart` produce no transition and emit no effects, `PasskeyDeepLinkArrived` keeps
  `attempt` intact with `deep_link_queued = true`, and departing via `Waiting`/`Stalled` leaves
  no in-flight poll in the engine.

Real service (credentials from `~/.config/ente-rune/env`, never printed, PLAN §Resources):
**at most 1 password login per verification run**; prefer session resume (assert zero
`auth-email` flash and `SignedIn { resumed: true }`). Cover with real account: resume,
wrong-password error. Everything else (OTT, TOTP, passkey, recovery, rate limits, save
failure, keyring outage) against a mock engine implementing §2/§3.1.

Stays untested: system-browser WebAuthn + `ente://app/passkeys/finish` end-to-end
(manual per OS); per-OS keyring backends (CI lacks Secret Service); Argon2 timing on
low-end hardware; pixel equality with official card (eyeball `--snap` PNGs against
`01-login-password*.webp`).

## 7. Implementation steps (PR-1 .. PR-4, independently verifiable)

**PR-1 implementation status** (`features/ente-feature-auth`, issue #21): this PR delivers the
§3 machine exactly as specified — `AuthState`/`AuthEvent`/`AuthEffect` + total `step` (every
state × event pair written out, unhandled ones explicit no-ops), attempt ids on every async
answer and timer, and the redacting + zeroizing `Secret` buffer type — plus three deliberate
additions over the merged design, all recorded normatively above:
`BootFailed` + boot-fatal `AuthErrorKind::{EngineFatal, AlreadyRunning}` +
`AuthEffect::RestartEngine` (a dead engine worker or a second instance goes terminal from any
state — boot or post-boot — never `Retry`; §3, §3.1, §3.4),
`DisarmResendCooldown` on the
`Busy + EngineTwoFactorRecoveryReady` path (the old row omitted it; §3.2 already required it),
and `Disarm` whenever an answer drops an armed cooldown even onto another email-code screen.
`Password` answers fail closed into `Failed(Transient)` except where the flow purpose
is login (account recovery always rejects; §3.1), and
`Focus(...)` targets are pinned down (§3.1 intro). Of the headless `crates/ente-sync` changes
listed in step 1 below, the `SessionStorage` ordering landed in merged PR #27 and the tagged
execution/fencing (attempt echo, absolute deadlines, commit fence, owned `LoginFlow` snapshot)
in #32/#47. The shell now consumes that envelope and maps answers onto this machine's
attempt-carrying `AuthEvent`s (§2.2); the machine already consumed them. The login wiring slice
does not change `Event`/`Command` shapes beyond the #32 envelope and the new `EngineHandle`
split, so `ente-feature-gallery` keeps compiling.

1. **Engine auth & correlation — landed in #27/#32/#47; superseded instructions below.**
   The tagged envelope is `Command::Auth { ticket, deadline, command }` /
   `Event::AuthResult { ticket, outcome }`, not extra attempt fields on
   `AuthChanged`/`Error`; `AuthChanged` stays the untagged lifecycle signal (resume,
   login complete, sign-out). `SessionStorage` follows `AuthChanged(SignedIn)` (PR #27).
   The runner keeps `LoginFlow` and uses its vendored snapshot patch rather than a second
   runner over `ente_accounts` pub APIs (`docs/design/auth-execution.md`). Recovery,
   2FA-recovery and tagged logout remain later slices (account recovery is wired
   since #99); the wiring shell consumes the
   landed envelope (§2.2).
2. **Feature machine + tests (`features/ente-feature-auth`, this PR — issue #21)**:
   - §3 enums + total `step` + §3.4 classifier + unit tests for every §3.1/§3.1.1 cell +
     secret-redaction `Debug` test + §6 property test. No Rune views yet.
   - Verify: `scripts/test.sh -p ente-feature-auth`, `scripts/guardrails.sh`.
3. **PR-3: Views + scenes + wiring (`features/ente-feature-auth`, `crates/ente-ui`, `apps/desktop`)**:
   - §4 screens, light+dark tokens, `Zeroizing` form buffers + `ClearSecrets` plumbing,
     3s resend timer + `OpenBrowser` runner, sign-out confirm + progress + failed dialogs.
   - **Slice B1 status (this PR):** email → code → password → gallery is wired through the
     real app runtime and engine (§2.2); boot/resume, tagged effects and answers, the
     resend timer, terminal `Unsupported`, and `BootFailed` with **Try again** are covered
     by loopback-mock end-to-end tests and `auth-boot-failed`/`auth-unsupported` scenes.
     Passkey/recovery screens, sign-out dialogs and logout wiring (including
     the boot fence's `SignOutFailed` screen) remain placeholders; slice B2 follows after
     B1 merges (size budget). Tagged logout/tombstone work stays under #28.
   - **Slice 98a status:** the TOTP second factor is wired end to end (§2.2): the
     `SecondFactor` screen (copy, boxes, auto-submit, paste, Enter, disabled Verify),
     `AuthCommand::Code` through the vendored `verify_totp`, the official wrong-code and
     expired-session behaviour, code retention for correction (#65), and the normal
     SignedIn save/gallery. Loopback-mock tests cover correct, wrong-then-corrected,
     429-then-retry, expired, double-submit and stale answers; scenes `auth-2fa`,
     `auth-2fa-filled`, `auth-2fa-error`, `auth-2fa-busy`. Passkey-only enters
     `PasskeyWaiting` with the browser hand-off (98b, implemented); for `Both` the
     official second-factor choice dialog
     (`SecondFactorChoiceDialog.tsx:14-53`: `"Login with TOTP"` /
     `"Login with passkey"`) is replaced by a secondary button on the TOTP screen
     (ledger-recorded intentional difference); `Lost two-factor device` is inert
     until 2FA recovery.
   - Verify: every §4 `--scene` snapped light+dark, eyeballed against `01-login-password*.webp`;
     `scripts/guardrails.sh`; real-account resume check (`<= 1` password login).
4. **PR-4: Passkey deep-link return (implemented in 98b)**:
   - Handle `ente://app/passkeys/finish` (OS URL scheme + single-instance forwarding) so
     `PasskeyWaiting` completes without clicking `"Check status"`.

## 8. Decisions (resolved)

1. **Signup in S3?** **No.** S3 renders `"Don't have an account? Signup"` (`LoginForm.tsx:67-72`)
   linking out to the web app in the system browser; in-app signup requires recovery-key
   generation and `/plan` (`SignUpContents.tsx`, `generate.tsx`, `plan.tsx`).
2. **Passkey flow?** **Match the official desktop app.** Open the system browser to
   `<accountsUrl>/passkeys/verify?...&redirect=ente://app/passkeys/finish`
   (`services/passkey.ts:19-63`, `desktop/src/main.ts:276-301`), support `ente://app/passkeys/finish`
   deep-link return (`desktop/src/main.ts:56-72,108,140-145`, `passkeys/finish.tsx`), and
   expose manual `"Check status"` (`Waiting -> Checking -> Stalled` `"Still waiting"`,
   `LoginComponents.tsx:74-158`, `PasskeyVerificationForm.tsx:29-132`) with **no** 2s
   background polling timer.
3. **Custom-server field on the login screen?** **No (deferred to settings).** Official
   login has no visible server input (`LoginForm.tsx:13-80`; `DevSettingsDialog` sits behind
   7 background taps on non-prod origins, `index.tsx:140-197`, while Preferences `Custom
   domains` is for share links, `Preferences.tsx:207-211`). S3 fixes `Config::endpoint`;
   recorded in `docs/parity/ledger.md`.
4. **Post-recovery key re-encryption / password reset?** **Included, matching the
   official reset.** Official `recover.tsx:71` routes to `/change-password?op=reset`
   (`change-password.tsx:31,77-88`); this client enters `ChangePassword`, runs the vendored
   `lifecycle::change_password` (Sensitive KDF, `logOutOtherDevices: false`) and only then
   shows the gallery (§3.6). A crash after the recovery save still resumes signed in, like
   the official app. The screen and copy are in `docs/parity/ledger.md`.
5. **TOTP / 2FA recovery in S3?** **Include via the Recovery screen.** Both TOTP
   (`"Lost two-factor device"`, `TwoFactorForm.tsx:96`, `two-factor/recover.tsx`) and
   passkey (`"Recover account"`, `PasskeyVerificationForm.tsx:122`, `passkeys/recover.tsx`)
   recover through `Recovery` backed by `get_two_factor_recovery` +
   `lifecycle::recover_two_factor` (`lifecycle.rs:227-251`).

## 9. What was (not) verified

- Official behaviour, copy, tokens, and `path:line` citations in §1 and §8 were verified
  directly against local ente rev `82415ed` (`82415edd33928745d9b0ac1b2eccbe6755d7ee7d`),
  including `web/packages/accounts/*`, `web/apps/photos/*`, `web/apps/accounts/*`,
  `web/packages/base/*`, `desktop/src/*`, and `rust/crates/accounts/src/*`.
- Key discrepancies fixed against the official source: OTT resend cooldown is 3s
  (`verify.tsx:148`, not 30s); `EmailVerificationCodeExpired` shows an inline error without
  auto-resending (`verify.tsx:135-136`); desktop passkey waits on deep link + manual
  `"Check status"` (`Waiting -> Checking -> Stalled`) with no 2s background polling timer
  (`LoginComponents.tsx:74-158`); SRP `"Forgot password"` acquires an `AuthResponse` via
  OTT verify (+ optional 2FA) before `recoverAccount` (`recover.tsx:42-47`); `SignUpForm`
  has no Name field; `Preferences -> Custom domains` is for share links, while API server
  override is `DevSettingsDialog`; `AuthPageShell` body typography is `14px/20px`
  (`styles.ts:98-102`).
- No `cargo` build or test was run (docs-only review); `scripts/guardrails.sh` was run on
  the final tree. Headless `crates/ente-sync` citations (`lib.rs`, `runner.rs`, `session.rs`,
  `auth.rs`) and `vendor/ente/accounts/src/*` (`login.rs`, `error.rs`, `lifecycle.rs`,
  `client.rs`, `models.rs`, `types.rs`, `security.rs`) were read directly in this session.
- TOTP live-service behaviour is unverified: no real 2FA account was used. The 98a
  tests drive an in-process loopback mock of `/users/verify-email` and
  `/users/two-factor/verify` through the real vendored `LoginFlow` and app runtime; the
  mock status mapping mirrors `vendor/ente/accounts/src/client.rs:428-438`
  (401 `IncorrectTotp`, 404/410 `SecondFactorSessionExpired`, 429 `TotpRateLimited`).
  The OTT + TOTP → password → SignedIn journey exercises the normal save and gallery;
  the direct SRP + TOTP → SignedIn arm is the vendored `advance(kek: Some(..))` path
  (`login.rs:171-186`) plus the feature's `AuthOutcome::SignedIn` mapping, not a
  live-service claim. A real account with 2FA remains the manual acceptance test.

### Review clarifications (2026-12-02)

- Official reference rev `82415edd33928745d9b0ac1b2eccbe6755d7ee7d`:
  `web/packages/accounts/pages/credentials.tsx:322-324,373` exposes password recovery,
  but `web/packages/accounts/pages/recover.tsx:37-59` also accepts direct recovery,
  sends OTT when needed and redirects through verification. Therefore a correlated
  `AccountRecoveryReady` remains accepted from non-password snapshots; the engine
  owns the verified recovery context, and the UI does not infer it from the form.
- `AuthError::Transient` uses `generic_error_retry` verbatim from
  `web/packages/base/locales/en-US/translation.json:33` at that rev.
- `Secret` is move-only. The wiring PR owns zeroization of un-zeroized copies in
  text-field buffers before `Secret::new`, as well as clearing those buffers.
- Ignored `PasskeyDeepLinkArrived` keeps the state and emits only `DropDeepLink`,
  with no redraw, preserving typed password/code/recovery buffers even when an arbitrary
  web page fires the scheme. Accepted queued links retain their payload until consumed.
- Recovery snapshots preserve idle `Stalled` versus `Waiting`; an in-flight poll
  is never restored. `RecoveryOrigin::PasskeyWaiting` carries `PasskeyIdlePhase`.

### Passkey poll lifetime and wiring contract (2026-12-02)

Official source rev `82415edd33928745d9b0ac1b2eccbe6755d7ee7d`:
`web/packages/accounts/components/LoginComponents.tsx:119-134` awaits the manual
check and restores waiting on rejection; `web/apps/photos/src/components/auth/PasskeyVerificationForm.tsx:52-57,120-125`
disables browser reopen, recovery and change-email during that await. S3 keeps that
navigation policy. A 45-second absolute deadline is deliberate hardening over the
unbounded await, not a claim that the official screen supplies such a timer.

The headless runner now exposes tagged auth envelopes, absolute deadlines, owned
flow snapshots and vendored passkey polling. See [the execution implementation](auth-execution.md)
for its commit linearization point, deterministic acceptance tests, and deferred
logout/tagged-logout/UI wiring (account recovery is wired since #99). This is part of #28; the issue remains open for those slices.

Execution work is tracked by [auth wiring: runner deadlines and commit fencing (#28)](https://github.com/Wraient/ente-rune/issues/28).

- The wiring runner gives **EVERY engine command** an absolute, attempt-tagged
  deadline. Expiry becomes a tagged retryable error, so `Busy` and resend `Sending`
  always receive a terminal answer. There is no additional feature-owned Busy timer.
- `SendPollPasskey { attempt, deadline_secs: PASSKEY_POLL_DEADLINE_SECS }` asks the
  worker to run the poll under the public 45-second deadline constant. The deadline
  is enforced in the worker, **not by an independent UI timer**. No periodic polling
  or idle timer is introduced.
- The worker resolves poll completion versus deadline **atomically** and publishes
  exactly one terminal outcome. For success racing expiry, this is exactly one of
  success or `PasskeyPollExpired { attempt }`. If the session already committed before
  the deadline, success wins and expiry is suppressed even if the UI has not received
  that success yet; the persisted session and UI therefore agree. If deadline wins,
  commit authority is fenced first and the losing completion cannot persist a session.
  Pending and error completions likewise compete with expiry, never producing a second
  terminal result for the same attempt.
- A matching expiry retires the old poll first. If a deep link is queued, consume it
  exactly like a pending answer: `SendPasskeyDeepLink` enters `Busy` on a fresh attempt,
  then `ClearSecrets` clears the consumed payload. The runner bounds that command too.
  Without a queued link, expiry enters `Stalled` with `Redraw`; it emits no `DropDeepLink`
  because no payload was dropped. Old expiry events and tagged results leave later flows
  unchanged. An untagged nonfatal background error does not answer the poll.
- Every exit from `Checking` emits `RetirePasskeyPoll` first, including resumed
  sign-in, fatal failure, a normal answer and a fresh challenge. Retirement is
  idempotent for completed work and cancels its deadline and remaining work.
- The wiring runner fences session commits by active auth attempt and worker
  generation **before** cancellation/abort. Aborting a future alone is insufficient.
  Retired results cannot persist or publish a session. Retire superseded auth work
  before publishing untagged resumed `SignedIn`; the UI effect repeats that retirement
  before clearing secrets. Events from retired worker generations are filtered out.
- Poll execution leaves the dispatcher available for retirement. All command terminal
  answers echo their attempt, use the current worker generation and the existing
  background runtime. Dead-worker failure still requires restart; live command deadlines
  are not a reason to issue Retry to an exited worker.

The former ignored feature stub `wiring_runner_resolves_poll_completion_vs_deadline_atomically`
is now a real test in `crates/ente-sync/src/auth_runner_tests.rs`. It drives both
orderings through a controlled clock, commit barriers, durable fixture vault and
runner emitter. No real service was used. Other tests cover retirement, replay,
worker-generation rejection, and queued deadlines for every auth command variant.
