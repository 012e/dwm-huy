#!/usr/bin/env python3
import argparse
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time

from _x11_util import (
    REPO_ROOT,
    get_prop_ulongs,
    load_libx11,
    pick_free_display,
    resolve_cargo,
    terminate_procs,
    wait_for_x11_display,
)


def wait_for_wm_ready(
    display_name: str,
    dwm_proc: subprocess.Popen,
    timeout: float = 5.0,
) -> None:
    libX11 = load_libx11()
    dpy = libX11.XOpenDisplay(display_name.encode("utf-8"))
    if not dpy:
        raise RuntimeError(f"Failed to open display {display_name}")
    try:
        root = libX11.XDefaultRootWindow(dpy)
        net_wm_check = libX11.XInternAtom(dpy, b"_NET_SUPPORTING_WM_CHECK", 0)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if dwm_proc.poll() is not None:
                raise RuntimeError(f"dwm exited early with code {dwm_proc.returncode}")
            if get_prop_ulongs(libX11, dpy, root, net_wm_check):
                return
            time.sleep(0.03)
        raise TimeoutError(
            f"dwm did not register _NET_SUPPORTING_WM_CHECK on {display_name} within {timeout}s"
        )
    finally:
        libX11.XCloseDisplay(dpy)


def set_root_status(display_name: str, text: str) -> None:
    libX11 = load_libx11()
    dpy = libX11.XOpenDisplay(display_name.encode("utf-8"))
    if dpy:
        try:
            root = libX11.XDefaultRootWindow(dpy)
            libX11.XStoreName(dpy, root, text.encode("utf-8"))
            libX11.XSync(dpy, 0)
        finally:
            libX11.XCloseDisplay(dpy)


def main() -> int:
    parser = argparse.ArgumentParser(description="Spawn an interactive nested dwm-rust session inside Xephyr.")
    parser.add_argument("--screen", default="1280x720", help="Xephyr window size (default: 1280x720)")
    parser.add_argument("--display", default="", help="Nested X11 display (default: auto-select free :2..:50)")
    parser.add_argument("--no-build", action="store_true", help="Skip running `cargo build --release --bin dwm`")
    parser.add_argument("--with-autostart", action="store_true", help="Use real HOME/XDG_DATA_HOME so autostart runs")
    parser.add_argument("--no-clients", action="store_true", help="Do not launch a sample client inside Xephyr")
    parser.add_argument("--client", default="", help="Client command to launch inside Xephyr (default: xterm or xclock)")
    parser.add_argument("--dry-run", action="store_true", help="Print commands without launching Xephyr/dwm")
    args = parser.parse_args()

    xephyr_bin = shutil.which("Xephyr")
    if not xephyr_bin:
        print("Error: Xephyr is not installed (needed for nested X11 sessions).", file=sys.stderr)
        return 1

    if not args.dry_run and not os.environ.get("DISPLAY"):
        print("Error: DISPLAY is not set. Run from an active X11/Xwayland session.", file=sys.stderr)
        return 1

    display = args.display or pick_free_display(2, 50)
    dwm_bin = REPO_ROOT / "target" / "release" / "dwm"

    client_cmd: list[str] | None = None
    if not args.no_clients:
        if args.client:
            client_cmd = shlex.split(args.client)
        elif shutil.which("xterm"):
            client_cmd = ["xterm"]
        elif shutil.which("xclock"):
            client_cmd = ["xclock"]

    xephyr_cmd = [xephyr_bin, display, "-br", "-ac", "-noreset", "-screen", args.screen, "-resizeable"]
    dwm_cmd = [str(dwm_bin)]

    if args.dry_run:
        if not args.no_build:
            print("+", resolve_cargo(), "build", "--release", "--bin", "dwm")
        print("+", " ".join(xephyr_cmd))
        print("+", f"DISPLAY={display}", " ".join(dwm_cmd))
        if client_cmd:
            print("+", f"DISPLAY={display}", " ".join(client_cmd))
        return 0

    if not args.no_build:
        cargo = resolve_cargo()
        subprocess.run([cargo, "build", "--release", "--bin", "dwm"], check=True, cwd=REPO_ROOT)

    if not dwm_bin.exists():
        print(f"Error: {dwm_bin} not found.", file=sys.stderr)
        return 1

    tmp_ctx = None if args.with_autostart else tempfile.TemporaryDirectory(prefix="dwm_spawn_")
    procs: list[subprocess.Popen] = []

    def handle_sig(_signum, _frame):
        raise KeyboardInterrupt

    old_sigint = signal.signal(signal.SIGINT, handle_sig)
    old_sigterm = signal.signal(signal.SIGTERM, handle_sig)

    try:
        xephyr_proc = subprocess.Popen(xephyr_cmd)
        procs.append(xephyr_proc)
        wait_for_x11_display(display, server_proc=xephyr_proc, timeout=5.0, poll_interval=0.05)

        dwm_env = os.environ.copy()
        dwm_env["DISPLAY"] = display
        if tmp_ctx is not None:
            home_dir = Path(tmp_ctx.name) / "home"
            data_dir = home_dir / ".local" / "share"
            data_dir.mkdir(parents=True)
            dwm_env["HOME"] = str(home_dir)
            dwm_env["XDG_DATA_HOME"] = str(data_dir)
            dwm_env["DWM_NO_AUTOSTART"] = "1"

        dwm_proc = subprocess.Popen(dwm_cmd, env=dwm_env)
        procs.append(dwm_proc)

        wait_for_wm_ready(display, dwm_proc, timeout=5.0)
        set_root_status(display, f"dwm-rust [{display}] | Super+Shift+Return: term | Super+t/m: tile/monocle")

        if client_cmd:
            client_env = os.environ.copy()
            client_env["DISPLAY"] = display
            procs.append(subprocess.Popen(client_cmd, env=client_env))

        print(f"Spawned nested dwm-rust session on DISPLAY={display} ({args.screen}). Close Xephyr or press Ctrl+C to exit.")
        while xephyr_proc.poll() is None and dwm_proc.poll() is None:
            time.sleep(0.2)
        return dwm_proc.returncode or 0
    except KeyboardInterrupt:
        print("\nStopping nested dwm-rust session...")
        return 0
    finally:
        signal.signal(signal.SIGINT, old_sigint)
        signal.signal(signal.SIGTERM, old_sigterm)
        terminate_procs(list(reversed(procs)))
        if tmp_ctx is not None:
            tmp_ctx.cleanup()


if __name__ == "__main__":
    raise SystemExit(main())
