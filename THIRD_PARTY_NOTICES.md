# Third-party notices

Assets bundled into the binary that this repository did not author. Code from vendored crates is
recorded under `vendor/ente/` with its own licences.

| What | Where | Source | Licence |
| --- | --- | --- | --- |
| Hugeicons free glyphs: `Home01Icon`, `Search01Icon`, `DashboardSquare01Icon`, `FavouriteIcon`, `Link04Icon`, `Location01Icon`, `Settings01Icon`, `Upload01Icon` (path data, stroke width set to 1.8), `ImageAdd02Icon` (path data, stroke width 2.0 as GalleryEmptyState.tsx draws it), `ViewIcon`, `ViewOffSlashIcon`, `AlertCircleIcon` (path data, stroke width 2.0 as the auth `TextField.tsx`/`Message.tsx` draw them) and `Tick02Icon` (path data, stroke width 3.0 as `AuthPageShell.tsx` draws it) | `crates/ente-ui/src/icons.rs` | `@hugeicons/core-free-icons` 4.4.0 (npm), as pinned by ente `web/packages/*/package.json` | MIT, below |
| `KeyboardArrowUp` and `FileDownloadOutlined` paths | `crates/ente-ui/src/icons.rs` | `@mui/icons-material` 9.5.0 (npm), as pinned by ente `web/apps/photos/package.json` (Material Icons via MUI) | MIT (MUI) / Apache-2.0 (Material Icons) |
| Outfit typeface, subset and axis-limited (see `crates/ente-ui/src/fonts.rs`) | `crates/ente-ui/fonts/Outfit-ente.ttf` | google/fonts `ofl/outfit/Outfit[wght].ttf` (Outfit 1.100) | SIL Open Font License 1.1, `crates/ente-ui/fonts/OFL.txt` |
| `ente` wordmark paths | `crates/ente-ui/assets/wordmark.svg` | ente `web/packages/base/components/ente-wordmark.ts` | AGPL-3.0, as this repository |
| Empty-state duck and backdrop | `crates/ente-ui/assets/duck.svg`, `background.svg` | ente `web/apps/photos/public/images/empty-album/` | AGPL-3.0, as this repository |
| Empty-library artwork (`fill="var(--fill-0, X)"` resolved to `X`, so Rune sees literal fills; pixels unchanged) | `crates/ente-ui/assets/empty-state-figma.svg` | ente `web/apps/photos/public/images/empty-state/` | AGPL-3.0, as this repository |

The ente wordmark, duck and empty-library artwork are Ente's own artwork, used here as the official app uses them.

## Hugeicons (MIT)

```text
MIT License

Copyright (c) 2025 Hugeicons

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## MUI icons (MIT)

```text
The MIT License (MIT)

Copyright (c) 2014 Call-Em-All

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
