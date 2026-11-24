#!/usr/bin/env python3
import argparse
import os
from pathlib import Path
import pwd
import shutil
import subprocess
import sys
import tempfile


REPO_ROOT = Path(__file__).resolve().parent.parent


def resolve_user_home() -> Path:
    sudo_user = os.environ.get("SUDO_USER")
    if sudo_user:
        return Path(pwd.getpwnam(sudo_user).pw_dir)
    return Path.home()


def resolve_cargo(user_home: Path) -> str:
    env_cargo = os.environ.get("CARGO")
    if env_cargo:
        return env_cargo
    found = shutil.which("cargo")
    if found:
        return found
    candidate = user_home / ".cargo" / "bin" / "cargo"
    if candidate.exists():
        return str(candidate)
    raise FileNotFoundError(
        f"Could not find 'cargo' on PATH or at {candidate}. Install Rust/cargo or set CARGO."
    )


def needs_sudo(target: Path) -> bool:
    if os.geteuid() == 0:
        return False
    cur = target
    while not cur.exists():
        parent = cur.parent
        if parent == cur:
            break
        cur = parent
    return not os.access(cur, os.W_OK)


def run_cmd(cmd: list[str], dry_run: bool, cwd: Path | None = None, env: dict[str, str] | None = None) -> None:
    print("+", " ".join(cmd))
    if not dry_run:
        subprocess.run(cmd, check=True, cwd=cwd, env=env)


def build_dwm(user_home: Path, dry_run: bool) -> None:
    cargo = resolve_cargo(user_home)
    sudo_user = os.environ.get("SUDO_USER")
    if sudo_user and os.geteuid() == 0:
        cargo_bin = str(user_home / ".cargo" / "bin")
        cur_path = os.environ.get("PATH", "")
        new_path = f"{cargo_bin}:{cur_path}" if cargo_bin not in cur_path.split(":") else cur_path
        cmd = [
            "sudo",
            "-u",
            sudo_user,
            "env",
            f"HOME={user_home}",
            f"PATH={new_path}",
            cargo,
            "build",
            "--release",
            "--bin",
            "dwm",
            "--bin",
            "dwmbar",
        ]
    else:
        cmd = [cargo, "build", "--release", "--bin", "dwm", "--bin", "dwmbar"]
    run_cmd(cmd, dry_run=dry_run, cwd=REPO_ROOT)


def main() -> int:
    parser = argparse.ArgumentParser(description="Build and install or uninstall dwm-rust.")
    parser.add_argument("--prefix", default="/usr/local", help="Installation prefix (default: /usr/local)")
    parser.add_argument("--destdir", default="", help="Staging root directory (default: empty)")
    parser.add_argument("--version", default="6.8", help="Version string substituted into dwm.1")
    parser.add_argument("--no-build", action="store_true", help="Skip running `cargo build --release --bin dwm`")
    parser.add_argument("--dry-run", action="store_true", help="Print actions without modifying files")
    parser.add_argument("--uninstall", action="store_true", help="Uninstall dwm, man page, and autostart symlink")
    args = parser.parse_args()

    user_home = resolve_user_home()
    prefix = Path(args.prefix)
    if args.destdir:
        root = Path(args.destdir) / str(prefix).lstrip("/")
    else:
        root = prefix

    bin_dir = root / "bin"
    bin_path = bin_dir / "dwm"
    bar_bin_path = bin_dir / "dwmbar"
    man_dir = root / "share" / "man" / "man1"
    man_path = man_dir / "dwm.1"
    autostart_link = user_home / ".local" / "share" / "dwm"
    autostart_target = REPO_ROOT / "autostart"
    sudo_user = os.environ.get("SUDO_USER")

    if args.uninstall:
        rm_bin = (["sudo"] if needs_sudo(bin_dir) else []) + ["rm", "-f", str(bin_path), str(bar_bin_path)]
        rm_man = (["sudo"] if needs_sudo(man_dir) else []) + ["rm", "-f", str(man_path)]
        run_cmd(rm_bin, dry_run=args.dry_run)
        run_cmd(rm_man, dry_run=args.dry_run)
        if not args.destdir and autostart_link.is_symlink():
            if sudo_user and os.geteuid() == 0:
                run_cmd(["sudo", "-u", sudo_user, "rm", "-f", str(autostart_link)], dry_run=args.dry_run)
            else:
                run_cmd(["rm", "-f", str(autostart_link)], dry_run=args.dry_run)
        print("Uninstall complete.")
        return 0

    if not args.no_build:
        build_dwm(user_home, dry_run=args.dry_run)

    built_bin = REPO_ROOT / "target" / "release" / "dwm"
    built_bar_bin = REPO_ROOT / "target" / "release" / "dwmbar"
    if not args.dry_run and not built_bin.exists():
        print(f"Error: built binary not found at {built_bin}", file=sys.stderr)
        return 1

    install_bin = (["sudo"] if needs_sudo(bin_dir) else []) + ["install", "-Dm755", str(built_bin), str(bin_path)]
    run_cmd(install_bin, dry_run=args.dry_run)
    if args.dry_run or built_bar_bin.exists():
        install_bar = (["sudo"] if needs_sudo(bin_dir) else []) + ["install", "-Dm755", str(built_bar_bin), str(bar_bin_path)]
        run_cmd(install_bar, dry_run=args.dry_run)

    man_src = REPO_ROOT / "dwm.1"
    if man_src.exists():
        rendered = man_src.read_text(encoding="utf-8").replace("VERSION", args.version)
        with tempfile.NamedTemporaryFile("w", suffix=".1", delete=False, encoding="utf-8") as tf:
            tf.write(rendered)
            tmp_man = Path(tf.name)
        try:
            install_man = (["sudo"] if needs_sudo(man_dir) else []) + [
                "install",
                "-Dm644",
                str(tmp_man),
                str(man_path),
            ]
            run_cmd(install_man, dry_run=args.dry_run)
        finally:
            tmp_man.unlink(missing_ok=True)

    if not args.destdir and autostart_target.exists():
        share_dir = autostart_link.parent
        as_user = ["sudo", "-u", sudo_user] if (sudo_user and os.geteuid() == 0) else []
        run_cmd(as_user + ["mkdir", "-p", str(share_dir)], dry_run=args.dry_run)
        run_cmd(as_user + ["rm", "-f", str(autostart_link)], dry_run=args.dry_run)
        run_cmd(as_user + ["ln", "-s", str(autostart_target), str(autostart_link)], dry_run=args.dry_run)

    print(f"Installed dwm to {bin_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
