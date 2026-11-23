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


def resolve_lake() -> str:
    env_lake = os.environ.get("LAKE")
    if env_lake:
        return env_lake
    found = shutil.which("lake")
    if found:
        return found
    candidate = Path.home() / ".elan" / "bin" / "lake"
    if candidate.exists():
        return str(candidate)
    raise FileNotFoundError(f"Could not find 'lake' on PATH or at {candidate}.")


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

    class XClientMessageData(ctypes.Union):
        _fields_ = [("b", ctypes.c_char * 20), ("s", ctypes.c_short * 10), ("l", ctypes.c_long * 5)]

    class XClientMessageEvent(ctypes.Structure):
        _fields_ = [
            ("type", ctypes.c_int), ("serial", ctypes.c_ulong),
            ("send_event", ctypes.c_int), ("display", ctypes.c_void_p),
            ("window", ctypes.c_ulong), ("message_type", ctypes.c_ulong),
            ("format", ctypes.c_int), ("data", XClientMessageData),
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
    libX11.XMapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XDestroyWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
    libX11.XSetClassHint.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XClassHint)]
    libX11.XStoreName.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p]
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
    libX11.XSendEvent.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long, ctypes.c_void_p]
    libX11.XFree.argtypes = [ctypes.c_void_p]
    libX11.XGetSelectionOwner.restype = ctypes.c_ulong
    libX11.XGetSelectionOwner.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XCloseDisplay.argtypes = [ctypes.c_void_p]
    libXtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]

    return libX11, libXtst, XClassHint, XWindowAttributes, XClientMessageEvent


def run_x11_assertions(display_name: str) -> None:
    libX11, libXtst, XClassHint, XWindowAttributes, XClientMessageEvent = load_x11_and_xtest()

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
            time.sleep(0.05)
        raise AssertionError(f"Timeout waiting for: {desc}")

    dpy = libX11.XOpenDisplay(display_name.encode("utf-8"))
    assert dpy, f"Failed to open display {display_name}"
    try:
        root = libX11.XDefaultRootWindow(dpy)

        net_supporting_wm_check = libX11.XInternAtom(dpy, b"_NET_SUPPORTING_WM_CHECK", 0)
        net_active_window = libX11.XInternAtom(dpy, b"_NET_ACTIVE_WINDOW", 0)
        net_wm_state = libX11.XInternAtom(dpy, b"_NET_WM_STATE", 0)
        net_wm_state_fullscreen = libX11.XInternAtom(dpy, b"_NET_WM_STATE_FULLSCREEN", 0)
        net_client_list = libX11.XInternAtom(dpy, b"_NET_CLIENT_LIST", 0)
        net_system_tray = libX11.XInternAtom(dpy, b"_NET_SYSTEM_TRAY_S0", 0)
        net_system_tray_opcode = libX11.XInternAtom(dpy, b"_NET_SYSTEM_TRAY_OPCODE", 0)
        xembed_info = libX11.XInternAtom(dpy, b"_XEMBED_INFO", 0)

        # 1. Verify dwm registered EWMH & systray
        wait_until(lambda: len(get_prop_ulongs(dpy, root, net_supporting_wm_check)) > 0, "dwm EWMH registration")
        tray_owner = libX11.XGetSelectionOwner(dpy, net_system_tray)
        assert tray_owner != 0, "dwm did not acquire _NET_SYSTEM_TRAY_S0"
        print("1. EWMH and Systray owner verified:", hex(tray_owner))

        # 2. Map window 1 (tag 0 default layout is monocle)
        w1 = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 200, 150, 0, 0, 0)
        libX11.XStoreName(dpy, w1, b"win1")
        libX11.XMapWindow(dpy, w1)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w1], "w1 active")
        a1 = get_win_attrs(dpy, w1)
        print(f"2. w1 mapped (monocle on tag 0): {a1.width}x{a1.height} at ({a1.x},{a1.y})")
        assert a1.width > 400 and a1.height > 400, f"Unexpected w1 size: {a1.width}x{a1.height}"

        # 3a. Map window 2 on tag 0 (monocle: w2 on-screen, w1 moved off-screen)
        w2 = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 200, 150, 0, 0, 0)
        libX11.XStoreName(dpy, w2, b"win2")
        libX11.XMapWindow(dpy, w2)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w2], "w2 active")
        a1_after = get_win_attrs(dpy, w1)
        a2_after = get_win_attrs(dpy, w2)
        print(
            f"3a. Monocle: w1={a1_after.width}x{a1_after.height}@({a1_after.x},{a1_after.y}), "
            f"w2={a2_after.width}x{a2_after.height}@({a2_after.x},{a2_after.y})"
        )
        assert a1_after.x < 0 and a2_after.x >= 0 and a2_after.width == a1.width

        # 3b. Switch to tile layout via XTest Super_L + t
        kc_super = libX11.XKeysymToKeycode(dpy, 0xFFEB)  # XK_Super_L
        kc_t = libX11.XKeysymToKeycode(dpy, 0x0074)  # XK_t
        assert kc_super != 0 and kc_t != 0, "Failed to resolve keycodes"
        libXtst.XTestFakeKeyEvent(dpy, kc_super, 1, 0)
        libXtst.XTestFakeKeyEvent(dpy, kc_t, 1, 0)
        libXtst.XTestFakeKeyEvent(dpy, kc_t, 0, 0)
        libXtst.XTestFakeKeyEvent(dpy, kc_super, 0, 0)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w1).x >= 0 and get_win_attrs(dpy, w1).width < a1.width, "tile layout split")
        a1_tile = get_win_attrs(dpy, w1)
        a2_tile = get_win_attrs(dpy, w2)
        print(
            f"3b. Tile: w1={a1_tile.width}x{a1_tile.height}@({a1_tile.x},{a1_tile.y}), "
            f"w2={a2_tile.width}x{a2_tile.height}@({a2_tile.x},{a2_tile.y})"
        )
        assert a1_tile.width < a1.width and a2_tile.width < a1.width, "Two tiled windows should split screen"

        # 4. Floating rule: Gimp (500x500@(50,50), bw=5)
        w3 = libX11.XCreateSimpleWindow(dpy, root, 10, 10, 200, 200, 0, 0, 0)
        ch_g = XClassHint(b"gimp", b"Gimp")
        libX11.XSetClassHint(dpy, w3, ctypes.byref(ch_g))
        libX11.XMapWindow(dpy, w3)
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_prop_ulongs(dpy, root, net_active_window) == [w3], "w3 active")
        a3 = get_win_attrs(dpy, w3)
        print(f"4. Gimp floating rule: {a3.width}x{a3.height}@({a3.x},{a3.y}) bw={a3.border_width}")
        assert a3.width == 500 and a3.height == 500 and a3.border_width == 5

        # 5. Fullscreen EWMH ClientMessage add + remove
        ev = XClientMessageEvent()
        ev.type = 33  # ClientMessage
        ev.window = w3
        ev.message_type = net_wm_state
        ev.format = 32
        ev.data.l[0] = 1  # _NET_WM_STATE_ADD
        ev.data.l[1] = net_wm_state_fullscreen
        libX11.XSendEvent(dpy, root, 0, (1 << 20) | (1 << 19), ctypes.byref(ev))
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w3).width > 1000, "w3 fullscreen")
        a3_fs = get_win_attrs(dpy, w3)
        print(f"5. Fullscreen add: {a3_fs.width}x{a3_fs.height}@({a3_fs.x},{a3_fs.y}) bw={a3_fs.border_width}")
        assert net_wm_state_fullscreen in get_prop_ulongs(dpy, w3, net_wm_state)

        ev.data.l[0] = 0  # _NET_WM_STATE_REMOVE
        libX11.XSendEvent(dpy, root, 0, (1 << 20) | (1 << 19), ctypes.byref(ev))
        libX11.XSync(dpy, 0)
        wait_until(lambda: get_win_attrs(dpy, w3).width == 500, "w3 unfullscreen")
        a3_unfs = get_win_attrs(dpy, w3)
        print(f"6. Fullscreen remove restored: {a3_unfs.width}x{a3_unfs.height}@({a3_unfs.x},{a3_unfs.y}) bw={a3_unfs.border_width}")
        assert a3_unfs.border_width == 5

        # 6. Status bar update with UTF-8 + emoji + invalid UTF-8 bytes
        libX11.XStoreName(dpy, root, "dwm-lean 🚀 café".encode("utf-8"))
        libX11.XSync(dpy, 0)
        time.sleep(0.1)
        libX11.XStoreName(dpy, root, b"bad-\xff\xfe-utf8")
        libX11.XSync(dpy, 0)
        time.sleep(0.1)
        print("7. UTF-8 and invalid UTF-8 status updates handled cleanly")

        # 7. Systray icon docking
        tray_icon = libX11.XCreateSimpleWindow(dpy, root, 0, 0, 16, 16, 0, 0, 0)
        xembed_vals = (ctypes.c_ulong * 2)(0, 1)  # version 0, XEMBED_MAPPED
        libX11.XChangeProperty(dpy, tray_icon, xembed_info, xembed_info, 32, 0, xembed_vals, 2)
        ev_tray = XClientMessageEvent()
        ev_tray.type = 33
        ev_tray.window = tray_owner
        ev_tray.message_type = net_system_tray_opcode
        ev_tray.format = 32
        ev_tray.data.l[0] = 0
        ev_tray.data.l[1] = 0  # SYSTEM_TRAY_REQUEST_DOCK
        ev_tray.data.l[2] = tray_icon
        libX11.XSendEvent(dpy, tray_owner, 0, 0, ctypes.byref(ev_tray))
        libX11.XSync(dpy, 0)
        time.sleep(0.2)
        a_tray = get_win_attrs(dpy, tray_icon)
        print(f"8. Systray icon docked: {a_tray.width}x{a_tray.height}@({a_tray.x},{a_tray.y}) map_state={a_tray.map_state}")
        assert a_tray.map_state == 2, f"Expected tray icon mapped (2), got {a_tray.map_state}"

        # 8. Destroy clients and verify client list updates
        libX11.XDestroyWindow(dpy, w3)
        libX11.XDestroyWindow(dpy, w2)
        libX11.XDestroyWindow(dpy, w1)
        libX11.XDestroyWindow(dpy, tray_icon)
        libX11.XSync(dpy, 0)
        wait_until(lambda: len(get_prop_ulongs(dpy, root, net_client_list)) == 0, "all clients destroyed")
        print("9. All clients destroyed cleanly")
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
    parser = argparse.ArgumentParser(description="Run headless X11 end-to-end tests for dwm-lean.")
    parser.add_argument("--no-build", action="store_true", help="Skip running `lake build dwm`")
    parser.add_argument("--display", default="", help="X11 display to use (default: auto-select free :99..:120)")
    parser.add_argument("--verbose", action="store_true", help="Print server logs even on success")
    args = parser.parse_args()

    if not args.no_build:
        lake = resolve_lake()
        subprocess.run([lake, "build", "dwm"], check=True, cwd=REPO_ROOT)

    dwm_bin = REPO_ROOT / ".lake" / "build" / "bin" / "dwm"
    if not dwm_bin.exists():
        print(f"Error: {dwm_bin} does not exist. Build first or omit --no-build.", file=sys.stderr)
        return 1

    display = args.display or pick_free_display(99, 120)
    procs: list[subprocess.Popen] = []

    with tempfile.TemporaryDirectory(prefix="dwm_e2e_") as tmp:
        tmp_path = Path(tmp)
        xdg_rt = tmp_path / "xdg_rt"
        xdg_rt.mkdir(mode=0o700)
        home_dir = tmp_path / "home"
        data_dir = home_dir / ".local" / "share"
        data_dir.mkdir(parents=True)

        sway_log_path = tmp_path / "sway.log"
        xw_log_path = tmp_path / "xwayland.log"
        dwm_out_path = tmp_path / "dwm_out.log"
        dwm_err_path = tmp_path / "dwm_err.log"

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

            run_x11_assertions(display)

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
            terminate_procs(list(reversed(procs)))


if __name__ == "__main__":
    raise SystemExit(main())
