# Slice B notes (interactive login)

Slice B must branch from `main` **after** slice A merges; do not open it as a stacked PR.
This branch (`wip/pr54-full`, head `68c5ee8`) keeps the full implementation and these
independent-review findings to fix when the PR is opened.

## Sol findings to fix

1. **Medium — typed backend errors.** `apps/desktop/src/auth_link.rs:100` maps every
   backend failure to `Transient`. Preserve typed, redacted kinds: wrong code, expired
   code, wrong password, expired session, per upstream
   `web/packages/accounts/pages/verify.tsx:133` and
   `services/verify-master-password.ts:63`; add one test per kind.
2. **Medium — classification belongs in the feature.** `auth_link.rs:120,242`: challenge
   reconstruction, factor policy, error classification and the resend machine belong in
   `ente-feature-auth`, not the app shell. Move them with their tests.
3. **Low — mock validation.** `mock_accounts_tests.rs:63`: the loopback accounts mock must
   validate email/code and reject wrong values. Mutation: an empty-code send must fail.
4. **Low — partial OTP a11y.** `wiring_tests.rs:137`: the OTP a11y assertion must inspect
   `accessibility_json()` while a code is only partially entered, not only after submit.

## Slice A base

Slice A (`feat(desktop): boot the engine after the first frame and resume a stored session`)
provides `EngineHandle`, the boot machine with the `Tx::read_presented` gate, resume, the
gallery link, and terminal `Unsupported` for every fresh-login submit. Rebase this branch
onto A's merge commit, then replace the temporary `Unsupported` path with the full
`AuthRequest` outbox/`AuthCommand`/`AuthResult` implementation and restore the
email → code → password → gallery e2e over `mock_accounts_tests`.
