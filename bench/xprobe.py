#!/usr/bin/env python3
"""List viewable top-level windows on $DISPLAY: one `<xid> <name>` line each.

A ctypes probe around libX11 (no dependencies): the harness polls this
to timestamp start to first window without a window manager running.

Usage: xprobe.py [--wait SECS [--interval S]]

Without --wait, prints one snapshot and exits 0. With --wait, the
display connection stays open and the tree is re-polled every
--interval seconds (default 0.02) until a viewable window appears; the
first window line is printed and the exit status is 0. On timeout the
exit status is 1 with no output.

A window that disappears between XQueryTree and XGetWindowAttributes
raises BadWindow (or BadDrawable for a half-torn-down window); an X
error handler scoped to this probe swallows exactly those two
window-lifetime races and the window is skipped. Any other X error, a
failed XQueryTree, no display, or a broken connection (via
XSetIOErrorHandler) is a real probe failure with exit status 2: the
runner must treat that as unknown, never as zero windows.
"""

import argparse
import ctypes
import ctypes.util
import os
import sys
import time

IsViewable = 2


class XErrorEvent(ctypes.Structure):
    # Native Xlib layout (X11/Xlib.h): type, display, resourceid, serial,
    # error_code, request_code, minor_code. error_code lives at offset 32
    # on LP64; reading it from the serial field misclassifies errors.
    _fields_ = [
        ("type", ctypes.c_int),
        ("display", ctypes.c_void_p),
        ("resourceid", ctypes.c_ulong),
        ("serial", ctypes.c_ulong),
        ("error_code", ctypes.c_ubyte),
        ("request_code", ctypes.c_ubyte),
        ("minor_code", ctypes.c_ubyte),
    ]


_error_seen = {"count": 0}
_unexpected = {"codes": []}
# Window-lifetime races only: the window existed at XQueryTree time but is
# gone by the time we query it. Anything else is a real probe failure.
_BENIGN_ERRORS = frozenset({3, 9})  # BadWindow, BadDrawable


def _install_handler(x11):
    HANDLER = ctypes.CFUNCTYPE(ctypes.c_int, ctypes.c_void_p, ctypes.POINTER(XErrorEvent))

    def on_error(_display, event):
        try:
            code = event.contents.error_code
        except ValueError:
            code = -1
        if code in _BENIGN_ERRORS:
            _error_seen["count"] += 1
        else:
            _unexpected["codes"].append(code)
        return 0

    # Kept alive for as long as Xlib may invoke it (module lifetime).
    global _handler_ref
    _handler_ref = HANDLER(on_error)
    x11.XSetErrorHandler.argtypes = [HANDLER]
    x11.XSetErrorHandler.restype = ctypes.c_void_p
    x11.XSetErrorHandler(_handler_ref)

    IO_HANDLER = ctypes.CFUNCTYPE(ctypes.c_int, ctypes.c_void_p)

    def on_io_error(_display):
        # A broken connection must not look like "no windows" or a timeout.
        os._exit(2)

    global _io_handler_ref
    _io_handler_ref = IO_HANDLER(on_io_error)
    x11.XSetIOErrorHandler.argtypes = [IO_HANDLER]
    x11.XSetIOErrorHandler.restype = ctypes.c_void_p
    x11.XSetIOErrorHandler(_io_handler_ref)


def _open(x11):
    x11.XOpenDisplay.restype = ctypes.c_void_p
    x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
    disp = x11.XOpenDisplay(None)
    if not disp:
        return None
    x11.XDefaultRootWindow.restype = ctypes.c_ulong
    x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
    root = x11.XDefaultRootWindow(disp)
    if not root:
        x11.XCloseDisplay(disp)
        return None
    return disp, root


def _one_shot(x11, disp, root):
    class Attrs(ctypes.Structure):
        _fields_ = [
            ("x", ctypes.c_int),
            ("y", ctypes.c_int),
            ("width", ctypes.c_int),
            ("height", ctypes.c_int),
            ("border_width", ctypes.c_int),
            ("depth", ctypes.c_int),
            ("visual", ctypes.c_void_p),
            ("root", ctypes.c_ulong),
            ("klass", ctypes.c_int),
            ("bit_gravity", ctypes.c_int),
            ("win_gravity", ctypes.c_int),
            ("backing_store", ctypes.c_int),
            ("backing_planes", ctypes.c_ulong),
            ("backing_pixel", ctypes.c_ulong),
            ("save_under", ctypes.c_int),
            ("colormap", ctypes.c_ulong),
            ("map_installed", ctypes.c_int),
            ("map_state", ctypes.c_int),
            ("all_event_masks", ctypes.c_long),
            ("your_event_mask", ctypes.c_long),
            ("do_not_propagate_mask", ctypes.c_long),
            ("override_redirect", ctypes.c_int),
            ("screen", ctypes.c_void_p),
        ]

    x11.XQueryTree.restype = ctypes.c_int
    x11.XQueryTree.argtypes = [
        ctypes.c_void_p,
        ctypes.c_ulong,
        ctypes.POINTER(ctypes.c_ulong),
        ctypes.POINTER(ctypes.c_ulong),
        ctypes.POINTER(ctypes.POINTER(ctypes.c_ulong)),
        ctypes.POINTER(ctypes.c_uint),
    ]
    x11.XGetWindowAttributes.restype = ctypes.c_int
    x11.XGetWindowAttributes.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(Attrs)]
    x11.XFetchName.restype = ctypes.c_int
    x11.XFetchName.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_char_p)]
    x11.XFree.restype = ctypes.c_int
    x11.XFree.argtypes = [ctypes.c_void_p]
    x11.XSync.restype = ctypes.c_int
    x11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]

    found = []
    root_ret = ctypes.c_ulong()
    parent = ctypes.c_ulong()
    kids = ctypes.POINTER(ctypes.c_ulong)()
    n = ctypes.c_uint()
    del _unexpected["codes"][:]
    if not x11.XQueryTree(disp, root, ctypes.byref(root_ret), ctypes.byref(parent), ctypes.byref(kids), ctypes.byref(n)):
        return None
    try:
        for i in range(n.value):
            wid = kids[i]
            attr = Attrs()
            if not x11.XGetWindowAttributes(disp, wid, ctypes.byref(attr)):
                continue
            if attr.map_state != IsViewable or attr.width <= 0 or attr.height <= 0:
                continue
            if attr.override_redirect:
                continue
            errors_before = _error_seen["count"]
            name = ctypes.c_char_p()
            label = ""
            if x11.XFetchName(disp, wid, ctypes.byref(name)) and name.value:
                label = " ".join(name.value.decode("utf-8", "replace").splitlines())
                x11.XFree(name)
            x11.XSync(disp, 0)
            if _error_seen["count"] == errors_before:
                found.append(f"{wid} {label}")
    finally:
        if n.value:
            x11.XFree(kids)
    x11.XSync(disp, 0)
    if _unexpected["codes"]:
        return None
    return found


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--ready", help="write readiness file after opening the display")
    ap.add_argument("--timestamp", action="store_true", help="prefix detection with monotonic nanoseconds")
    ap.add_argument("--wait", type=float, default=0.0)
    ap.add_argument("--interval", type=float, default=0.02)
    args = ap.parse_args()

    libname = ctypes.util.find_library("X11") or "libX11.so.6"
    try:
        x11 = ctypes.CDLL(libname, use_errno=True)
    except OSError:
        return 2
    _install_handler(x11)
    opened = _open(x11)
    if opened is None:
        return 2
    disp, root = opened
    try:
        x11.XCloseDisplay.restype = ctypes.c_int
        x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
        if args.wait <= 0:
            found = _one_shot(x11, disp, root)
            if found is None:
                return 2
            for line in found:
                print(line)
            return 0
        if args.ready:
            try:
                with open(args.ready, "x") as ready:
                    ready.write("ready\n")
            except OSError:
                print("window probe: readiness file creation/write failed", file=sys.stderr)
                return 2
        deadline = time.monotonic() + args.wait
        while True:
            found = _one_shot(x11, disp, root)
            if found is None:
                return 2
            if time.monotonic() >= deadline:
                return 1
            if found:
                print(f"{time.monotonic_ns()} {found[0]}" if args.timestamp else found[0])
                return 0
            if time.monotonic() >= deadline:
                return 1
            time.sleep(min(args.interval, max(0.005, deadline - time.monotonic())))
    finally:
        x11.XCloseDisplay(disp)
    return 2


if __name__ == "__main__":
    sys.exit(main())
