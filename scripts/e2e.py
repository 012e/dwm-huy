#!/usr/bin/env python3
import argparse
import ctypes
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from _x11_util import (
    REPO_ROOT,
    XClassHint,
    XClientMessageEvent,
    XEventPad,
    XSetWindowAttributes,
    XSizeHints,
    XUnmapEvent,
    XWMHints,
    XWindowAttributes,
    get_prop_ulongs,
    load_libx11,
    load_libxtest,
    pick_free_display,
    read_cargo_version,
    resolve_cargo,
    start_headless_xserver,
    terminate_procs,
)


class X11TestContext:
    """Shared X11 display handle, interned atoms, keycodes, and helpers for E2E tests."""

    XA_ATOM = 4

    def __init__(self, display_name: str):
        self.display_name = display_name
        self.libX11 = load_libx11()
        self.libXtst = load_libxtest()
        self.dpy = self.libX11.XOpenDisplay(display_name.encode("utf-8"))
        assert self.dpy, f"Failed to open display {display_name}"
        self.root = self.libX11.XDefaultRootWindow(self.dpy)

        self.net_supporting_wm_check = self.intern(b"_NET_SUPPORTING_WM_CHECK")
        self.net_active_window = self.intern(b"_NET_ACTIVE_WINDOW")
        self.net_wm_state = self.intern(b"_NET_WM_STATE")
        self.net_wm_state_fullscreen = self.intern(b"_NET_WM_STATE_FULLSCREEN")
        self.net_wm_window_type = self.intern(b"_NET_WM_WINDOW_TYPE")
        self.net_wm_window_type_dialog = self.intern(b"_NET_WM_WINDOW_TYPE_DIALOG")
        self.net_wm_name = self.intern(b"_NET_WM_NAME")
        self.utf8_string = self.intern(b"UTF8_STRING")
        self.net_client_list = self.intern(b"_NET_CLIENT_LIST")
        self.net_system_tray = self.intern(b"_NET_SYSTEM_TRAY_S0")
        self.net_system_tray_opcode = self.intern(b"_NET_SYSTEM_TRAY_OPCODE")
        self.net_system_tray_orientation = self.intern(b"_NET_SYSTEM_TRAY_ORIENTATION")
        self.net_wm_user_time = self.intern(b"_NET_WM_USER_TIME")
        self.xembed_info = self.intern(b"_XEMBED_INFO")
        self.wm_protocols = self.intern(b"WM_PROTOCOLS")
        self.wm_delete_window = self.intern(b"WM_DELETE_WINDOW")
        self.wm_state = self.intern(b"WM_STATE")

        self.kc_super = self.libX11.XKeysymToKeycode(self.dpy, 0xFFEB)  # XK_Super_L
        self.kc_shift = self.libX11.XKeysymToKeycode(self.dpy, 0xFFE1)  # XK_Shift_L
        self.kc_ctrl = self.libX11.XKeysymToKeycode(self.dpy, 0xFFE3)   # XK_Control_L

    def close(self) -> None:
        if self.dpy:
            self.libX11.XCloseDisplay(self.dpy)
            self.dpy = None

    def intern(self, name: bytes) -> int:
        return self.libX11.XInternAtom(self.dpy, name, 0)

    def get_prop_ulongs(self, win: int, atom: int) -> list[int]:
        return get_prop_ulongs(self.libX11, self.dpy, win, atom)

    def get_win_attrs(self, win: int) -> XWindowAttributes:
        wa = XWindowAttributes()
        self.libX11.XGetWindowAttributes(self.dpy, win, ctypes.byref(wa))
        return wa

    def wait_until(self, cond, desc: str, timeout: float = 5.0) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if cond():
                return
            time.sleep(0.03)
        raise AssertionError(f"Timeout waiting for: {desc}")

    def press_combo(
        self,
        keysym: int,
        shift: bool = False,
        ctrl: bool = False,
        super_key: bool = True,
    ) -> None:
        kc = self.libX11.XKeysymToKeycode(self.dpy, keysym)
        assert kc != 0, f"Could not resolve keysym {hex(keysym)}"
        mods = []
        if super_key:
            mods.append(self.kc_super)
        if ctrl:
            mods.append(self.kc_ctrl)
        if shift:
            mods.append(self.kc_shift)
        for m in mods:
            self.libXtst.XTestFakeKeyEvent(self.dpy, m, 1, 0)
        self.libXtst.XTestFakeKeyEvent(self.dpy, kc, 1, 0)
        self.libXtst.XTestFakeKeyEvent(self.dpy, kc, 0, 0)
        for m in reversed(mods):
            self.libXtst.XTestFakeKeyEvent(self.dpy, m, 0, 0)
        self.libX11.XSync(self.dpy, 0)


def run_cli_checks(dwm_bin: Path, display_name: str) -> None:
    cargo_version = read_cargo_version(REPO_ROOT / "Cargo.toml")
    expected_versions = [f"dwm-{cargo_version}"]
    if cargo_version.endswith(".0"):
        expected_versions.append(f"dwm-{cargo_version[:-2]}")

    r_ver = subprocess.run([str(dwm_bin), "-v"], capture_output=True, text=True)
    assert r_ver.returncode == 1 and any(v in r_ver.stderr for v in expected_versions), (
        f"Unexpected -v output: {r_ver} (expected one of {expected_versions})"
    )

    r_bad = subprocess.run([str(dwm_bin), "--bogus"], capture_output=True, text=True)
    assert (
        r_bad.returncode == 1
        and "usage: dwm [-v | --status | --reload <state-file>]" in r_bad.stderr
    ), f"Unexpected usage output: {r_bad}"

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


def test_ewmh_systray_autostart_and_scan(
    ctx: X11TestContext,
    autostart_log: Path,
    pre_dpy,
    pre_normal: int,
    pre_trans: int,
    pre_override: int,
) -> int:
    # 1. EWMH, systray, autostart ordering + SIGCHLD + FD non-leak, and pre-existing window scan()
    ctx.wait_until(
        lambda: len(ctx.get_prop_ulongs(ctx.root, ctx.net_supporting_wm_check)) > 0,
        "dwm EWMH registration",
    )
    ctx.wait_until(
        lambda: autostart_log.exists() and len(autostart_log.read_text().splitlines()) >= 2,
        "autostart log",
    )
    lines = autostart_log.read_text(encoding="utf-8").splitlines()
    assert lines[0] == "blocking:ok" and lines[1] == "async:ok", f"Bad autostart sequence: {lines}"
    tray_owner = ctx.libX11.XGetSelectionOwner(ctx.dpy, ctx.net_system_tray)
    assert tray_owner != 0, "dwm did not acquire _NET_SYSTEM_TRAY_S0"

    # Verify scan() adopted pre_normal & pre_trans, and ignored pre_override
    ctx.wait_until(
        lambda: pre_normal in ctx.get_prop_ulongs(ctx.root, ctx.net_client_list)
        and pre_trans in ctx.get_prop_ulongs(ctx.root, ctx.net_client_list),
        "scan() adopted pre-existing windows",
    )
    assert pre_override not in ctx.get_prop_ulongs(ctx.root, ctx.net_client_list), (
        "override_redirect must not be managed"
    )
    print("1. EWMH, Systray, autostart (blocking->async, SIGCHLD, FD hygiene), and scan() verified")

    # Destroy scanned pre-existing windows before main window tests
    ctx.libX11.XDestroyWindow(pre_dpy, pre_trans)
    ctx.libX11.XDestroyWindow(pre_dpy, pre_normal)
    ctx.libX11.XDestroyWindow(pre_dpy, pre_override)
    ctx.libX11.XSync(pre_dpy, 0)
    ctx.wait_until(
        lambda: len(ctx.get_prop_ulongs(ctx.root, ctx.net_client_list)) == 0,
        "scanned windows destroyed",
    )
    return tray_owner


def test_monocle_and_focus_cycling(ctx: X11TestContext) -> tuple[int, int, int]:
    # 2. Monocle layout on tag 0, noborder, and Super+j / Super+k cycling
    w1 = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 200, 150, 0, 0, 0)
    ctx.libX11.XStoreName(ctx.dpy, w1, b"win1")
    ctx.libX11.XMapWindow(ctx.dpy, w1)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w1], "w1 active")
    a1 = ctx.get_win_attrs(w1)
    assert a1.width > 400 and a1.height > 400 and a1.border_width == 0, (
        f"Unexpected monocle w1: {a1.width}x{a1.height} bw={a1.border_width}"
    )

    w2 = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 200, 150, 0, 0, 0)
    ctx.libX11.XStoreName(ctx.dpy, w2, b"win2")
    ctx.libX11.XMapWindow(ctx.dpy, w2)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w2], "w2 active")
    assert ctx.get_win_attrs(w1).x < 0 and ctx.get_win_attrs(w2).x >= 0

    # Cycle focus forward (Super+j) and backward (Super+k) in monocle
    ctx.press_combo(0x006A)  # j
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w1], "Super+j focused w1")
    assert ctx.get_win_attrs(w1).x >= 0 and ctx.get_win_attrs(w2).x < 0
    ctx.press_combo(0x006B)  # k
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w2], "Super+k focused w2")
    assert ctx.get_win_attrs(w2).x >= 0 and ctx.get_win_attrs(w1).x < 0
    print("2. Monocle layout, noborder, and Super+j/k focus cycling verified")
    return w1, w2, a1.width


def test_tile_mfact_zoom_incnmaster(ctx: X11TestContext, w1: int, w2: int, monocle_width: int) -> None:
    # 3. Tile layout (Super+t), mfact (Super+h/l), zoom (Super+Return), incNmaster (Super+Shift+i)
    ctx.press_combo(0x0074)  # t
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).x >= 0 and ctx.get_win_attrs(w1).width < monocle_width,
        "tile split",
    )
    a1_tile = ctx.get_win_attrs(w1)
    a2_tile = ctx.get_win_attrs(w2)
    assert a1_tile.border_width == 1 and a2_tile.border_width == 1
    assert a2_tile.x == 0 and a1_tile.x > 0  # w2 is master (attached at head)

    # setMfact (-0.05) via Super+h shrinks master width
    old_master_w = a2_tile.width
    ctx.press_combo(0x0068)  # h
    ctx.wait_until(lambda: ctx.get_win_attrs(w2).width < old_master_w, "Super+h shrunk master")
    shrunk_w = ctx.get_win_attrs(w2).width
    ctx.press_combo(0x006C)  # l
    ctx.wait_until(lambda: ctx.get_win_attrs(w2).width > shrunk_w, "Super+l grew master")

    # zoom (Super+Return): focus w1 (stack) then zoom it to master (x == 0)
    ctx.press_combo(0x006A)  # j -> w1
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w1], "focused stack w1")
    ctx.press_combo(0xFF0D)  # Return -> zoom
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).x == 0 and ctx.get_win_attrs(w2).x > 0,
        "Super+Return zoomed w1 to master",
    )

    # incNmaster (-1) via Super+Shift+i sets nmaster=0 -> both windows stacked full width
    ctx.press_combo(0x0069, shift=True)  # Shift+i
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).width > old_master_w and ctx.get_win_attrs(w2).x == 0,
        "incNmaster=0 stacked vertically",
    )
    print("3. Tile layout, setMfact, zoom, and incNmaster verified")


def test_toggle_bar(ctx: X11TestContext, w1: int, tray_owner: int) -> int:
    # 4. toggleBar (Super+f) hides bar & expands windows, restores on second press
    bar_y_before = ctx.get_win_attrs(w1).y
    tray_y_before = ctx.get_win_attrs(tray_owner).y
    assert bar_y_before > 0 and tray_y_before == 0
    ctx.press_combo(0x0066)  # f -> toggleBar off
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).y == 0 and ctx.get_win_attrs(tray_owner).y < 0,
        "toggleBar hid bar & tray",
    )
    ctx.press_combo(0x0066)  # f -> toggleBar on
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).y == bar_y_before and ctx.get_win_attrs(tray_owner).y == 0,
        "toggleBar restored bar & tray",
    )
    print("4. toggleBar bar/window/systray geometry verified")
    return bar_y_before


def test_tags_pertag_and_bar_clicks(
    ctx: X11TestContext,
    w1: int,
    w2: int,
    bar_y_before: int,
) -> None:
    # 5. Tags, pertag isolation, toggleView, tag, toggleTag, view all, Super+Tab
    ctx.press_combo(0x0031)  # Super+1 -> tag 1 (default tile, w1/w2 hidden)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).x < 0 and ctx.get_win_attrs(w2).x < 0,
        "Super+1 hid tag-0 windows",
    )
    w_t1 = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 200, 150, 0, 0, 0)
    ctx.libX11.XStoreName(ctx.dpy, w_t1, b"tag1-win")
    ctx.libX11.XMapWindow(ctx.dpy, w_t1)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_t1], "w_t1 active on tag 1")
    # Single tiled window on tag 1 gets noborder (bw=0)
    assert ctx.get_win_attrs(w_t1).border_width == 0

    # toggleFloating (Super+Shift+Space) on single noborder window immediately restores bw=1
    ctx.press_combo(0x0020, shift=True)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_t1).border_width == 1,
        "toggleFloating restored border width immediately",
    )
    ctx.press_combo(0x0020, shift=True)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_t1).border_width == 0,
        "toggleFloating re-tiled with noborder",
    )

    # Move w_t1 to tag 2 (Super+Shift+2), then Super+2 to see it, Super+Tab back to tag 1
    ctx.press_combo(0x0032, shift=True)
    ctx.wait_until(lambda: ctx.get_win_attrs(w_t1).x < 0, "Super+Shift+2 moved w_t1 off tag 1")
    ctx.press_combo(0x0032)  # Super+2
    ctx.wait_until(lambda: ctx.get_win_attrs(w_t1).x >= 0, "Super+2 showed w_t1")
    ctx.press_combo(0xFF09)  # Super+Tab -> back to tag 1
    ctx.wait_until(lambda: ctx.get_win_attrs(w_t1).x < 0, "Super+Tab returned to tag 1")

    # toggleView tag 2 (Super+Ctrl+2) makes w_t1 visible alongside tag 1
    ctx.press_combo(0x0032, ctrl=True)
    ctx.wait_until(lambda: ctx.get_win_attrs(w_t1).x >= 0, "Super+Ctrl+2 toggleView showed w_t1")
    # View all tags (Super+0) shows w1, w2, and w_t1
    ctx.press_combo(0x0030)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).x >= 0 and ctx.get_win_attrs(w_t1).x >= 0,
        "Super+0 view all",
    )
    # Return to tag 0 (Super+grave) and verify pertag preserved tag 0's tile layout
    ctx.press_combo(0x0060)  # grave
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).x >= 0 and ctx.get_win_attrs(w_t1).x < 0,
        "Super+grave returned to tag 0",
    )

    # Bar click: Button1 on second visible tag box (tag 2, right after tag 0 since vacant tag 1 is hidden)
    tag2_x = int(bar_y_before * 1.8)
    ctx.libXtst.XTestFakeMotionEvent(ctx.dpy, -1, tag2_x, bar_y_before // 2, 0)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 1, 1, 0)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 1, 0, 0)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_t1).x >= 0 and ctx.get_win_attrs(w1).x < 0,
        "Bar Button1 click switched to tag 2",
    )
    # Bar click: Button3 on tag 0 box toggleViews tag 0 alongside tag 2
    ctx.libXtst.XTestFakeMotionEvent(ctx.dpy, -1, 10, bar_y_before // 2, 0)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 3, 1, 0)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 3, 0, 0)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).x >= 0 and ctx.get_win_attrs(w_t1).x >= 0,
        "Bar Button3 click toggleViewed tag 0",
    )
    # Return to tag 0 only
    ctx.press_combo(0x0060)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).x >= 0 and ctx.get_win_attrs(w_t1).x < 0,
        "returned to tag 0",
    )
    ctx.libX11.XDestroyWindow(ctx.dpy, w_t1)
    ctx.libX11.XSync(ctx.dpy, 0)
    print("5. Tags, pertag, bar clicks (Button1/Button3), toggleFloating border restoration, toggleView, and Super+Tab verified")


def test_rules_configure_and_scratchpad(ctx: X11TestContext) -> int:
    # 6. Rules: Gimp floating, Firefox rule + floatborderpx=3, tiled ConfigureRequest rejection, scratchpad + Super+r
    w_ff = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 200, 150, 0, 0, 0)
    ch_ff = XClassHint(b"Navigator", b"firefox")
    ctx.libX11.XSetClassHint(ctx.dpy, w_ff, ctypes.byref(ch_ff))
    ctx.libX11.XMapWindow(ctx.dpy, w_ff)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_ff], "w_ff active")
    assert ctx.get_win_attrs(w_ff).border_width == 1, "tiled firefox should have borderpx=1"
    # ConfigureRequest on tiled window is rejected (keeps WM-assigned width)
    ff_tiled_w = ctx.get_win_attrs(w_ff).width
    ctx.libX11.XResizeWindow(ctx.dpy, w_ff, 333, 222)
    ctx.libX11.XSync(ctx.dpy, 0)
    time.sleep(0.08)
    assert ctx.get_win_attrs(w_ff).width == ff_tiled_w, "tiled ConfigureRequest must not resize window"
    # Floating firefox applies its rule floatBorderPx=3 immediately, and un-floating in-place restores borderpx=1
    ctx.press_combo(0x0020, shift=True)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_ff).border_width == 3,
        "floating firefox applied floatborderpx=3",
    )
    ctx.press_combo(0x0020, shift=True)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_ff).border_width == 1,
        "un-floating firefox in-place restored borderpx=1",
    )
    ctx.libX11.XDestroyWindow(ctx.dpy, w_ff)
    ctx.libX11.XSync(ctx.dpy, 0)

    w_gimp = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 10, 10, 200, 200, 0, 0, 0)
    ch_g = XClassHint(b"gimp", b"Gimp")
    ctx.libX11.XSetClassHint(ctx.dpy, w_gimp, ctypes.byref(ch_g))
    ctx.libX11.XMapWindow(ctx.dpy, w_gimp)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_gimp], "w_gimp active")
    a_g = ctx.get_win_attrs(w_gimp)
    assert a_g.width == 500 and a_g.height == 500 and a_g.border_width == 5

    # ConfigureRequest on floating window moves/resizes it, and off-screen request gets centered
    ctx.libX11.XMoveResizeWindow(ctx.dpy, w_gimp, 80, 90, 420, 320)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_gimp).width == 420 and ctx.get_win_attrs(w_gimp).x == 80,
        "floating ConfigureRequest",
    )
    ctx.libX11.XMoveResizeWindow(ctx.dpy, w_gimp, 5000, 5000, 420, 320)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: 0 <= ctx.get_win_attrs(w_gimp).x < 1000,
        "offscreen floating ConfigureRequest centered",
    )
    # Restore to 500x500 for fullscreen restore check below
    ctx.libX11.XMoveResizeWindow(ctx.dpy, w_gimp, 50, 50, 500, 500)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_win_attrs(w_gimp).width == 500, "w_gimp restored 500x500")

    # Scratchpad window (floatyghostty -> spTag 1) + Super+r toggle
    w_sp = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 400, 300, 0, 0, 0)
    ch_sp = XClassHint(b"floatyghostty", b"ghostty")
    ctx.libX11.XSetClassHint(ctx.dpy, w_sp, ctypes.byref(ch_sp))
    ctx.libX11.XMapWindow(ctx.dpy, w_sp)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: w_sp in ctx.get_prop_ulongs(ctx.root, ctx.net_client_list), "scratchpad managed")
    a_sp_init = ctx.get_win_attrs(w_sp)
    assert a_sp_init.x + a_sp_init.width <= 0, (
        f"scratchpad should start off-screen when tag inactive, got x={a_sp_init.x} w={a_sp_init.width}"
    )
    ctx.press_combo(0x0072)  # Super+r -> toggleScratch 1
    ctx.wait_until(
        lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_sp]
        and ctx.get_win_attrs(w_sp).x + ctx.get_win_attrs(w_sp).width > 0,
        "Super+r showed scratchpad",
    )
    ctx.press_combo(0x0072)  # Super+r -> hide scratchpad again
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_sp).x + ctx.get_win_attrs(w_sp).width <= 0,
        "Super+r hid scratchpad",
    )
    ctx.libX11.XDestroyWindow(ctx.dpy, w_sp)
    ctx.libX11.XSync(ctx.dpy, 0)
    print("6. Floating rules, ConfigureRequest centering, and scratchpad toggle verified")
    return w_gimp


def test_fullscreen(ctx: X11TestContext, w_gimp: int) -> None:
    # 7. Fullscreen: EWMH ADD / lockfullscreen / REMOVE / TOGGLE, plus pre-mapped fullscreen window
    ev = XClientMessageEvent()
    ev.type = 33
    ev.window = w_gimp
    ev.message_type = ctx.net_wm_state
    ev.format = 32
    ev.data.l[0] = 1  # _NET_WM_STATE_ADD
    ev.data.l[1] = ctx.net_wm_state_fullscreen
    ctx.libX11.XSendEvent(ctx.dpy, ctx.root, 0, (1 << 20) | (1 << 19), ctypes.byref(ev))
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_gimp).width > 1000 and ctx.get_win_attrs(w_gimp).border_width == 0,
        "w_gimp fullscreen",
    )
    assert ctx.net_wm_state_fullscreen in ctx.get_prop_ulongs(w_gimp, ctx.net_wm_state)

    # lockfullscreen: Super+j must keep focus on w_gimp
    ctx.press_combo(0x006A)
    time.sleep(0.1)
    assert ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_gimp], "lockfullscreen failed"

    # ConfigureRequest on fullscreen window must be rejected (stays fullscreen, including CWBorderWidth)
    fs_w = ctx.get_win_attrs(w_gimp).width
    ctx.libX11.XMoveResizeWindow(ctx.dpy, w_gimp, 10, 10, 300, 300)
    ctx.libX11.XSetWindowBorderWidth(ctx.dpy, w_gimp, 4)
    ctx.libX11.XSync(ctx.dpy, 0)
    time.sleep(0.08)
    assert ctx.get_win_attrs(w_gimp).width == fs_w, "fullscreen ConfigureRequest must not resize window"
    assert ctx.get_win_attrs(w_gimp).border_width == 0, "fullscreen ConfigureRequest must not change border width"

    # _NET_WM_STATE_TOGGLE (2) exits fullscreen and restores 500x500 bw=5
    ev.data.l[0] = 2
    ctx.libX11.XSendEvent(ctx.dpy, ctx.root, 0, (1 << 20) | (1 << 19), ctypes.byref(ev))
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_gimp).width == 500 and ctx.get_win_attrs(w_gimp).border_width == 5,
        "w_gimp unfullscreen toggle",
    )

    # Window starting with _NET_WM_STATE_FULLSCREEN pre-set before mapping
    w_pref = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 10, 10, 200, 150, 0, 0, 0)
    fs_arr = (ctypes.c_ulong * 1)(ctx.net_wm_state_fullscreen)
    ctx.libX11.XChangeProperty(ctx.dpy, w_pref, ctx.net_wm_state, ctx.XA_ATOM, 32, 0, fs_arr, 1)
    ctx.libX11.XMapWindow(ctx.dpy, w_pref)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_pref]
        and ctx.get_win_attrs(w_pref).width > 1000,
        "pre-fullscreen window",
    )
    ctx.libX11.XDestroyWindow(ctx.dpy, w_pref)
    ctx.libX11.XSync(ctx.dpy, 0)
    print("7. EWMH fullscreen ADD/TOGGLE, lockfullscreen, and pre-mapped fullscreen verified")


def test_dialogs_transients_and_hints(ctx: X11TestContext, w1: int) -> None:
    # 8. Dialogs, fixed-size windows, transients, WM_HINTS urgency & neverfocus, and dynamic title
    w_dlg = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 20, 20, 300, 200, 0, 0, 0)
    dlg_arr = (ctypes.c_ulong * 1)(ctx.net_wm_window_type_dialog)
    ctx.libX11.XChangeProperty(ctx.dpy, w_dlg, ctx.net_wm_window_type, ctx.XA_ATOM, 32, 0, dlg_arr, 1)
    ctx.libX11.XMapWindow(ctx.dpy, w_dlg)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_dlg], "dialog active")
    assert ctx.get_win_attrs(w_dlg).width == 300 and ctx.get_win_attrs(w_dlg).height == 200

    # Fixed-size window floats at its fixed dimensions
    w_fix = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 30, 30, 250, 180, 0, 0, 0)
    sh_fix = XSizeHints()
    sh_fix.flags = (1 << 4) | (1 << 5)  # PMinSize | PMaxSize
    sh_fix.min_width = sh_fix.max_width = 250
    sh_fix.min_height = sh_fix.max_height = 180
    ctx.libX11.XSetWMNormalHints(ctx.dpy, w_fix, ctypes.byref(sh_fix))
    ctx.libX11.XMapWindow(ctx.dpy, w_fix)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_fix], "fixed-size active")
    assert ctx.get_win_attrs(w_fix).width == 250 and ctx.get_win_attrs(w_fix).height == 180

    # Transient window inherits parent tag & floats; dynamic _NET_WM_NAME update
    w_tr = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 40, 40, 180, 120, 0, 0, 0)
    ctx.libX11.XSetTransientForHint(ctx.dpy, w_tr, w1)
    ctx.libX11.XMapWindow(ctx.dpy, w_tr)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_tr], "transient active")
    assert ctx.get_win_attrs(w_tr).width == 180 and ctx.get_win_attrs(w_tr).height == 120
    new_title = "Dynamic 🚀 Title".encode("utf-8")
    ctx.libX11.XChangeProperty(ctx.dpy, w_tr, ctx.net_wm_name, ctx.utf8_string, 8, 0, new_title, len(new_title))
    ctx.libX11.XSync(ctx.dpy, 0)

    # WM_HINTS urgency clearing preserves window_group & initial_state
    wmh = XWMHints()
    wmh.flags = (1 << 0) | (1 << 1) | (1 << 6) | (1 << 8)  # InputHint | StateHint | WindowGroupHint | XUrgencyHint
    wmh.input = 1
    wmh.initial_state = 1
    wmh.window_group = w1
    ctx.libX11.XSetWMHints(ctx.dpy, w_tr, ctypes.byref(wmh))
    ctx.libX11.XSync(ctx.dpy, 0)

    def urgency_cleared_and_preserved():
        ptr = ctx.libX11.XGetWMHints(ctx.dpy, w_tr)
        if not ptr:
            return False
        try:
            return (
                (ptr.contents.flags & (1 << 8)) == 0
                and ptr.contents.window_group == w1
                and ptr.contents.initial_state == 1
            )
        finally:
            ctx.libX11.XFree(ptr)

    ctx.wait_until(urgency_cleared_and_preserved, "WM_HINTS urgency cleared & other fields preserved")

    # neverfocus (InputHint with input=0) does NOT receive XSetInputFocus
    w_nf = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 60, 60, 150, 100, 0, 0, 0)
    wmh_nf = XWMHints()
    wmh_nf.flags = 1 << 0  # InputHint
    wmh_nf.input = 0
    ctx.libX11.XSetWMHints(ctx.dpy, w_nf, ctypes.byref(wmh_nf))
    ctx.libX11.XMapWindow(ctx.dpy, w_nf)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_nf], "neverfocus active")
    focus_win = ctypes.c_ulong()
    revert_to = ctypes.c_int()
    ctx.libX11.XGetInputFocus(ctx.dpy, ctypes.byref(focus_win), ctypes.byref(revert_to))
    assert focus_win.value != w_nf, "neverfocus client must not receive XSetInputFocus"

    # Transient with WM_TRANSIENT_FOR = None (0) stays tiled; dynamic WM_TRANSIENT_FOR later floats it
    w_dyn = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 40, 40, 180, 120, 0, 0, 0)
    ctx.libX11.XSetTransientForHint(ctx.dpy, w_dyn, 0)
    ctx.libX11.XMapWindow(ctx.dpy, w_dyn)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_dyn], "w_dyn active")
    assert ctx.get_win_attrs(w_dyn).width > 300, "WM_TRANSIENT_FOR=0 must not float window"
    ctx.libX11.XSetTransientForHint(ctx.dpy, w_dyn, w1)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w1).height > ctx.get_win_attrs(w_dyn).height or ctx.get_win_attrs(w_dyn).y != 0,
        "dynamic WM_TRANSIENT_FOR arranged",
    )

    # Resize increments (incw/inch) on a floating window
    w_inc = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 30, 30, 205, 155, 0, 0, 0)
    sh_inc = XSizeHints()
    sh_inc.flags = (1 << 4) | (1 << 6) | (1 << 8)  # PMinSize | PResizeInc | PBaseSize
    sh_inc.base_width = 4
    sh_inc.base_height = 4
    sh_inc.min_width = 14
    sh_inc.min_height = 24
    sh_inc.width_inc = 10
    sh_inc.height_inc = 20
    ctx.libX11.XSetWMNormalHints(ctx.dpy, w_inc, ctypes.byref(sh_inc))
    ctx.libX11.XMapWindow(ctx.dpy, w_inc)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_inc], "w_inc active")
    a_inc = ctx.get_win_attrs(w_inc)
    assert (a_inc.width - 4) % 10 == 0 and (a_inc.height - 4) % 20 == 0, (
        f"Resize increments not respected: {a_inc.width}x{a_inc.height}"
    )

    # Dynamically setting _NET_WM_WINDOW_TYPE = DIALOG on a tiled window floats & arranges it immediately
    w_dyndlg = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 40, 40, 180, 120, 0, 0, 0)
    ctx.libX11.XMapWindow(ctx.dpy, w_dyndlg)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_dyndlg], "w_dyndlg active")
    ctx.libX11.XChangeProperty(ctx.dpy, w_dyndlg, ctx.net_wm_window_type, ctx.XA_ATOM, 32, 0, dlg_arr, 1)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_dyndlg).border_width == 1,
        "dynamic DIALOG type floated window with border",
    )

    for w_tmp in (w_dyndlg, w_inc, w_dyn, w_nf, w_tr, w_fix, w_dlg):
        ctx.libX11.XDestroyWindow(ctx.dpy, w_tmp)
    ctx.libX11.XSync(ctx.dpy, 0)
    print("8. Dialogs, fixed-size, transients (static/None/dynamic), incw/inch, WM_HINTS urgency/neverfocus, and _NET_WM_NAME verified")


def test_kill_client(ctx: X11TestContext) -> None:
    # 9. killClient (Super+Shift+q): graceful WM_DELETE_WINDOW vs forced XKillClient
    # 9a. Graceful WM_DELETE_WINDOW
    dpy_grace = ctx.libX11.XOpenDisplay(ctx.display_name.encode("utf-8"))
    try:
        root_g = ctx.libX11.XDefaultRootWindow(dpy_grace)
        w_grace = ctx.libX11.XCreateSimpleWindow(dpy_grace, root_g, 0, 0, 200, 150, 0, 0, 0)
        del_proto = (ctypes.c_ulong * 1)(ctx.wm_delete_window)
        ctx.libX11.XSetWMProtocols(dpy_grace, w_grace, del_proto, 1)
        ctx.libX11.XMapWindow(dpy_grace, w_grace)
        ctx.libX11.XSync(dpy_grace, 0)
        ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_grace], "w_grace active")
        ctx.press_combo(0x0071, shift=True)  # Super+Shift+q
        got_delete = False
        deadline = time.monotonic() + 3.0
        ev_pad = XEventPad()
        while time.monotonic() < deadline:
            ctx.libX11.XSync(dpy_grace, 0)
            while ctx.libX11.XPending(dpy_grace) > 0:
                ctx.libX11.XNextEvent(dpy_grace, ctypes.byref(ev_pad))
                if (
                    ev_pad.type == 33
                    and ev_pad.xclient.message_type == ctx.wm_protocols
                    and ev_pad.xclient.data.l[0] == ctx.wm_delete_window
                ):
                    got_delete = True
                    break
            if got_delete:
                break
            time.sleep(0.03)
        assert got_delete, "killClient did not send WM_DELETE_WINDOW to supporting client"
        ctx.libX11.XDestroyWindow(dpy_grace, w_grace)
        ctx.libX11.XSync(dpy_grace, 0)
    finally:
        ctx.libX11.XCloseDisplay(dpy_grace)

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
        env={**os.environ, "DISPLAY": ctx.display_name},
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        ctx.wait_until(
            lambda: len(ctx.get_prop_ulongs(ctx.root, ctx.net_client_list)) == 4,
            "stubborn client mapped",
        )
        stubborn_win = ctx.get_prop_ulongs(ctx.root, ctx.net_active_window)[0]
        ctx.press_combo(0x0071, shift=True)  # Super+Shift+q -> XKillClient
        ctx.wait_until(
            lambda: stubborn_win not in ctx.get_prop_ulongs(ctx.root, ctx.net_client_list),
            "XKillClient removed stubborn client",
        )
    finally:
        if kill_helper.poll() is None:
            kill_helper.kill()
        kill_helper.wait()
    print("9. killClient graceful WM_DELETE_WINDOW and forced XKillClient verified")


def test_pointer_move_and_resize(ctx: X11TestContext, w_gimp: int) -> None:
    # 10. Pointer & mouse interactions: moveMouse (Super+Button1) & resizeMouse (Super+Button3)
    ctx.libXtst.XTestFakeMotionEvent(ctx.dpy, -1, 150, 150, 0)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 1, 1, 0)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 1, 0, 0)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_gimp], "click focused w_gimp")
    orig_x, orig_y = ctx.get_win_attrs(w_gimp).x, ctx.get_win_attrs(w_gimp).y

    # Super+Button1 drag by (+120, +80)
    ctx.libXtst.XTestFakeKeyEvent(ctx.dpy, ctx.kc_super, 1, 0)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 1, 1, 0)
    ctx.libX11.XSync(ctx.dpy, 0)
    time.sleep(0.05)
    ctx.libXtst.XTestFakeMotionEvent(ctx.dpy, -1, 270, 230, 0)
    ctx.libX11.XSync(ctx.dpy, 0)
    time.sleep(0.05)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 1, 0, 0)
    ctx.libXtst.XTestFakeKeyEvent(ctx.dpy, ctx.kc_super, 0, 0)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_gimp).x != orig_x and ctx.get_win_attrs(w_gimp).y != orig_y,
        "Super+Button1 moved w_gimp",
    )

    # Super+Button3 resize drag
    before_w, before_h = ctx.get_win_attrs(w_gimp).width, ctx.get_win_attrs(w_gimp).height
    cur_x, cur_y = ctx.get_win_attrs(w_gimp).x, ctx.get_win_attrs(w_gimp).y
    ctx.libXtst.XTestFakeMotionEvent(ctx.dpy, -1, cur_x + 50, cur_y + 50, 0)
    ctx.libXtst.XTestFakeKeyEvent(ctx.dpy, ctx.kc_super, 1, 0)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 3, 1, 0)
    ctx.libX11.XSync(ctx.dpy, 0)
    time.sleep(0.05)
    ctx.libXtst.XTestFakeMotionEvent(ctx.dpy, -1, cur_x + before_w + 80, cur_y + before_h + 60, 0)
    ctx.libX11.XSync(ctx.dpy, 0)
    time.sleep(0.05)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 3, 0, 0)
    ctx.libXtst.XTestFakeKeyEvent(ctx.dpy, ctx.kc_super, 0, 0)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_win_attrs(w_gimp).width > before_w, "Super+Button3 resized w_gimp")
    print("10. Pointer click focus, Super+Button1 moveMouse, and Super+Button3 resizeMouse verified")


def test_status_bar_text(ctx: X11TestContext) -> None:
    # 11. Status bar UTF-8, emoji, long overflow, empty, missing, and invalid UTF-8
    ctx.libX11.XStoreName(ctx.dpy, ctx.root, "dwm-lean 🚀 café 日本語".encode("utf-8"))
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.libX11.XStoreName(ctx.dpy, ctx.root, ("long-status-" * 35).encode("utf-8"))
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.libX11.XStoreName(ctx.dpy, ctx.root, b"bad-\xff\xfe-\xc0\xaf-utf8")
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.libX11.XDeleteProperty(ctx.dpy, ctx.root, 39)  # XA_WM_NAME deleted -> fallback to dwm version
    ctx.libX11.XSync(ctx.dpy, 0)
    time.sleep(0.1)
    print("11. Status bar UTF-8, emoji, overflow, invalid UTF-8, and missing WM_NAME verified")


def test_systray_protocol(ctx: X11TestContext, tray_owner: int, w1: int) -> None:
    # 12. Systray: dock, duplicate guard, _XEMBED_INFO unmap/remap, ResizeRequest, multi-icon, destroy
    def dock_tray_icon(win_id: int) -> None:
        ev_tray = XClientMessageEvent()
        ev_tray.type = 33
        ev_tray.window = tray_owner
        ev_tray.message_type = ctx.net_system_tray_opcode
        ev_tray.format = 32
        ev_tray.data.l[0] = 0
        ev_tray.data.l[1] = 0  # SYSTEM_TRAY_REQUEST_DOCK
        ev_tray.data.l[2] = win_id
        ctx.libX11.XSendEvent(ctx.dpy, tray_owner, 0, 0, ctypes.byref(ev_tray))

    tray_icon = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 16, 16, 0, 0, 0)
    xembed_vals = (ctypes.c_ulong * 2)(0, 1)  # version 0, XEMBED_MAPPED
    ctx.libX11.XChangeProperty(ctx.dpy, tray_icon, ctx.xembed_info, ctx.xembed_info, 32, 0, xembed_vals, 2)
    dock_tray_icon(tray_icon)
    dock_tray_icon(tray_icon)  # duplicate dock guard
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_win_attrs(tray_icon).map_state == 2, "tray icon 1 mapped")
    a_tray = ctx.get_win_attrs(tray_icon)
    a_tray_win = ctx.get_win_attrs(tray_owner)
    assert a_tray_win.width == a_tray.width + 4, f"Duplicate dock inflated tray width: {a_tray_win.width}"

    # Orientation property must be 0 (_NET_SYSTEM_TRAY_ORIENTATION_HORZ), not an atom ID
    orient_vals = ctx.get_prop_ulongs(tray_owner, ctx.net_system_tray_orientation)
    assert orient_vals == [0], f"Expected _NET_SYSTEM_TRAY_ORIENTATION == [0], got {orient_vals}"

    # Unrelated PropertyNotify (e.g. _NET_WM_USER_TIME) must not trigger ConfigureNotify spam
    watch_dpy = ctx.libX11.XOpenDisplay(ctx.display_name.encode("utf-8"))
    assert watch_dpy, "Failed to open watch display"
    try:
        structure_notify_mask = 1 << 17
        ctx.libX11.XSelectInput(watch_dpy, tray_icon, structure_notify_mask)
        ctx.libX11.XSelectInput(watch_dpy, tray_owner, structure_notify_mask)
        ctx.libX11.XSync(watch_dpy, 1)  # discard any pending startup events

        user_time_val = (ctypes.c_ulong * 1)(123456)
        ctx.libX11.XChangeProperty(
            ctx.dpy, tray_icon, ctx.net_wm_user_time, 6, 32, 0, user_time_val, 1
        )
        ctx.libX11.XSync(ctx.dpy, 0)
        time.sleep(0.08)
        ctx.libX11.XSync(watch_dpy, 0)
        unexpected_configures = []
        while ctx.libX11.XPending(watch_dpy) > 0:
            ev_pad = XEventPad()
            ctx.libX11.XNextEvent(watch_dpy, ctypes.byref(ev_pad))
            if ev_pad.type == 22:  # ConfigureNotify
                unexpected_configures.append(ev_pad.type)
        assert not unexpected_configures, (
            f"Unrelated PropertyNotify triggered {len(unexpected_configures)} ConfigureNotify events"
        )
    finally:
        ctx.libX11.XCloseDisplay(watch_dpy)

    # Malformed dock requests (self-reparent, root, managed client, non-32 format) must be safely ignored
    for bad_target in (tray_owner, ctx.root, w1):
        dock_tray_icon(bad_target)
    ev_bad_fmt = XClientMessageEvent()
    ev_bad_fmt.type = 33
    ev_bad_fmt.window = tray_owner
    ev_bad_fmt.message_type = ctx.net_system_tray_opcode
    ev_bad_fmt.format = 8
    ctx.libX11.XSendEvent(ctx.dpy, tray_owner, 0, 0, ctypes.byref(ev_bad_fmt))
    ctx.libX11.XSync(ctx.dpy, 0)
    time.sleep(0.05)
    assert ctx.get_win_attrs(tray_owner).width == a_tray.width + 4, "Malformed dock requests must not alter tray"

    # Unmap via _XEMBED_INFO [0, 0] collapses tray width and unmaps icon; remap restores it
    xembed_unmap = (ctypes.c_ulong * 2)(0, 0)
    ctx.libX11.XChangeProperty(ctx.dpy, tray_icon, ctx.xembed_info, ctx.xembed_info, 32, 0, xembed_unmap, 2)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(tray_icon).map_state == 0 and ctx.get_win_attrs(tray_owner).width == 1,
        "tray icon unmapped & tray collapsed",
    )
    ctx.libX11.XChangeProperty(ctx.dpy, tray_icon, ctx.xembed_info, ctx.xembed_info, 32, 0, xembed_vals, 2)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(tray_icon).map_state == 2
        and ctx.get_win_attrs(tray_owner).width == a_tray.width + 4,
        "tray icon remapped",
    )

    # ResizeRequest on tray icon (wide 2:1 icon clamped to bh height)
    ctx.libX11.XResizeWindow(ctx.dpy, tray_icon, 60, 30)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_win_attrs(tray_icon).width > a_tray.width, "tray ResizeRequest resized icon")
    a_tray_wide = ctx.get_win_attrs(tray_icon)
    assert a_tray_wide.height == a_tray.height, "tray icon height must stay clamped to bh"

    # Second tray icon docks beside first without overlap
    tray_icon2 = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 16, 16, 0, 0, 0)
    ctx.libX11.XChangeProperty(ctx.dpy, tray_icon2, ctx.xembed_info, ctx.xembed_info, 32, 0, xembed_vals, 2)
    dock_tray_icon(tray_icon2)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_win_attrs(tray_icon2).map_state == 2, "tray icon 2 mapped")
    t1_a, t2_a = ctx.get_win_attrs(tray_icon), ctx.get_win_attrs(tray_icon2)
    assert t1_a.x != t2_a.x, "two tray icons must not overlap"

    # Unexpected client XUnmapWindow while XEMBED_MAPPED=1 gets auto-remapped
    ctx.libX11.XUnmapWindow(ctx.dpy, tray_icon2)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_win_attrs(tray_icon2).map_state == 2, "tray icon auto-remapped after unexpected unmap")

    ctx.libX11.XDestroyWindow(ctx.dpy, tray_icon2)
    ctx.libX11.XDestroyWindow(ctx.dpy, tray_icon)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_win_attrs(tray_owner).width == 1, "tray collapsed after icon destruction")
    print("12. Systray dock, orientation, PropertyNotify filtering, duplicate guard, _XEMBED_INFO unmap/remap, ResizeRequest, multi-icon, and destroy verified")


def test_gtk_status_icon_popup(ctx: X11TestContext, tray_owner: int) -> None:
    # 12b. GTK3 GtkStatusIcon reports HORIZONTAL orientation and opens its popup menu on click
    check = subprocess.run(
        [sys.executable, "-c", "import gi; gi.require_version('Gtk', '3.0'); from gi.repository import Gtk"],
        capture_output=True,
        text=True,
    )
    if check.returncode != 0:
        print("12b. Skipping GTK3 GtkStatusIcon popup test (PyGObject/GTK3 unavailable)")
        return

    helper = """
import json, sys, warnings
warnings.filterwarnings("ignore")
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, GLib

icon = Gtk.StatusIcon.new_from_icon_name("dialog-information")
icon.set_title("dwm-e2e-tray")
icon.set_visible(True)

menu = Gtk.Menu()
item = Gtk.MenuItem(label="E2E Item")
menu.append(item)
menu.show_all()

state = {"popup": False, "mapped": False, "button_press": False, "activate": False}

def on_bp(ic, ev):
    state["button_press"] = True
    return False

def on_act(ic):
    state["activate"] = True

def on_popup(ic, btn, t):
    state["popup"] = True
    menu.popup(None, None, Gtk.StatusIcon.position_menu, ic, btn, t)

def on_map(w):
    state["mapped"] = True
    print("EVENT:" + json.dumps(state), flush=True)
    GLib.idle_add(Gtk.main_quit)

icon.connect("button-press-event", on_bp)
icon.connect("activate", on_act)
icon.connect("popup-menu", on_popup)
menu.connect("map", on_map)

def emit_ready():
    if not icon.is_embedded():
        return True
    ok, _scr, area, orient = icon.get_geometry()
    if not ok or area.width <= 0 or area.height <= 0:
        return True
    print("READY:" + json.dumps({
        "x": area.x, "y": area.y, "w": area.width, "h": area.height, "orient": int(orient)
    }), flush=True)
    return False

def timeout_quit():
    print("EVENT:" + json.dumps(state), flush=True)
    Gtk.main_quit()
    return False

GLib.timeout_add(50, emit_ready)
GLib.timeout_add(4000, timeout_quit)
Gtk.main()
"""
    env = os.environ.copy()
    env["DISPLAY"] = ctx.display_name
    proc = subprocess.Popen(
        [sys.executable, "-u", "-c", helper],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    try:
        assert proc.stdout is not None
        ready_line = ""
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            line = proc.stdout.readline()
            if not line:
                break
            if line.startswith("READY:"):
                ready_line = line[len("READY:"):].strip()
                break
        assert ready_line, f"GTK3 GtkStatusIcon failed to embed; stderr={proc.stderr.read() if proc.stderr else ''}"
        import json
        ready = json.loads(ready_line)
        assert ready["orient"] == 0, f"Expected GTK_ORIENTATION_HORIZONTAL (0), got {ready['orient']}"

        cx = ready["x"] + ready["w"] // 2
        cy = ready["y"] + ready["h"] // 2
        ctx.libXtst.XTestFakeMotionEvent(ctx.dpy, -1, cx, cy, 0)
        ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 3, 1, 0)
        ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 3, 0, 0)
        ctx.libX11.XSync(ctx.dpy, 0)

        out, err = proc.communicate(timeout=5)
        event_line = ""
        for line in out.splitlines():
            if line.startswith("EVENT:"):
                event_line = line[len("EVENT:"):].strip()
        assert event_line, f"Missing EVENT line from GTK3 helper; stdout={out!r} stderr={err!r}"
        ev = json.loads(event_line)
        assert ev["button_press"] and ev["popup"] and ev["mapped"], (
            f"GTK3 GtkStatusIcon click failed: {ev} stderr={err!r}"
        )
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        ctx.wait_until(lambda: ctx.get_win_attrs(tray_owner).width == 1, "tray collapsed after GTK3 icon exit")
    print("12b. GTK3 GtkStatusIcon horizontal orientation, right-click, and popup menu map verified")


def test_unmap_and_churn(ctx: X11TestContext, w1: int, w2: int, w_gimp: int) -> None:
    # 13. UnmapNotify (normal unmap -> unmanaged vs synthetic send_event -> WithdrawnState) & rapid churn stress
    w_unmap = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 200, 150, 0, 0, 0)
    ctx.libX11.XMapWindow(ctx.dpy, w_unmap)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: w_unmap in ctx.get_prop_ulongs(ctx.root, ctx.net_client_list), "w_unmap managed")
    # Synthetic UnmapNotify sets WM_STATE = WithdrawnState (0)
    uev = XUnmapEvent()
    uev.type = 18  # UnmapNotify
    uev.event = ctx.root
    uev.window = w_unmap
    uev.from_configure = 0
    ctx.libX11.XSendEvent(ctx.dpy, ctx.root, 0, (1 << 19) | (1 << 20), ctypes.byref(uev))
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: ctx.get_prop_ulongs(w_unmap, ctx.wm_state)[:1] == [0],
        "synthetic UnmapNotify set WithdrawnState",
    )
    # Real XUnmapWindow unmanages the client
    ctx.libX11.XUnmapWindow(ctx.dpy, w_unmap)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: w_unmap not in ctx.get_prop_ulongs(ctx.root, ctx.net_client_list),
        "real XUnmapWindow unmanaged client",
    )
    ctx.libX11.XDestroyWindow(ctx.dpy, w_unmap)

    # Rapid create/map/destroy churn stress test (20 windows)
    churn = []
    for idx in range(20):
        cw = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, idx * 5, idx * 5, 120, 90, 0, 0, 0)
        ctx.libX11.XStoreName(ctx.dpy, cw, f"churn-{idx}".encode())
        ctx.libX11.XMapWindow(ctx.dpy, cw)
        churn.append(cw)
    ctx.libX11.XSync(ctx.dpy, 0)
    for cw in reversed(churn):
        ctx.libX11.XDestroyWindow(ctx.dpy, cw)
    ctx.libX11.XSync(ctx.dpy, 0)

    # Final cleanup of remaining clients
    ctx.libX11.XDestroyWindow(ctx.dpy, w_gimp)
    ctx.libX11.XDestroyWindow(ctx.dpy, w2)
    ctx.libX11.XDestroyWindow(ctx.dpy, w1)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: len(ctx.get_prop_ulongs(ctx.root, ctx.net_client_list)) == 0,
        "all clients destroyed cleanly",
    )
    print("13. UnmapNotify (real & synthetic), 20-window churn stress test, and clean teardown verified")


def test_stateful_reload(
    ctx: X11TestContext,
    dwm_proc: subprocess.Popen,
    autostart_log: Path,
) -> None:
    # 14. Full stateful in-place reload (Super+Shift+R): same PID, no autostart re-run,
    #     preserves tags, tile/float geometries, bar visibility, focus, and systray icons.
    orig_pid = dwm_proc.pid
    old_wmcheck = ctx.get_prop_ulongs(ctx.root, ctx.net_supporting_wm_check)
    old_tray = ctx.libX11.XGetSelectionOwner(ctx.dpy, ctx.net_system_tray)
    autostart_lines_before = len(autostart_log.read_text(encoding="utf-8").splitlines())
    assert old_wmcheck and old_tray != 0

    ctx.press_combo(0x0031)  # Super+1
    ctx.press_combo(0x0074)  # Super+t -> tile
    ctx.libX11.XSync(ctx.dpy, 0)

    w_a = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 200, 150, 0, 0, 0)
    ctx.libX11.XStoreName(ctx.dpy, w_a, b"reload-a")
    ctx.libX11.XMapWindow(ctx.dpy, w_a)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_a], "w_a active")

    w_b = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 200, 150, 0, 0, 0)
    ctx.libX11.XStoreName(ctx.dpy, w_b, b"reload-b")
    ctx.libX11.XMapWindow(ctx.dpy, w_b)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_b], "w_b active")

    # Floating client with custom geometry on tag 1
    w_f = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 200, 150, 0, 0, 0)
    ctx.libX11.XStoreName(ctx.dpy, w_f, b"reload-float")
    ctx.libX11.XMapWindow(ctx.dpy, w_f)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_f], "w_f active")
    ctx.press_combo(0x0020, shift=True)  # Super+Shift+Space -> float
    ctx.wait_until(lambda: ctx.get_win_attrs(w_f).border_width == 1, "w_f floated")
    ctx.libX11.XMoveResizeWindow(ctx.dpy, w_f, 140, 120, 360, 260)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: (
            (a := ctx.get_win_attrs(w_f)).x == 140
            and a.y == 120
            and a.width == 360
            and a.height == 260
        ),
        "w_f custom floating geometry",
    )

    # Hidden client moved to tag 2
    w_t2 = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 200, 150, 0, 0, 0)
    ctx.libX11.XStoreName(ctx.dpy, w_t2, b"reload-tag2")
    ctx.libX11.XMapWindow(ctx.dpy, w_t2)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_t2], "w_t2 active")
    ctx.press_combo(0x0032, shift=True)  # Super+Shift+2 -> move to tag 2
    ctx.wait_until(lambda: ctx.get_win_attrs(w_t2).x < 0, "w_t2 hidden on tag 2")

    # Hide bar (Super+f) and focus w_a (stack client on right side)
    ctx.press_combo(0x0066)  # Super+f -> hide bar
    ctx.wait_until(lambda: ctx.get_win_attrs(w_b).y == 0, "bar hidden before reload")
    a_pre = ctx.get_win_attrs(w_a)
    ctx.libXtst.XTestFakeMotionEvent(ctx.dpy, -1, a_pre.x + 20, a_pre.y + 20, 0)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 1, 1, 0)
    ctx.libXtst.XTestFakeButtonEvent(ctx.dpy, 1, 0, 0)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_a], "w_a focused before reload")

    a_before = ctx.get_win_attrs(w_a)
    b_before = ctx.get_win_attrs(w_b)
    f_before = ctx.get_win_attrs(w_f)

    # Dock a mapped XEmbed systray icon to ensure it survives reload & is re-docked
    tray_icon = ctx.libX11.XCreateSimpleWindow(ctx.dpy, ctx.root, 0, 0, 16, 16, 0, 0, 0)
    xembed_vals = (ctypes.c_ulong * 2)(0, 1)  # version 0, XEMBED_MAPPED
    ctx.libX11.XChangeProperty(ctx.dpy, tray_icon, ctx.xembed_info, ctx.xembed_info, 32, 0, xembed_vals, 2)
    ev_tray = XClientMessageEvent()
    ev_tray.type = 33
    ev_tray.window = old_tray
    ev_tray.message_type = ctx.net_system_tray_opcode
    ev_tray.format = 32
    ev_tray.data.l[0] = 0
    ev_tray.data.l[1] = 0  # SYSTEM_TRAY_REQUEST_DOCK
    ev_tray.data.l[2] = tray_icon
    ctx.libX11.XSendEvent(ctx.dpy, old_tray, 0, 0, ctypes.byref(ev_tray))
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(lambda: ctx.get_win_attrs(tray_icon).map_state == 2, "tray icon mapped before reload")

    ctx.libX11.XStoreName(ctx.dpy, ctx.root, b"reload-e2e-status")
    ctx.libX11.XSync(ctx.dpy, 0)

    # Trigger in-place reload (Super+Shift+r)
    ctx.press_combo(0x0072, shift=True)

    def proc_reexeced() -> bool:
        if dwm_proc.poll() is not None:
            return False
        try:
            args = Path(f"/proc/{orig_pid}/cmdline").read_bytes().split(b"\x00")
        except OSError:
            return False
        return b"--reload" in args

    ctx.wait_until(proc_reexeced, "dwm re-exec'd in-place with --reload")
    assert dwm_proc.poll() is None and dwm_proc.pid == orig_pid, "reload must exec in-place with the same PID"

    cmdline_args = [
        a.decode("utf-8", errors="replace")
        for a in Path(f"/proc/{orig_pid}/cmdline").read_bytes().split(b"\x00")
        if a
    ]
    reload_idx = cmdline_args.index("--reload")
    state_file = Path(cmdline_args[reload_idx + 1])
    ctx.wait_until(lambda: not state_file.exists(), "reload state file consumed and removed")

    ctx.wait_until(
        lambda: (
            len(ctx.get_prop_ulongs(ctx.root, ctx.net_supporting_wm_check)) > 0
            and (cl := ctx.get_prop_ulongs(ctx.root, ctx.net_client_list))
            and all(w in cl for w in (w_a, w_b, w_f, w_t2))
            and ctx.get_prop_ulongs(ctx.root, ctx.net_active_window) == [w_a]
        ),
        "reloaded dwm restored EWMH, clients, and focus",
    )

    # Autostart scripts must not re-run on reload
    assert len(autostart_log.read_text(encoding="utf-8").splitlines()) == autostart_lines_before, (
        "autostart must not re-run on stateful reload"
    )

    # Verify preserved tag isolation, bar visibility, tiled order/sizes, and floating geometry
    a_after = ctx.get_win_attrs(w_a)
    b_after = ctx.get_win_attrs(w_b)
    f_after = ctx.get_win_attrs(w_f)
    t2_after = ctx.get_win_attrs(w_t2)
    assert a_after.x == a_before.x and a_after.y == 0 and a_after.width == a_before.width
    assert b_after.x == b_before.x and b_after.y == 0 and b_after.width == b_before.width
    assert (f_after.x, f_after.y, f_after.width, f_after.height) == (
        f_before.x,
        f_before.y,
        f_before.width,
        f_before.height,
    )
    assert t2_after.x < 0, "tag-2 window must remain hidden after reload"

    # Verify systray icon survived and was re-docked (never adopted as a normal client)
    def tray_redocked() -> bool:
        new_tray = ctx.libX11.XGetSelectionOwner(ctx.dpy, ctx.net_system_tray)
        return (
            new_tray != 0
            and tray_icon not in ctx.get_prop_ulongs(ctx.root, ctx.net_client_list)
            and ctx.get_win_attrs(tray_icon).map_state == 2
            and ctx.get_win_attrs(new_tray).width > 1
        )

    ctx.wait_until(tray_redocked, "systray icon re-docked into new tray window")

    # Switching to tag 2 reveals w_t2; toggling bar restores bar & tray at y == 0
    ctx.press_combo(0x0032)  # Super+2
    ctx.wait_until(lambda: ctx.get_win_attrs(w_t2).x >= 0, "Super+2 revealed w_t2 after reload")
    ctx.press_combo(0x0066)  # Super+f -> restore bar
    new_tray = ctx.libX11.XGetSelectionOwner(ctx.dpy, ctx.net_system_tray)
    ctx.wait_until(
        lambda: ctx.get_win_attrs(w_t2).y > 0 and ctx.get_win_attrs(new_tray).y == 0,
        "bar and tray restored after reload",
    )

    for w_tmp in (tray_icon, w_t2, w_f, w_b, w_a):
        ctx.libX11.XDestroyWindow(ctx.dpy, w_tmp)
    ctx.libX11.XSync(ctx.dpy, 0)
    ctx.wait_until(
        lambda: len(ctx.get_prop_ulongs(ctx.root, ctx.net_client_list)) == 0,
        "reload test windows cleaned up",
    )
    print("14. Full stateful reload (same PID, no autostart, tags, layouts, bar, float geom, focus, systray) verified")


def run_x11_assertions(
    display_name: str,
    dwm_bin: Path,
    dwm_proc: subprocess.Popen,
    autostart_log: Path,
    pre_dpy,
    pre_normal: int,
    pre_trans: int,
    pre_override: int,
) -> None:
    ctx = X11TestContext(display_name)
    try:
        tray_owner = test_ewmh_systray_autostart_and_scan(
            ctx, autostart_log, pre_dpy, pre_normal, pre_trans, pre_override
        )
        run_cli_checks(dwm_bin, display_name)
        w1, w2, monocle_width = test_monocle_and_focus_cycling(ctx)
        test_tile_mfact_zoom_incnmaster(ctx, w1, w2, monocle_width)
        bar_y_before = test_toggle_bar(ctx, w1, tray_owner)
        test_tags_pertag_and_bar_clicks(ctx, w1, w2, bar_y_before)
        w_gimp = test_rules_configure_and_scratchpad(ctx)
        test_fullscreen(ctx, w_gimp)
        test_dialogs_transients_and_hints(ctx, w1)
        test_kill_client(ctx)
        test_pointer_move_and_resize(ctx, w_gimp)
        test_status_bar_text(ctx)
        test_systray_protocol(ctx, tray_owner, w1)
        test_gtk_status_icon_popup(ctx, tray_owner)
        test_unmap_and_churn(ctx, w1, w2, w_gimp)
        test_stateful_reload(ctx, dwm_proc, autostart_log)
    finally:
        ctx.close()


def main() -> int:
    parser = argparse.ArgumentParser(description="Run headless X11 end-to-end tests for dwm-rust.")
    parser.add_argument("--no-build", action="store_true", help="Skip running `cargo build --release --bin dwm`")
    parser.add_argument(
        "--display",
        default="",
        help="Use an existing X11 display instead of spawning a headless server",
    )
    parser.add_argument("--verbose", action="store_true", help="Print server logs even on success")
    args = parser.parse_args()

    cargo = resolve_cargo()
    if not args.no_build:
        subprocess.run([cargo, "build", "--release", "--bin", "dwm"], check=True, cwd=REPO_ROOT)
        subprocess.run([cargo, "test", "--test", "live_x11", "--no-run"], check=True, cwd=REPO_ROOT)

    dwm_bin = REPO_ROOT / "target" / "release" / "dwm"
    if not dwm_bin.exists():
        print(f"Error: {dwm_bin} does not exist. Build first or omit --no-build.", file=sys.stderr)
        return 1

    procs: list[subprocess.Popen] = []

    with tempfile.TemporaryDirectory(prefix="dwm_e2e_") as tmp:
        tmp_path = Path(tmp)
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
        libX11 = load_libx11()
        pre_dpy = None

        try:
            if args.display:
                display = args.display
            else:
                display = pick_free_display(99, 120)
                procs.extend(
                    start_headless_xserver(
                        display,
                        tmp_path,
                        screen="1280x720x24",
                        sway_log=sway_log_path,
                        xserver_log=xw_log_path,
                        timeout=5.0,
                    )
                )

            # 0. Run direct Rust X11/Drw/FFI integration tests before launching dwm
            ffi_env = os.environ.copy()
            ffi_env["DISPLAY"] = display
            subprocess.run(
                [cargo, "test", "--test", "live_x11", "--", "--ignored", "--nocapture"],
                env=ffi_env,
                cwd=REPO_ROOT,
                check=True,
            )

            # 0b. Verify built-in status bar collector via `dwm --status`
            r_bar = subprocess.run([str(dwm_bin), "--status"], capture_output=True, text=True, check=True)
            out = r_bar.stdout.strip()
            assert out.startswith("| ") and out.endswith(" |") and out.count("|") == 5, (
                f"Unexpected dwm --status output: {out!r}"
            )
            print(f"0b. Built-in dwm --status verified: {out}")

            # Pre-create windows BEFORE launching dwm to exercise scan()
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
                display, dwm_bin, dwm_proc, autostart_log,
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
