# Electron parity ledger

Reference: [ente/ente](https://github.com/ente/ente), web/apps/photos and
desktop/. Source inventory: docs/research/ux-inventory.md (2026-12-01).
This ledger records implemented behavior; an empty shell is not library parity.

| Area | State | Evidence / difference |
| --- | --- | --- |
| Shell palette | S0 placeholder | web/packages/base/components/utils/theme.ts; dark #000/#1b1b1b, Photos accent #1db954; light tokens included |
| Rail and top bar | Differs (chosen for S0) | PhotosNavigationShell.tsx:151,176-178 sizes the rail 56px (`xs`) / 72px (`sm`+) and the top bar 60px / 76px. The 1170px desktop window is `sm`+, so Electron draws 72/76; S0 uses the compact 56/60 the plan asked for. Revisit in S2 against side-by-side screenshots. Letter glyphs stand in for Hugeicons until gallery work |
| Timeline, albums, settings | Pending | Shell destinations only; no files, account or settings behavior |
| Login, session, sync, media fetch (headless) | S1 engine, no UI | `crates/ente-sync` drives vendored upstream `LoginFlow` (SRP, email OTP, TOTP) and `ente-photos` decrypt/interpret; production thumbnails use the same `thumbnails.ente.com/?fileID=` proxy as web/packages/gallery/services/download.ts. Passkey verification and trash browsing are not implemented |
| Undecryptable sync items | Differs (official is a bug) | web/packages/new/photos/services/collection.ts `getCollections`/`pullCollectionFiles` rethrow `collectionDecryptionError`, so one bad collection or file stops the pull before its cursor saves and blocks every later item and the trash. `crates/ente-sync/src/replica.rs` skips the item, commits the page, reports the ids and records them in the replica; a recorded file, or every membership in a recorded album, is not visible (fail closed: the unread update may have hidden or deleted it) until a readable update or a full resync |
| Session storage without a keyring | Matches | web/packages/base/session-storage.ts `saveMasterKeyInSessionAndSafeStore` catches a failed `saveMasterKeyInSafeStorage` (desktop/src/main/services/store.ts `safeStorage.encryptString`) and keeps the key only in session storage. `crates/ente-sync` keeps the session in memory (`CredentialStorage::MemoryOnly`) unless `Config::plaintext_session_fallback` opts in to a per-endpoint plaintext file |
| Login screens, viewer | Pending | PLAN slices S2–S4; no claim of parity |
| Auth UI (S3 design) | Designed, not implemented | `docs/design/auth.md`: email/OTT/SRP-password/TOTP/passkey-browser-handoff/recovery-entry/resume-no-flash/durable-sign-out mapped 1:1 to vendored `LoginFlow` (`vendor/ente/accounts/src/login.rs`); scenes `auth-booting/email/verify/password/2fa/passkey/passkey-waiting/recover/error/signout-confirm/signout-failed` |
| Passkey second factor | Differs (chosen: browser handoff) | Official desktop opens the system browser and returns via `ente://app` (`web/apps/photos/src/components/auth/PasskeyVerificationForm.tsx`, `desktop/src/main.ts`); S3 matches that, no in-app WebAuthn |
| Auth brand art | Differs (placeholder) | Official hero is `ente-login-ducky.riv` (fallback `/images/auth-ducky.svg`, ux-inventory §0.5); S3 ships a stand-in glyph until an asset lands |
| Signup, plan picker, recovery-key generation | Pending (out of S3) | `web/packages/accounts/components/SignUpContents.tsx`, `pages/generate.tsx`, `web/apps/photos/src/pages/plan.tsx`; login links out to the browser |
