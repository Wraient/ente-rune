#!/usr/bin/env python3
"""List viewable top-level windows on $DISPLAY: one `<xid> <name>` line each.

A tiny ctypes probe around libX11 (no dependencies): the harness polls this
to timestamp cold start to first window without a window manager running.
Exit 0 always; empty output means no mapped window yet.
"""

import ctypes
import ctypes.util
import sys


def main() -> int:
    libname = ctypes.util.find_library("X11") or "libX11.so.6"
    x11 = ctypes.CDLL(libname, use_errno=True)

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

    x11.XOpenDisplay.restype = ctypes.c_void_p
    x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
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
    x11.XCloseDisplay.restype = ctypes.c_int
    x11.XCloseDisplay.argtypes = [ctypes.c_void_p]

    disp = x11.XOpenDisplay(None)
    if not disp:
        return 0
    try:
        x11.XDefaultRootWindow.restype = ctypes.c_ulong
        x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
        root = x11.XDefaultRootWindow(disp)
        root_ret = ctypes.c_ulong()
        parent = ctypes.c_ulong()
        kids = ctypes.POINTER(ctypes.c_ulong)()
        n = ctypes.c_uint()
        if not x11.XQueryTree(disp, root, ctypes.byref(root_ret), ctypes.byref(parent), ctypes.byref(kids), ctypes.byref(n)):
            return 0
        for i in range(n.value):
            wid = kids[i]
            attr = Attrs()
            if not x11.XGetWindowAttributes(disp, wid, ctypes.byref(attr)):
                continue
            if attr.map_state != 2:  # IsViewable
                continue
            if attr.override_redirect:
                continue
            name = ctypes.c_char_p()
            label = ""
            if x11.XFetchName(disp, wid, ctypes.byref(name)) and name.value:
                label = name.value.decode("utf-8", "replace")
                x11.XFree(name)
            print(f"{wid} {label}")
        if n.value:
            x11.XFree(kids)
    finally:
        x11.XCloseDisplay(disp)
    return 0


if __name__ == "__main__":
    sys.exit(main())
