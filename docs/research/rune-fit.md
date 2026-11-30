# Rune fit for a native Ente Photos client

Audited 2026-12-01. **Conditional GO for the native UI and a photo-first prototype; NO-GO for declaring full three-platform Electron parity today.** Linux video playback and encrypted video sources need substantial additional work. The performance architecture is promising, but no Ente-vs-Electron performance claim has been validated.

Scope: read-only inspection of `/home/wraient/Projects/rune` at `45e2375524e64ba4b45ea3f1800056c8a6774f91`, identical to this app's pinned rev. No compilation, app launches, dependency changes, or upstream modifications. References below are relative to that Rune root unless prefixed `ente-rune/`. Source and repository measurements are evidence of implementation/intention, not fresh benchmark results. No live CI status or Electron UX inspection was performed.

## 1. Architecture and app model

Rune can host a normal Rust application state machine with an asynchronous service layer.

| Concern | What exists / recommended use | Evidence |
|---|---|---|
| State and view | `AppSpec<S>` owns initialization and `view(&S, &mut Cx<S>) -> El`; handlers mutate `S` through `Tx`. Keyed target trees commit into retained layout/motion/paint state. | `examples/fetch/src/lib.rs:93`, `:122`; `ARCHITECTURE.md:75` |
| Thread model | Input, app poll, view, layout, animation and paint are **on the UI thread today**. The separate render thread in PLAN is a future direction. Keep these callbacks short. | `ARCHITECTURE.md:61`; `PLAN.md:83` |
| Cx | View context provides environment/theme, layout and tracked reads. Use `layout_size`/`layout_with` for grid width; reading whole rectangles can invalidate views during scrolling. | `crates/rune/src/runtime/cx.rs:247`, `:284`; `crates/rune/src/runtime/layout_read.rs:351`; `AGENTS.md:58` |
| Workers and effects | `task::spawn` executes blocking work off-thread; `task::serve` provides a dedicated service consuming channel messages. Use explicit state/event/effect enums for auth, sync and request lifecycles. | `crates/rune-core/src/task.rs:99`, `:132`; `AGENTS.md:49` |
| Returning results | `AppHandle::update` accepts a Send closure from any thread and runs it on UI state. Prefer `update_if` for feeds: false avoids view/redraw; drained updates coalesce. Pass owned/Arc results, never decrypt in the closure. | `crates/rune/src/app/handle.rs:133` |
| Request races | `Latest` supports latest-wins request delivery and a waker; setup attaches waker and `poll` takes the result. Use it for search and viewer selection, not a whole sync queue where every result matters. | `crates/rune-core/src/latest.rs:1`; `examples/fetch/src/lib.rs:83`, `:125` |
| Native fetch caveat | Despite its title, native fetch example currently reads a local JSON file on a worker; comments suggest inserting blocking HTTP. It does **not** demonstrate a tested native HTTP integration. | `examples/fetch/src/lib.rs:78` |
| Tokio | No Tokio dependency/integration in the core manifests inspected. **Suggested local design:** own one long-lived bounded Tokio runtime for HTTP, use `spawn_blocking`/bounded workers for crypto, then `AppHandle::update_if` or channel+waker. Do not create a runtime per request or `block_on` on UI. This is an integration proposal, not an existing example. | `crates/rune/Cargo.toml:128`; `crates/rune-core/src/task.rs:102`; `crates/rune/src/app/handle.rs:147` |
| Timers | `Tx::wake_at`/`wake_after` schedule clock-driven polls; timer polls returning false need not paint. Fence stale responses/timers with attempts or generations. Avoid repeating UI timers for idle sync. | `crates/rune/src/el/tx.rs:357`; `crates/rune/README.md:678`, `:1306`; `AGENTS.md:50` |
| Multi-window | `App::window(WindowSpec<T>)` registers secondary windows with independent state type/handles. Use a shared service/model and per-window view state. | `crates/rune/src/app.rs:315`; `crates/rune/src/window/spec.rs:63`, `:72` |
| Routing | Ordinary Rust state and conditional view construction suffice. Suggested `Screen::{Login,Library,Settings}` plus a viewer/modal state; no web router needed. Kit supplies shell Page/Sidebar/TabStrip, not Ente routes. | `crates/rune-kit/src/lib.rs:158`; `examples/fetch/src/lib.rs:104` |

Important worker caveat: generic `task::spawn` is **not a bounded CPU executor**. It creates another thread when all are busy, retains two waiting threads, expires overflow after 10 s, and reserves 8 MiB stack per thread. A burst of 100k crypto jobs must be bounded by the app. Image decoding separately limits concurrent decoders to min(cores, 4), but its queued jobs are a VecDeque with no queue-length admission cap (`crates/rune-core/src/task/pool.rs:11`, `:35`; `crates/rune-image/src/decode.rs:39`, `:53`).

## 2. Images and a 100k-item grid

The in-memory thumbnail path is supported directly; no plaintext thumbnail files are required.

| Concern | Implementation / consequence | Evidence |
|---|---|---|
| Encoded decrypted bytes | Construct one `ImageCache` in setup using its waker. `load(Arc<[u8]>)` content-hashes and queues decode; `load_scaled` targets size in points × display scale, preserving aspect ratio and first frame only. | `crates/rune-image/src/cache.rs:22`, `:55`, `:84` |
| Raw bytes | `cache.rgba(width,height,bytes)` accepts **straight-alpha sRGB RGBA8**, hashes content, then validates/premultiplies/builds mips. `rgba_into(&Pixels,...)` avoids new handle/content hash; small ≤64×64 updates can run inline, larger ones use workers. | `crates/rune-image/src/cache.rs:185`, `:196`; `crates/rune-image/src/decode.rs:42` |
| Rendering | `el().pixels(image.pixels())` draws a cached static image; `El::pixels` also draws replaceable pixel handles. Pixel updates wake only subscribed scenes and coalesce; no view rerun is required. GPU upload happens in the render/frame path, not a crypto worker. | `crates/rune/src/el/visuals/image.rs:11`; `crates/rune/README.md:3084`; `ARCHITECTURE.md:81` |
| Decode/colour | PNG/APNG, JPEG, GIF, WebP, BMP, ICO and modern ICNS; optional SVG/AVIF. Embedded RGB ICC profiles convert to sRGB. Full HDR/wide-gamut photo fidelity is not established by this sRGB path. | `crates/rune-image/src/cache.rs:42`; `crates/rune-image/Cargo.toml:19` |
| Mips/downscale | Linear-light premultiplied mip generation and area downsampling exist. `load_scaled` reduces stored size, but is not a promise that every codec avoids a full-resolution transient decode. Prefer Ente's actual thumbnail payloads; apply source limits before decoding originals. | `crates/rune-image/src/mips.rs:5`, `:40`, `:151`; `crates/rune-image/src/cache.rs:84`, `:122` |
| Decoder lifetime | Up to four concurrent decoders; weak job targets allow dropped image targets to be skipped. Avoid queuing unseen images in the first place. | `crates/rune-image/src/decode.rs:29`, `:39`, `:121` |
| CPU cache lifetime | Cache maps content IDs to Weak state. `Image::decoded_bytes()` exposes retained CPU bytes for app budgeting. Dropping all image and pixel handles releases decoded data; it is not a global byte-budgeted LRU for app-held handles. | `crates/rune-image/src/cache.rs:22`, `:26`; `crates/rune-image/src/image.rs:93` |
| Atlas retention | 1024² shelf pages, standalone pages for larger images; default unshown retention bounds 16 pages / 64 MiB page pixels / 4096 slots. LRU evicts unshown slots. **Currently shown slots can exceed these bounds**. This is not a process-memory cap or a cap on app-held decoded mips. | `crates/rune-image/src/pixels.rs:12`, `:791`, `:1208`; `crates/rune/README.md:3069` |
| GPU copies | Dirty atlas regions and changed instance spans upload through reusable staging; GPU-backed pages can omit a CPU page shadow. Per-image decoded backing can still remain while handles live. | `crates/rune/src/render/upload.rs:1`; `crates/rune-image/src/shelf.rs:275` |

Recommended grid: represent the library as lightweight metadata and stable IDs. Group items into fixed-height visual rows, then `col().growth(...).virtual_rows(row_count, estimated_row_height, row_key, build_row)` inside a **bounded vertical scroll viewport**. Build only that row's tiles inside the closure. Do not construct 100k children and then call `.virtualize()`; that still builds all children. This is row virtualization, not an automatic responsive masonry/photo-grid implementation (`crates/rune/src/el/virtual_rows.rs:14`, `:46`, `:65`).

Use a root with bounded height and a content area `.grow(1.0).min_h(0.0).scroll(...)`; give the sidebar/content split sensible minimum widths. Todo demonstrates shrink/min-height on its scroll list (`examples/todo/src/main.rs:72`), and a grid-under-header/footer regression fixture uses `.grow(1.0).min_h(0.0)` (`crates/rune/src/el/virtual_rows_tests.rs:348`). An unbounded flex child can expand to content instead of scrolling.

Default virtual-row overscan mounts roughly five viewports. Start with a smaller explicit overscan for photo rows, measure blanking vs upload churn, and retain decrypted handles only for mounted rows plus a modest byte-bounded nearby cache. Add `virtual_rows_version` keyed by ordering/layout revision: unchanged version+count avoids scanning every row key on unrelated commits. Bump it for reordering/filtering/column-count changes. Bind tile actions to stable **file IDs**, not indices that shift under sync (`crates/rune/src/el/virtual_rows.rs:46`, `:72`, `:110`, `:142`). Resize regrouping and preserving the top visible photo require local logic.

Scale estimate (arithmetic, not a measurement): one 256² RGBA8 thumbnail is 256 KiB before mips; a full square mip chain is about 341 KiB. Keeping 100k would cost about **32.6 GiB** just for those pixels. Virtual layout does not solve a cache retaining all thumbnail handles. Keep metadata separate, bound downloads/decrypts/queued bytes, cancel stale work, batch UI completions, and keep at most the selected full-resolution image plus a small bounded neighbor set.

## 3. Idle and performance evidence

Rune is event-driven rather than an unconditional redraw loop. Native event loop starts in `ControlFlow::Wait`; retained animations advance without invoking view, then stop asking for frames when settled. Due timers and background updates can wake the process without requiring paint if nothing visible changed (`crates/rune/src/window/event_loop.rs:190`; `ARCHITECTURE.md:63`; `crates/rune/src/app/handle.rs:139`).

Repository measurements support feasibility, not an Ente performance guarantee.

| Recorded workload | Recorded result | Limits / source |
|---|---|---|
| Settings idle improvement | 77 presents/20 s → 0; CPU 2.45% → 0.85%; settled footprint 77 → 70 MB | A particular settings app, not all apps or a platform-wide zero-CPU claim. `crates/rune/README.md:1306` |
| Hello real window, idle 5 s, M2 Max | wgpu: 34 MB footprint / 95.1 MB RSS; native Metal: 33 MB / 92.5 MB | Five alternating pairs; macOS 27.0.1; RSS and physical footprint differ. `research/34-own-gpu-plan.md:622` |
| Settings headless 2×, dated 2026-10-26 | Frame mean 0.13 ms, p95 0.29 ms; binary 10.9 MB / 9.3 MB stripped | Older rev `cce775da4`, small scene; excludes normal presentation. `crates/rune/README.md:4826` |
| Real-app stress research | View-building and blocking app work cause long frames; historical idle notes graphics allocation reached 967 MB | Historical workloads, not the present Ente app; shows GPU/driver memory must be measured separately from heap. `research/33-real-bottlenecks.md:120`, `:128`, `:213` |

No freshly verified Linux/Windows idle CPU/GPU numbers or Electron comparison were obtained. Do not infer zero process CPU from zero redraws. Sync, networking, tray, player state, caret, animations, and application timers can still wake work. Avoid looping spinners on a hidden window and animated thumbnail payloads; `load_scaled` deliberately takes a still first frame (`crates/rune-image/src/cache.rs:84`).

After 10 s at rest (1 s under memory pressure, immediately when hidden/minimized/covered), Rune drops offscreen caches/spare GPU targets and invokes `on_rest`. glibc trim is one-shot/coalesced off-thread, not a periodic idle timer; app-held handles and app caches still need local release policy (`crates/rune/README.md:1246`).

## 4. Kit and desktop integration

Most required controls exist; Ente's visual design must be supplied as local theme, assets and screen composition.

| Need | Available / restriction | Evidence |
|---|---|---|
| Text, password | TextInput/TextArea/TextField and IME, undo, selection. `TextEdit::secure` / kit secure field masks content; secure buffers/history wipe and secure content is excluded from inspection/export paths. Do not treat all image or general String storage as automatically zeroized. | `crates/rune-kit/src/lib.rs:83`; `crates/rune/README.md:2193`, `:2217` |
| Buttons and selection | Button/IconButton, Checkbox, RadioGroup, Switch, Select, sliders, segmented controls, progress/loaders. | `crates/rune-kit/src/lib.rs:62` |
| Menus and overlays | Kit Menu/context menu, Dialog, Tooltip, HoverCard, popovers, Toast/ToastStack; native/popup menus also in core. Correct modal focus/inert behavior is provided, but must be used. | `crates/rune-kit/src/lib.rs:124`, `:132`, `:144`; `crates/rune/README.md:334`, `:2860` |
| Shell and scrolling | Sidebar/SidebarRow/SidebarSection, Page, Toolbar, split panes, TabStrip, scroll bars; core vertical/horizontal/two-axis scroll. | `crates/rune-kit/src/lib.rs:155`; `crates/rune/README.md:40` |
| Photo viewer | Kit ImageZoom/Stage/Preview and zoom-pan modules are useful building blocks; selection, timeline grouping, albums and Ente-specific transitions remain app work. | `crates/rune-kit/src/lib.rs:24`, `:42`, `:90` |
| Icons | SVG-body `Icon`, custom icon swaps; kit semantic Glyphs, with an OpenCode catalog in theme crate. Not a promised complete Lucide/Material catalog. Port the actual Ente icon assets subject to licensing. | `crates/rune-text/src/icon.rs:1`, `:23`, `:38`, `:54`; `crates/rune-kit/README.md:14` |
| Themes/fonts | Kit semantic palette, elevations, type, radius, motion and metrics; `Kit::neutral`, `from_palette`, theme JSON and dark/light. Theme crate owns branded fonts; register fonts in AppSpec for consistent screenshots. | `crates/rune-kit/README.md:14`, `:43`, `:46`, `:58` |
| Accessibility | AccessKit on UIA/NSAccessibility/AT-SPI, default enabled; headless trees remain available when adapters disabled. Custom photo cells need labels, roles, selection state and tested keyboard traversal. | `crates/rune/Cargo.toml:116`; `crates/rune/README.md:4045` |
| Keys | AppSpec `on_key`, focus routing and kit ShortcutRecorder/Keybind; native global-shortcut service includes Wayland portal with dbus. Local app commands do not require global shortcuts. | `crates/rune/README.md:678`; `crates/rune-kit/src/lib.rs:51`, `:78`; `crates/rune/Cargo.toml:100` |
| Drop in/out | Core accepts/filters external drops, element/window targets, hover position and file-open events. Drag-out APIs and example exist. Export/decrypt worker and cleanup policy remain local concerns. | `examples/drop-files/src/main.rs:4`, `:107`; `examples/drag-out/src/main.rs:1`; `crates/rune/README.md:2671`, `:2719` |
| Clipboard | Text/rich/image clipboard; memory clipboard supports test assertions/failures. Copying plaintext photos is an app action, not a thumbnail-cache mechanism. | `crates/rune/src/clipboard.rs:82`, `:404`; `examples/rich-clipboard/src/main.rs:1` |
| File dialogs | Open/save/folder, scripted responses; **opt in** `native-file-dialog`: rfd on macOS/Windows, XDG portal on Linux. | `crates/rune/Cargo.toml:40`; `crates/rune/src/file_dialog.rs:103`, `:491`, `:532`, `:552` |
| Tray | Core Tray on native platforms; Linux needs default dbus feature and a supporting desktop. Initialize nonessential status services after first frame. | `ARCHITECTURE.md:115`; `crates/rune/src/tray.rs:32`; `crates/rune/Cargo.toml:100` |
| Notifications | Separate `rune-notify` crate, not automatic rune-only functionality: macOS bundled app+permission; Windows identity registration; Linux D-Bus or Flatpak portal. Linux first availability call can block ~2.5 s: do it after first frame/off UI. | `crates/rune-notify/src/lib.rs:1`; `ARCHITECTURE.md:19` |
| Video | AVFoundation+IOSurface on macOS; Media Foundation+shared NV12/D3D textures and WASAPI on Windows. **Linux Player unsupported**. No bundled ffmpeg playback backend in this path. macOS optional Rust Ogg/Opus audio support does not supply arbitrary video codec parity. | `crates/rune-media/src/video/mod.rs:6`, `:26`, `:29`, `:50`; `crates/rune-media/Cargo.toml:12` |

`video-player` demonstrates seek/fast seek, frame steps, thumbnails, preview/scrub and hidden behavior (`examples/video-player/src/main.rs:1`). `video-tiles` is **synthetic native-surface production**, not proof of cross-platform file playback: it generates frames every 16 ms forever (`examples/video-tiles/src/main.rs:10`, `:49`). Do not copy that loop for an idle photo library.

`MediaSource` currently has only File and Url; auth headers are supported, but no byte buffer/custom seekable decrypt source. Suggested interim app-owned bridge: an authenticated loopback range-serving decrypted stream, carefully bounded and stopped on close, or a local decoder feeding `NativeSurface`/ByteFrame. Both need a separate design/security/performance review; avoid silently writing decrypted videos to persistent storage. Better long-term upstream additions are Linux playback and a seekable byte-source abstraction (`crates/rune-media/src/video/source.rs:6`, `:40`; `crates/rune-media/src/native_surface/linux.rs:221`).

## 5. Platform status and reusable validation

The checked-in CI is uneven; source support is stronger than evidence of continuous platform validation.

| Platform / harness | Evidence and confidence boundary |
|---|---|
| Linux | Per push/PR `cargo check -p rune -p rune-kit` on Ubuntu. This is a compile check, not runtime, screenshot, Wayland or video coverage. `.github/workflows/check.yml:3`, `:22`, `:32` |
| macOS | Scheduled every six hours and manual dispatch; core/image/media/text/kit tests and GPU counters, plus separate ref/i18n jobs; scheduled job skips already-tested commits. No per-PR run. `.github/workflows/macos-tests.yml:3`, `:10`, `:49`, `:67` |
| Windows | Platform backend code and dedicated real Media Foundation test sources exist; **no Windows workflow found** among checked-in workflows. Do not claim the pin passed native Windows CI. `crates/rune-media/tests/step_after_seek_windows.rs:1`; `.github/workflows/` inventory |
| Wayland/X11 | Both compiled by core winit dependency; several local winit/CSD patches cover corners, icons, monitor state and input. Need real GNOME/KDE/Hyprland and X11 smoke tests. `crates/rune/Cargo.toml:146`; `AGENTS.md:11` |
| HiDPI/fonts | Device scale is part of environment/image sizing; screenshots accept scale and viewport; system fallback fonts can produce platform-dependent layout. Bundle fonts and run per-platform baselines. `crates/rune-image/src/cache.rs:84`; `crates/rune/README.md:4263` |
| Headless | Same Runtime and Renderer, fixed virtual clock; snap/tree/script/trace/strip/video. Debug always includes tooling; release needs `tooling`. Headless still needs a rendering backend for pixel output, so it is not automatically GPU-free. `ARCHITECTURE.md:120`; `crates/rune/Cargo.toml:17`; `AGENTS.md:29` |
| Rust behavioral tests | `App::headless_runtime`, keyed click/key/paste/IME/wheel input, accessibility tree, menu resolution, scripted file dialogs/clipboard. It **does not run on_ready**, and setup waker is no-op: inject service results explicitly. `crates/rune/README.md:4447`, `:4483`; `crates/rune/src/file_dialog.rs:104` |

Reusable recipes after build resources are available:

- Screenshot a deterministic seeded library using the app's `--snap library.png --size 1280x800 --scale 1 --settle`, plus dark/light, 1×/2× and selected/error/loading/empty states. Register identical fonts; use separate native baselines when shaping/AA differs. Scripts and key-driven interactions are documented at `crates/rune/README.md:4244`, `:4289`.
- Extend real flow tests through login → initial sync → scroll → open image → navigate → close → settings; simulate network/crypto results in headless tests, and separately validate real service integration. Never interpret fixture-only tests as real Ente interoperability.
- Reuse `scripts/bench-ui.py`, `scripts/bench-startup.py`, `scripts/motion-audit/README.md`, and `perf/launch.bench.ts`; native trace+pacing validation is documented at `crates/rune/README.md:4413`, `:4427`. Perf numbers must use a non-incremental perf profile, not debug/release hot builds.
- Define a paired Electron/Rune test with the same account/cache/library/viewport: cold/warm launch, first usable content, fast 100k-metadata scroll, viewer transitions, upload, sync settled, 20–60 s shown idle, hidden/minimized idle, resume. Record p50/p95 frame CPU, view reruns, presents, wakeups, thread count, process RSS/physical footprint, heap and GPU/driver allocations. Acceptance budgets need agreement and actual measurements; the upstream small-scene numbers are not budgets for Ente.

## 6. Ranked gaps and ownership

Prioritize proving media and memory behavior before investing in pixel parity across all screens.

| Rank | Risk | Recommendation / ownership |
|---|---|---|
| P0 | Linux video Player unsupported; no memory/decrypt byte source on supported players | Upstream capability patch or local media adapter behind a narrow interface. First prove seeking, audio, cancellation, hardware decode and idle shutdown on Linux. NativeSurface transport alone is insufficient. |
| P0 | 100k retained image handles/download jobs can exhaust memory despite virtualization | Local thumbnail service with byte+entry limits, cancellation/backpressure, mounted-window prioritization; separate metadata from image handles. Do not use unbounded generic spawn per photo. |
| P1 | Current UI/layout/paint share one thread; expensive sort, grouping, decryption or original decode can stall all input | Local background services and precomputed row index; small batched updates, memo rows, tracked size reads. Patch upstream only after a focused trace identifies framework work. |
| P1 | Full original format/HDR parity not established: native codecs enumerated above, no HEIC/RAW decoder in that list, AVIF optional | Local preview conversion/codec layer; use server thumbnails first, explicit unsupported-original fallback. Upstream decoder extensions if reusable; preserve colour metadata and test orientation/colour. |
| P1 | Windows lacks checked-in continuous native runtime coverage; Linux only compile CI | App-owned three-OS smoke/screenshot/accessibility/perf matrix, real Wayland/X11; require real media/clipboard/dialog/tray journeys. |
| P1 | Sensitive decrypted data lifetime extends through Arc image handles, decoder queues and GPU resources | Local account-lock/logout generation fencing and cache/handle release; audit guarantees separately. Secure text support does not establish zeroization of all pixels/encoded payloads. |
| P1 | Fast-moving framework at 0.0.1 with eight necessary transitive patches | Pin Rune and every patch to the same rev; use rune doctor/check tooling before upgrades; small upgrade PRs with screenshots and native smoke evidence. Avoid a broad fork until a measured gap requires one. |
| P2 | Ente Electron visual/interaction parity is not turnkey kit styling | Local Ente tokens/fonts/icons, screen inventory and reference screenshots; custom timeline/grid/selection behavior. Kit names/metrics derive from another app and need deliberate adaptation. |
| P2 | Native integrations vary by compositor, permissions and packaging | Local packaging/platform adapters and graceful feature fallback. Upstream fixes for genuine core bugs; preserve dbus/accessibility defaults needed by product behavior. |

## 7. Conventions to adopt locally

These are recommendations from Rune's development contract, not changes made to this app.

| Convention | Adopted practice to consider | Evidence |
|---|---|---|
| Modules and size | Rust files under 800 non-test lines; 1500 hard cap; sibling test modules under 1000; capability-shaped folders. | `AGENTS.md:39` |
| State machines | Explicit phase enums and pure step→effects; clock-based timers, attempt fencing; feature owns state/keys/registrations. | `AGENTS.md:43`, `:49` |
| Performance discipline | No filesystem I/O inside UI/frame/input callbacks; delayed startup work; false polls for no visible changes; bounded caches; virtual rows and memo. | `AGENTS.md:56` |
| Evidence | Alternating paired median perf runs with outliers retained; differential/reference tests for hard rendering/layout code; headless+native behavior. PLAN aspirations should not be mistaken for CI guarantees. | `AGENTS.md:61`; `PLAN.md:83` |
| Lints | Deny unsafe operations in unsafe functions, unused must-use, unsafe code except explicit leaves; deny lock/refcell across await, dbg and undocumented unsafe; warn unwrap/expect/todo. App can use `#![forbid(unsafe_code)]`. | `Cargo.toml:325`; `examples/fetch/src/lib.rs:1` |
| Compatibility | Keep same-rev patches; prefer builders over adding fields to literal-constructed public types; add user-facing change fragments for upstream output changes. | `AGENTS.md:38`, `:45`; `Cargo.toml:113` |

## 8. Build cost and minimal feature selection

Rune requests Rust **1.99.1** plus clippy/rustfmt (`rust-toolchain.toml:1`). Observed without building: shared Rune target is **4.2 GiB** (`du -sh`); filesystem has **9.9 GiB available** (`df -h`) at audit time. App `.cargo/config.toml:1` points at that target; app `Cargo.toml:7` enables Rune defaults and `:9` begins eight pinned patches. Shared target helps only when source identity, features, target, toolchain, flags and profiles match. A local path build and git dependency may not reuse all artifacts even at the same source revision. No clean/build/cache deletion was performed.

Feature changes reduce dependencies only if no other dependency re-enables them through Cargo feature unification.

| Feature / dependency | Cost decision | Evidence |
|---|---|---|
| Core Rune defaults | Consider explicit `default-features=false` only after a product feature list; keep accessibility, dbus, chosen fonts, Apple Metal and required image formats. No recommendation to disable accessibility for size. | `crates/rune/Cargo.toml:10` |
| `rune-kit` | Add at same git rev with `default-features=false`; default syntax highlighters serve no photo task. Omit markdown/mermaid/math (wasmi etc.). | `crates/rune-kit/Cargo.toml:31` |
| `hot`, instrumentation, tooling | Leave hot/alloc-sites/frame-profile/GPU counters/noop/keys-overlay out of shipping builds. Enable tooling in a CI fixture build. Tooling comments report ~3.48 MB saved, keys overlay another ~1.46 MB, for hello; not an Ente measurement. | `crates/rune/Cargo.toml:17`, `:36`, `:42`, `:123` |
| `hunspell` | Disable if no product spellchecking requirement; Linux/web spellbook omitted. | `crates/rune/Cargo.toml:85` |
| `svg` | Optional resvg path can be omitted if all required icon/assets use supported native Icon primitives or raster assets; test catalog first. Full-colour/complex SVG may still need it. | `crates/rune/Cargo.toml:78`; `crates/rune-image/Cargo.toml:16`; `crates/rune-text/src/icon.rs:23` |
| `avif` | Already off by default; add only for direct AVIF originals/previews, paying rav1d/yuv dependencies. HEIC/RAW remain a separate issue. | `crates/rune/Cargo.toml:81`; `crates/rune-image/Cargo.toml:19` |
| `png` | Turning it off **does not remove native raster codecs**. Native PNG/JPEG/GIF/WebP/BMP/ICO and ICC conversion are unconditional. | `crates/rune/Cargo.toml:71`, `:163`; `crates/rune-image/Cargo.toml:31` |
| `embedded-fonts` | Disable only when supplying bundled app fonts. About 1.25 MB native fallback bytes. | `crates/rune/Cargo.toml:11` |
| `ogg-audio` | Disable only if reduced macOS Ogg/Opus/WebM/Matroska audio support is acceptable. | `crates/rune/Cargo.toml:67` |
| `wayland-csd-title` | Optional for genuinely custom titlebars; retain default for conventional GNOME decorations. Both X11 and Wayland are unconditionally selected in core; no separate public feature to drop one. | `crates/rune/Cargo.toml:92`, `:146` |
| `dbus` / file dialogs | Keep for Linux theme, tray, credentials, Wayland shortcuts; add native-file-dialog if imports/exports need native chooser. Removing dbus breaks those services, not just compile cost. | `crates/rune/Cargo.toml:40`, `:100` |
| Media | Rune depends on rune-media unconditionally; no public `video=false` feature. Platform-specific decoder deps remain target-specific. Removing this requires upstream feature-gating, not just app TOML toggles. | `crates/rune/Cargo.toml:138`; `crates/rune-media/Cargo.toml:31` |
| Workspace / profiles | Build app package only; no full Rune workspace/Luau C++ builds. Workspace dev uses reduced debuginfo; release incremental differs from non-incremental perf. Dependency workspace profiles do not automatically configure this app's root profiles. | `AGENTS.md:24`; `Cargo.toml:266`, `:282`, `:299` |

No fresh compile-time, link-time, peak build-RAM or final app-binary measurements were taken. Adopt low job counts/reduced debuginfo locally when building is authorized and disk permits; preserve shared artifacts. First architectural milestone should be a bounded in-memory thumbnail pipeline + 100k metadata grid + real idle trace; media proof follows before a full parity commitment.
