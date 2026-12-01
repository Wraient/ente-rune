# Ente Photos Desktop + Web UX & Feature Inventory

Read-only inventory of [ente/ente](https://github.com/ente/ente/tree/82415edd33928745d9b0ac1b2eccbe6755d7ee7d) @ `82415ed` (paths below are relative to its root; `desktop/src`, `web/apps/photos/src`, `web/packages/*`, `rust/bindings/napi/photos`) as the UI/UX, behavioral, and native-feature reference for **ente-rune**.

> [!NOTE]
> Every path, symbol, hex color, pixel dimension, and constant below is directly from observed source files. Items inferred from framework defaults (e.g., standard MUI v9 breakpoint thresholds where `theme.ts` omits `breakpoints.values`) are explicitly marked **`[Inferred]`**.

---

## 0. Shared Architecture & Design Tokens

### 0.1 Runtime Topology
- **Electron shell**: `desktop/` (`electron: 42.11.18`, `electron-builder` v2.0.1-beta) registers privileged scheme `ente://app` (`desktop/src/main.ts:121-140`, `desktop/src/main/renderer.ts:8-11`) serving `out/` in production or proxying `http://localhost:3008` in dev, plus `stream://` (`desktop/src/main/stream.ts:19`).
- **Web app**: Next.js + React `19.3.1` + MUI `9.5.0` (`web/apps/photos/package.json`).
- **Default desktop window**: `1170 × 710` px (maximized on first launch unless saved unmaximized), minimum `200 × 200` px, `titleBarStyle: "hidden"`, closes via `window.hide()` to keep tray/watch folders/exports alive (`desktop/src/main.ts:199-243,374-396`).
- **Desktop viewport height offset**: Auth shell subtracts macOS/Windows/Linux titlebar overlay height via `calc(100svh - env(titlebar-area-height, 30px))` (`web/apps/photos/src/components/PhotosAuthShell.tsx`).

### 0.2 Colors & Theme Tokens

#### Main Photos App Theme (`photosTheme`)
Source: `web/packages/base/components/utils/theme.ts:63-411,777` (tokens injected as `--mui-palette-*` CSS variables + MUI theme).

| Token Group | Light Hex / RGBA | Dark Hex / RGBA | Source Line(s) |
|---|---|---|---|
| `accent` (Photos) | `#1db954` (main), `#00b33c` (dark), `#01de4d` (light), `#fff` (contrast) | `#1db954` (main), `#00b33c` (dark), `#01de4d` (light), `#fff` (contrast) | `theme.ts:64,315-318,373-376` |
| `background.default` | `#fff` | `#000` | `theme.ts:222,258` |
| `background.paper` / `elevatedPaper` | `#fff` / `#fbfbfb` | `#1b1b1b` / `#1b1b1b` (`paper2: #252525`) | `theme.ts:223-224,259-260,299,358` |
| `background.searchInput` | `#f3f3f3` | `#1b1b1b` | `theme.ts:225,261` |
| `backdrop.{base, muted, faint}` | `rgba(255 255 255 / 0.92)` / `0.75` / `0.30` | `rgba(0 0 0 / 0.90)` / `0.65` / `0.20` | `theme.ts` (`_colors.light` / `_colors.dark`) |
| `text.{base, muted, faint}` | `#000` / `rgba(0 0 0 / 0.60)` / `rgba(0 0 0 / 0.50)` | `#fff` / `rgba(255 255 255 / 0.70)` / `rgba(255 255 255 / 0.50)` | `theme.ts:233-238,269-274,328-333,385-390` |
| `primary` (MUI buttons) | `#000` (contrast `#fff`) | `#fff` (contrast `#000`) | `theme.ts:304-305,362-363` |
| `secondary.{main, hover}` | `#f5f5f5` / `#e9e9e9` | `#2b2b2b` / `#373737` | `theme.ts:244,280,308-310,366-368` |
| `fill.{base, muted, faint, faintHover, fainter}` | `#000` / `0.12` / `0.04` / `0.08` / `0.02` | `#fff` / `0.16` / `0.12` / `0.16` / `0.05` | `theme.ts` (`_colors.light` / `_colors.dark`) |
| `stroke.{base, muted, faint, fainter}` | `#000` / `0.24` / `0.12` (divider) / `0.06` | `#fff` / `0.24` / `0.16` (divider) / `0.12` | `theme.ts:246,282,336-337,393-394` |
| `fixed` semantic | `success: #1db954`, `golden: #ffc107`, `switchOn: #2eca45`, `danger: { main: #ea3f3f, dark: #f53434, light: #ff6565 }` | same | `theme.ts:69-74` |
| `boxShadow.{paper, menu}` | `0px 0px 10px rgba(0 0 0 / 0.25)` / `0px 0px 6px rgba(0 0 0 / 0.16), 0px 3px 6px rgba(0 0 0 / 0.12)` | `0px 2px 12px rgba(0 0 0 / 0.75)` / `0px 0px 6px rgba(0 0 0 / 0.50), 0px 3px 6px rgba(0 0 0 / 0.25)` | `theme.ts` (`_colors.light` / `_colors.dark`) |

#### Settings / Sidebar Theme Override (`sidebar/theme.ts`)
Source: `web/apps/photos/src/components/sidebar/theme.ts:11-98`
- **Light**: `background.default: #F4F4F4`, `background.paper/paper2: #FFFFFF`, `text.muted/secondary: #666666`, `text.faint: #969696`, `fill.faint/fainter/faintHover: #F4F4F4`, `fill.muted: #D2D2D2`, `stroke.muted: #E0E0E0`, `stroke.faint/divider: #EBEBEB`, `secondary.main/dark: #F4F4F4 / #EAEAEA`, `primary/accent: #08C225` (`dark: #069D1E`), `critical/error: #F63A3A` (`dark: #DD3434`).
- **Dark**: `background.default: #161616`, `background.paper/paper2: #212121`, `text.muted/secondary: #999999`, `fill.faint/fainter/faintHover: #161616`, `fill.muted: #292929`, `stroke.muted: #3E3E3E`, `stroke.faint/divider: #2A2A2A`, `secondary.main/dark: #161616 / #0A0A0A`.

#### Auth & Onboarding Tokens (`PhotosAuthShell` & `accounts/components/auth/styles.ts`)
Sources: `web/apps/photos/src/components/PhotosAuthShell.tsx:14-34`, `web/packages/accounts/components/auth/styles.ts:28-79`, `web/packages/accounts/components/auth/AuthPageShell.tsx:214-250`
- **Photos brand accents**: `primary/focus/link: #08c225`, `primaryHover: #069d1e`, `primaryActive: #057c18`, `wideGamutPrimary: color(display-p3 0.03137 0.76078 0.1451)`, `warning: #f63a3a`, `caution: #f08a1e`.
- **Light**: canvas bg `#f4f4f4`, card bg `#fff` (`lightContentBackground: #f4f4f4` for `/plan`), `--auth-ui-text: #000`, `-muted: #666`, `-faint: #969696`, `-disabled: #d6d6d6`, `-field: #fff`, `-fill: #eaeaea` / `-hover: #dedede` / `-active: #d2d2d2`, `-stroke: #e0e0e0`.
- **Dark**: canvas bg `#0a0a0a`, card bg `#252525` (`darkContentBackground: #171717` for `/plan`), `--auth-ui-text: #fff`, `-muted: #999`, `textDisabledDark: #4d4d4d`, `-field: #1a1a1a`, `-fill: #0a0a0a` / `-hover: #1a1a1a` / `-active: #292929`, `-stroke: #3e3e3e`, `-button-secondary: #1e1e1e` / `-hover: #1a1a1a` / `-active: #161616`.
- **Delete Account Dialog** (`web/apps/photos/src/components/sidebar/account/DeleteAccount.tsx:48-67`): `surface: #161616`, `fieldFill: #212121`, `subtitle: #999`, `placeholder: #969696`, `disabledFill: #0a0a0a` (`#eaeaea` light), `disabledText: #d6d6d6`.
- **Titlebar Window Controls Overlay (Windows/Linux)** (`desktop/src/main/ipc.ts:309-314`): Dark or viewer open -> `color: "black"`, `symbolColor: "#cdcdcd"`; Light -> `color: "white"`, `symbolColor: "black"`.

### 0.3 Typography & Scrollbars
- **Primary font**: `"Inter Variable", sans-serif` (`letter-spacing: -0.011em` on `body`, weights `500/500/600/700` light/reg/med/bold) (`web/packages/base/components/utils/theme.ts:414-418,456`, loaded via `@fontsource-variable/inter` in `web/apps/photos/src/pages/_app.tsx`).
- **Type scale** (`theme.ts:419-428`):
  - `h1`: `48px / 58px` (600)
  - `h2`: `32px / 39px` (500)
  - `h3`: `24px / 29px` (600)
  - `h4`: `22px / 27px` (500)
  - `h5`: `20px / 25px` (600)
  - `h6`: `18px / 22px` (600)
  - `body`: `16px / 20px`
  - `small`: `14px / 17px`
  - `mini`: `12px / 15px`
  - `tiny`: `10px / 12px`
- **Sidebar / Settings typography override** (`web/apps/photos/src/components/sidebar/theme.ts:57-141`): `Inter` weights `400/500`; `h2`/headings use `@fontsource-variable/outfit` at `24px / 32px` (600); `h4`: `18px / 24px`; `body`: `14px` (400); `small`/`mini`: `12px / 16px` (400); buttons `14px` (600).
- **Scrollbars** (`web/apps/photos/src/styles/global.css:1-83`): `4px` thin thumb (`text.base` at 20% opacity) shown on hover / `focus-within`.

### 0.4 Responsive Breakpoints
- **App / Gallery** (`theme.ts` defines no custom `breakpoints.values`, so MUI v9 defaults apply **`[Inferred]`**: `xs: 0`, `sm: 600px`, `md: 900px`, `lg: 1200px`, `xl: 1536px`). Key layout switches:
  - `down("sm")` (`<600px`): compact album headers (hide cover), single-row navbar sizing, hides `BackToTopButton`, fullscreen `PlanSelector`.
  - `down("md")` / `up("md")` (`900px`): **major desktop vs compact switch** across `PhotosNavigationShell`, `AlbumsNavigation`, `AlbumsOverview`, `SelectedFileOptions`, `FileList` (`DateScrubber`), `Sidebar` (`Dialog` vs `Drawer`), `CollectionMap`.
  - Gallery grid threshold: `containerWidth > 4 * 180` (`720px`) separates compact single-date rows (`isSmallerLayout`) from multi-date row packing (`web/packages/new/photos/components/utils/thumbnail-grid-layout.ts`).
- **Auth Shell**: `<640px` mobile sheet (`authMobileCutoffPx = 640`, `web/packages/accounts/components/auth/styles.ts:83`), `640–1023px` tablet, `>=1024px` desktop two-column card (`1032px`), `>=1600px` wide desktop card (`1240px`) (`web/packages/accounts/components/auth/AuthPageShell.tsx:253-271`).

### 0.5 Iconography & Custom Visuals
- **Dual icon set**: **Hugeicons** (`@hugeicons/react` + `@hugeicons/core-free-icons` v4.4.0, in ~57 files) is used across the main rail, viewer controls, file context menu, and selection bar (`Home01Icon`, `Settings01Icon`, `Upload01Icon`, `DashboardSquare01Icon`, `FavouriteIcon`, `User02Icon`, `Link04Icon`, `Location01Icon`, `Search01Icon`, `Add01Icon`, `Archive02Icon`, `Unarchive03Icon`, `Delete02Icon`, `Download01Icon`/`Download05Icon`, `Edit02Icon`, `Copy01Icon`, `FullScreenIcon`, `MinimizeScreenIcon`, `KeyboardIcon`, `StarIcon`, `StarOffIcon`, `ViewIcon`, `ViewOffSlashIcon`, etc.); **MUI Icons** (`@mui/icons-material` v9.5.0, in ~78 files) still powers checkboxes/utility/settings icons (`CloseIcon`, `CheckCircleIcon`, `CheckCircleOutlinedIcon`, `MoreHorizIcon`, `ArrowBackIcon`, `ChevronRightIcon`, `AddIcon`, `RemoveIcon`, `RefreshIcon`, `DevicesIcon`, `ErrorOutlinedIcon`, `StarIcon` favorite badge, `AlbumOutlinedIcon` live photo badge, `PlayArrowRoundedIcon` video badge).
- **Rive & SVG**: Auth hero uses `ente-login-ducky.riv` (stateMachine `"Ducky"`, fallback `/images/auth-ducky.svg`); Upload dialog uses `ente-sleeping-ducky.riv` (`web/packages/gallery/components/upload-progress/UploadProgressDialog.tsx`).

---

## 1. Screens & User Flows

### 1.1 Landing, Authentication, Recovery & App Lock

| Screen / Flow | Key Component & Page Paths | Behavior, Inputs & Navigation |
|---|---|---|
| **Root Router / Landing** | `web/apps/photos/src/pages/index.tsx:1-197` | Redirects to `/gallery` if `masterKey` + `authToken` exist; to `/verify` if partial local user email exists; preserves `?joinAlbum=`; `TappableContainer` triggers `DevSettingsDialog` after 7 background taps on non-prod hosts. |
| **Auth Config Wiring** | `web/apps/photos/src/auth-page-config.ts:1-15` | Binds `decryptBox` from `ente-photos-wasm`, `PhotosAuthShell`, Desktop `PasskeyVerificationPresentation`, and post-recovery-key destination `/plan`. |
| **Auth Shell Layout & Motion** | `web/packages/accounts/components/auth/AuthPageShell.tsx`, `LoginContents.tsx`, `SignUpContents.tsx` | Responsive card: desktop `1032 × min(780px, 100%)` (440px brand panel + 592px form) at `>=1024px`; `1240 × min(900px, 100%)` (496px brand + 744px `padding: 56px 172px`) at `>=1600px`. Entry animations: `shellReveal` `620ms`, `brandCopyReveal` `520ms`, `illustrationReveal` `500ms` (`840ms` desktop delay), `cameraSparkle` `520ms`, easing `cubic-bezier(0.22, 1, 0.36, 1)` (`AuthPageShell.tsx:141,249,503,536`). |
| **Login & SignUp** | `web/packages/accounts/components/auth/LoginForm.tsx`, `SignUpForm.tsx` | Login collects email (triggers OTT -> `/verify`). SignUp collects name, email, passphrase + confirm + ToS checkbox + optional referral code. |
| **Email OTP Verify** | `web/packages/accounts/pages/verify.tsx`, `VerifyEmailForm.tsx` | 6-digit OTT (`/^\d{6}$/` auto-submits); dispatches to TOTP `/two-factor/verify`, passkey `/passkeys/finish`, or key derivation `/credentials`. |
| **Passphrase / SRP Login** | `web/packages/accounts/pages/credentials.tsx`, `CredentialsForm.tsx`, `services/srp.ts` | SRP authentication + Argon2/kek decryption of `encryptedKey` -> stores `masterKey` in OS `safeStorage` (Desktop) or ephemeral-key `sessionStorage` (`session-storage.ts`), supports "Forgot password?" -> `/recover`. |
| **2FA TOTP & 2FA Recovery** | `web/packages/accounts/pages/two-factor/verify.tsx`, `TwoFactorForm.tsx`, `two-factor/recover.tsx` | 6-digit TOTP verification or recovery flow using 2FA recovery key / secret. |
| **Passkeys (Desktop Browser Handoff)** | `web/apps/photos/src/components/auth/PasskeyVerificationForm.tsx`, `packages/accounts/pages/passkeys/{finish.tsx,recover.tsx}`, `services/passkey.ts` | Opens system browser for WebAuthn, displays polling status card with Reopen & Check Status controls, returns via `ente://app/passkeys/finish` deep link. |
| **Account Recovery** | `web/packages/accounts/pages/recover.tsx`, `RecoveryForm.tsx` | Restores `masterKey` from 24-word mnemonic / hex recovery key -> re-encrypts or prompts new password. |
| **Recovery Key Generation & Plan** | `web/packages/accounts/pages/generate.tsx`, `RecoveryKeyForm.tsx`; `web/apps/photos/src/pages/plan.tsx` | Generates & verifies saving 24-word recovery key, then navigates to `/plan` (`#f4f4f4`/`#171717` content card) before entering `/gallery`. |
| **Device / App Lock Screen** | `web/apps/photos/src/components/app-lock/LockScreenContents.tsx`, `pages/_app.tsx` | On Desktop, `DesktopMainContent` gates renderer until PIN / OS biometric (`promptDeviceLock` TouchID/system lock) unlocks. |

### 1.2 Gallery Shell, Top Header & Navigation Rail

Sources: `web/apps/photos/src/pages/gallery.tsx`, `components/gallery/index.tsx`, `navigation/PhotosNavigationShell.tsx`, `navigation/GallerySectionLayout.tsx`, `navigation/NavigationPrimitives.tsx`, `navigation/NavigationSlide.tsx`, `header-styles.ts`, `sections/registry.tsx`

| UI Element | Exact Dimensions / Tokens | Components & Behavior |
|---|---|---|
| **Top Navbar (`NavbarBase`)** | `height: { xs: 60px, sm: 76px }`; icon button `44×44px`, icon `22px` | Top bar inside `PhotosNavigationShell.tsx:151`, hosts mobile menu toggle, Upload button (`Upload01Icon`), mobile Search trigger, status overlays; uses `header-styles.ts` (`headerIconSize=22`, `headerIconButtonSize=44`). |
| **Left Navigation Rail** | `width: { xs: 56px, sm: 72px }`; buttons `38×38px`, `borderRadius: 12px`, `gap: 12px` | `PhotosNavigationShell.tsx:176-178`. Active button has `bgcolor: accent.main (#1db954)` + `#FFFFFF` icon. Order: Home, Search (`SearchBar`), `38×2px` divider, **Albums** (`DashboardSquare01Icon`), **Feed** (`FavouriteIcon`), **People** (`User02Icon`, shown only when `isMLSupported`), **Links** (`Link04Icon`), **Map** (`Location01Icon`), pinned bottom **Settings** (`Settings01Icon`). |
| **Secondary Section Nav Panel** | `width: 328px` (`md+`), full-width left MUI `Drawer` (`<md`) | `GallerySectionLayout.tsx:52`, `NavigationPrimitives.tsx:108-198`. Contains search input (`height: 52px`, `borderRadius: 12px`), collapsible groups, `BarCard` (`height: 48px`, `44px` on `<md`), `BarThumbnail` (`24×24px`, `borderRadius: 6px`). |
| **Panel & Content Motion** | Slide `200ms`, Fade `150ms`, `cubic-bezier(0.32, 0.72, 0, 1)` | `NavigationSlide.tsx`, `use-navigation-content-motion.ts`. |
| **Section vs Collection Headings** | Section heading `54px`; Collection heading `72px` | `CollectionHeader.tsx`, `AlbumContentHeader.tsx`, `GallerySectionLayout.tsx`. |

### 1.3 Timeline Grid, Date Scrubber, Selection Mode & Context Menu

Sources: `web/apps/photos/src/components/FileList.tsx`, `web/packages/new/photos/components/utils/thumbnail-grid-layout.ts:1-69`, `date-scrubber/DateScrubber.tsx`, `SelectedFileOptions.tsx`, `FileContextMenu.tsx`, `gallery/media/use-selection-shortcuts.ts`

- **Grid Layout Formula** (`thumbnail-grid-layout.ts:1-69`):
  - Constants: `thumbnailGap = 4px`, `thumbnailGridPadding = 24px`, `thumbnailMaxWidth = 180px`, `thumbnailMaxHeight = 180px`, `thumbnailLayoutMinColumns = 4`.
  - `isSmallerLayout = !(containerWidth > 4 * 180)` (`<= 720px`).
  - `fittableColumns = (width - 2 * paddingInline + 4) / (180 + 4)`; `columns = Math.max(4, Math.floor(fittableColumns))`.
  - `shrinkRatio = (width - 2 * paddingInline - (columns - 1) * 4) / (columns * 180)`; square tile `itemWidth = itemHeight = 180 * shrinkRatio`.
- **Multi-Date Row Packing** (`FileList.tsx:315-371,1098-1102`):
  - When `!isSmallerLayout`, multiple date groups can share one virtualized row if `filledColumns + incomingColumns + Math.ceil(pendingSplits.length * 0.244) <= columns` (`spaceBetweenDatesToImageContainerWidthRatio = 0.244`), rendered with CSS `gridTemplateColumns: itemSpans.map(x => "repeat(${x}, ${itemWidth}px)").join(" 44px ")` (`44px` gap between adjacent date blocks).
  - Virtualized row height for date headers: `dateListItemHeight = 48px` (`FileList.tsx:1047`); `VariableSizeList` runs with `overscanCount = 3`.
- **Thumbnail Tile Anatomy** (`FileList.tsx:1289-1454`):
  - Tile `borderRadius: 4px`.
  - Selection hit target `31×31px`, visible circle `19×19px` (`#ddd` unchecked border, `accent.main #1db954` checked); selected tile gets `2px solid #1db954` border; shift-hover range highlights with `InSelectRangeOverlay` (`accent.main` at `opacity: 0.14`); touch long-press triggers selection at `500ms`.
  - Overlays: Bottom-left `FavoriteOverlay` (`StarIcon` size `20px`, `opacity: 0.6`, white); Bottom-right `FileTypeIndicatorOverlay` (`AlbumOutlinedIcon` for Live Photo, `PlayArrowRoundedIcon` `14px` + duration string for Video); Top-right `AvatarOverlay` (`padding: 5px` for contributor avatar in shared albums).
- **Date Scrubber & Back-to-Top** (`DateScrubber.tsx`, `FileList.tsx:872`):
  - Scrubber enabled on `md+` when `timeline.months.length > 0 && timeline.totalHeight > height && height > 64`. Track width `24px`, `inset: 24px`, draggable pill handle `8×36px` (`borderRadius: 4px`, `opacity: 0.3` -> `1.0` on hover/focus/drag, `transition: 250ms ease-in-out`).
  - `BackToTopButton` appears when `scrollOffset > 500` (`bottom: 24px`, `right: 24px`, hidden on `down("sm")`).
- **Selection Toolbar & Context Menu** (`SelectedFileOptions.tsx`, `FileContextMenu.tsx`, `use-selection-shortcuts.ts:62-69`, `utils/file-actions.ts`):
  - Shortcuts: `Ctrl/Cmd + A` selects all visible items; `Escape` clears selection.
  - Top contextual action bar adapts by active context (`gallery`, `album`, `shared`, `trash`, `archive`, `hidden`): Add to album (`AddSquareIcon`), Move to album (`ArrowRight02Icon`), Remove from album (`RemoveCircleIcon`), Favorite/Unfavorite (`StarIcon`/`StarOffIcon`), Archive/Unarchive (`Archive02Icon`/`Unarchive03Icon`), Hide/Unhide (`ViewOffSlashIcon`/`ViewIcon`), Download (`Download01Icon`/`Download05Icon`), Trash/Restore/Delete permanently (`Delete02Icon`), Edit time (`Time04Icon`/`Clock02Icon`), Edit location (`Location01Icon`), Share (`UserAdd02Icon`), Set album cover (`Navigation03Icon`), Info (`use-file-context-actions.ts`).

### 1.4 Photo Viewer, Zoom/Swipe, EXIF/Info Drawer, Video & Live Photos

Sources: `web/packages/gallery/components/viewer/FileViewer.tsx`, `photoswipe-core.ts`, `photoswipe.ts`, `styles/photoswipe.css`, `components/FileInfo.tsx`

- **Floating Island Layout** (`photoswipe-core.ts:123-170`, `photoswipe.css:4-487`):
  - PhotoSwipe (`z-index: calc(var(--mui-zIndex-drawer) - 1)`) opens with `showHideAnimationType: "fade"`, `bgOpacity: 1`, `bgClickAction: "toggle-controls"`, `wheelToZoom: true`, `trapFocus: false` (avoids conflicts with MUI drawers).
  - Videos override `initialZoomLevel` (`photoswipe-core.ts:136-151`) to allow low-res videos to scale up cleanly to fit `panAreaSize`.
  - Top bar height `calc(125px + env(titlebar-area-height, 0px) * 0.4)`, top buttons `44px` wide; live-photo/video controls pill sits centered `bottom: 20px` (`gap: 12px`, `borderRadius: 12px`); media range track height `5px`. Transparency checkerboard (`#999999` / `#777777` `repeating-conic-gradient`) shows behind transparent PNGs (`photoswipe.css:270`).
- **Info / EXIF Drawer** (`FileInfo.tsx:116-722`):
  - Right MUI `Drawer` with `maxWidth: "425px"`, floating island margins `11px` (`8px` on `<sm`), `borderRadius: 20px`.
  - Displays editable filename/caption, creation timestamp, albums membership chips, `takenOnDevice` camera/lens, `fNumber`, `exposureTime`, `iso`, OpenStreetMap external link + interactive Leaflet `<MapBox>` (gated by `mapEnabled` privacy toggle via `updateMapEnabled`), "View Raw EXIF" modal (`RawExif`), plus comments & reactions in shared views (`FileViewer.tsx:1814-1839`).
- **All Viewer Keyboard Shortcuts** (`FileViewer.tsx:1985-2043` & `photoswipe-core.ts`):

| Key / Gesture | Action | Notes / Source |
|---|---|---|
| `Esc` | Close viewer | `FileViewer.tsx:1986` (`escKey: !disableEscapeClose`) |
| `←` / `→` (`Alt` / `Option`) | Previous / Next slide | Plain arrows switch slide unless video >700ms play state or FileInfo focus (`FileViewer.tsx:1988-1991`) |
| `←` / `→` | Seek video `-5s` / `+5s` | `FileViewer.tsx:1992-1994` |
| Scroll / Pinch | Smooth zoom | `wheelToZoom: true` (`photoswipe-core.ts:134`) |
| `Z` / Tap image | Toggle zoom preset | `FileViewer.tsx:1999-2001` |
| `H` / Tap outside image | Toggle UI controls | `FileViewer.tsx:2002-2005` |
| `W` `A` `S` `D` / Drag | Pan `80px` step or pointer drag | `FileViewer.tsx:2006-2009` |
| `Space` | Play/Pause video or toggle Live Photo | `FileViewer.tsx:2010-2013` |
| `↑` / `↓` | Audio volume `+0.05` / `-0.05` | `FileViewer.tsx:2014-2017` |
| `M` | Toggle mute | `FileViewer.tsx:2018` |
| `L` | Toggle favorite (logged in) | `FileViewer.tsx:2020` |
| `I` | Toggle Info / EXIF drawer | `FileViewer.tsx:2022` |
| `K` | Download original | `FileViewer.tsx:2024` |
| `Delete` / `Backspace` | Move to Trash (logged in) | `FileViewer.tsx:2026-2031` |
| `X` | Toggle Archive (logged in) | `FileViewer.tsx:2034` |
| `Ctrl+C` / `⌘+C` | Copy current image as PNG | `FileViewer.tsx:2037` |
| `F` | Toggle fullscreen | `FileViewer.tsx:2039` |
| `?` | Open Keyboard Shortcuts modal | `FileViewer.tsx:2040` |

### 1.5 Albums, Sharing, Trash, Hidden, Archive, Feed, People, Places & Cleanup

| Section / View | Key Paths | UI & Functional Details |
|---|---|---|
| **Albums Overview & Tree** | `web/apps/photos/src/components/gallery/sections/albums/{AlbumsSection.tsx,AlbumsOverview.tsx,AlbumsNavigation.tsx,AlbumTile.tsx}` | Desktop `AlbumsOverview`: `tileWidth: 140px`, `columnGap: 22px`, `rowGap: 24px`, `borderRadius: 20px`; compact `<md`: `tileWidth: 104px`, `columnGap: 12px`, `rowGap: 16px`; `FixedSizeList` (`overscanCount=1`). Navigation filters (`albumFilter`: `ente`, shared, etc.), sort (`updation-time-desc` default), search box. |
| **Pseudo-Collections (Uncategorized, Hidden, Archive, Trash)** | `AlbumsNavigation.tsx:152-177,351-368`, `gallery/sections/registry.tsx` | Routed via `PseudoCollectionID`: `uncategorized`, `hiddenItems` (`section_hidden`, switches `AlbumsNavigation` into `hidden-albums` mode, gated by re-auth/device lock), `archiveItems` (`section_archive`, `archive-albums` mode), `trash` (`section_trash`, Restore & Empty Trash actions). |
| **Album Sharing & Public Links** | `web/apps/photos/src/components/collections/CollectionShare.tsx`, `sections/links/{LinksSection.tsx,LinksNavigation.tsx,LinksView.tsx,PublicLinkDetails.tsx}` | Add collaborators (view/collaborate roles), create/copy public link, manage password/expiry/download/device-limit settings (`intent="manage-link"`), Leave/Delete shared album. |
| **Feed** | `sections/feed/{FeedSection.tsx,FeedItemRow.tsx,FeedIcons.tsx,use-feed.ts}` | Chronological activity stream across shared albums (new uploads, reactions, comments) with dedicated full-width canvas (`hasNavigation: false`). |
| **People (Faces)** | `sections/people/{PeopleSection.tsx,PeopleOverview.tsx,PeopleNavigation.tsx,PersonPhotos.tsx,PeopleHeader.tsx}` | Only in rail when `isMLSupported`; clusters face crops, allows naming, merging, hiding, setting cover face, filtering timeline. |
| **Places / Map** | `sections/places/{PlacesSection.tsx,PlacesList.tsx}`, `web/apps/photos/src/components/collections/CollectionMap.tsx:339-1446` | Leaflet + OpenStreetMap tiles + `Supercluster` (`radius: 80`, `maxZoom: MAX_MAP_ZOOM`) photo thumbnail markers (`skeleton-pulse` 1.5s while loading), split sidebar + interactive map + filtered grid. |
| **Cleanup Views** | `sections/cleanup/{DuplicatesView.tsx,LargeFilesView.tsx}` | Invoked from Storage/Settings: groups exact/perceptual duplicates or sorts largest files with multi-select deletion. |

### 1.6 Search Bar & Suggestions

Sources: `web/apps/photos/src/components/SearchBar.tsx:52-780`, `sections/search/{SearchSection.tsx,use-search-results.ts}`
- **Trigger & Shortcut**: Rail Search icon or `Ctrl/Cmd + K` opens modal (`SearchBar.tsx:101-106`), `Escape` closes.
- **Dimensions & Timing**: Modal width `621px`, `padding: 20px`, `borderRadius: 20px`; input `minHeight: 52px`; suggestion query debounced `250ms` (`pDebounce` at `SearchBar.tsx:546`); suggestion listbox height `clamp(120px, calc(100dvh - 280px - env(titlebar-area-height, 0px)), 320px)` (`SearchBar.tsx:581-584`).
- **Search Types**: Structured filters (albums, people, dates, locations/cities, file types, cameras, favorites) + on-device CLIP natural-language semantic search (`ml/index.ts`, `search/index.ts`).

### 1.7 Upload UI (Drag-Drop & Progress)

Sources: `web/packages/gallery/components/{FullScreenDropZone.tsx,upload-progress/UploadProgress.tsx,upload-progress/MinimizedUploadProgress.tsx,upload-progress/UploadProgressDialog.tsx}`, `web/apps/photos/src/components/Upload.tsx`, `web/packages/gallery/services/upload/upload-service.ts`
- **Dropzone**: Full-viewport overlay (`FullScreenDropZone.tsx`) accepts dropped files, directories, and Google Takeout `.zip` archives (`upload.ts:13`).
- **Minimized Progress Pill** (`MinimizedUploadProgress.tsx`): `min(400px, 100svw - 32px)`, `borderRadius: 20px`, `#fff` (light) / `#2b2b2b` (dark) or `critical.main` on failures, user-draggable floating snackbar.
- **Expanded Upload Dialog** (`UploadProgressDialog.tsx`): `min(714px, 100svw - 32px)`, `#f4f4f4` (light) / `#1b1b1b` (dark), `borderRadius: 20px`, animated sleeping ducky (`ente-sleeping-ducky.riv`), per-status tabs (completed/skipped/failed/remaining) + Pause/Cancel/Retry actions.
- **Limits** (`upload-service.ts:348,527-529`): Standard max file size `10 GiB` (`20 GiB` internal accounts); Live Photo paired asset cap `20 MiB`.

### 1.8 Settings / Preferences, Watch Folders, Export & Logout

Sources: `web/apps/photos/src/components/sidebar/{Sidebar.tsx,theme.ts,SettingsSearch.tsx,WatchFolder.tsx,preferences/Preferences.tsx,preferences/MLSettings.tsx,preferences/AppLockSettings.tsx,accounts/Account.tsx,account/SessionsSettings.tsx,account/DeleteAccount.tsx}`, `web/apps/photos/src/components/Export.tsx`, `web/apps/photos/src/services/logout.ts`
- **Container Layout** (`Sidebar.tsx:462-596`): On `md+`, renders a centered `Dialog` (`min(1200px, 100vw - 48px)` × `min(900px, 100% - 48px)`) with a `360px` left category column (`minmax(0, 1fr)` right detail pane rendered via React portal); on `<md`, uses `SidebarDrawer` (`maxWidth: 440px`) + `TitledNestedSidebarDrawer` stack. Uses `sidebar/theme.ts` (`Outfit Variable` 24px headers, `#08C225` / `#069D1E` accents).
- **Settings Search** (`SettingsSearch.tsx:20-23`): Filters registered settings actions when query length `>= 2`.
- **Sections**:
  - **Storage / Subscription / Account** (`Account.tsx`, `SessionsSettings.tsx`, `DeleteAccount.tsx` (`maxWidth: 620px` sheet), `RecoveryKeyDialog.tsx`): Storage quota bar, active sessions list + terminate, recovery key view/export, account deletion flow.
  - **Preferences** (`Preferences.tsx`): Theme (`light` / `dark` / `system` synced to Electron `nativeTheme`), Language, Autostart (`toggleAutoLaunch`), Dock/Tray visibility, Video hardware/HLS/transcode toggles, Map privacy (`updateMapEnabled`).
  - **ML Search** (`MLSettings.tsx`): Enable/pause/re-index local face recognition & semantic CLIP search, view indexed progress, clear ML index.
  - **App Lock & Security** (`AppLockSettings.tsx`): Enable PIN or OS Biometrics (`TouchID` / platform device lock), auto-lock timeout, suppress lock reload flag.
  - **Watch Folders (Desktop)** (`WatchFolder.tsx`, `services/watch.ts`): Map local folders -> target albums, track `syncedFiles` & `ignoredFiles`, live Chokidar watching.
  - **Local Export (Desktop)** (`Export.tsx`, `services/export.ts`, `_app.tsx`): Continuous/resumable folder export (`resumeExportsIfNeeded()`), writes media + `.json` metadata via `fsWriteFileViaBackup`.
  - **Logout** (`apps/photos/src/services/logout.ts`, `accounts/services/logout.ts`, `desktop/src/main/services/logout.ts`): Stops uploads/ML/exports, resets `downloadManager` object URLs (`download-core.ts:91-97`), clears IndexedDB (`ente-files`), `blobCache`, `safeStorage` masterKey & appLock, resets Chokidar `watchReset`, clears pending streams.

---

## 2. Electron-Only Native Features (`desktop/src`)

### 2.1 Security Boundary & Preload Bridge
Every IPC handler in `desktop/src/main/ipc.ts:105-135` validates `event.senderFrame?.url` against `rendererURL` (`"ente://app"`) before executing, exposed cleanly in renderer as `window.ElectronAPIs` (`desktop/src/preload.ts:28-278`, typed in `desktop/src/types/ipc.ts`).

### 2.2 Complete Desktop IPC & Protocol Table

| Channel / Protocol | Direction | Handler Implementation | Purpose & Notes |
|---|---|---|---|
| `ente://app` | Custom Scheme | `main.ts:121-140`, `renderer.ts:8-11` | Privileged app origin + OS protocol handler (`setAsDefaultProtocolClient("ente")`) for auth/passkey/album deep links (`openEnteURL`). |
| `stream://` | Custom Scheme | `main.ts:85`, `stream.ts:19-164` | Streams local files (`read`), Takeout zip entries (`read-zip`), direct writes (`write`), and on-demand video MP4/HLS (`video?op=convert-to-mp4`, `generate-hls`, `token=...`). |
| `appVersion` | `invoke` | `ipc.ts:138`, `app-update.ts:101` | Returns `` `v${app.getVersion()}` ``. |
| `openDirectory`, `openLogDirectory`, `selectDirectory` | `invoke` | `ipc.ts:140-146`, `dir.ts:7-32` | Native folder picker (`dialog.showOpenDialog`) and OS file manager open (`shell.openPath`). |
| `masterKeyFromSafeStorage`, `saveMasterKeyInSafeStorage`, `isSafeStorageAvailable` | `invoke` | `ipc.ts:148-155`, `store.ts:16-26`, `safe-storage.ts` | Encrypts/decrypts master key via OS keychain (`safeStorage.encryptString` / `decryptString`) persisted as base64 in `safeStorage.json`. |
| `appLockConfigFromSafeStorage`, `saveAppLockConfigInSafeStorage`, `clearAppLockConfigFromSafeStorage` | `invoke` | `ipc.ts:158-166`, `store.ts:67-83` | Encrypted PIN/biometric app-lock config in `safeStorage.json`. |
| `lastShownChangelogVersion`, `setLastShownChangelogVersion` | `invoke` | `ipc.ts:170-172`, `store.ts:87-90` | Tracks seen release changelog version in Electron store. |
| `isAutoLaunchEnabled`, `toggleAutoLaunch` | `invoke` | `ipc.ts:176-178`, `auto-launcher.ts:1-43` | OS login item management via `auto-launch` (`v5.0.6`). |
| `getNativeDeviceLockCapability`, `promptDeviceLock` | `invoke` | `ipc.ts:180-184`, `device-lock.ts:5-47` | Probes/prompts macOS TouchID (`systemPreferences.canPromptTouchID` / `promptTouchID`). |
| `fsExists`, `fsRename`, `fsMkdirIfNeeded`, `fsRmdir`, `fsRm`, `fsReadTextFile`, `fsWriteFile`, `fsWriteFileViaBackup`, `fsIsDir`, `fsStatMtime`, `fsStatBirthtime`, `fsFindFiles` | `invoke` | `ipc.ts:194-222`, `fs.ts:5-42` | Sandboxed FS operations for Watch Folders, Export (atomic `.tmp` backup write), and local upload scans. |
| `convertToJPEG` | `invoke` | `ipc.ts:224-232`, `image.ts:12` | Native HEIC/RAW->JPEG conversion (`sips` on macOS, bundled `vips` on Linux/Windows). |
| `generateImageThumbnail` | `invoke` | `ipc.ts:234-249`, `image.ts:64` | Native resize + iterative JPEG compression (quality `70` -> `60` in `-10` steps until `<= maxSize`), supports zip items. |
| `ffmpegExec`, `ffmpegDetermineVideoDuration` | `invoke` | `ipc.ts:251-265`, `ffmpeg.ts:17-54`, `ffmpeg-worker.ts:23-653` | Dedicated Electron `utilityProcess` driving bundled `ffmpeg` (inspects `ffmpeg` stderr, no `ffprobe`). |
| `listZipItems`, `pathOrZipItemSize` | `invoke` | `ipc.ts:267-269`, `upload.ts:13-55`, `zip.ts:19-36` | Streams Google Takeout `.zip` directory listings/entries using `node-stream-zip` + open handle cache. |
| `pendingUploads`, `setPendingUploads`, `markUploadedFile`, `markUploadedZipItem`, `clearPendingUploads` | `invoke` | `ipc.ts:273-291`, `upload.ts:77-152` | Resumable upload queue checkpointing on disk. |
| `watchGet`, `watchAdd`, `watchRemove`, `watchUpdateSyncedFiles`, `watchUpdateIgnoredFiles` | `invoke` | `ipc.ts:325-343`, `watch.ts:9-139` | `chokidar` (`v4.0.3`) filesystem watcher mapping local folders -> collections; pushes `watchAddFile`, `watchRemoveFile`, `watchRemoveDir`. |
| `logout` | `invoke` | `ipc.ts:351`, `logout.ts:10` | Stops `chokidar` watcher (`watchReset`), clears stores (`clearStores`), clears pending video streams. |
| `logToDisk`, `updateAndRestart`, `updateOnNextRestart`, `skipAppUpdate`, `setTitleBarOverlay`, `triggerCreateUtilityProcess` | `send` | `preload.ts:31-134`, `ipc.ts:296-320`, `app-update.ts:16-112`, `workers.ts:27-65` | Logging, `electron-updater` control (`autoDownload: false`), titlebar theme sync, spawns ML `utilityProcess` and transfers `MessageChannelMain` port (`utilityProcessPort/ml`). |
| `mainWindowFocus`, `mainWindowBlur`, `openEnteURL`, `appUpdateAvailable`, `watchAddFile`, `watchRemoveFile`, `watchRemoveDir`, `utilityProcessPort/ml` | Main -> Renderer (`on`) | `main.ts:144,213-214`, `app-update.ts:79`, `watch.ts:11`, `workers.ts` | Pushed lifecycle, update, watcher, deep-link, and MessagePort events. |

### 2.3 Subsystem Implementation Notes
- **Desktop HLS Transcode** (`ffmpeg-worker.ts:213-414`): Scales max edge to `720px` (`min(720, iw/ih)`), forces `libx264` `-maxrate 2000k -bufsize 4000k`, HDR-to-SDR Hable tonemapping (`zscale`), uploads encrypted single-file TS/playlist in `96 MiB` multipart parts (`partSize = 96 * 1024 * 1024`).
- **Native ONNX / ML Runtime** (`ml-native.ts`, `ml-worker.ts`, `rust/bindings/napi/photos/Cargo.toml`): Electron `utilityProcess` loads `ente-photos-napi` (`napi` 3.13 + `ort` dynamic loading `libonnxruntime` `1.31.0`), caches models in `userData/assets` and `userData/models`, runs CLIP image/text embeddings + face detection/recognition, enables WebGPU config, exposes RPC over `MessagePortMain`.
- **Tray & App Menu** (`main.ts:384`, `menu.ts:29-131`): macOS/Linux/Windows standard app menu + system tray icon (`Open Ente`, `Quit Ente`; Linux tray click toggles visibility).

---

## 3. Prioritized Feature Parity Checklist (P0–P3)

### P0 — MVP (Login -> Fast Timeline Grid -> Full Viewer -> Logout)
- [ ] Email + OTT verify + SRP passphrase login & session/master-key decryption ([verify.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/accounts/pages/verify.tsx), [credentials.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/accounts/pages/credentials.tsx), [srp.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/accounts/services/srp.ts))
- [ ] OS keychain (`safeStorage`) secret persistence & retrieval ([store.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/store.ts))
- [ ] Local metadata DB sync & decryption (`ente-files`, collections + files delta sync) ([photos-fdb.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/new/photos/services/photos-fdb.ts), [collection.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/new/photos/services/collection.ts))
- [ ] Virtualized responsive timeline grid with date-group headers & multi-date row packing ([FileList.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/FileList.tsx), [thumbnail-grid-layout.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/new/photos/components/utils/thumbnail-grid-layout.ts))
- [ ] Fast encrypted thumbnail fetch, decryption & disk cache ([download-core.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/gallery/services/download-core.ts), [blob-cache.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/base/blob-cache.ts))
- [ ] Main shell: top bar, left navigation rail (`72px`), timeline scrubber & back-to-top ([PhotosNavigationShell.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/gallery/navigation/PhotosNavigationShell.tsx), [DateScrubber.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/date-scrubber/DateScrubber.tsx))
- [ ] Full-resolution photo viewer: progressive thumb->full load, zoom/pan, keyboard/swipe nav, Esc close ([FileViewer.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/gallery/components/viewer/FileViewer.tsx), [photoswipe-core.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/gallery/components/viewer/photoswipe-core.ts))
- [ ] Clean logout wiping keys, disk caches, metadata store & background tasks ([logout.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/services/logout.ts), [desktop/src/main/services/logout.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/logout.ts))

### P1 — Core Daily Library, Auth Methods & Media Operations
- [ ] Signup, 2FA TOTP, recovery key generation & account recovery ([SignUpContents.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/accounts/components/SignUpContents.tsx), [TwoFactorForm.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/accounts/components/auth/TwoFactorForm.tsx), [recover.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/accounts/pages/recover.tsx), [generate.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/accounts/pages/generate.tsx))
- [ ] Browser-redirect Passkey auth + `ente://app` deep-link return ([PasskeyVerificationForm.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/auth/PasskeyVerificationForm.tsx), [main.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main.ts))
- [ ] Albums overview grid, album sidebar list, Uncategorized, Archive & Trash views ([AlbumsSection.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/gallery/sections/albums/AlbumsSection.tsx), [AlbumsOverview.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/gallery/sections/albums/AlbumsOverview.tsx), [AlbumsNavigation.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/gallery/sections/albums/AlbumsNavigation.tsx))
- [ ] Multi-select mode (`Ctrl/Cmd+A`, shift-range, long-press), context menu & batch actions ([SelectedFileOptions.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/SelectedFileOptions.tsx), [FileContextMenu.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/FileContextMenu.tsx))
- [ ] Upload pipeline: drag-drop overlay, streaming XChaCha20-Poly1305 chunked/multipart upload & progress pill/dialog ([FullScreenDropZone.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/gallery/components/FullScreenDropZone.tsx), [upload-service.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/gallery/services/upload/upload-service.ts), [MinimizedUploadProgress.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/gallery/components/upload-progress/MinimizedUploadProgress.tsx), [UploadProgressDialog.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/gallery/components/upload-progress/UploadProgressDialog.tsx))
- [ ] Native image/HEIC conversion & 720p/100KiB thumbnail generation ([image.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/image.ts), [thumbnail.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/gallery/services/upload/thumbnail.ts))
- [ ] Video playback, audio controls (`Space`/`M`/`↑`/`↓`) & Info/EXIF drawer + raw tags ([FileInfo.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/gallery/components/FileInfo.tsx))
- [ ] Search modal (`Ctrl/Cmd+K`) with structured metadata filters ([SearchBar.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/SearchBar.tsx))
- [ ] Album sharing with users & public link management + Links section ([CollectionShare.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/collections/CollectionShare.tsx), [LinksSection.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/gallery/sections/links/LinksSection.tsx))

### P2 — Desktop Power Features & Secondary Gallery Flows
- [ ] Light / Dark / System theme switching & custom window titlebar overlay ([theme.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/base/components/utils/theme.ts), [ipc.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/ipc.ts))
- [ ] Watch folders (Chokidar live sync -> mapped albums) ([WatchFolder.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/sidebar/WatchFolder.tsx), [watch.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/watch.ts))
- [ ] Resumable local folder Export ([Export.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/Export.tsx), [export.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/services/export.ts))
- [ ] Google Takeout `.zip` streaming import ([zip.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/zip.ts), [upload.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/upload.ts))
- [ ] Live Photos paired playback & animated/HEIC handling ([FileViewer.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/gallery/components/viewer/FileViewer.tsx))
- [ ] Hidden items vault & App Lock screen (PIN / TouchID biometric prompt) ([LockScreenContents.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/app-lock/LockScreenContents.tsx), [device-lock.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/device-lock.ts))
- [ ] Shared Activity Feed & Interactive Places Map (OSM + Supercluster) ([FeedSection.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/gallery/sections/feed/FeedSection.tsx), [CollectionMap.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/collections/CollectionMap.tsx))
- [ ] Settings search, active sessions list, delete account & system tray minimize-on-close ([Sidebar.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/sidebar/Sidebar.tsx), [SessionsSettings.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/sidebar/account/SessionsSettings.tsx), [menu.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/menu.ts))

### P3 — On-Device ML, Advanced Transcoding & Housekeeping
- [ ] On-device ML indexing (`utilityProcess` + ONNX `1.31.0`): face clustering, People view & CLIP semantic search ([ml-worker.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/ml-worker.ts), [ml/worker.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/packages/new/photos/services/ml/worker.ts), [PeopleSection.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/gallery/sections/people/PeopleSection.tsx))
- [ ] Native FFmpeg HLS transcoding for uploaded/preview videos (`stream://video`) ([ffmpeg-worker.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/ffmpeg-worker.ts), [stream.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/stream.ts))
- [ ] Cleanup tools: Duplicate finder & Large files sorter ([DuplicatesView.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/gallery/sections/cleanup/DuplicatesView.tsx), [LargeFilesView.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/components/gallery/sections/cleanup/LargeFilesView.tsx))
- [ ] Auto-updater notifications & auto-launch login toggle ([app-update.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/app-update.ts), [auto-launcher.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/desktop/src/main/services/auto-launcher.ts))
- [ ] Frame / Cast integration & non-prod DevSettings (`?joinAlbum=`, 7-tap trigger) ([cast.ts](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/services/cast.ts), [index.tsx](https://github.com/ente/ente/blob/82415edd33928745d9b0ac1b2eccbe6755d7ee7d/web/apps/photos/src/pages/index.tsx))

---

## 4. Performance, Caching & Concurrency Behaviors (and Baseline Bottlenecks)

| Subsystem | Observed Mechanics & Numbers | Source Path(s) |
|---|---|---|
| **Grid Virtualization** | Gallery uses `react-window` `VariableSizeList` with `overscanCount = 3` and `useIsScrolling` to defer heavy tile work while fast-scrolling; `AlbumsOverview` uses `FixedSizeList` (`overscanCount = 1`). Note: each visible `File` object resolves a separate `Blob` -> `URL.createObjectURL` held in memory for the session. | `FileList.tsx:948-949`, `AlbumsOverview.tsx` |
| **Metadata Persistence** | Synced collections, decrypted file records, trash, and sync timestamps are persisted in IndexedDB (`localForage` DB `"ente-files"`, store `"files"`). | `files-db.ts`, `photos-fdb.ts` |
| **Persistent Blob Cache** | Web uses browser `Cache` API; Desktop uses **OPFS** (`navigator.storage.getDirectory()` -> `cache/{thumbs, face-crops, space-media, space-videos, files}`) because `ente://` cannot use Web Cache API. Caches store already-decrypted bytes keyed by `file.id`. | `blob-cache.ts:3-59` |
| **In-Memory URL / Blob Maps** | `DownloadManagerCore` maintains unbounded in-memory `Map<number, Promise<...>>` caches (`thumbnailURLPromises`, `fileURLPromises`, `fileBlobPromises`, `renderableSourceURLPromises`) returning cache-owned `blob:` object URLs that are **never revoked until `logout()`** (a key driver of Electron/Chromium RAM growth on large libraries). | `download-core.ts:57-97,128` |
| **Thumbnails & Upload Sizing** | Thumbnails are capped at `maxThumbnailDimension = 720px` and `maxThumbnailSize = 100 KiB` (iterative JPEG quality `70` -> `60` in `-10` steps; native `sips`/`vips` on desktop, Wasm FFmpeg -> `<canvas>` fallback for video on web). Download fetches encrypted bytes via `https://thumbnails.ente.com/?fileID=...` with `retryEnsuringHTTPOk`. | `thumbnail.ts:14-126`, `image.ts:64`, `download.ts:143` |
| **Full Viewer Loading & Preload** | Opens immediately using cached/grid thumbnail as placeholder, downloads encrypted asset via `https://files.ente.com/?fileID=...` deduplicated by `fileBlobPromises`, converts HEIC/non-web formats on demand (`convert-core.ts`), and keeps adjacent PhotoSwipe slides alive (`data-source-core.ts:166`). | `download-core.ts:190-275`, `data-source-core.ts:166`, `photoswipe-core.ts` |
| **Upload & Batch Limits** | File streams slice plaintext into `4 MiB` chunks (`n = 4 * 1024 * 1024` bytes, XChaCha20-Poly1305); uploads >= `multipartChunksPerPart = 5` chunks use S3 multipart parts; Electron upload manager checks `performance.memory` (`totalJSHeapSize / jsHeapSizeLimit > 0.7`) and logs an info high-water-mark message when exceeded. | `crypto/types.ts:6`, `upload-service.ts:95,684-1341`, `upload-manager.ts:841-856` |
| **Export / Save Concurrency** | Multi-file download/zip limits based on `isMobile` UA check: mobile uses `concurrency: 4`, `maxZipSize: 100 MiB`; non-mobile (including Electron desktop) uses `concurrency: 8`, `maxZipSize: 250 MiB`. | `save-core.ts:55-70` |
| **On-Device ML Backfill & Memory Guard** | Skips files `> 100 MB` (`maxIndexableFileSize = 100 * 1000 * 1000`; videos index thumbnails instead); runs in separate `utilityProcess`, backfills batches of `200` fileIDs, fetch concurrency `4`, serializes native ONNX inference, and releases ML native runtime on idle using exponential backoff (`5s` -> doubling up to `16 min`). | `ml/worker.ts:61-62,178-186,342`, `ml-worker.ts` |
