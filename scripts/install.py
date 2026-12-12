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


def build_binaries(user_home: Path, dry_run: bool) -> None:
    cargo = resolve_cargo(user_home)
    sudo_user = os.environ.get("SUDO_USER")
    build_args = [
        "build",
        "--release",
        "--bin",
        "dwm",
        "--bin",
        "dmenu",
        "--bin",
        "stest",
        "--bin",
        "capture-menu",
        "--bin",
        "ocr-select",
        "--bin",
        "tpop",
    ]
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
            *build_args,
        ]
    else:
        cmd = [cargo, *build_args]
    run_cmd(cmd, dry_run=dry_run, cwd=REPO_ROOT)


def install_manpage(src: Path, dst: Path, version: str, man_dir: Path, dry_run: bool) -> None:
    if not src.exists():
        return
    rendered = src.read_text(encoding="utf-8").replace("VERSION", version)
    with tempfile.NamedTemporaryFile("w", suffix=".1", delete=False, encoding="utf-8") as tf:
        tf.write(rendered)
        tmp_man = Path(tf.name)
    try:
        install_man = (["sudo"] if needs_sudo(man_dir) else []) + [
            "install",
            "-Dm644",
            str(tmp_man),
            str(dst),
        ]
        run_cmd(install_man, dry_run=dry_run)
    finally:
        tmp_man.unlink(missing_ok=True)


def main() -> int:
    parser = argparse.ArgumentParser(description="Build and install or uninstall dwm and dmenu.")
    parser.add_argument("--prefix", default="/usr/local", help="Installation prefix (default: /usr/local)")
    parser.add_argument("--destdir", default="", help="Staging root directory (default: empty)")
    parser.add_argument("--version", default="6.8", help="Version string substituted into dwm.1")
    parser.add_argument("--dmenu-version", default="5.5.3", help="Version string substituted into dmenu.1 and stest.1")
    parser.add_argument("--no-build", action="store_true", help="Skip running `cargo build --release`")
    parser.add_argument("--dry-run", action="store_true", help="Print actions without modifying files")
    parser.add_argument("--uninstall", action="store_true", help="Uninstall dwm, dmenu, stest, man pages, and autostart symlink")
    args = parser.parse_args()

    user_home = resolve_user_home()
    prefix = Path(args.prefix)
    if args.destdir:
        root = Path(args.destdir) / str(prefix).lstrip("/")
    else:
        root = prefix

    bin_dir = root / "bin"
    man_dir = root / "share" / "man" / "man1"
    autostart_link = user_home / ".local" / "share" / "dwm"
    autostart_target = REPO_ROOT / "autostart"
    sudo_user = os.environ.get("SUDO_USER")

    bin_names = [
        "dwm",
        "dmenu",
        "stest",
        "capture-menu",
        "ocr-select",
        "tpop",
        "dmenu_path",
        "dmenu_run",
        "ghosttmux",
        "remapkey",
        "volume",
        "brightness",
    ]
    man_names = ["dwm.1", "dmenu.1", "stest.1"]

    if args.uninstall:
        rm_bins = (["sudo"] if needs_sudo(bin_dir) else []) + [
            "rm",
            "-f",
            *[str(bin_dir / name) for name in bin_names],
        ]
        rm_mans = (["sudo"] if needs_sudo(man_dir) else []) + [
            "rm",
            "-f",
            *[str(man_dir / name) for name in man_names],
        ]
        run_cmd(rm_bins, dry_run=args.dry_run)
        run_cmd(rm_mans, dry_run=args.dry_run)
        if not args.destdir and autostart_link.is_symlink():
            if sudo_user and os.geteuid() == 0:
                run_cmd(["sudo", "-u", sudo_user, "rm", "-f", str(autostart_link)], dry_run=args.dry_run)
            else:
                run_cmd(["rm", "-f", str(autostart_link)], dry_run=args.dry_run)
        print("Uninstall complete.")
        return 0

    if not args.no_build:
        build_binaries(user_home, dry_run=args.dry_run)

    install_sources = [
        (REPO_ROOT / "target" / "release" / "dwm", bin_dir / "dwm"),
        (REPO_ROOT / "target" / "release" / "dmenu", bin_dir / "dmenu"),
        (REPO_ROOT / "target" / "release" / "stest", bin_dir / "stest"),
        (REPO_ROOT / "target" / "release" / "capture-menu", bin_dir / "capture-menu"),
        (REPO_ROOT / "target" / "release" / "ocr-select", bin_dir / "ocr-select"),
        (REPO_ROOT / "target" / "release" / "tpop", bin_dir / "tpop"),
        (REPO_ROOT / "bin" / "dmenu" / "sh" / "dmenu_path", bin_dir / "dmenu_path"),
        (REPO_ROOT / "bin" / "dmenu" / "sh" / "dmenu_run", bin_dir / "dmenu_run"),
        (REPO_ROOT / "bin" / "ghosttmux", bin_dir / "ghosttmux"),
        (REPO_ROOT / "bin" / "remapkey", bin_dir / "remapkey"),
        (REPO_ROOT / "bin" / "volume", bin_dir / "volume"),
        (REPO_ROOT / "bin" / "brightness", bin_dir / "brightness"),
    ]

    for src, _ in install_sources:
        if not args.dry_run and not src.exists():
            print(f"Error: expected artifact not found at {src}", file=sys.stderr)
            return 1

    sudo_prefix = ["sudo"] if needs_sudo(bin_dir) else []
    for src, dst in install_sources:
        run_cmd(sudo_prefix + ["install", "-Dm755", str(src), str(dst)], dry_run=args.dry_run)

    install_manpage(REPO_ROOT / "dwm.1", man_dir / "dwm.1", args.version, man_dir, args.dry_run)
    install_manpage(REPO_ROOT / "bin" / "dmenu" / "man" / "dmenu.1", man_dir / "dmenu.1", args.dmenu_version, man_dir, args.dry_run)
    install_manpage(REPO_ROOT / "bin" / "dmenu" / "man" / "stest.1", man_dir / "stest.1", args.dmenu_version, man_dir, args.dry_run)

    if not args.destdir and autostart_target.exists():
        share_dir = autostart_link.parent
        as_user = ["sudo", "-u", sudo_user] if (sudo_user and os.geteuid() == 0) else []
        run_cmd(as_user + ["mkdir", "-p", str(share_dir)], dry_run=args.dry_run)
        run_cmd(as_user + ["rm", "-f", str(autostart_link)], dry_run=args.dry_run)
        run_cmd(as_user + ["ln", "-s", str(autostart_target), str(autostart_link)], dry_run=args.dry_run)

    print(f"Installed {', '.join(bin_names)} to {bin_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
