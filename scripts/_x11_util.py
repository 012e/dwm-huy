"""Shared X11 ctypes bindings, cargo/version helpers, and headless X server utilities."""

import ctypes
import glob
import os
from pathlib import Path
import shutil
import subprocess
import time
import tomllib


REPO_ROOT = Path(__file__).resolve().parent.parent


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


class XPropertyEvent(ctypes.Structure):
    _fields_ = [
        ("type", ctypes.c_int),
        ("serial", ctypes.c_ulong),
        ("send_event", ctypes.c_int),
        ("display", ctypes.c_void_p),
        ("window", ctypes.c_ulong),
        ("atom", ctypes.c_ulong),
        ("time", ctypes.c_ulong),
        ("state", ctypes.c_int),
    ]


class XMapEvent(ctypes.Structure):
    _fields_ = [
        ("type", ctypes.c_int),
        ("serial", ctypes.c_ulong),
        ("send_event", ctypes.c_int),
        ("display", ctypes.c_void_p),
        ("event", ctypes.c_ulong),
        ("window", ctypes.c_ulong),
        ("override_redirect", ctypes.c_int),
    ]


class XUnmapEvent(ctypes.Structure):
    _fields_ = [
        ("type", ctypes.c_int),
        ("serial", ctypes.c_ulong),
        ("send_event", ctypes.c_int),
        ("display", ctypes.c_void_p),
        ("event", ctypes.c_ulong),
        ("window", ctypes.c_ulong),
        ("from_configure", ctypes.c_int),
    ]


class XClientMessageData(ctypes.Union):
    _fields_ = [
        ("b", ctypes.c_char * 20),
        ("s", ctypes.c_short * 10),
        ("l", ctypes.c_long * 5),
    ]


class XClientMessageEvent(ctypes.Structure):
    _fields_ = [
        ("type", ctypes.c_int),
        ("serial", ctypes.c_ulong),
        ("send_event", ctypes.c_int),
        ("display", ctypes.c_void_p),
        ("window", ctypes.c_ulong),
        ("message_type", ctypes.c_ulong),
        ("format", ctypes.c_int),
        ("data", XClientMessageData),
    ]


class XEventPad(ctypes.Union):
    _fields_ = [
        ("type", ctypes.c_int),
        ("xproperty", XPropertyEvent),
        ("xmap", XMapEvent),
        ("xclient", XClientMessageEvent),
        ("pad", ctypes.c_long * 24),
    ]


_LIBX11: ctypes.CDLL | None = None
_LIBXTST: ctypes.CDLL | None = None


def load_libx11() -> ctypes.CDLL:
    global _LIBX11
    if _LIBX11 is not None:
        return _LIBX11

    lib = ctypes.CDLL("libX11.so.6")
    lib.XOpenDisplay.restype = ctypes.c_void_p
    lib.XOpenDisplay.argtypes = [ctypes.c_char_p]
    lib.XCloseDisplay.argtypes = [ctypes.c_void_p]
    lib.XConnectionNumber.restype = ctypes.c_int
    lib.XConnectionNumber.argtypes = [ctypes.c_void_p]
    lib.XDefaultRootWindow.restype = ctypes.c_ulong
    lib.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
    lib.XInternAtom.restype = ctypes.c_ulong
    lib.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
    lib.XKeysymToKeycode.restype = ctypes.c_uint
    lib.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    lib.XCreateSimpleWindow.restype = ctypes.c_ulong
    lib.XCreateSimpleWindow.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int,
        ctypes.c_uint, ctypes.c_uint, ctypes.c_uint, ctypes.c_ulong, ctypes.c_ulong,
    ]
    lib.XChangeWindowAttributes.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.POINTER(XSetWindowAttributes),
    ]
    lib.XMapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    lib.XUnmapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    lib.XMoveResizeWindow.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint, ctypes.c_uint,
    ]
    lib.XResizeWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_uint, ctypes.c_uint]
    lib.XSetWindowBorderWidth.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_uint]
    lib.XDestroyWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    lib.XFlush.argtypes = [ctypes.c_void_p]
    lib.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
    lib.XSetClassHint.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XClassHint)]
    lib.XSetWMNormalHints.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XSizeHints)]
    lib.XGetWMHints.restype = ctypes.POINTER(XWMHints)
    lib.XGetWMHints.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    lib.XSetWMHints.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XWMHints)]
    lib.XSetTransientForHint.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong]
    lib.XSetWMProtocols.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong), ctypes.c_int]
    lib.XStoreName.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p]
    lib.XSelectInput.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_long]
    lib.XPending.restype = ctypes.c_int
    lib.XPending.argtypes = [ctypes.c_void_p]
    lib.XNextEvent.argtypes = [ctypes.c_void_p, ctypes.POINTER(XEventPad)]
    lib.XGetInputFocus.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_int)]
    lib.XGetWindowAttributes.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XWindowAttributes)]
    lib.XGetWindowProperty.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_long, ctypes.c_long,
        ctypes.c_int, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_int),
        ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.POINTER(ctypes.c_ubyte)),
    ]
    lib.XChangeProperty.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong,
        ctypes.c_int, ctypes.c_int, ctypes.c_void_p, ctypes.c_int,
    ]
    lib.XDeleteProperty.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong]
    lib.XSendEvent.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long, ctypes.c_void_p]
    lib.XFree.argtypes = [ctypes.c_void_p]
    lib.XGetSelectionOwner.restype = ctypes.c_ulong
    lib.XGetSelectionOwner.argtypes = [ctypes.c_void_p, ctypes.c_ulong]

    _LIBX11 = lib
    return lib


def load_libxtest() -> ctypes.CDLL:
    global _LIBXTST
    if _LIBXTST is not None:
        return _LIBXTST

    lib = ctypes.CDLL("libXtst.so.6")
    lib.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
    lib.XTestFakeMotionEvent.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_ulong]
    lib.XTestFakeButtonEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]

    _LIBXTST = lib
    return lib


def get_prop_ulongs(libX11: ctypes.CDLL, dpy: ctypes.c_void_p, win: int, atom: int) -> list[int]:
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
    res: list[int] = []
    if actual_fmt.value == 32:
        ptr = ctypes.cast(prop, ctypes.POINTER(ctypes.c_ulong))
        res = [ptr[i] for i in range(nitems.value)]
    libX11.XFree(prop)
    return res


def read_cargo_version(cargo_toml: Path) -> str:
    with cargo_toml.open("rb") as f:
        data = tomllib.load(f)
    version = data.get("package", {}).get("version")
    if not isinstance(version, str) or not version:
        raise ValueError(f"Could not read [package].version from {cargo_toml}")
    return version


def resolve_cargo(user_home: Path | None = None) -> str:
    env_cargo = os.environ.get("CARGO")
    if env_cargo:
        return env_cargo
    found = shutil.which("cargo")
    if found:
        return found
    home = user_home if user_home is not None else Path.home()
    candidate = home / ".cargo" / "bin" / "cargo"
    if candidate.exists():
        return str(candidate)
    raise FileNotFoundError(
        f"Could not find 'cargo' on PATH or at {candidate}. Install Rust/cargo or set CARGO."
    )


def pick_free_display(start: int = 99, end: int = 120) -> str:
    for n in range(start, end + 1):
        sock = Path(f"/tmp/.X11-unix/X{n}")
        lock = Path(f"/tmp/.X{n}-lock")
        if not sock.exists() and not lock.exists():
            return f":{n}"
    raise RuntimeError(f"No free X11 display found in :{start}..:{end}")


def wait_for_x11_display(
    display_name: str,
    server_proc: subprocess.Popen | None = None,
    timeout: float = 5.0,
    poll_interval: float = 0.03,
) -> None:
    libX11 = load_libx11()
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if server_proc is not None and server_proc.poll() is not None:
            raise RuntimeError(f"X11 server exited early with code {server_proc.returncode}")
        dpy = libX11.XOpenDisplay(display_name.encode("utf-8"))
        if dpy:
            libX11.XCloseDisplay(dpy)
            return
        time.sleep(poll_interval)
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


def start_headless_xserver(
    display: str,
    tmp_path: Path,
    *,
    screen: str = "1920x1080x24",
    sway_log: Path | None = None,
    xserver_log: Path | None = None,
    timeout: float = 5.0,
) -> list[subprocess.Popen]:
    """Start a headless X11 server (sway+Xwayland if available, else Xvfb) and wait for readiness."""
    procs: list[subprocess.Popen] = []
    xdg_rt = tmp_path / "xdg_rt"
    xdg_rt.mkdir(mode=0o700, exist_ok=True)

    sway_bin = shutil.which("sway")
    xw_bin = shutil.which("Xwayland")
    xvfb_bin = shutil.which("Xvfb")

    try:
        if sway_bin and xw_bin:
            sway_conf = tmp_path / "sway.conf"
            sway_conf.write_text("xwayland disable\n", encoding="utf-8")
            sway_env = os.environ.copy()
            sway_env.pop("WAYLAND_DISPLAY", None)
            sway_env.pop("DISPLAY", None)
            sway_env["WLR_BACKENDS"] = "headless"
            sway_env["WLR_LIBINPUT_NO_DEVICES"] = "1"
            sway_env["XDG_RUNTIME_DIR"] = str(xdg_rt)

            if sway_log is not None:
                with open(sway_log, "wb") as sl:
                    sway_proc = subprocess.Popen(
                        [sway_bin, "-c", str(sway_conf)],
                        env=sway_env,
                        stdout=sl,
                        stderr=subprocess.STDOUT,
                    )
            else:
                sway_proc = subprocess.Popen(
                    [sway_bin, "-c", str(sway_conf)],
                    env=sway_env,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
            procs.append(sway_proc)

            wl_sock = None
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                if sway_proc.poll() is not None:
                    raise RuntimeError(f"sway exited early with code {sway_proc.returncode}")
                socks = [
                    p for p in glob.glob(str(xdg_rt / "wayland-*"))
                    if not p.endswith(".lock")
                ]
                if socks:
                    wl_sock = os.path.basename(socks[0])
                    break
                time.sleep(0.03)
            if not wl_sock:
                raise TimeoutError("Timed out waiting for headless sway Wayland socket")

            xw_env = os.environ.copy()
            xw_env["XDG_RUNTIME_DIR"] = str(xdg_rt)
            xw_env["WAYLAND_DISPLAY"] = wl_sock
            if xserver_log is not None:
                with open(xserver_log, "wb") as xl:
                    xserver_proc = subprocess.Popen(
                        [xw_bin, display, "-ac", "-noreset"],
                        env=xw_env,
                        stdout=xl,
                        stderr=subprocess.STDOUT,
                    )
            else:
                xserver_proc = subprocess.Popen(
                    [xw_bin, display, "-ac", "-noreset"],
                    env=xw_env,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
            procs.append(xserver_proc)
        elif xvfb_bin:
            if xserver_log is not None:
                with open(xserver_log, "wb") as xl:
                    xserver_proc = subprocess.Popen(
                        [xvfb_bin, display, "-screen", "0", screen, "-ac"],
                        stdout=xl,
                        stderr=subprocess.STDOUT,
                    )
            else:
                xserver_proc = subprocess.Popen(
                    [xvfb_bin, display, "-screen", "0", screen, "-ac"],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
            procs.append(xserver_proc)
        else:
            raise RuntimeError("Need either (sway + Xwayland) or Xvfb installed")

        wait_for_x11_display(display, server_proc=xserver_proc, timeout=timeout)
        return procs
    except Exception:
        terminate_procs(list(reversed(procs)))
        raise
