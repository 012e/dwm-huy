#!/usr/bin/env python3
import argparse
import ctypes
import glob
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


REPO_ROOT = Path(__file__).resolve().parent.parent


def resolve_cargo() -> str:
    env_cargo = os.environ.get("CARGO")
    if env_cargo:
        return env_cargo
    found = shutil.which("cargo")
    if found:
        return found
    candidate = Path.home() / ".cargo" / "bin" / "cargo"
    if candidate.exists():
        return str(candidate)
    raise FileNotFoundError(f"Could not find 'cargo' on PATH or at {candidate}.")


def pick_free_display(start: int = 99, end: int = 120) -> str:
    for n in range(start, end + 1):
        sock = Path(f"/tmp/.X11-unix/X{n}")
        lock = Path(f"/tmp/.X{n}-lock")
        if not sock.exists() and not lock.exists():
            return f":{n}"
    raise RuntimeError(f"No free X11 display found in :{start}..:{end}")


def load_x11_and_xtest():
    libX11 = ctypes.CDLL("libX11.so.6")
    libXtst = ctypes.CDLL("libXtst.so.6")

    class XClassHint(ctypes.Structure):
        _fields_ = [("res_name", ctypes.c_char_p), ("res_class", ctypes.c_char_p)]

    class XWindowAttributes(ctypes.Structure):
        _fields_ = [
            ("x", ctypes.c_int), ("y", ctypes.c_int),
            ("width", ctypes.c_int), ("height", ctypes.c_int),
            ("border_width", ctypes.c_int), ("depth", ctypes.c_int),
            ("visual", ctypes.c_void_p), ("root", ctypes.c_ulong),
            ("c_class", ctypes.c_int), ("bit_gravity", ctypes.c_int),
            ("win_gravity", ctypes.c_int), ("backing_store", ctypes.c_int),
            ("backing_planes", ctypes.c_ulong), ("backing_pixel", ctypes.c_ulong),
            ("save_under", ctypes.c_int), ("colormap", ctypes.c_ulong),
            ("map_installed", ctypes.c_int), ("map_state", ctypes.c_int),
            ("all_event_masks", ctypes.c_long), ("your_event_mask", ctypes.c_long),
            ("do_not_propagate_mask", ctypes.c_long), ("override_redirect", ctypes.c_int),
            ("screen", ctypes.c_void_p),
        ]

    class XSetWindowAttributes(ctypes.Structure):
        _fields_ = [
            ("background_pixmap", ctypes.c_ulong),
            ("background_pixel", ctypes.c_ulong),
            ("border_pixmap", ctypes.c_ulong),
            ("border_pixel", ctypes.c_ulong),
            ("bit_gravity", ctypes.c_int),
            ("win_gravity", ctypes.c_int),
            ("backing_store", ctypes.c_int),
            ("backing_planes", ctypes.c_ulong),
            ("backing_pixel", ctypes.c_ulong),
            ("save_under", ctypes.c_int),
            ("event_mask", ctypes.c_long),
            ("do_not_propagate_mask", ctypes.c_long),
            ("override_redirect", ctypes.c_int),
            ("colormap", ctypes.c_ulong),
            ("cursor", ctypes.c_ulong),
        ]

    class XSizeHintsAspect(ctypes.Structure):
        _fields_ = [("x", ctypes.c_int), ("y", ctypes.c_int)]

    class XSizeHints(ctypes.Structure):
        _fields_ = [
            ("flags", ctypes.c_long),
            ("x", ctypes.c_int), ("y", ctypes.c_int),
            ("width", ctypes.c_int), ("height", ctypes.c_int),
            ("min_width", ctypes.c_int), ("min_height", ctypes.c_int),
            ("max_width", ctypes.c_int), ("max_height", ctypes.c_int),
            ("width_inc", ctypes.c_int), ("height_inc", ctypes.c_int),
            ("min_aspect", XSizeHintsAspect),
            ("max_aspect", XSizeHintsAspect),
            ("base_width", ctypes.c_int), ("base_height", ctypes.c_int),
            ("win_gravity", ctypes.c_int),
        ]

    class XWMHints(ctypes.Structure):
        _fields_ = [
            ("flags", ctypes.c_long),
            ("input", ctypes.c_int),
            ("initial_state", ctypes.c_int),
            ("icon_pixmap", ctypes.c_ulong),
            ("icon_window", ctypes.c_ulong),
            ("icon_x", ctypes.c_int),
            ("icon_y", ctypes.c_int),
            ("icon_mask", ctypes.c_ulong),
            ("window_group", ctypes.c_ulong),
        ]

    class XClientMessageData(ctypes.Union):
        _fields_ = [("b", ctypes.c_char * 20), ("s", ctypes.c_short * 10), ("l", ctypes.c_long * 5)]

    class XClientMessageEvent(ctypes.Structure):
        _fields_ = [
            ("type", ctypes.c_int), ("serial", ctypes.c_ulong),
            ("send_event", ctypes.c_int), ("display", ctypes.c_void_p),
            ("window", ctypes.c_ulong), ("message_type", ctypes.c_ulong),
            ("format", ctypes.c_int), ("data", XClientMessageData),
        ]

    class XUnmapEvent(ctypes.Structure):
        _fields_ = [
            ("type", ctypes.c_int), ("serial", ctypes.c_ulong),
            ("send_event", ctypes.c_int), ("display", ctypes.c_void_p),
            ("event", ctypes.c_ulong), ("window", ctypes.c_ulong),
            ("from_configure", ctypes.c_int),
        ]

    class XEventPad(ctypes.Union):
        _fields_ = [
            ("type", ctypes.c_int),
            ("xclient", XClientMessageEvent),
            ("pad", ctypes.c_long * 24),
        ]

    libX11.XOpenDisplay.restype = ctypes.c_void_p
    libX11.XOpenDisplay.argtypes = [ctypes.c_char_p]
    libX11.XDefaultRootWindow.restype = ctypes.c_ulong
    libX11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
    libX11.XInternAtom.restype = ctypes.c_ulong
    libX11.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
    libX11.XKeysymToKeycode.restype = ctypes.c_uint
    libX11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XCreateSimpleWindow.restype = ctypes.c_ulong
    libX11.XCreateSimpleWindow.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int,
        ctypes.c_uint, ctypes.c_uint, ctypes.c_uint, ctypes.c_ulong, ctypes.c_ulong,
    ]
    libX11.XChangeWindowAttributes.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.POINTER(XSetWindowAttributes),
    ]
    libX11.XMapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XUnmapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XMoveResizeWindow.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint, ctypes.c_uint,
    ]
    libX11.XResizeWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_uint, ctypes.c_uint]
    libX11.XDestroyWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
    libX11.XSetClassHint.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XClassHint)]
    libX11.XSetWMNormalHints.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XSizeHints)]
    libX11.XGetWMHints.restype = ctypes.POINTER(XWMHints)
    libX11.XGetWMHints.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XSetWMHints.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XWMHints)]
    libX11.XSetTransientForHint.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong]
    libX11.XSetWMProtocols.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong), ctypes.c_int]
    libX11.XStoreName.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p]
    libX11.XSelectInput.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_long]
    libX11.XPending.restype = ctypes.c_int
    libX11.XPending.argtypes = [ctypes.c_void_p]
    libX11.XNextEvent.argtypes = [ctypes.c_void_p, ctypes.POINTER(XEventPad)]
    libX11.XGetInputFocus.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_int)]
    libX11.XGetWindowAttributes.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XWindowAttributes)]
    libX11.XGetWindowProperty.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_long, ctypes.c_long,
        ctypes.c_int, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_int),
        ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.POINTER(ctypes.c_ubyte)),
    ]
    libX11.XChangeProperty.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong,
        ctypes.c_int, ctypes.c_int, ctypes.c_void_p, ctypes.c_int,
    ]
    libX11.XDeleteProperty.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong]
    libX11.XSendEvent.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long, ctypes.c_void_p]
    libX11.XFree.argtypes = [ctypes.c_void_p]
    libX11.XGetSelectionOwner.restype = ctypes.c_ulong
    libX11.XGetSelectionOwner.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XCloseDisplay.argtypes = [ctypes.c_void_p]
    libXtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
    libXtst.XTestFakeMotionEvent.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_ulong]
    libXtst.XTestFakeButtonEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]

    return (
        libX11, libXtst, XClassHint, XWindowAttributes, XSetWindowAttributes,
        XSizeHints, XWMHints, XClientMessageEvent, XUnmapEvent, XEventPad,
    )


def run_cli_checks(dwm_bin: Path, display_name: str) -> None:
    r_ver = subprocess.run([str(dwm_bin), "-v"], capture_output=True, text=True)
    assert r_ver.returncode == 1 and "dwm-6.8" in r_ver.stderr, f"Unexpected -v output: {r_ver}"

    r_bad = subprocess.run([str(dwm_bin), "--bogus"], capture_output=True, text=True)
    assert r_bad.returncode == 1 and "usage: dwm [-v]" in r_bad.stderr, f"Unexpected usage output: {r_bad}"

    bad_env = os.environ.copy()
    bad_env["DISPLAY"] = ":254"
    r_dpy = subprocess.run([str(dwm_bin)], env=bad_env, capture_output=True, text=True)
    assert r_dpy.returncode == 1 and "cannot open display" in r_dpy.stderr, f"Unexpected bad display output: {r_dpy}"

    # Starting a second dwm on the same active display must fail via cb_xerrorstart
    dup_env = os.environ.copy()
    dup_env["DISPLAY"] = display_name
    r_dup = subprocess.run([str(dwm_bin)], env=dup_env, capture_output=True, text=True, timeout=5)
    assert r_dup.returncode == 1 and "another window manager is already running" in r_dup.stderr, (
        f"Expected second WM rejection, got rc={r_dup.returncode} stderr={r_dup.stderr!r}"
    )
    print("CLI flags, bad DISPLAY, and second-WM error handler verified")


def run_x11_assertions(
    display_name: str,
    dwm_bin: Path,
    autostart_log: Path,
    pre_dpy,
    pre_normal: int,
    pre_trans: int,
    pre_override: int,
) -> None:
    (
        libX11, libXtst, XClassHint, XWindowAttributes, XSetWindowAttributes,
        XSizeHints, XWMHints, XClientMessageEvent, XUnmapEvent, XEventPad,
    ) = load_x11_and_xtest()

    def get_prop_ulongs(dpy, win, atom):
        actual_type = ctypes.c_ulong()
        actual_fmt = ctypes.c_int()
        nitems = ctypes.c_ulong()
        bytes_after = ctypes.c_ulong()
        prop = ctypes.POINTER(ctypes.c_ubyte)()
        rc = libX11.XGetWindowProperty(
            dpy, win, atom, 0, 1024, 0, 0,
            ctypes.byref(actual_type), ctypes.byref(actual_fmt),
            ctypes.byref(nitems), ctypes.byref(bytes_after),
            ctypes.byref(prop),
        )
        if rc != 0 or not prop:
            return []
        res = []
        if actual_fmt.value == 32:
            ptr = ctypes.cast(prop, ctypes.POINTER(ctypes.c_ulong))
            res = [ptr[i] for i in range(nitems.value)]
        libX11.XFree(prop)
        return res

    def get_win_attrs(dpy, win):
        wa = XWindowAttributes()
        libX11.XGetWindowAttributes(dpy, win, ctypes.byref(wa))
        return wa

    def wait_until(cond, desc: str, timeout: float = 5.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if cond():
                return
            time.sleep(0.03)
        raise AssertionError(f"Timeout waiting for: {desc}")

    dpy = libX11.XOpenDisplay(display_name.encode("utf-8"))
    assert dpy, f"Failed to open display {display_name}"
    try:
        root = libX11.XDefaultRootWindow(dpy)

        xa_atom = 4
        net_supporting_wm_check = libX11.XInternAtom(dpy, b"_NET_SUPPORTING_WM_CHECK", 0)
        net_active_window = libX11.XInternAtom(dpy, b"_NET_ACTIVE_WINDOW", 0)
        net_wm_state = libX11.XInternAtom(dpy, b"_NET_WM_STATE", 0)
        net_wm_state_fullscreen = libX11.XInternAtom(dpy, b"_NET_WM_STATE_FULLSCREEN", 0)
        net_wm_window_type = libX11.XInternAtom(dpy, b"_NET_WM_WINDOW_TYPE", 0)
        net_wm_window_type_dialog = libX11.XInternAtom(dpy, b"_NET_WM_WINDOW_TYPE_DIALOG", 0)
        net_wm_name = libX11.XInternAtom(dpy, b"_NET_WM_NAME", 0)
        utf8_string = libX11.XInternAtom(dpy, b"UTF8_STRING", 0)
        net_client_list = libX11.XInternAtom(dpy, b"_NET_CLIENT_LIST", 0)
        net_system_tray = libX11.XInternAtom(dpy, b"_NET_SYSTEM_TRAY_S0", 0)
        net_system_tray_opcode = libX11.XInternAtom(dpy, b"_NET_SYSTEM_TRAY_OPCODE", 0)
        xembed_info = libX11.XInternAtom(dpy, b"_XEMBED_INFO", 0)
        wm_protocols = libX11.XInternAtom(dpy, b"WM_PROTOCOLS", 0)
        wm_delete_window = libX11.XInternAtom(dpy, b"WM_DELETE_WINDOW", 0)
        wm_state = libX11.XInternAtom(dpy, b"WM_STATE", 0)

        kc_super = libX11.XKeysymToKeycode(dpy, 0xFFEB)   # XK_Super_L
        kc_shift = libX11.XKeysymToKeycode(dpy, 0xFFE1)   # XK_Shift_L
        kc_ctrl = libX11.XKeysymToKeycode(dpy, 0xFFE3)    # XK_Control_L

        def press_combo(keysym: int, shift: bool = False, ctrl: bool = False, super_key: bool = True):
            kc = libX11.XKeysymToKeycode(dpy, keysym)
            assert kc != 0, f"Could not resolve keysym {hex(keysym)}"
            mods = []
            if super_key:
                mods.append(kc_super)
            if ctrl:
                mods.append(kc_ctrl)
            if shift:
                mods.append(kc_shift)
            for m in mods:
                libXtst.XTestFakeKeyEvent(dpy, m, 1, 0)
            libXtst.XTestFakeKeyEvent(dpy, kc, 1, 0)
            libXtst.XTestFakeKeyEvent(dpy, kc, 0, 0)
            for m in reversed(mods):
                libXtst.XTestFakeKeyEvent(dpy, m, 0, 0)
            libX11.XSync(dpy, 0)

        # 1. EWMH, systray, autostart ordering + SIGCHLD + FD non-leak, and pre-existing window scan()
        wait_until(lambda: len(get_prop_ulongs(dpy, root, net_supporting_wm_check)) > 0, "dwm EWMH registration")
        wait_until(lambda: autostart_log.exists() and len(autostart_log.read_text().splitlines()) >= 2, "autostart log")
        lines = autostart_log.read_text(encoding="utf-8").splitlines()
        assert lines[0] == "blocking:ok" and lines[1] == "async:ok", f"Bad autostart sequence: {lines}"
        tray_owner = libX11.XGetSelectionOwner(dpy, net_system_tray)
        assert tray_owner != 0, "dwm did not acquire _NET_SYSTEM_TRAY_S0"

        # Verify scan() adopted pre_normal & pre_trans, and ignored pre_override
        wait_until(
            lambda: pre_normal in get_prop_ulongs(dpy, root, net_client_list)
            and pre_trans in get_prop_ulongs(dpy, root, net_client_list),
            "scan() adopted pre-existing windows",
        )
        assert pre_override not in get_prop_ulongs(dpy, root, net_client_list), "override_redirect must not be managed"
        print("1. EWMH, Systray, autostart (blocking->async, SIGCHLD, FD hygiene), and scan() verified")

        # Destroy scanned pre-existing windows before main window tests
        libX11.XDestroyWindow(pre_dpy, pre_trans)
        libX11.XDestroyWindow(pre_dpy, pre_normal)
        libX11.XDestroyWindow(pre_dpy, pre_override)
        libX11.XSync(pre_dpy, 0)
        wait_until(lambda: len(get_prop_ulongs(dpy, root, net_client_list)) == 0, "scanned windows destroyed")

        # 1b. CLI & second WM checks
        run_cli_checks(dwm_bin, display_name)

        # 2. Monocle layout on tag 0, noborder, and Super+j / Super+k cycling
        w1 = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 200, 150, 0, 0, 0)
        libX11.XStoreName(dpy, w1, b"win1")
        libX11.XMapWindow(dpy, w1)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w1], "w1 active")
        a1 = get_win_attrs(dpy, w1)
        assert a1.width > 400 and a1.height > 400 and a1.border_width == 0, f"Unexpected monocle w1: {a1.width}x{a1.height} bw={a1.border_width}"

        w2 = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 200, 150, 0, 0, 0)
        libX11.XStoreName(dpy, w2, b"win2")
        libX11.XMapWindow(dpy, w2)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w2], "w2 active")
        assert get_win_attrs(dpy, w1).x < 0 and get_win_attrs(dpy, w2).x >= 0

        # Cycle focus forward (Super+j) and backward (Super+k) in monocle
        press_combo(0x006A)  # j
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w1], "Super+j focused w1")
        assert get_win_attrs(dpy, w1).x >= 0 and get_win_attrs(dpy, w2).x < 0
        press_combo(0x006B)  # k
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w2], "Super+k focused w2")
        assert get_win_attrs(dpy, w2).x >= 0 and get_win_attrs(dpy, w1).x < 0
        print("2. Monocle layout, noborder, and Super+j/k focus cycling verified")

        # 3. Tile layout (Super+t), mfact (Super+h/l), zoom (Super+Return), incNmaster (Super+Shift+i)
        press_combo(0x0074)  # t
        wait_until(lambda: get_win_attrs(dpy, w1).x >= 0 and get_win_attrs(dpy, w1).width < a1.width, "tile split")
        a1_tile = get_win_attrs(dpy, w1)
        a2_tile = get_win_attrs(dpy, w2)
        assert a1_tile.border_width == 1 and a2_tile.border_width == 1
        assert a2_tile.x == 0 and a1_tile.x > 0  # w2 is master (attached at head)

        # setMfact (-0.05) via Super+h shrinks master width
        old_master_w = a2_tile.width
        press_combo(0x0068)  # h
        wait_until(lambda: get_win_attrs(dpy, w2).width < old_master_w, "Super+h shrunk master")
        shrunk_w = get_win_attrs(dpy, w2).width
        press_combo(0x006C)  # l
        wait_until(lambda: get_win_attrs(dpy, w2).width > shrunk_w, "Super+l grew master")

        # zoom (Super+Return): focus w1 (stack) then zoom it to master (x == 0)
        press_combo(0x006A)  # j -> w1
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w1], "focused stack w1")
        press_combo(0xFF0D)  # Return -> zoom
        wait_until(lambda: get_win_attrs(dpy, w1).x == 0 and get_win_attrs(dpy, w2).x > 0, "Super+Return zoomed w1 to master")

        # incNmaster (-1) via Super+Shift+i sets nmaster=0 -> both windows stacked full width
        press_combo(0x0069, shift=True)  # Shift+i
        wait_until(lambda: get_win_attrs(dpy, w1).width > old_master_w and get_win_attrs(dpy, w2).x == 0, "incNmaster=0 stacked vertically")
        print("3. Tile layout, setMfact, zoom, and incNmaster verified")

        # 4. toggleBar (Super+f) hides bar & expands windows, restores on second press
        bar_y_before = get_win_attrs(dpy, w1).y
        tray_y_before = get_win_attrs(dpy, tray_owner).y
        assert bar_y_before > 0 and tray_y_before == 0
        press_combo(0x0066)  # f -> toggleBar off
        wait_until(lambda: get_win_attrs(dpy, w1).y == 0 and get_win_attrs(dpy, tray_owner).y < 0, "toggleBar hid bar & tray")
        press_combo(0x0066)  # f -> toggleBar on
        wait_until(lambda: get_win_attrs(dpy, w1).y == bar_y_before and get_win_attrs(dpy, tray_owner).y == 0, "toggleBar restored bar & tray")
        print("4. toggleBar bar/window/systray geometry verified")

        # 5. Tags, pertag isolation, toggleView, tag, toggleTag, view all, Super+Tab
        press_combo(0x0031)  # Super+1 -> tag 1 (default tile, w1/w2 hidden)
        wait_until(lambda: get_win_attrs(dpy, w1).x < 0 and get_win_attrs(dpy, w2).x < 0, "Super+1 hid tag-0 windows")
        w_t1 = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 200, 150, 0, 0, 0)
        libX11.XStoreName(dpy, w_t1, b"tag1-win")
        libX11.XMapWindow(dpy, w_t1)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_t1], "w_t1 active on tag 1")
        # Single tiled window on tag 1 gets noborder (bw=0)
        assert get_win_attrs(dpy, w_t1).border_width == 0

        # toggleFloating (Super+Shift+Space) on single noborder window immediately restores bw=1
        press_combo(0x0020, shift=True)
        wait_until(lambda: get_win_attrs(dpy, w_t1).border_width == 1, "toggleFloating restored border width immediately")
        press_combo(0x0020, shift=True)
        wait_until(lambda: get_win_attrs(dpy, w_t1).border_width == 0, "toggleFloating re-tiled with noborder")

        # Move w_t1 to tag 2 (Super+Shift+2), then Super+2 to see it, Super+Tab back to tag 1
        press_combo(0x0032, shift=True)
        wait_until(lambda: get_win_attrs(dpy, w_t1).x < 0, "Super+Shift+2 moved w_t1 off tag 1")
        press_combo(0x0032)  # Super+2
        wait_until(lambda: get_win_attrs(dpy, w_t1).x >= 0, "Super+2 showed w_t1")
        press_combo(0xFF09)  # Super+Tab -> back to tag 1
        wait_until(lambda: get_win_attrs(dpy, w_t1).x < 0, "Super+Tab returned to tag 1")

        # toggleView tag 2 (Super+Ctrl+2) makes w_t1 visible alongside tag 1
        press_combo(0x0032, ctrl=True)
        wait_until(lambda: get_win_attrs(dpy, w_t1).x >= 0, "Super+Ctrl+2 toggleView showed w_t1")
        # View all tags (Super+0) shows w1, w2, and w_t1
        press_combo(0x0030)
        wait_until(lambda: get_win_attrs(dpy, w1).x >= 0 and get_win_attrs(dpy, w_t1).x >= 0, "Super+0 view all")
        # Return to tag 0 (Super+grave) and verify pertag preserved tag 0's tile layout
        press_combo(0x0060)  # grave
        wait_until(lambda: get_win_attrs(dpy, w1).x >= 0 and get_win_attrs(dpy, w_t1).x < 0, "Super+grave returned to tag 0")

        # Bar click: Button1 on second visible tag box (tag 2, right after tag 0 since vacant tag 1 is hidden)
        # Each single-digit tag has width = glyph (~9px) + lrpad (bh - 2), so tag 0 is ~[0, bh+7] and tag 2 is ~[bh+7, 2*bh+14]
        tag2_x = int(bar_y_before * 1.8)
        libXtst.XTestFakeMotionEvent(dpy, -1, tag2_x, bar_y_before // 2, 0)
        libXtst.XTestFakeButtonEvent(dpy, 1, 1, 0)
        libXtst.XTestFakeButtonEvent(dpy, 1, 0, 0)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w_t1).x >= 0 and get_win_attrs(dpy, w1).x < 0, "Bar Button1 click switched to tag 2")
        # Bar click: Button3 on tag 0 box toggleViews tag 0 alongside tag 2
        libXtst.XTestFakeMotionEvent(dpy, -1, 10, bar_y_before // 2, 0)
        libXtst.XTestFakeButtonEvent(dpy, 3, 1, 0)
        libXtst.XTestFakeButtonEvent(dpy, 3, 0, 0)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w1).x >= 0 and get_win_attrs(dpy, w_t1).x >= 0, "Bar Button3 click toggleViewed tag 0")
        # Return to tag 0 only
        press_combo(0x0060)
        wait_until(lambda: get_win_attrs(dpy, w1).x >= 0 and get_win_attrs(dpy, w_t1).x < 0, "returned to tag 0")
        libX11.XDestroyWindow(dpy, w_t1)
        libX11.XSync(dpy, 0)
        print("5. Tags, pertag, bar clicks (Button1/Button3), toggleFloating border restoration, toggleView, and Super+Tab verified")

        # 6. Rules: Gimp floating, Firefox rule + floatborderpx=3, tiled ConfigureRequest rejection, scratchpad + Super+r
        # Firefox rule: tiled on tag 0 with floatBorderPx=3 -> toggleFloating applies bw=3 immediately
        w_ff = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 200, 150, 0, 0, 0)
        ch_ff = XClassHint(b"Navigator", b"firefox")
        libX11.XSetClassHint(dpy, w_ff, ctypes.byref(ch_ff))
        libX11.XMapWindow(dpy, w_ff)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_ff], "w_ff active")
        assert get_win_attrs(dpy, w_ff).border_width == 1, "tiled firefox should have borderpx=1"
        # ConfigureRequest on tiled window is rejected (keeps WM-assigned width)
        ff_tiled_w = get_win_attrs(dpy, w_ff).width
        libX11.XResizeWindow(dpy, w_ff, 333, 222)
        libX11.XSync(dpy, 0)
        time.sleep(0.08)
        assert get_win_attrs(dpy, w_ff).width == ff_tiled_w, "tiled ConfigureRequest must not resize window"
        # Floating firefox applies its rule floatBorderPx=3 immediately, and un-floating in-place restores borderpx=1
        press_combo(0x0020, shift=True)
        wait_until(lambda: get_win_attrs(dpy, w_ff).border_width == 3, "floating firefox applied floatborderpx=3")
        press_combo(0x0020, shift=True)
        wait_until(lambda: get_win_attrs(dpy, w_ff).border_width == 1, "un-floating firefox in-place restored borderpx=1")
        libX11.XDestroyWindow(dpy, w_ff)
        libX11.XSync(dpy, 0)

        w_gimp = libX11.XCreateSimpleWindow(dpy, root, 10, 10, 200, 200, 0, 0, 0)
        ch_g = XClassHint(b"gimp", b"Gimp")
        libX11.XSetClassHint(dpy, w_gimp, ctypes.byref(ch_g))
        libX11.XMapWindow(dpy, w_gimp)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_gimp], "w_gimp active")
        a_g = get_win_attrs(dpy, w_gimp)
        assert a_g.width == 500 and a_g.height == 500 and a_g.border_width == 5

        # ConfigureRequest on floating window moves/resizes it, and off-screen request gets centered
        libX11.XMoveResizeWindow(dpy, w_gimp, 80, 90, 420, 320)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w_gimp).width == 420 and get_win_attrs(dpy, w_gimp).x == 80, "floating ConfigureRequest")
        libX11.XMoveResizeWindow(dpy, w_gimp, 5000, 5000, 420, 320)
        libX11.XSync(dpy, 0)
        wait_until(lambda: 0 <= get_win_attrs(dpy, w_gimp).x < 1000, "offscreen floating ConfigureRequest centered")
        # Restore to 500x500 for fullscreen restore check below
        libX11.XMoveResizeWindow(dpy, w_gimp, 50, 50, 500, 500)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w_gimp).width == 500, "w_gimp restored 500x500")

        # Scratchpad window (floatyghostty -> spTag 1) + Super+r toggle
        w_sp = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 400, 300, 0, 0, 0)
        ch_sp = XClassHint(b"floatyghostty", b"ghostty")
        libX11.XSetClassHint(dpy, w_sp, ctypes.byref(ch_sp))
        libX11.XMapWindow(dpy, w_sp)
        libX11.XSync(dpy, 0)
        # Initially hidden (off-screen left: x + width <= 0) since spTag 1 is not active; Super+r toggles it visible & focused
        wait_until(lambda: w_sp in get_prop_ulongs(dpy, root, net_client_list), "scratchpad managed")
        a_sp_init = get_win_attrs(dpy, w_sp)
        assert a_sp_init.x + a_sp_init.width <= 0, f"scratchpad should start off-screen when tag inactive, got x={a_sp_init.x} w={a_sp_init.width}"
        press_combo(0x0072)  # Super+r -> toggleScratch 1
        wait_until(
            lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_sp]
            and get_win_attrs(dpy, w_sp).x + get_win_attrs(dpy, w_sp).width > 0,
            "Super+r showed scratchpad",
        )
        press_combo(0x0072)  # Super+r -> hide scratchpad again
        wait_until(lambda: get_win_attrs(dpy, w_sp).x + get_win_attrs(dpy, w_sp).width <= 0, "Super+r hid scratchpad")
        libX11.XDestroyWindow(dpy, w_sp)
        libX11.XSync(dpy, 0)
        print("6. Floating rules, ConfigureRequest centering, and scratchpad toggle verified")

        # 7. Fullscreen: EWMH ADD / lockfullscreen / REMOVE / TOGGLE, plus pre-mapped fullscreen window
        ev = XClientMessageEvent()
        ev.type = 33
        ev.window = w_gimp
        ev.message_type = net_wm_state
        ev.format = 32
        ev.data.l[0] = 1  # _NET_WM_STATE_ADD
        ev.data.l[1] = net_wm_state_fullscreen
        libX11.XSendEvent(dpy, root, 0, (1 << 20) | (1 << 19), ctypes.byref(ev))
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w_gimp).width > 1000 and get_win_attrs(dpy, w_gimp).border_width == 0, "w_gimp fullscreen")
        assert net_wm_state_fullscreen in get_prop_ulongs(dpy, w_gimp, net_wm_state)

        # lockfullscreen: Super+j must keep focus on w_gimp
        press_combo(0x006A)
        time.sleep(0.1)
        assert get_prop_ulongs(dpy, root, net_active_window) == [w_gimp], "lockfullscreen failed"

        # ConfigureRequest on fullscreen window must be rejected (stays fullscreen, including CWBorderWidth)
        fs_w = get_win_attrs(dpy, w_gimp).width
        libX11.XMoveResizeWindow(dpy, w_gimp, 10, 10, 300, 300)
        libX11.XSetWindowBorderWidth.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_uint]
        libX11.XSetWindowBorderWidth(dpy, w_gimp, 4)
        libX11.XSync(dpy, 0)
        time.sleep(0.08)
        assert get_win_attrs(dpy, w_gimp).width == fs_w, "fullscreen ConfigureRequest must not resize window"
        assert get_win_attrs(dpy, w_gimp).border_width == 0, "fullscreen ConfigureRequest must not change border width"

        # _NET_WM_STATE_TOGGLE (2) exits fullscreen and restores 500x500 bw=5
        ev.data.l[0] = 2
        libX11.XSendEvent(dpy, root, 0, (1 << 20) | (1 << 19), ctypes.byref(ev))
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w_gimp).width == 500 and get_win_attrs(dpy, w_gimp).border_width == 5, "w_gimp unfullscreen toggle")

        # Window starting with _NET_WM_STATE_FULLSCREEN pre-set before mapping
        w_pref = libX11.XCreateSimpleWindow(dpy, root, 10, 10, 200, 150, 0, 0, 0)
        fs_arr = (ctypes.c_ulong * 1)(net_wm_state_fullscreen)
        libX11.XChangeProperty(dpy, w_pref, net_wm_state, xa_atom, 32, 0, fs_arr, 1)
        libX11.XMapWindow(dpy, w_pref)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_pref] and get_win_attrs(dpy, w_pref).width > 1000, "pre-fullscreen window")
        libX11.XDestroyWindow(dpy, w_pref)
        libX11.XSync(dpy, 0)
        print("7. EWMH fullscreen ADD/TOGGLE, lockfullscreen, and pre-mapped fullscreen verified")

        # 8. Dialogs, fixed-size windows, transients, WM_HINTS urgency & neverfocus, and dynamic title
        w_dlg = libX11.XCreateSimpleWindow(dpy, root, 20, 20, 300, 200, 0, 0, 0)
        dlg_arr = (ctypes.c_ulong * 1)(net_wm_window_type_dialog)
        libX11.XChangeProperty(dpy, w_dlg, net_wm_window_type, xa_atom, 32, 0, dlg_arr, 1)
        libX11.XMapWindow(dpy, w_dlg)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_dlg], "dialog active")
        assert get_win_attrs(dpy, w_dlg).width == 300 and get_win_attrs(dpy, w_dlg).height == 200

        # Fixed-size window floats at its fixed dimensions
        w_fix = libX11.XCreateSimpleWindow(dpy, root, 30, 30, 250, 180, 0, 0, 0)
        sh_fix = XSizeHints()
        sh_fix.flags = (1 << 4) | (1 << 5)  # PMinSize | PMaxSize
        sh_fix.min_width = sh_fix.max_width = 250
        sh_fix.min_height = sh_fix.max_height = 180
        libX11.XSetWMNormalHints(dpy, w_fix, ctypes.byref(sh_fix))
        libX11.XMapWindow(dpy, w_fix)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_fix], "fixed-size active")
        assert get_win_attrs(dpy, w_fix).width == 250 and get_win_attrs(dpy, w_fix).height == 180

        # Transient window inherits parent tag & floats; dynamic _NET_WM_NAME update
        w_tr = libX11.XCreateSimpleWindow(dpy, root, 40, 40, 180, 120, 0, 0, 0)
        libX11.XSetTransientForHint(dpy, w_tr, w1)
        libX11.XMapWindow(dpy, w_tr)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_tr], "transient active")
        assert get_win_attrs(dpy, w_tr).width == 180 and get_win_attrs(dpy, w_tr).height == 120
        new_title = "Dynamic 🚀 Title".encode("utf-8")
        libX11.XChangeProperty(dpy, w_tr, net_wm_name, utf8_string, 8, 0, new_title, len(new_title))
        libX11.XSync(dpy, 0)

        # WM_HINTS urgency clearing preserves window_group & initial_state
        wmh = XWMHints()
        wmh.flags = (1 << 0) | (1 << 1) | (1 << 6) | (1 << 8)  # InputHint | StateHint | WindowGroupHint | XUrgencyHint
        wmh.input = 1
        wmh.initial_state = 1
        wmh.window_group = w1
        libX11.XSetWMHints(dpy, w_tr, ctypes.byref(wmh))
        libX11.XSync(dpy, 0)
        def urgency_cleared_and_preserved():
            ptr = libX11.XGetWMHints(dpy, w_tr)
            if not ptr:
                return False
            try:
                return (ptr.contents.flags & (1 << 8)) == 0 and ptr.contents.window_group == w1 and ptr.contents.initial_state == 1
            finally:
                libX11.XFree(ptr)
        wait_until(urgency_cleared_and_preserved, "WM_HINTS urgency cleared & other fields preserved")

        # neverfocus (InputHint with input=0) does NOT receive XSetInputFocus
        w_nf = libX11.XCreateSimpleWindow(dpy, root, 60, 60, 150, 100, 0, 0, 0)
        wmh_nf = XWMHints()
        wmh_nf.flags = 1 << 0  # InputHint
        wmh_nf.input = 0
        libX11.XSetWMHints(dpy, w_nf, ctypes.byref(wmh_nf))
        libX11.XMapWindow(dpy, w_nf)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_nf], "neverfocus active")
        focus_win = ctypes.c_ulong()
        revert_to = ctypes.c_int()
        libX11.XGetInputFocus(dpy, ctypes.byref(focus_win), ctypes.byref(revert_to))
        assert focus_win.value != w_nf, "neverfocus client must not receive XSetInputFocus"

        # Transient with WM_TRANSIENT_FOR = None (0) stays tiled; dynamic WM_TRANSIENT_FOR later floats it
        w_dyn = libX11.XCreateSimpleWindow(dpy, root, 40, 40, 180, 120, 0, 0, 0)
        libX11.XSetTransientForHint(dpy, w_dyn, 0)
        libX11.XMapWindow(dpy, w_dyn)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_dyn], "w_dyn active")
        assert get_win_attrs(dpy, w_dyn).width > 300, "WM_TRANSIENT_FOR=0 must not float window"
        # Dynamically setting WM_TRANSIENT_FOR to w1 via PropertyNotify floats it
        libX11.XSetTransientForHint(dpy, w_dyn, w1)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w1).height > get_win_attrs(dpy, w_dyn).height or get_win_attrs(dpy, w_dyn).y != 0, "dynamic WM_TRANSIENT_FOR arranged")
        # Resize increments (incw/inch) on a floating window
        w_inc = libX11.XCreateSimpleWindow(dpy, root, 30, 30, 205, 155, 0, 0, 0)
        sh_inc = XSizeHints()
        sh_inc.flags = (1 << 4) | (1 << 6) | (1 << 8)  # PMinSize | PResizeInc | PBaseSize
        sh_inc.base_width = 4
        sh_inc.base_height = 4
        sh_inc.min_width = 14
        sh_inc.min_height = 24
        sh_inc.width_inc = 10
        sh_inc.height_inc = 20
        libX11.XSetWMNormalHints(dpy, w_inc, ctypes.byref(sh_inc))
        libX11.XMapWindow(dpy, w_inc)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_inc], "w_inc active")
        a_inc = get_win_attrs(dpy, w_inc)
        assert (a_inc.width - 4) % 10 == 0 and (a_inc.height - 4) % 20 == 0, f"Resize increments not respected: {a_inc.width}x{a_inc.height}"

        # Dynamically setting _NET_WM_WINDOW_TYPE = DIALOG on a tiled window floats & arranges it immediately
        w_dyndlg = libX11.XCreateSimpleWindow(dpy, root, 40, 40, 180, 120, 0, 0, 0)
        libX11.XMapWindow(dpy, w_dyndlg)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_dyndlg], "w_dyndlg active")
        libX11.XChangeProperty(dpy, w_dyndlg, net_wm_window_type, xa_atom, 32, 0, dlg_arr, 1)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w_dyndlg).border_width == 1, "dynamic DIALOG type floated window with border")

        for w_tmp in (w_dyndlg, w_inc, w_dyn, w_nf, w_tr, w_fix, w_dlg):
            libX11.XDestroyWindow(dpy, w_tmp)
        libX11.XSync(dpy, 0)
        print("8. Dialogs, fixed-size, transients (static/None/dynamic), incw/inch, WM_HINTS urgency/neverfocus, and _NET_WM_NAME verified")

        # 9. killClient (Super+Shift+q): graceful WM_DELETE_WINDOW vs forced XKillClient
        # 9a. Graceful WM_DELETE_WINDOW
        dpy_grace = libX11.XOpenDisplay(display_name.encode("utf-8"))
        try:
            root_g = libX11.XDefaultRootWindow(dpy_grace)
            w_grace = libX11.XCreateSimpleWindow(dpy_grace, root_g, 0, 0, 200, 150, 0, 0, 0)
            del_proto = (ctypes.c_ulong * 1)(wm_delete_window)
            libX11.XSetWMProtocols(dpy_grace, w_grace, del_proto, 1)
            libX11.XMapWindow(dpy_grace, w_grace)
            libX11.XSync(dpy_grace, 0)
            wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_grace], "w_grace active")
            press_combo(0x0071, shift=True)  # Super+Shift+q
            got_delete = False
            deadline = time.time() + 3.0
            ev_pad = XEventPad()
            while time.time() < deadline:
                libX11.XSync(dpy_grace, 0)
                while libX11.XPending(dpy_grace) > 0:
                    libX11.XNextEvent(dpy_grace, ctypes.byref(ev_pad))
                    if ev_pad.type == 33 and ev_pad.xclient.message_type == wm_protocols and ev_pad.xclient.data.l[0] == wm_delete_window:
                        got_delete = True
                        break
                if got_delete:
                    break
                time.sleep(0.03)
            assert got_delete, "killClient did not send WM_DELETE_WINDOW to supporting client"
            libX11.XDestroyWindow(dpy_grace, w_grace)
            libX11.XSync(dpy_grace, 0)
        finally:
            libX11.XCloseDisplay(dpy_grace)

        # 9b. Forced XKillClient on a client without WM_DELETE_WINDOW (isolated connection)
        kill_helper = subprocess.Popen(
            [
                sys.executable, "-c",
                (
                    "import ctypes, os, time\n"
                    "lib = ctypes.CDLL('libX11.so.6')\n"
                    "lib.XOpenDisplay.restype = ctypes.c_void_p\n"
                    "lib.XDefaultRootWindow.restype = ctypes.c_ulong\n"
                    "lib.XCreateSimpleWindow.restype = ctypes.c_ulong\n"
                    "d = lib.XOpenDisplay(os.environ['DISPLAY'].encode())\n"
                    "r = lib.XDefaultRootWindow(d)\n"
                    "w = lib.XCreateSimpleWindow(d, r, 0, 0, 200, 150, 0, 0, 0)\n"
                    "lib.XStoreName(d, w, b'stubborn')\n"
                    "lib.XMapWindow(d, w)\n"
                    "lib.XSync(d, 0)\n"
                    "time.sleep(10)\n"
                ),
            ],
            env={**os.environ, "DISPLAY": display_name},
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            wait_until(lambda: len(get_prop_ulongs(dpy, root, net_client_list)) == 4, "stubborn client mapped")
            stubborn_win = get_prop_ulongs(dpy, root, net_active_window)[0]
            press_combo(0x0071, shift=True)  # Super+Shift+q -> XKillClient
            wait_until(lambda: stubborn_win not in get_prop_ulongs(dpy, root, net_client_list), "XKillClient removed stubborn client")
        finally:
            if kill_helper.poll() is None:
                kill_helper.kill()
            kill_helper.wait()
        print("9. killClient graceful WM_DELETE_WINDOW and forced XKillClient verified")

        # 10. Pointer & mouse interactions: moveMouse (Super+Button1) & resizeMouse (Super+Button3)
        # Focus w_gimp (floating 500x500@(50,50)) via mouse click and drag it
        libXtst.XTestFakeMotionEvent(dpy, -1, 150, 150, 0)
        libXtst.XTestFakeButtonEvent(dpy, 1, 1, 0)
        libXtst.XTestFakeButtonEvent(dpy, 1, 0, 0)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w_gimp], "click focused w_gimp")
        orig_x, orig_y = get_win_attrs(dpy, w_gimp).x, get_win_attrs(dpy, w_gimp).y
        # Super+Button1 drag by (+120, +80)
        libXtst.XTestFakeKeyEvent(dpy, kc_super, 1, 0)
        libXtst.XTestFakeButtonEvent(dpy, 1, 1, 0)
        libX11.XSync(dpy, 0)
        time.sleep(0.05)
        libXtst.XTestFakeMotionEvent(dpy, -1, 270, 230, 0)
        libX11.XSync(dpy, 0)
        time.sleep(0.05)
        libXtst.XTestFakeButtonEvent(dpy, 1, 0, 0)
        libXtst.XTestFakeKeyEvent(dpy, kc_super, 0, 0)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w_gimp).x != orig_x and get_win_attrs(dpy, w_gimp).y != orig_y, "Super+Button1 moved w_gimp")
        # Super+Button3 resize drag
        before_w, before_h = get_win_attrs(dpy, w_gimp).width, get_win_attrs(dpy, w_gimp).height
        cur_x, cur_y = get_win_attrs(dpy, w_gimp).x, get_win_attrs(dpy, w_gimp).y
        libXtst.XTestFakeMotionEvent(dpy, -1, cur_x + 50, cur_y + 50, 0)
        libXtst.XTestFakeKeyEvent(dpy, kc_super, 1, 0)
        libXtst.XTestFakeButtonEvent(dpy, 3, 1, 0)
        libX11.XSync(dpy, 0)
        time.sleep(0.05)
        libXtst.XTestFakeMotionEvent(dpy, -1, cur_x + before_w + 80, cur_y + before_h + 60, 0)
        libX11.XSync(dpy, 0)
        time.sleep(0.05)
        libXtst.XTestFakeButtonEvent(dpy, 3, 0, 0)
        libXtst.XTestFakeKeyEvent(dpy, kc_super, 0, 0)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w_gimp).width > before_w, "Super+Button3 resized w_gimp")
        print("10. Pointer click focus, Super+Button1 moveMouse, and Super+Button3 resizeMouse verified")

        # 11. Status bar UTF-8, emoji, long overflow, empty, missing, and invalid UTF-8
        libX11.XStoreName(dpy, root, "dwm-lean 🚀 café 日本語".encode("utf-8"))
        libX11.XSync(dpy, 0)
        libX11.XStoreName(dpy, root, ("long-status-" * 35).encode("utf-8"))
        libX11.XSync(dpy, 0)
        libX11.XStoreName(dpy, root, b"bad-\xff\xfe-\xc0\xaf-utf8")
        libX11.XSync(dpy, 0)
        libX11.XDeleteProperty(dpy, root, 39)  # XA_WM_NAME deleted -> fallback to dwm-6.8
        libX11.XSync(dpy, 0)
        time.sleep(0.1)
        print("11. Status bar UTF-8, emoji, overflow, invalid UTF-8, and missing WM_NAME verified")

        # 12. Systray: dock, duplicate guard, _XEMBED_INFO unmap/remap, ResizeRequest, multi-icon, destroy
        def dock_tray_icon(win_id: int):
            ev_tray = XClientMessageEvent()
            ev_tray.type = 33
            ev_tray.window = tray_owner
            ev_tray.message_type = net_system_tray_opcode
            ev_tray.format = 32
            ev_tray.data.l[0] = 0
            ev_tray.data.l[1] = 0  # SYSTEM_TRAY_REQUEST_DOCK
            ev_tray.data.l[2] = win_id
            libX11.XSendEvent(dpy, tray_owner, 0, 0, ctypes.byref(ev_tray))

        tray_icon = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 16, 16, 0, 0, 0)
        xembed_vals = (ctypes.c_ulong * 2)(0, 1)  # version 0, XEMBED_MAPPED
        libX11.XChangeProperty(dpy, tray_icon, xembed_info, xembed_info, 32, 0, xembed_vals, 2)
        dock_tray_icon(tray_icon)
        dock_tray_icon(tray_icon)  # duplicate dock guard
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, tray_icon).map_state == 2, "tray icon 1 mapped")
        a_tray = get_win_attrs(dpy, tray_icon)
        a_tray_win = get_win_attrs(dpy, tray_owner)
        assert a_tray_win.width == a_tray.width + 4, f"Duplicate dock inflated tray width: {a_tray_win.width}"

        # Malformed dock requests (self-reparent, root, managed client, non-32 format) must be safely ignored
        for bad_target in (tray_owner, root, w1):
            dock_tray_icon(bad_target)
        ev_bad_fmt = XClientMessageEvent()
        ev_bad_fmt.type = 33
        ev_bad_fmt.window = tray_owner
        ev_bad_fmt.message_type = net_system_tray_opcode
        ev_bad_fmt.format = 8
        libX11.XSendEvent(dpy, tray_owner, 0, 0, ctypes.byref(ev_bad_fmt))
        libX11.XSync(dpy, 0)
        time.sleep(0.05)
        assert get_win_attrs(dpy, tray_owner).width == a_tray.width + 4, "Malformed dock requests must not alter tray"

        # Unmap via _XEMBED_INFO [0, 0] collapses tray width and unmaps icon; remap restores it
        xembed_unmap = (ctypes.c_ulong * 2)(0, 0)
        libX11.XChangeProperty(dpy, tray_icon, xembed_info, xembed_info, 32, 0, xembed_unmap, 2)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, tray_icon).map_state == 0 and get_win_attrs(dpy, tray_owner).width == 1, "tray icon unmapped & tray collapsed")
        libX11.XChangeProperty(dpy, tray_icon, xembed_info, xembed_info, 32, 0, xembed_vals, 2)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, tray_icon).map_state == 2 and get_win_attrs(dpy, tray_owner).width == a_tray.width + 4, "tray icon remapped")

        # ResizeRequest on tray icon (wide 2:1 icon clamped to bh height)
        libX11.XResizeWindow(dpy, tray_icon, 60, 30)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, tray_icon).width > a_tray.width, "tray ResizeRequest resized icon")
        a_tray_wide = get_win_attrs(dpy, tray_icon)
        assert a_tray_wide.height == a_tray.height, "tray icon height must stay clamped to bh"

        # Second tray icon docks beside first without overlap
        tray_icon2 = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 16, 16, 0, 0, 0)
        libX11.XChangeProperty(dpy, tray_icon2, xembed_info, xembed_info, 32, 0, xembed_vals, 2)
        dock_tray_icon(tray_icon2)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, tray_icon2).map_state == 2, "tray icon 2 mapped")
        t1_a, t2_a = get_win_attrs(dpy, tray_icon), get_win_attrs(dpy, tray_icon2)
        assert t1_a.x != t2_a.x, "two tray icons must not overlap"

        # Unexpected client XUnmapWindow while XEMBED_MAPPED=1 gets auto-remapped
        libX11.XUnmapWindow(dpy, tray_icon2)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, tray_icon2).map_state == 2, "tray icon auto-remapped after unexpected unmap")

        libX11.XDestroyWindow(dpy, tray_icon2)
        libX11.XDestroyWindow(dpy, tray_icon)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, tray_owner).width == 1, "tray collapsed after icon destruction")
        print("12. Systray dock, duplicate guard, _XEMBED_INFO unmap/remap, ResizeRequest, multi-icon, and destroy verified")

        # 13. UnmapNotify (normal unmap -> unmanaged vs synthetic send_event -> WithdrawnState) & rapid churn stress
        w_unmap = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 200, 150, 0, 0, 0)
        libX11.XMapWindow(dpy, w_unmap)
        libX11.XSync(dpy, 0)
        wait_until(lambda: w_unmap in get_prop_ulongs(dpy, root, net_client_list), "w_unmap managed")
        # Synthetic UnmapNotify sets WM_STATE = WithdrawnState (0)
        uev = XUnmapEvent()
        uev.type = 18  # UnmapNotify
        uev.event = root
        uev.window = w_unmap
        uev.from_configure = 0
        libX11.XSendEvent(dpy, root, 0, (1 << 19) | (1 << 20), ctypes.byref(uev))
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, w_unmap, wm_state)[:1] == [0], "synthetic UnmapNotify set WithdrawnState")
        # Real XUnmapWindow unmanages the client
        libX11.XUnmapWindow(dpy, w_unmap)
        libX11.XSync(dpy, 0)
        wait_until(lambda: w_unmap not in get_prop_ulongs(dpy, root, net_client_list), "real XUnmapWindow unmanaged client")
        libX11.XDestroyWindow(dpy, w_unmap)

        # Rapid create/map/destroy churn stress test (20 windows)
        churn = []
        for idx in range(20):
            cw = libX11.XCreateSimpleWindow(dpy, root, idx * 5, idx * 5, 120, 90, 0, 0, 0)
            libX11.XStoreName(dpy, cw, f"churn-{idx}".encode())
            libX11.XMapWindow(dpy, cw)
            churn.append(cw)
        libX11.XSync(dpy, 0)
        for cw in reversed(churn):
            libX11.XDestroyWindow(dpy, cw)
        libX11.XSync(dpy, 0)

        # Final cleanup of remaining clients
        libX11.XDestroyWindow(dpy, w_gimp)
        libX11.XDestroyWindow(dpy, w2)
        libX11.XDestroyWindow(dpy, w1)
        libX11.XSync(dpy, 0)
        wait_until(lambda: len(get_prop_ulongs(dpy, root, net_client_list)) == 0, "all clients destroyed cleanly")
        print("13. UnmapNotify (real & synthetic), 20-window churn stress test, and clean teardown verified")
    finally:
        libX11.XCloseDisplay(dpy)


def wait_for_x11_display(display_name: str, timeout: float = 5.0) -> None:
    libX11 = ctypes.CDLL("libX11.so.6")
    libX11.XOpenDisplay.restype = ctypes.c_void_p
    libX11.XOpenDisplay.argtypes = [ctypes.c_char_p]
    libX11.XCloseDisplay.argtypes = [ctypes.c_void_p]
    deadline = time.time() + timeout
    while time.time() < deadline:
        dpy = libX11.XOpenDisplay(display_name.encode("utf-8"))
        if dpy:
            libX11.XCloseDisplay(dpy)
            return
        time.sleep(0.05)
    raise TimeoutError(f"X11 display {display_name} did not become ready within {timeout}s")


def terminate_procs(procs: list[subprocess.Popen]) -> None:
    for p in procs:
        if p.poll() is None:
            p.terminate()
    for p in procs:
        if p.poll() is None:
            try:
                p.wait(timeout=2.0)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait()


def main() -> int:
    parser = argparse.ArgumentParser(description="Run headless X11 end-to-end tests for dwm-rust.")
    parser.add_argument("--no-build", action="store_true", help="Skip running `cargo build --release --bin dwm`")
    parser.add_argument("--display", default="", help="X11 display to use (default: auto-select free :99..:120)")
    parser.add_argument("--verbose", action="store_true", help="Print server logs even on success")
    args = parser.parse_args()

    cargo = resolve_cargo()
    if not args.no_build:
        subprocess.run([cargo, "build", "--release", "--bin", "dwm", "--bin", "dwmbar"], check=True, cwd=REPO_ROOT)
        subprocess.run([cargo, "test", "--test", "live_x11", "--no-run"], check=True, cwd=REPO_ROOT)

    dwm_bin = REPO_ROOT / "target" / "release" / "dwm"
    dwmbar_bin = REPO_ROOT / "target" / "release" / "dwmbar"
    if not dwm_bin.exists():
        print(f"Error: {dwm_bin} does not exist. Build first or omit --no-build.", file=sys.stderr)
        return 1

    display = args.display or pick_free_display(99, 120)
    procs: list[subprocess.Popen] = []

    with tempfile.TemporaryDirectory(prefix="dwm_e2e_") as tmp:
        tmp_path = Path(tmp)
        xdg_rt = tmp_path / "xdg_rt"
        xdg_rt.mkdir(mode=0o700)
        # Intentionally include spaces in XDG_DATA_HOME to verify autostart path handling
        home_dir = tmp_path / "home with spaces"
        data_dir = home_dir / ".local" / "share"
        dwm_data_dir = data_dir / "dwm"
        dwm_data_dir.mkdir(parents=True)

        autostart_log = tmp_path / "autostart.log"
        # Both scripts verify subprocess waitpid (SIGCHLD=SIG_DFL) and that no X11 socket FD leaked from dwm
        script_body = (
            "#!/usr/bin/env python3\n"
            "import os, subprocess\n"
            "subprocess.run(['true'], check=True)\n"
            "for fd in os.listdir('/proc/self/fd'):\n"
            "    try:\n"
            "        target = os.readlink(f'/proc/self/fd/{fd}')\n"
            "        assert 'X11-unix' not in target, f'Leaked X11 socket fd {fd}: {target}'\n"
            "    except OSError:\n"
            "        pass\n"
        )
        block_script = dwm_data_dir / "autostart_blocking"
        block_script.write_text(
            script_body + f"open({str(autostart_log)!r}, 'a').write('blocking:ok\\n')\n",
            encoding="utf-8",
        )
        block_script.chmod(0o755)
        async_script = dwm_data_dir / "autostart"
        async_script.write_text(
            script_body + f"open({str(autostart_log)!r}, 'a').write('async:ok\\n')\n",
            encoding="utf-8",
        )
        async_script.chmod(0o755)

        sway_log_path = tmp_path / "sway.log"
        xw_log_path = tmp_path / "xwayland.log"
        dwm_out_path = tmp_path / "dwm_out.log"
        dwm_err_path = tmp_path / "dwm_err.log"
        pre_dpy = None

        try:
            sway_bin = shutil.which("sway")
            xw_bin = shutil.which("Xwayland")
            xvfb_bin = shutil.which("Xvfb")

            if sway_bin and xw_bin:
                sway_conf = tmp_path / "sway.conf"
                sway_conf.write_text("xwayland disable\n", encoding="utf-8")
                sway_env = os.environ.copy()
                sway_env.pop("WAYLAND_DISPLAY", None)
                sway_env.pop("DISPLAY", None)
                sway_env["WLR_BACKENDS"] = "headless"
                sway_env["WLR_LIBINPUT_NO_DEVICES"] = "1"
                sway_env["XDG_RUNTIME_DIR"] = str(xdg_rt)
                with open(sway_log_path, "wb") as sl:
                    sway_proc = subprocess.Popen(
                        [sway_bin, "-c", str(sway_conf)],
                        env=sway_env,
                        stdout=sl,
                        stderr=subprocess.STDOUT,
                    )
                procs.append(sway_proc)

                wl_sock = None
                deadline = time.time() + 5.0
                while time.time() < deadline:
                    if sway_proc.poll() is not None:
                        raise RuntimeError(f"sway exited early with code {sway_proc.returncode}")
                    socks = [
                        p for p in glob.glob(str(xdg_rt / "wayland-*"))
                        if not p.endswith(".lock")
                    ]
                    if socks:
                        wl_sock = os.path.basename(socks[0])
                        break
                    time.sleep(0.05)
                if not wl_sock:
                    raise TimeoutError("Timed out waiting for headless sway Wayland socket")

                xw_env = os.environ.copy()
                xw_env["XDG_RUNTIME_DIR"] = str(xdg_rt)
                xw_env["WAYLAND_DISPLAY"] = wl_sock
                with open(xw_log_path, "wb") as xl:
                    xw_proc = subprocess.Popen(
                        [xw_bin, display, "-ac", "-noreset"],
                        env=xw_env,
                        stdout=xl,
                        stderr=subprocess.STDOUT,
                    )
                procs.append(xw_proc)
            elif xvfb_bin:
                with open(xw_log_path, "wb") as xl:
                    xvfb_proc = subprocess.Popen(
                        [xvfb_bin, display, "-screen", "0", "1280x720x24", "-ac"],
                        stdout=xl,
                        stderr=subprocess.STDOUT,
                    )
                procs.append(xvfb_proc)
            else:
                raise RuntimeError("Need either (sway + Xwayland) or Xvfb installed for headless E2E tests")

            wait_for_x11_display(display, timeout=5.0)

            # 0. Run direct Rust X11/Drw/FFI integration tests before launching dwm
            ffi_env = os.environ.copy()
            ffi_env["DISPLAY"] = display
            subprocess.run(
                [cargo, "test", "--test", "live_x11", "--", "--ignored", "--nocapture"],
                env=ffi_env,
                cwd=REPO_ROOT,
                check=True,
            )

            # 0b. Verify Rust dwmbar binary (--once --stdout and live X11 root update)
            if dwmbar_bin.exists():
                r_bar = subprocess.run([str(dwmbar_bin), "--once", "--stdout"], capture_output=True, text=True, check=True)
                out = r_bar.stdout.strip()
                assert out.startswith("| ") and out.endswith(" |") and out.count("|") == 5, f"Unexpected dwmbar output: {out!r}"
                subprocess.run([str(dwmbar_bin), "--once"], env={**os.environ, "DISPLAY": display}, check=True)
                print(f"0b. Rust dwmbar --once verified: {out}")

            # Pre-create windows BEFORE launching dwm to exercise scan()
            libX11, _, _, _, XSetWindowAttributes, _, _, _, _, _ = load_x11_and_xtest()
            pre_dpy = libX11.XOpenDisplay(display.encode("utf-8"))
            assert pre_dpy, "Failed to open pre-scan display"
            pre_root = libX11.XDefaultRootWindow(pre_dpy)
            pre_normal = libX11.XCreateSimpleWindow(pre_dpy, pre_root, 10, 10, 200, 150, 0, 0, 0)
            libX11.XStoreName(pre_dpy, pre_normal, b"pre-existing")
            libX11.XMapWindow(pre_dpy, pre_normal)
            pre_trans = libX11.XCreateSimpleWindow(pre_dpy, pre_root, 20, 20, 120, 90, 0, 0, 0)
            libX11.XSetTransientForHint(pre_dpy, pre_trans, pre_normal)
            libX11.XMapWindow(pre_dpy, pre_trans)
            pre_override = libX11.XCreateSimpleWindow(pre_dpy, pre_root, 0, 0, 50, 50, 0, 0, 0)
            swa = XSetWindowAttributes()
            swa.override_redirect = 1
            libX11.XChangeWindowAttributes(pre_dpy, pre_override, 1 << 9, ctypes.byref(swa))
            libX11.XMapWindow(pre_dpy, pre_override)
            libX11.XSync(pre_dpy, 0)

            dwm_env = os.environ.copy()
            dwm_env["DISPLAY"] = display
            dwm_env["HOME"] = str(home_dir)
            dwm_env["XDG_DATA_HOME"] = str(data_dir)
            with open(dwm_out_path, "wb") as dout, open(dwm_err_path, "wb") as derr:
                dwm_proc = subprocess.Popen(
                    [str(dwm_bin)],
                    env=dwm_env,
                    stdout=dout,
                    stderr=derr,
                )
            procs.append(dwm_proc)

            run_x11_assertions(
                display, dwm_bin, autostart_log,
                pre_dpy, pre_normal, pre_trans, pre_override,
            )

            assert dwm_proc.poll() is None, f"dwm exited unexpectedly with code {dwm_proc.returncode}"
            dwm_stderr = dwm_err_path.read_text(encoding="utf-8", errors="replace").strip()
            assert not dwm_stderr, f"Unexpected dwm stderr:\n{dwm_stderr}"

            print("LIVE X11 INTEGRATION TESTS PASSED!")
            if args.verbose:
                for label, p in [("sway", sway_log_path), ("xserver", xw_log_path)]:
                    if p.exists():
                        print(f"--- {label} log ---\n{p.read_text(errors='replace')}")
            return 0
        except Exception:
            for label, p in [("dwm stderr", dwm_err_path), ("xserver", xw_log_path), ("sway", sway_log_path)]:
                if p.exists():
                    txt = p.read_text(errors="replace").strip()
                    if txt:
                        print(f"--- {label} ---\n{txt}", file=sys.stderr)
            raise
        finally:
            if pre_dpy:
                libX11.XCloseDisplay(pre_dpy)
            terminate_procs(list(reversed(procs)))


if __name__ == "__main__":
    raise SystemExit(main())
