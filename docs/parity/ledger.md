# Electron parity ledger

Reference: [ente-io/ente](https://github.com/ente-io/ente), web/apps/photos and
desktop/. Source inventory: docs/research/ux-inventory.md (2026-12-01).
This ledger records implemented behavior; an empty shell is not library parity.

| Area | State | Evidence / difference |
| --- | --- | --- |
| Shell palette | S0 placeholder | web/packages/base/components/utils/theme.ts; dark #000/#1b1b1b, Photos accent #1db954; light tokens included |
| Rail and top bar | Differs (chosen for S0) | PhotosNavigationShell.tsx:151,176-178 sizes the rail 56px (`xs`) / 72px (`sm`+) and the top bar 60px / 76px. The 1170px desktop window is `sm`+, so Electron draws 72/76; S0 uses the compact 56/60 the plan asked for. Revisit in S2 against side-by-side screenshots. Letter glyphs stand in for Hugeicons until gallery work |
| Timeline, albums, settings | Pending | Shell destinations only; no files, account or settings behavior |
| Login, sync and viewer | Pending | PLAN slices S1–S4; no claim of parity |
