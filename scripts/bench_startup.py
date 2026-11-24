#!/usr/bin/env python3
"""Standardized startup benchmark suite for dwm-rust.

Measures both:
  1. End-to-end cold-process `dwm` startup latency (event-driven X11 timing, zero polling sleep):
     - e2e_ewmh_ready_ms:        process spawn -> _NET_SUPPORTING_WM_CHECK published on root
     - e2e_interactive_ready_ms: process spawn -> first MapRequest managed & mapped in run_loop()
     - e2e_peak_rss_kb:          VmHWM from /proc/<pid>/status at ready time
  2. In-process Rust stage-by-stage breakdown via `benches/startup.rs` (--release) on the same
     headless X11 server.

Supports --save <path.json> and --compare <baseline.json> for reproducible before/after diffs.
"""

import argparse
import ctypes
import glob
import json
import math
import os
from pathlib import Path
import shutil
import statistics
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


def pick_free_display(start: int = 121, end: int = 150) -> str:
    for n in range(start, end + 1):
        sock = Path(f"/tmp/.X11-unix/X{n}")
        lock = Path(f"/tmp/.X{n}-lock")
        if not sock.exists() and not lock.exists():
            return f":{n}"
    raise RuntimeError(f"No free X11 display found in :{start}..:{end}")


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
        time.sleep(0.03)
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


def compute_stats(samples: list[float]) -> dict[str, float]:
    s = sorted(samples)
    n = len(s)

    def pct(p: float) -> float:
        if n == 1:
            return s[0]
        idx = p * (n - 1)
        lo = math.floor(idx)
        hi = math.ceil(idx)
        if lo == hi:
            return s[lo]
        frac = idx - lo
        return s[lo] * (1.0 - frac) + s[hi] * frac

    mean = sum(s) / n
    stddev = statistics.pstdev(s) if n > 1 else 0.0
    return {
        "min_ms": round(s[0], 4),
        "p50_ms": round(pct(0.50), 4),
        "mean_ms": round(mean, 4),
        "p95_ms": round(pct(0.95), 4),
        "max_ms": round(s[-1], 4),
        "stddev_ms": round(stddev, 4),
        "iters": n,
    }


def read_vm_hwm_kb(pid: int) -> float | None:
    try:
        for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
            if line.startswith("VmHWM:"):
                parts = line.split()
                if len(parts) >= 2:
                    return float(parts[1])
    except OSError:
        return None
    return None


def load_x11_observer():
    libX11 = ctypes.CDLL("libX11.so.6")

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

    class XEventPad(ctypes.Union):
        _fields_ = [
            ("type", ctypes.c_int),
            ("xproperty", XPropertyEvent),
            ("xmap", XMapEvent),
            ("pad", ctypes.c_long * 24),
        ]

    libX11.XOpenDisplay.restype = ctypes.c_void_p
    libX11.XOpenDisplay.argtypes = [ctypes.c_char_p]
    libX11.XCloseDisplay.argtypes = [ctypes.c_void_p]
    libX11.XDefaultRootWindow.restype = ctypes.c_ulong
    libX11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
    libX11.XInternAtom.restype = ctypes.c_ulong
    libX11.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
    libX11.XSelectInput.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_long]
    libX11.XCreateSimpleWindow.restype = ctypes.c_ulong
    libX11.XCreateSimpleWindow.argtypes = [
        ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int,
        ctypes.c_uint, ctypes.c_uint, ctypes.c_uint, ctypes.c_ulong, ctypes.c_ulong,
    ]
    libX11.XMapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XDestroyWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    libX11.XDeleteProperty.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong]
    libX11.XFlush.argtypes = [ctypes.c_void_p]
    libX11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
    libX11.XNextEvent.argtypes = [ctypes.c_void_p, ctypes.POINTER(XEventPad)]
    libX11.XGetSelectionOwner.restype = ctypes.c_ulong
    libX11.XGetSelectionOwner.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    return libX11, XEventPad


def run_e2e_startup_benchmark(
    dwm_bin: Path,
    display_name: str,
    warmup: int,
    iters: int,
) -> dict[str, dict[str, float]]:
    libX11, XEventPad = load_x11_observer()
    dpy = libX11.XOpenDisplay(display_name.encode("utf-8"))
    if not dpy:
        raise RuntimeError(f"Failed to open display {display_name}")

    try:
        root = libX11.XDefaultRootWindow(dpy)
        net_wm_check = libX11.XInternAtom(dpy, b"_NET_SUPPORTING_WM_CHECK", 0)
        net_active = libX11.XInternAtom(dpy, b"_NET_ACTIVE_WINDOW", 0)
        net_tray = libX11.XInternAtom(dpy, b"_NET_SYSTEM_TRAY_S0", 0)

        # PropertyChangeMask (1<<22) | SubstructureNotifyMask (1<<19)
        libX11.XSelectInput(dpy, root, (1 << 22) | (1 << 19))
        libX11.XSync(dpy, 1)

        dwm_env = os.environ.copy()
        dwm_env["DISPLAY"] = display_name
        dwm_env["DWM_NO_AUTOSTART"] = "1"

        ewmh_samples: list[float] = []
        ready_samples: list[float] = []
        rss_samples: list[float] = []

        ev = XEventPad()
        total_runs = warmup + iters

        for run_idx in range(total_runs):
            # Clean root state and create a fresh unmapped probe window
            libX11.XDeleteProperty(dpy, root, net_wm_check)
            libX11.XDeleteProperty(dpy, root, net_active)
            probe_win = libX11.XCreateSimpleWindow(dpy, root, 10, 10, 200, 150, 0, 0, 0)
            libX11.XSync(dpy, 1)

            t0 = time.perf_counter_ns()
            proc = subprocess.Popen(
                [str(dwm_bin)],
                env=dwm_env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
            )

            t_ewmh_ns: int | None = None
            t_ready_ns: int | None = None
            probe_mapped = False

            try:
                while t_ready_ns is None:
                    libX11.XNextEvent(dpy, ctypes.byref(ev))
                    # PropertyNotify == 28, PropertyNewValue == 0
                    if ev.type == 28 and ev.xproperty.window == root and ev.xproperty.state == 0:
                        if ev.xproperty.atom == net_wm_check and t_ewmh_ns is None:
                            t_ewmh_ns = time.perf_counter_ns()
                            # Map the probe window now: SubstructureRedirect is already active,
                            # so dwm will only handle MapRequest & map it after entering run_loop().
                            libX11.XMapWindow(dpy, probe_win)
                            libX11.XFlush(dpy)
                        elif ev.xproperty.atom == net_active and t_ewmh_ns is not None and probe_mapped:
                            t_ready_ns = time.perf_counter_ns()
                    # MapNotify == 19
                    elif ev.type == 19 and ev.xmap.window == probe_win:
                        probe_mapped = True
                        t_ready_ns = time.perf_counter_ns()

                rss_kb = read_vm_hwm_kb(proc.pid)
            finally:
                proc.terminate()
                try:
                    _, stderr_bytes = proc.communicate(timeout=2.0)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    _, stderr_bytes = proc.communicate()
                if stderr_bytes:
                    err_txt = stderr_bytes.decode("utf-8", errors="replace").strip()
                    if err_txt:
                        raise RuntimeError(f"dwm emitted stderr during benchmark: {err_txt}")

                libX11.XDestroyWindow(dpy, probe_win)
                libX11.XSync(dpy, 1)

                # Wait for X server to release dwm's selection/SubstructureRedirect on disconnect
                deadline = time.time() + 2.0
                while time.time() < deadline:
                    if libX11.XGetSelectionOwner(dpy, net_tray) == 0:
                        break
                    time.sleep(0.002)

            assert t_ewmh_ns is not None and t_ready_ns is not None
            if run_idx >= warmup:
                ewmh_samples.append((t_ewmh_ns - t0) / 1e6)
                ready_samples.append((t_ready_ns - t0) / 1e6)
                if rss_kb is not None:
                    rss_samples.append(rss_kb)

        out = {
            "e2e_ewmh_ready": compute_stats(ewmh_samples),
            "e2e_interactive_ready": compute_stats(ready_samples),
        }
        if rss_samples:
            out["e2e_peak_rss_kb"] = compute_stats(rss_samples)
        return out
    finally:
        libX11.XCloseDisplay(dpy)


def collect_env_metadata() -> dict[str, object]:
    meta: dict[str, object] = {
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    }
    try:
        meta["git_commit"] = (
            subprocess.check_output(["git", "rev-parse", "--short", "HEAD"], cwd=REPO_ROOT, text=True).strip()
        )
    except Exception:
        meta["git_commit"] = "unknown"
    try:
        fc_out = subprocess.check_output(["fc-list"], text=True, stderr=subprocess.DEVNULL)
        meta["system_font_count"] = len(fc_out.splitlines())
    except Exception:
        meta["system_font_count"] = None
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("model name"):
                meta["cpu"] = line.split(":", 1)[1].strip()
                break
    except OSError:
        pass
    return meta


def find_bench_binary(cargo: str) -> Path:
    proc = subprocess.run(
        [cargo, "bench", "--bench", "startup", "--no-run", "--message-format=json"],
        cwd=REPO_ROOT,
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    )
    for line in proc.stdout.splitlines():
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if (
            msg.get("reason") == "compiler-artifact"
            and msg.get("target", {}).get("name") == "startup"
            and "bench" in msg.get("target", {}).get("kind", [])
            and msg.get("executable")
        ):
            return Path(msg["executable"])
    raise FileNotFoundError("Could not locate compiled `startup` benchmark binary from cargo JSON output")


def format_report(
    benchmarks: dict[str, dict[str, float]],
    baseline: dict[str, dict[str, float]] | None = None,
) -> str:
    lines: list[str] = []
    if baseline:
        lines.append(
            f"{'Benchmark':<34} {'p50':>10} {'base p50':>10} {'delta':>10} {'speedup':>9} {'p95':>10}"
        )
        lines.append("-" * 88)
    else:
        lines.append(
            f"{'Benchmark':<34} {'min':>9} {'p50':>9} {'mean':>9} {'p95':>9} {'max':>9} {'unit':>5}"
        )
        lines.append("-" * 90)

    for name, stats in benchmarks.items():
        unit = "KB" if name.endswith("_kb") else "ms"
        if baseline and name in baseline:
            base = baseline[name]
            cur_p50 = stats["p50_ms"]
            base_p50 = base["p50_ms"]
            delta = cur_p50 - base_p50
            speedup = (base_p50 / cur_p50) if cur_p50 > 0 else float("inf")
            lines.append(
                f"{name:<34} {cur_p50:>8.2f}{unit} {base_p50:>8.2f}{unit} {delta:>+8.2f}{unit} {speedup:>8.2f}x {stats['p95_ms']:>8.2f}{unit}"
            )
        elif baseline:
            lines.append(
                f"{name:<34} {stats['p50_ms']:>8.2f}{unit} {'n/a':>10} {'n/a':>10} {'n/a':>9} {stats['p95_ms']:>8.2f}{unit}"
            )
        else:
            lines.append(
                f"{name:<34} {stats['min_ms']:>9.3f} {stats['p50_ms']:>9.3f} {stats['mean_ms']:>9.3f} "
                f"{stats['p95_ms']:>9.3f} {stats['max_ms']:>9.3f} {unit:>5}"
            )
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Run standardized startup benchmarks for dwm-rust.")
    parser.add_argument("--iters", type=int, default=15, help="Measured iterations per benchmark (default: 15)")
    parser.add_argument("--warmup", type=int, default=3, help="Warmup iterations per benchmark (default: 3)")
    parser.add_argument("--no-build", action="store_true", help="Skip building release dwm binary")
    parser.add_argument("--display", default="", help="Use an existing X11 display instead of spawning headless server")
    parser.add_argument("--save", default="", help="Save JSON benchmark report to path")
    parser.add_argument("--compare", default="", help="Compare against a saved baseline JSON report")
    args = parser.parse_args()

    cargo = resolve_cargo()
    if not args.no_build:
        subprocess.run([cargo, "build", "--release", "--bin", "dwm"], check=True, cwd=REPO_ROOT)
    bench_bin = find_bench_binary(cargo)
    dwm_bin = REPO_ROOT / "target" / "release" / "dwm"
    if not dwm_bin.exists():
        print(f"Error: {dwm_bin} does not exist.", file=sys.stderr)
        return 1

    procs: list[subprocess.Popen] = []
    with tempfile.TemporaryDirectory(prefix="dwm_bench_") as tmp:
        tmp_path = Path(tmp)
        xdg_rt = tmp_path / "xdg_rt"
        xdg_rt.mkdir(mode=0o700)

        try:
            if args.display:
                display = args.display
            else:
                display = pick_free_display(121, 150)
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
                    sway_proc = subprocess.Popen(
                        [sway_bin, "-c", str(sway_conf)],
                        env=sway_env,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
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
                        time.sleep(0.03)
                    if not wl_sock:
                        raise TimeoutError("Timed out waiting for headless sway Wayland socket")

                    xw_env = os.environ.copy()
                    xw_env["XDG_RUNTIME_DIR"] = str(xdg_rt)
                    xw_env["WAYLAND_DISPLAY"] = wl_sock
                    xw_proc = subprocess.Popen(
                        [xw_bin, display, "-ac", "-noreset"],
                        env=xw_env,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )
                    procs.append(xw_proc)
                elif xvfb_bin:
                    xvfb_proc = subprocess.Popen(
                        [xvfb_bin, display, "-screen", "0", "1920x1080x24", "-ac"],
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )
                    procs.append(xvfb_proc)
                else:
                    raise RuntimeError("Need either (sway + Xwayland) or Xvfb installed")

                wait_for_x11_display(display, timeout=5.0)

            # 1. End-to-end cold-process startup benchmarks
            all_benchmarks = run_e2e_startup_benchmark(
                dwm_bin, display, args.warmup, args.iters
            )

            # 2. In-process Rust stage benchmarks against the same X11 display
            bench_env = os.environ.copy()
            bench_env["DISPLAY"] = display
            stage_out = subprocess.check_output(
                [
                    str(bench_bin),
                    "--warmup",
                    str(args.warmup),
                    "--iters",
                    str(args.iters),
                    "--json",
                ],
                env=bench_env,
                text=True,
            )
            stage_data = json.loads(stage_out)
            all_benchmarks.update(stage_data["benchmarks"])

            report = {
                "meta": collect_env_metadata(),
                "config": {"warmup": args.warmup, "iters": args.iters, "display": display},
                "benchmarks": all_benchmarks,
            }

            baseline_benchmarks = None
            if args.compare:
                base_data = json.loads(Path(args.compare).read_text(encoding="utf-8"))
                baseline_benchmarks = base_data.get("benchmarks", base_data)

            meta = report["meta"]
            print(
                f"dwm startup benchmarks (git={meta.get('git_commit')}, "
                f"fonts={meta.get('system_font_count')}, warmup={args.warmup}, iters={args.iters})"
            )
            print()
            print(format_report(all_benchmarks, baseline_benchmarks))

            if args.save:
                save_path = Path(args.save)
                save_path.parent.mkdir(parents=True, exist_ok=True)
                save_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
                print(f"\nSaved report to {save_path}")

            return 0
        finally:
            terminate_procs(list(reversed(procs)))


if __name__ == "__main__":
    raise SystemExit(main())
