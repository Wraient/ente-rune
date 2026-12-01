# S3 auth flow design: login / sign-out UI

Status: design (not implemented). Owner: `features/ente-feature-auth` (new).
Reference rev: ente `82415edd33928745d9b0ac1b2eccbe6755d7ee7d`
(`vendor/ente/VENDOR.md`; inventory `docs/research/ux-inventory.md` §1.1).

Scope: email entry → SRP password → email OTT verify → TOTP 2FA →
passkey (browser handoff) → recovery-key entry → resume-at-startup →
sign-out. Signup, plan picker, recovery-key generation, change
password/email, sessions list and delete-account are out of scope
(the login form links out to the browser for signup; see §8 Q1).

## 1. Behaviour reference (official app)

### 1.1 Web login flow

| Step | Official source | Behaviour |
|---|---|---|
| Root router | `web/apps/photos/src/pages/index.tsx:1-197` | `/gallery` when `masterKey` + `authToken` exist; `/verify` when a partial local user email exists; preserves `?joinAlbum=` |
| Auth wiring | `web/apps/photos/src/auth-page-config.ts:1-15` | Post-recovery-key destination is `/plan` |
| Login form | `web/packages/accounts/components/auth/LoginForm.tsx` | Collects email only; success triggers OTT send and routes to `/verify` |
| Signup form | `web/packages/accounts/components/auth/SignUpContents.tsx`, `SignUpForm.tsx` | Name, email, passphrase + confirm, ToS checkbox, optional referral code (out of S3 scope) |
| Email OTT verify | `web/packages/accounts/pages/verify.tsx`, `VerifyEmailForm.tsx` | 6-digit OTT, `/^\d{6}$/` auto-submits; dispatches to TOTP `/two-factor/verify`, passkey `/passkeys/finish`, or key derivation `/credentials` |
| SRP password | `web/packages/accounts/pages/credentials.tsx`, `CredentialsForm.tsx`, `services/srp.ts` | SRP + Argon2/kek decryption of `encryptedKey`; "Forgot password?" routes to `/recover` |
| TOTP 2FA | `web/packages/accounts/pages/two-factor/verify.tsx`, `TwoFactorForm.tsx` | 6-digit TOTP verify |
| 2FA recovery | `web/packages/accounts/pages/two-factor/recover.tsx` | Recovery via 2FA recovery key / secret |
| Recovery | `web/packages/accounts/pages/recover.tsx`, `RecoveryForm.tsx` | Restores `masterKey` from 24-word mnemonic or hex key, then re-encrypts or prompts a new password |
| Recovery-key generation + plan | `web/packages/accounts/pages/generate.tsx`, `RecoveryKeyForm.tsx`; `web/apps/photos/src/pages/plan.tsx` | Generate + confirm-saved 24-word key, then `/plan` (out of S3 scope) |
| App lock | `web/apps/photos/src/components/app-lock/LockScreenContents.tsx` | PIN / OS biometric gate (out of S3 scope) |

Layout numbers (measured DOM, `docs/reference/web-ui/README.md`):
auth card `1032 × 710` (`br: 24px`); brand panel `440 × 710`
green `#08c225` (`color(display-p3 0.03137 0.76078 0.1451)`) with
`42px/50px` Outfit heading + ducky art; form `592 × 710`
(`#252525` dark / `#fff` light); `30px/38px` Outfit screen title;
input and primary button `400 × 52` (`br: 16px` / `20px`); input
fill `#1a1a1a` dark; body Inter `16px`; links `14px 600` green
`#08c225`. Motion: `shellReveal 620ms`, `brandCopyReveal 520ms`
(`AuthPageShell.tsx:141,249,503,536`, easing
`cubic-bezier(0.22, 1, 0.36, 1)`); Rune matches positions and
timing approximately, no exact spring copy. Responsive breakpoints
`640 / 1024 / 1600px` (`AuthPageShell.tsx:253-271`): S3 targets the
`>=1024px` two-column card (desktop window is `1170 × 710`,
`crates/ente-ui/src/tokens.rs:110`); the `<640px` sheet and
`>=1600px` wide card are follow-ups.

### 1.2 Passkey: open-browser handoff (decision)

S3 supports passkey second factor **only** via the official desktop
pattern: open the system browser, poll, return via deep link. Do not
build in-app WebAuthn (Rune has no WebAuthn API and the OS
credential UI lives in the browser).

| Official source | Behaviour to match |
|---|---|
| `web/apps/photos/src/components/auth/PasskeyVerificationForm.tsx` | Polling status card with Reopen-browser and Check-status controls |
| `web/packages/accounts/pages/passkeys/{finish.tsx,recover.tsx}`, `services/passkey.ts` | Verification page + recovery variant |
| `desktop/src/main.ts:121-140` (`ente://app` scheme, `openEnteURL`) | Deep link return to the desktop app |
| `vendor/ente/accounts/src/login.rs:112-143` (`passkey_url`, `poll_passkey`) | URL builder (redirect `ente://app`) + `GET /users/two-factor/passkeys/get-token`: `400` = still pending (`None`), `404/410` = expired (`SecondFactorSessionExpired`), else the verified `AuthResponse` (`vendor/ente/accounts/src/client.rs:521-543`) |

Headless gap (step PR-1, §7): `crates/ente-sync` today only emits
`Event::Unsupported { url }` for `Command::Passkey`
(`crates/ente-sync/src/runner.rs:232-237`) with the URL built at
redirect `ente://app` (`runner.rs:308-314`). There is no resend or
poll command. PR-1 adds `Command::ResendEmailCode`,
`Command::PollPasskey { attempt }` (calls `poll_passkey`; `None`
re-arms the poll timer, it never fails the login) and the error
taxonomy in §3.4.

### 1.3 Desktop session + logout reference

| Official source | Behaviour to match |
|---|---|
| `desktop/src/main/services/store.ts:16-26` (`safeStorage.encryptString/decryptString`, base64 in `safeStorage.json`), `desktop/src/main/ipc.ts:148-155` | Master key in OS keychain; S3 uses service `io.ente.rune` (`crates/ente-sync/src/session.rs:88`) |
| `web/packages/base/session-storage.ts` (`saveMasterKeyInSessionAndSafeStore` catches a failed save, keeps key in session storage) | Keyring outage keeps the session in memory only (`CredentialStorage::MemoryOnly`, `session.rs:405-414`); S3 surfaces the `Event::SessionStorage` value and asks before enabling the plaintext fallback |
| `web/apps/photos/src/services/logout.ts`, `web/packages/accounts/services/logout.ts`, `desktop/src/main/services/logout.ts`, `desktop/src/main/ipc.ts:351` | Stop uploads/ML/exports, reset download-manager URLs, clear IndexedDB `ente-files` + blob cache + `safeStorage` master key + app lock, `watchReset`, clear pending streams. S3 equivalent: tombstone → revoke `POST /users/logout` (best-effort) → clear replica + owner cache + credentials (§3.5) |

Endpoint switching: the login screen has no server picker in the
official app (only Preferences `Custom domains: None` and the
non-prod `DevSettingsDialog` 7-tap, `ux-inventory.md` §1.1/§1.8).
S3 likewise fixes the endpoint from `Config::endpoint`
(default `https://api.ente.io`, `crates/ente-sync/src/lib.rs:40-50`)
into `AccountsClientConfig::with_origin`
(`vendor/ente/accounts/src/types.rs:37-47`); every record is already
per-endpoint scoped (keyring identity, fallback file, counter,
tombstone: `session.rs:87-103,251-255,346-351`). Custom-server UI is
Q3 (§8).

## 2. Headless side (already exists)

Engine API: `crates/ente-sync/src/lib.rs:53-122` (`Command`,
`Event`, `CredentialStorage`); runner: `crates/ente-sync/src/runner.rs`;
vault: `crates/ente-sync/src/session.rs`; UI-facing shim:
`crates/ente-sync/src/auth.rs`.

- `Engine::start` returns immediately; resume results arrive as
  `Event::AuthChanged` (`lib.rs:246`, `runner.rs:180-223`). At most
  one engine owns a data dir (`AlreadyRunning`, `lib.rs:366-393`).
- Resume never flashes the login screen: the UI boots into
  `Booting` (§3) and only leaves it on the first `AuthChanged`
  (`SignedIn { resumed: true }` → gallery, `SignedOut` → email).
  A `signed-out-*` tombstone blocks resume and finishes the
  interrupted cleanup first (`runner.rs:85-90,180-188`;
  review-checklist 3: durable first).
- `Vault::load` fails closed: corrupt counter → error, never resume
  (`session.rs:126-130`); unreadable keyring with no usable fallback
  → error, not silent sign-out (`session.rs:293-306`);
  endpoint mismatch → skipped (`session.rs:159-162`).
- Save ordering is epoch + generation (`session.rs:22-51`); a repair
  mints a fresh epoch that kills every older record at once
  (review-checklist 2).
- Logout (`runner.rs:518-592`): `mark_signed_out` first; revoke
  `POST /users/logout` best-effort (network failure still clears
  local state, only logs `revoke session`); `finish_sign_out`
  clears replica + cache + credentials and only then removes the
  tombstone (when a keyring handle exists). Any failure → headless
  `AuthState::SignOutFailed`; `Logout` retries
  (`auth.rs:16-19,59-60`).
- Credentials on `Command` are `Zeroizing<String>` (`lib.rs:54-79`);
  `AccountSecrets`/`AuthenticatedAccount` redact in `Debug`
  (`vendor/ente/accounts/src/types.rs:56-94`), as do
  `AuthResponse` and all TOTP/recovery request types
  (`vendor/ente/accounts/src/models.rs:76-99,134-142,309-316,346-354,394-402`).

### 2.1 `LoginFlow` → UI machine map (AGENTS.md "Upstream machines")

Upstream: `vendor/ente/accounts/src/login.rs:13-34`
(`LoginStep`, private `State`, `LoginFlow`).

| `LoginFlow` state / method | UI machine state (§3) | Notes |
|---|---|---|
| `prepare` → `LoginStep::EmailCode` (no SRP attrs, or `is_email_mfa_enabled`) | `EmailCode { .. }` | `login.rs:45-64`; `start` also sends the OTT (`login.rs:37-43` = `resend_code`, `login.rs:105-110`) |
| `prepare` → `LoginStep::Password` (SRP attrs, no email MFA) | `Password { .. }` | Same |
| `submit_code` in `EmailCode` → `verify_email` → `advance` | `EmailCode --Submit--> Busy --Advanced(Password)--> Password`, or `--Advanced(SecondFactor)--> SecondFactor` | `login.rs:88-103,152-167` |
| `State::Password(None)` + `submit_password` → `login_with_srp` → `advance` | `Password --Submit--> Busy --Advanced(SecondFactor)--> SecondFactor`, or `--Authenticated--> SignedIn` (legacy unlock path, `login.rs:70-80`) | Wrong password surfaces as `Error::IncorrectPassword` (`vendor/ente/accounts/src/error.rs:23-24`) |
| `State::Password(Some(response))` + `submit_password` → local kek unlock | Same UI transition; failure is `IncorrectPassword` without network | `login.rs:70-80` |
| `advance` with `is_mfa_required \|\| is_passkey_required` → `LoginStep::SecondFactor { totp, passkey }` | `SecondFactor { totp_allowed, passkey_url }` | `login.rs:152-158`; `AuthResponse::{is_mfa_required,is_passkey_required,get_two_factor_session_id}` (`models.rs:101-116`) |
| `submit_code` in `SecondFactor` → `verify_totp` → `advance` | `SecondFactor --SubmitTotp--> Busy --Authenticated--> SignedIn` | `login.rs:91-97`; wrong code `IncorrectTotp` (`error.rs:77-78`) |
| `passkey_url` / `poll_passkey` | `SecondFactor --OpenPasskey--> PasskeyWaiting --Polled--> SignedIn`, `--PollAgain--> PasskeyWaiting` | `login.rs:112-143`; needs PR-1 `PollPasskey` command (§1.2) |
| `LoginStep::Complete(account)` → vault `save` → `SignedIn`, or `SignedOut` when save fails | `Busy --Authenticated--> SignedIn`, `Busy --SaveFailed--> SignedOut` (error kept) | `runner.rs:315-346`; save failure never resumes a half-written session |
| `recover_account(response, mnemonic-or-hex)` | `Password --Recover--> Recovery --SubmitRecovery--> Busy --Authenticated--> SignedIn` | `login.rs:208-231`; wrong key `IncorrectRecoveryKey`, malformed `MalformedRecoveryKey` (`error.rs:29-33`) |
| `resend_code` | `EmailCode --Resend--> EmailCode` (cooldown, same attempt lineage) | `login.rs:105-110`; needs PR-1 `ResendEmailCode` command |

Deliberate UI-only additions over `LoginFlow` (all presentation or
durability, no protocol change): `Booting` (resume without flash),
`Email` entry with validation, `Recovery` screen, `SigningOut`
(durable confirm), `SignOutFailed` with retry (mirrors headless
`auth.rs:16-19`), and attempt ids on every async completion
(review-checklist 8).

## 3. UI state machine (normative)

Lives in `features/ente-feature-auth` (depends on `ente-sync`,
`ente-ui`; never on another feature). AGENTS.md shape:

```rust
pub fn step(state: &mut AuthState, event: AuthEvent) -> Vec<AuthEffect>
```

`step` is pure: it never performs I/O, timers, redraws or focus
moves; the app shell runs the returned effects (engine `send`,
open-browser, timers, waker). No `bool`/`Option`-encoded modes, no
`loading` flags (review-checklist 7). Every async completion carries
the `attempt` it answers; a completion whose attempt does not equal
the state's attempt changes nothing (review-checklist 8).
Cancellation by supersede (user edits email, navigates back, new
submit) is not an error and consumes no retry (review-checklist 9).

```rust
pub type Attempt = u64; // 1, 2, 3… per login try; 0 is never issued

pub enum AuthState {
    /// Starting up; engine resume not yet answered. Renders the
    /// splash scene only (§4). No login form is ever shown here.
    Booting,
    /// Email entry. No attempt in flight.
    Email { email: EmailField },
    /// A submit is in flight; the form it came from is kept so a
    /// failure can return to it with its text intact.
    Busy { attempt: Attempt, return_to: Box<AuthState> },
    /// OTT sent, awaiting the 6-digit code.
    EmailCode { attempt: Attempt, email: String, can_resend_at: Instant, wrong: u32 },
    /// SRP password entry.
    Password { attempt: Attempt, email: String, caps_hint: bool },
    /// Second factor. At least one of the two is always available
    /// (constructor invariant; `LoginStep::SecondFactor { totp: false,
    /// passkey: false }` is unreachable per `advance`, `login.rs:152-158`).
    SecondFactor { attempt: Attempt, totp_allowed: bool, passkey_url: Option<String> },
    /// Browser opened for passkey; polling.
    PasskeyWaiting { attempt: Attempt, url: String, polls: u32 },
    /// Recovery-key entry, reached from `Password` ("Forgot
    /// password?") or `SecondFactor` ("Recover account").
    Recovery { attempt: Attempt, return_to: Box<AuthState> },
    /// Field-level or flow-level failure with the form state to
    /// return to. Never carries secrets (§5).
    Failed { attempt: Attempt, error: AuthError, return_to: Box<AuthState> },
    /// Signed in. `resumed` mirrors headless `SignedIn { resumed }`
    /// (`auth.rs:12-15`). `storage` is `None` until the engine's
    /// `SessionStorage` report arrives (exactly one meaning: not yet
    /// reported — never a second encoding of signed-out).
    SignedIn { user_id: i64, resumed: bool, storage: Option<ente_sync::CredentialStorage> },
    /// Sign-out confirm dialog over the signed-in content.
    SigningOut { user_id: i64 },
    /// Durable record written, cleanup running or finished-failed.
    /// Only `Logout` (retry) and engine completions are accepted.
    SignOutFailed { user_id: Option<i64> },
}
```

`EmailField` is a struct, not a bare string: `{ text: String,
validity: EmailValidity }` with `EmailValidity: Empty | Invalid |
Valid` as its own enum (review-checklist 7: "absent" means one
thing — an empty field is not an error until submit).

```rust
pub enum AuthEvent {
    EngineAuthChanged(ente_sync::auth::AuthState),
    EngineError { operation: &'static str, message: String },
    // No EngineUnsupported: the passkey URL arrives inside headless
    // `SecondFactor { passkey_url }` (runner.rs:307-314), so a second
    // URL-carrying event would be a second source of truth.
    SessionStorage(ente_sync::CredentialStorage),
    EditEmail(String),
    SubmitEmail,
    SubmitCode(String),      // OTT or TOTP depending on state
    SubmitPassword,          // password moves via a Zeroizing handoff, never in the event
    ResendCode,
    ResendTick,              // cooldown timer fired
    OpenPasskey,
    BrowserOpened { attempt: Attempt },
    PasskeyPolled { attempt: Attempt, done: bool },
    Recover,
    SubmitRecovery,          // mnemonic moves via a Zeroizing handoff, never in the event
    Back,
    Retry,                   // from Failed: re-enter return_to with a fresh attempt lineage
    Restart,                 // from Failed/Recovery: back to Email, flow dropped
    RequestSignOut,
    ConfirmSignOut,
    CancelSignOut,
    // No SignOutDone/SignOutFailed events: both outcomes arrive as
    // `EngineAuthChanged(SignedOut | SignOutFailed)`, the single
    // source of truth (review-checklist 7).
}

pub enum AuthEffect {
    SendLoginStart { attempt: Attempt, email: String },
    SendPassword { attempt: Attempt },   // shell takes the Zeroizing password from the form buffer
    SendCode { attempt: Attempt },       // ditto for the code buffer
    SendResend { attempt: Attempt },
    SendPollPasskey { attempt: Attempt },
    SendRecovery { attempt: Attempt },   // ditto for the mnemonic buffer
    SendLogout,
    OpenBrowser { attempt: Attempt, url: String },
    ArmResendCooldown { secs: u64 },
    ArmPasskeyPoll { secs: u64 },
    Redraw,
    Focus(Field),
    ClearSecrets,            // zeroize + drop the password/code/mnemonic buffers
}
```

The secret handoff: password, OTT/TOTP and mnemonic live in the
view-layer form buffers (owned by the app shell, `Zeroizing`), never
in `AuthEvent` (events are `Clone + Debug` and get logged in tests).
`step` emits `Send*`; the shell `send`s the corresponding engine
`Command` with the buffer contents, then `ClearSecrets` zeroizes the
buffer that was consumed. `AuthError` and every log line never
contain the secret (§5).

### 3.1 Transitions

`B(n)` = `Busy { attempt: n, .. }`. Engine results arrive as
`EngineAuthChanged` / `EngineError`; the runner already maps
`LoginStep` → headless `AuthState` (`runner.rs:304-355`), so the UI
maps headless → UI 1:1:

| From | Event | To | Effects |
|---|---|---|---|
| `Booting` | `EngineAuthChanged(SignedIn { user_id, resumed: true })` | `SignedIn` (`storage: None` until `SessionStorage`) | `Redraw` |
| `Booting` | `EngineAuthChanged(SignedOut)` | `Email` (empty) | `Redraw`, `Focus(Email)` |
| `Booting` | `EngineAuthChanged(SignOutFailed)` | `SignOutFailed { user_id: None }` | `Redraw` |
| `Booting` | `EngineError` (resume failed) | `Failed` (return to `Booting`-as-`Email` empty; error kept) | `Redraw` |
| `Email` | `EditEmail(t)` | `Email` (revalidated) | `Redraw` |
| `Email` | `SubmitEmail` valid | `B(n+1)` | `SendLoginStart`, `ClearSecrets` (code buffers), `Redraw` |
| `Email` | `SubmitEmail` empty/invalid | `Email` (validity shown) | `Redraw`, `Focus(Email)` |
| `B(a)` | `EngineAuthChanged(Password)` | `Password { attempt: a, .. }` | `Redraw`, `Focus(Password)` |
| `B(a)` | `EngineAuthChanged(EmailCode)` | `EmailCode { attempt: a, wrong: 0, cooldown 30s }` | `ArmResendCooldown`, `Redraw`, `Focus(Code)` |
| `B(a)` | `EngineAuthChanged(SecondFactor { totp, passkey_url })` | `SecondFactor { attempt: a, .. }` | `Redraw`, `Focus(Code or PasskeyButton)` |
| `B(a)` | `EngineAuthChanged(SignedIn { user_id, resumed: false })` | `SignedIn` (`storage: None` until `SessionStorage`) | `ClearSecrets`, `Redraw` |
| `B(a)` | `EngineAuthChanged(SignedOut)` (save failed path, `runner.rs:341-344`) | `Failed` (`SaveFailed`, return `Email`) | `Redraw` |
| `B(a)` | `EngineError { .. }` for attempt `a` | `Failed` (mapped §3.4, return `return_to`) | `ClearSecrets`, `Redraw` |
| `B(a)` | `EngineError`/`EngineAuthChanged` for attempt `!= a` | no change | none (stale; review-checklist 8) |
| `EmailCode { a, .. }` | `SubmitCode` (6 digits) | `B(a)` (return_to = this `EmailCode`) | `SendCode`, `Redraw` |
| `EmailCode` | `SubmitCode` (not 6 digits) | unchanged + inline hint | `Redraw` (no engine traffic) |
| `EmailCode { a, .. }` | `ResendCode` (cooldown over) | `EmailCode` (cooldown re-armed) | `SendResend`, `ArmResendCooldown`, `Redraw` |
| `EmailCode` | `ResendCode` (cooldown armed) | unchanged | none |
| `EmailCode` | `ResendTick` | `EmailCode` (resend enabled) | `Redraw` |
| `Password { a, .. }` | `SubmitPassword` (non-empty) | `B(a)` (return_to = this `Password`) | `SendPassword`, `Redraw` |
| `Password` | `SubmitPassword` (empty) | unchanged + hint | `Redraw` |
| `Password` | `Recover` | `Recovery { attempt: a, return_to: Password }` | `ClearSecrets`, `Redraw`, `Focus(RecoveryKey)` |
| `SecondFactor { a, totp_allowed: true, .. }` | `SubmitCode` (6 digits) | `B(a)` | `SendCode`, `Redraw` |
| `SecondFactor { a, totp_allowed: false, .. }` | `SubmitCode` | unchanged + hint ("use your passkey") | `Redraw` |
| `SecondFactor` | `Recover` | `Recovery` (return_to = this `SecondFactor`) | `ClearSecrets`, `Redraw` |
| `SecondFactor { a, passkey_url: Some(u), .. }` | `OpenPasskey` | `PasskeyWaiting { attempt: a, url: u, polls: 0 }` | `OpenBrowser`, `ArmPasskeyPoll`, `Redraw` |
| `PasskeyWaiting { a, .. }` | `BrowserOpened` | `PasskeyWaiting` | `ArmPasskeyPoll`, `Redraw` |
| `PasskeyWaiting { a, .. }` | `PasskeyPolled { attempt: a, done: true }` + `EngineAuthChanged(SignedIn)` | `SignedIn` | `Redraw` |
| `PasskeyWaiting { a, polls, .. }` | `PasskeyPolled { attempt: a, done: false }` | `PasskeyWaiting { polls: polls + 1 }` | `ArmPasskeyPoll`, `Redraw` |
| `PasskeyWaiting` | `PasskeyPolled { attempt: != a }` | unchanged | none (stale) |
| `PasskeyWaiting` | `EngineError(SessionExpired)` | `Failed` (restart-only, §3.4) | `ClearSecrets`, `Redraw` |
| `PasskeyWaiting` | `Back` | `SecondFactor` (same attempt lineage) | `Redraw` |
| `Recovery { a, .. }` | `SubmitRecovery` (non-empty) | `B(a)` (return_to = this `Recovery`) | `SendRecovery`, `Redraw` |
| `Recovery` | `Back` | `return_to` | `ClearSecrets`, `Redraw` |
| `Failed { error: e, return_to, .. }` | `Retry` (e retryable, §3.4) | `return_to` (user resubmits; the submit mints a fresh attempt per §3.2 — secrets were cleared, so `Retry` never auto-resubmits a password/code) | `Redraw`, focus per state |
| `Failed` | `Restart` | `Email` (empty) | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `Failed` | `Back` | `return_to` | `Redraw` |
| `SignedIn { user_id, .. }` | `RequestSignOut` | `SigningOut { user_id }` | `Redraw` |
| `SigningOut` | `CancelSignOut` | `SignedIn` | `Redraw` |
| `SigningOut { user_id }` | `ConfirmSignOut` | `SignedIn` (awaiting engine) + dialog "Signing out…" | `SendLogout`, `Redraw` |
| `SigningOut`/`SignedIn` | `EngineAuthChanged(SignedOut)` | `Email` (empty) | `ClearSecrets`, `Redraw`, `Focus(Email)` |
| `SigningOut`/`SignedIn` | `EngineAuthChanged(SignOutFailed)` | `SignOutFailed { user_id }` | `Redraw` |
| `SignOutFailed { u }` | `ConfirmSignOut` (retry) | unchanged (+ spinner) | `SendLogout`, `Redraw` |
| `SignedIn { storage: None, .. }` | `SessionStorage(s)` | `SignedIn { storage: Some(s), .. }` | `Redraw` (shell shows the §5.3 memory-only notice when `s == MemoryOnly`) |
| `SignedIn { storage: Some(_), .. }` | `SessionStorage` (duplicate) | unchanged | none |
| any login state | `EngineAuthChanged(SignedIn { resumed: true })` | `SignedIn` (resumed wins; supersedes the login) | `ClearSecrets`, `Redraw` |

`Submit*` while `Busy` is impossible (the form is inert; buttons
disabled) — there is no transition to miss. `SubmitEmail` from any
non-`Email` state is ignored. `RequestSignOut` is only accepted in
`SignedIn`. Constructor invariants (checked by the property test,
§6.c): `Busy.return_to` and `Failed.return_to` are always form
states (`Email`, `EmailCode`, `Password`, `SecondFactor`,
`Recovery`) — never `Booting`, `Busy`, `Failed`, `SignedIn`,
`SigningOut` or `SignOutFailed` — so chains are at most two hops
(`Failed` → `Recovery` → form).

### 3.2 Attempt discipline

- The UI owns a monotonic `next_attempt`; every `Send*` that starts
  server work carries a fresh attempt. Engine completions are
  accepted only when their attempt equals the state's attempt.
- Resend and passkey polls reuse the login attempt lineage (they
  answer the same `LoginFlow`); polls carry `polls` count only for
  the UI ("Checking… (n)"), never as retry budget — polling is
  unbounded until Back/restart, matching the official card which
  polls until the user leaves.
- `Busy` has no timeout of its own: the engine's HTTP layer retries
  internally (`http::retry` in every client method,
  `client.rs:239-267,521-543`); a hung engine surfaces via the
  existing `Event::Error`, never via a UI timer (review-checklist 15:
  no idle timers; the only armed timers are resend-cooldown and
  passkey-poll, both disarmed on state exit).

### 3.3 Resend cooldown

30s after each send (official web throttles OTT resend; exact value
is a UI choice, recorded here so the verifier can check it).
`ResendTick` only flips the button; `ResendCode` while armed is a
no-op. Cooldown expiry never touches the engine.

### 3.4 Error taxonomy (exhaustive over `vendor/ente/accounts/src/error.rs`)

The runner forwards failures as `Event::Error { operation: "auth",
message }` (`runner.rs:295-302`) where `message` is the `Display`
of `Error`. The UI classifies by variant (PR-1 makes the runner
send a stable `operation`/code pair; until then match on the
message prefix — the strings below are the exact `#[error(...)]`
texts in `error.rs`):

| Variant (`error.rs`) | UI error | Retryable? | Destination |
|---|---|---|---|
| `IncorrectPassword` (`:23`) | field error on password | yes | `Failed` → `Password` |
| `IncorrectEmailVerificationCode` (`:68`) | field error, `wrong + 1` | yes (< 5) | `Failed` → `EmailCode` |
| `EmailVerificationCodeExpired` (`:71`) | "code expired, sent a new one" + auto-`SendResend` | yes | `EmailCode` (fresh cooldown) |
| `EmailVerificationRateLimited` (`:74`), `TotpRateLimited` (`:80`) | full error + "start over when ready" | no (flow dead) | `Failed` restart-only |
| `IncorrectTotp` (`:77`) | field error on TOTP | yes | `Failed` → `SecondFactor` |
| `SrpSessionExpired` (`:26`), `SecondFactorSessionExpired` (`:83`) | "session expired, start over" | no | `Failed` restart-only |
| `IncorrectRecoveryKey` (`:29`), `MalformedRecoveryKey` (`:32`) | field error on recovery key | yes | `Failed` → `Recovery` |
| `NotRegistered` (`:54`) | "no account for this email" + signup-link | no | `Failed` → `Email` |
| `SessionInvalid` (`:89`) | "signed out, sign in again" | no | `Failed` → `Email` |
| `Http` transport (timeout/DNS/reset; `http::Error`) | "no connection, retry" | yes | `Failed` → `return_to`, `Retry` resubmits |
| `MissingKeyAttributes`, `InvalidKeyAttributes`, `Protocol`, `Decode`, `Crypto`, `Srp`, `SessionIdsUnsupported` | "unexpected response, try again; if it repeats, report it" + detail for logs | yes once, then restart | `Failed` → `return_to` |
| save failure (`EngineAuthChanged(SignedOut)` after submit) | "could not save the session, nothing was kept; try again" | yes | `Failed` → `Email` |

Rate-limit and expiry variants end the `LoginFlow` server-side
(the session ids are dead), so the UI must not offer in-place
retry — only `Restart`. This is the one place the UI needs
server-state knowledge, and it comes from the variant, not from
guessing.

### 3.5 Sign-out (durable first)

1. `RequestSignOut` opens the confirm dialog (`SigningOut`); nothing
   is written or revoked yet — cancel is free.
2. `ConfirmSignOut` sends one `Command::Logout`. The runner writes
   the tombstone *before* revoking or clearing (`runner.rs:522-534`;
   review-checklist 3) and revokes best-effort (`runner.rs:535-547`).
3. The UI shows the signed-out screen only on
   `EngineAuthChanged(SignedOut)`. Showing it earlier would lie
   about durability (review-checklist 3).
4. `EngineAuthChanged(SignOutFailed)` → `SignOutFailed` screen:
   "Sign-out didn't finish. Nothing was revoked or removed. [Try
   again]". Retry re-sends `Command::Logout`; the tombstone makes a
   killed-then-restarted app finish the job (`runner.rs:85-90`).
5. Two-failure case (review-checklist 4): revoke fails *and* local
   clear fails → record stays, credentials stay, UI stays
   `SignOutFailed`; restart retries the rest. Revoke failure alone
   still completes the logout (server session dies on token expiry;
   local state is what the UI promises).

## 4. Screens

Shell for every state: the §1.1 auth card (two-column `>=1024px`;
single centered `592px` form column below that — implementer picks
the `640px` stacking, verifier checks at `1170 × 710` and `600 × 710`).
Brand panel: green `#08c225`, Outfit `42/50` heading, ducky art
(stand-in glyph until an asset lands; ledger notes the gap), form
title Outfit `30/38`, inputs `400 × 52 br 16`, primary button
`400 × 52 br 20` green, links `14px 600` green. Tokens:
`crates/ente-ui/src/tokens.rs` (extend with auth greens
`#08c225/#069d1e`, auth field fills `#1a1a1a` dark / `#fff` light,
auth strokes — all cite `ux-inventory.md` §0.2). Dark card `#252525`,
light `#fff` (`docs/reference/web-ui/README.md` auth-shell row).

| State | Screen | Official match | `--scene` (light + dark) |
|---|---|---|---|
| `Booting` | Splash: centered ducky + spinner, no form (anti-flash) | New (no official equivalent; required by "no login screen flash") | `auth-booting` |
| `Email` | Email entry + Continue; invalid → inline hint; signup link opens browser | `LoginForm.tsx` layout in `AuthPageShell` card | `auth-email` |
| `EmailCode` | 6-digit code, auto-submit on `/^\d{6}$/`, resend-with-cooldown, "wrong email? back" | `VerifyEmailForm.tsx` (`verify.tsx`) | `auth-verify` |
| `Password` | Password entry (masked, show-toggle), Sign in, "Forgot password?" → `Recovery` | `CredentialsForm.tsx` (`credentials.tsx`); shot `01-login-password.webp` | `auth-password` |
| `SecondFactor` (totp) | 6-digit TOTP, "Recover account" → `Recovery` | `TwoFactorForm.tsx` (`two-factor/verify.tsx`) | `auth-2fa` |
| `SecondFactor` (passkey only) | "Continue with passkey" button + "use authenticator instead" if both | `PasskeyVerificationForm.tsx` polling card | `auth-passkey` |
| `PasskeyWaiting` | Status card: spinner, "Waiting for browser…", Reopen browser + Check now + Back | Same card, polling controls | `auth-passkey-waiting` |
| `Recovery` | 24-word mnemonic / hex input, Recover, Back, "where do I find it?" help text | `RecoveryForm.tsx` (`recover.tsx`); entry only — re-encrypt/new-password afterwards is out of scope (Q4) | `auth-recover` |
| `Busy` | Same screen as `return_to`, inputs inert, button spinner | Official disables the form during submit | covered by each scene's `busy` variant (verifier: one, e.g. `auth-password` busy) |
| `Failed` | Same screen + error: field error under the field, flow error as banner; restart-only errors show Start-over only | Official inline errors + verify-rate-limit text (`error.rs:74-81`) | `auth-error` (flow banner) + field-error variants of `auth-verify`/`auth-2fa` |
| `SigningOut` | Confirm dialog over content: "Sign out on this device? Downloads and cached photos are removed." [Cancel] [Sign out] (danger) | `DeleteAccount.tsx:48-67` sheet is the closest official dialog (`maxWidth: 620px`); danger token `#f63a3a`/`#ea3f3f` | `signout-confirm` |
| `SignOutFailed` | Error dialog/screen + Try again (no cancel-to-signed-in lie: session may still exist) | New (official has no durable-logout-failed screen; required by review-checklist 3) | `auth-signout-failed` |

Keyboard: `Enter` submits, `Esc` = Back/Cancel (never submits),
`Tab` order field → primary → links. Focus moves come only from
`Focus(Field)` effects.

Missing reference shots (implementer captures before building;
`docs/reference/web-ui/README.md` skipped landing + email entry
because the shared browser context could not sign out):
`auth-email`, `auth-verify`, `auth-2fa`, `auth-passkey`,
`auth-passkey-waiting`, `auth-recover`, signup (out of scope, for
the link target), `/plan` (out of scope). Existing:
`01-login-password.webp` (+ `-light`) for `auth-password`.

## 5. Security rules (normative)

1. Password/OTT/TOTP/mnemonic are `Zeroizing` from keystroke buffer
   to engine `Command`; `ClearSecrets` runs on every path out of a
   submit (`Busy → Failed`, `→ SignedIn`, Back, Restart). Never
   `Clone` a secret into `AuthState`/`AuthEvent`/`AuthEffect`.
2. No secret in logs, error text, snapshots or scene fixtures
   (review-checklist 6): `AuthError` carries a `kind` enum + counts
   only; `Display` uses fixed strings (§3.4). Fixtures use
   `user@example.com` / `000000` (the 6-digit shape without a real
   code path). Upstream already redacts tokens/keys/session ids in
   `Debug` (§2); the feature crate adds a test asserting
   `format!("{:?}", event/state)` contains none of its sentinel
   secrets.
3. Keyring failures fail closed (review-checklist 1, 5):
   `Vault::new` errors unless the failure is `NoStorageAccess` /
   `PlatformFailure` (`session.rs:87-94`); `load` errors rather than
   signing out silently (§2). The UI treats `MemoryOnly`
   (`Event::SessionStorage`) as "signed in for this run only" and
   offers the opt-in plaintext fallback behind an explicit checkbox
   (default off, `Config::plaintext_session_fallback`,
   `lib.rs:32-36`) — never silently.
4. `SignedOut` is emitted only after the tombstone + clear are
   durable (§3.5; review-checklist 3). The confirm dialog promises
   only what `finish_sign_out` guarantees: replica + cache +
   credentials gone.
5. No crypto, Argon2, filesystem or network work in view/input/frame
   callbacks (review-checklist 14; PLAN D3): the shell sends engine
   commands from effect handling, never from `view`. Idle arms no
   timers except resend-cooldown / passkey-poll, disarmed on exit
   (review-checklist 15).
6. Error text never echoes input (review-checklist 6): email may be
   shown back on the form it was typed in, never inside an error
   string; serde/HTTP error displays go to logs only after the
   PR-1 code-pair change (§3.4), and even then only the variant
   prefix.

## 6. Test plan

Unit tests (feature crate, synchronous `step`, fake clock): one per
§3.1 row, named after the behaviour, each failing without its fix
(review-checklist 17). Mandatory edge list: stale completion ignored
(`B(a)` + answer for `a-1` and `a+1`); `SubmitCode` with 5/7 digits
sends nothing; `ResendCode` while armed sends nothing; `Submit*`
in `Busy` impossible-by-construction (attempt to construct it must
not compile — keep submit buttons out of the `Busy` view);
`Totp`-only submit in passkey-only `SecondFactor` sends nothing;
`ConfirmSignOut` twice sends `Logout` twice (idempotent retry);
`EngineAuthChanged(SignedIn resumed)` during `PasskeyWaiting`
wins; `Failed` carries no secret (`Debug` scrub test, §5.2);
`SecondFactor { totp: false, passkey_url: None }` unconstructible.

Property test (model-based, `proptest` or `arbitrary`-driven event
sequences over the §3 enums, cap attempts at 3, codes drawn from
`{"12345","123456","abcdef"}` so the 6-digit branches hit,
review-checklist 20). Invariants after every event: (a) at most one
of resend-cooldown / passkey-poll armed, and only in
`EmailCode`/`PasskeyWaiting`; (b) every `Send*` carries a fresh
attempt `> 0`, never reused; (c) `Busy`/`Failed` `return_to` is always a form state and chains
are ≤ 2 hops (§3.1); (d) `SignedIn` reachable
only via an `EngineAuthChanged(SignedIn)` event, never via input
events; (e) no `OpenBrowser` without `Some(passkey_url)`; (f)
expectations are literals/hand-rolled oracle, never the
implementation's helpers (review-checklist 18); deterministic
(fake clock, no sleeps — review-checklist 19).

Real service (credentials from `~/.config/ente-rune/env`, sourced
never printed, PLAN §Resources): **at most 1 password login per
verification run**; prefer session resume (login once, restart,
assert no `auth-email` flash and `SignedIn { resumed: true }`).
Cover with the real account: resume, wrong-password error text,
expired-OTT path only if a spare OTT request is acceptable (else
mock). Everything else (TOTP, passkey, rate limits, save failure,
keyring outage) against a fake engine implementing the §3.1
headless→UI mapping. Upstream `LoginFlow` museum tests stay the
protocol oracle (`vendor/ente/accounts/tests/`).

Stays untested: system-browser handoff end-to-end (manual: click
through once per OS); per-OS keyring backends (CI has no Secret
Service; manual matrix note); Argon2 timing on low-end hardware
(perf claim needs a paired run, PLAN D6 — not this slice); pixel
equality with the official card (eyeball the `--snap` PNGs
light+dark against `01-login-password*.webp` instead).

## 7. Implementation steps (2–4 PRs, each independently verifiable)

1. **Headless gaps** (`crates/ente-sync`): `Command::ResendEmailCode`
   → `resend_code`; `Command::PollPasskey { attempt }` →
   `poll_passkey` (`None` → new poll timer event, `Some` → existing
   advance path); `Command::RecoverAccount(Zeroizing<String>)` →
   `recover_account` on the held flow response (error
   "login has not started / restart login" when no response is
   held); stable `Event::Error { operation, code }` pairs for §3.4
   (code = the `Error` variant name). Verify: existing
   `session_tests`/`runner_tests` + new headless tests incl. poll
   `None` re-arm and recovery with a bad key; `scripts/test.sh -p
   ente-sync`.
2. **Feature machine + tests** (`features/ente-feature-auth`):
   §3 enums + `step` + error classifier + unit tests for every §3.1
   row + property test with §6 invariants. No Rune views yet.
   Verify: `scripts/test.sh -p ente-feature-auth`, guardrails naming
   (`ente-feature-*`), `#![forbid(unsafe_code)]`, 800-line cap.
3. **Views + scenes + wiring** (`features/ente-feature-auth` view,
   `crates/ente-ui` auth tokens, `apps/desktop` scene list +
   composition): §4 screens, both themes, `ClearSecrets` plumbing in
   the shell, browser-open + poll-timer effect runners, sign-out
   confirm wired to settings/account surface. Verify: every §4
   `--scene` snaps light+dark, eyeballed against §1.1 shots;
   `scripts/guardrails.sh`; real-account resume check (≤1 login).
4. *(Only if 3 overflows)* **Passkey deep-link return**: handle
   `ente://app/passkeys/finish` to cut polling short. Otherwise part
   of 3.

## 8. Open questions (recommendations)

1. **Signup in S3?** Recommend no: login + "Create account" link
   that opens the browser. Signup needs plan/recovery-key flows
   (`generate.tsx`, `/plan`) — a slice of its own.
2. **Passkey poll cadence?** Recommend 2s + manual "Check now",
   mirroring `PasskeyVerificationForm.tsx`; bounded only by leaving
   the screen.
3. **Custom-server field on the login screen?** Recommend defer:
   official app has none (§1.3); self-host users get a settings/dev
   entry later. Endpoint stays a `Config` value in S3.
4. **Post-recovery re-encrypt / new-password?** Recommend defer:
   S3 recovers the session; password change rides the settings
   slice (`lifecycle.rs:128` exists for it).
5. **2FA-recovery via TOTP recovery key on the TOTP screen?**
   Recommend yes, small: it reuses the `Recovery` screen with
   `recover_two_factor` (`lifecycle.rs:227-251`) in PR-1/2.

## 9. What was (not) verified

- No local `../ente` clone exists in this environment (parent holds
  only worktree checkouts), so official-app behaviour comes from
  `docs/research/ux-inventory.md` (measured at rev `82415ed`) and
  the vendored crates at rev `82415ed` (`vendor/ente/VENDOR.md`) —
  not from freshly read `web/` sources. A verifier with the clone
  should spot-check the §1 paths, especially
  `PasskeyVerificationForm.tsx` controls and `verify.tsx`
  auto-submit.
- No cargo was run (another agent is compiling; disk is tight).
  `scripts/guardrails.sh` only; code-level claims cite file:line
  read in this session.
- `LoginFlow::submit_password` legacy unlock (`login.rs:70-80`)
  auto-enrols SRP server-side with only a `log::warn` on failure —
  the UI treats it as success (server is source of truth on next
  login); flagging in case the verifier wants an explicit state.



