# libvips helper notices

The `helpers/vips` executable (`helpers/vips.exe` on Windows) bundled next to
ente-desktop is libvips 8.18.7 (packaging release 8.18.7-1) from
<https://github.com/ente/libvips-packaging/releases/download/v8.18.7-1>, with
its SHA-256 pinned in `packaging/vips/manifest.json` in this repository.

Licence: LGPL-3.0-or-later for the packaged helper. Per the manifest's
`license_note`: upstream libvips is LGPL-2.1-or-later, the packaged
GLib-family dependencies are LGPLv3 via the "any later version" clause, and
the bundled libraw is LGPL-2.1, alongside MPL-1.1, MIT and BSD dependencies.
The full licence texts and per-dependency breakdown are at
<https://github.com/ente/libvips-packaging/blob/main/THIRD-PARTY-NOTICES.md>.
Corresponding source is available from that repository and from libvips
upstream at <https://github.com/libvips/libvips>.
