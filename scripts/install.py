#!/usr/bin/env python3
import argparse
import os
from pathlib import Path
import pwd
import subprocess
import sys
import tempfile

from _x11_util import REPO_ROOT, read_cargo_version, resolve_cargo


def resolve_user_home() -> Path:
    sudo_user = os.environ.get("SUDO_USER")
    if sudo_user:
        return Path(pwd.getpwnam(sudo_user).pw_dir)
    return Path.home()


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


def run_cmd(
    cmd: list[str],
    dry_run: bool,
    cwd: Path | None = None,
    env: dict[str, str] | None = None,
) -> None:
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


def install_manpages(
    man_specs: list[tuple[Path, str, str]],
    man_dir: Path,
    dry_run: bool,
) -> None:
    for src, _, _ in man_specs:
        if not src.exists():
            raise FileNotFoundError(f"Declared man page not found: {src}")

    sudo_prefix = ["sudo"] if needs_sudo(man_dir) else []
    with tempfile.TemporaryDirectory(prefix="dwm_man_") as tmp:
        tmp_dir = Path(tmp)
        staged: list[str] = []
        for src, dst_name, version in man_specs:
            rendered = src.read_text(encoding="utf-8").replace("VERSION", version)
            staged_path = tmp_dir / dst_name
            staged_path.write_text(rendered, encoding="utf-8")
            staged.append(str(staged_path))

        run_cmd(sudo_prefix + ["install", "-d", str(man_dir)], dry_run=dry_run)
        run_cmd(sudo_prefix + ["install", "-m644", *staged, f"{man_dir}/"], dry_run=dry_run)


def main() -> int:
    default_version = os.environ.get("VERSION") or read_cargo_version(REPO_ROOT / "Cargo.toml")
    default_dmenu_version = os.environ.get("DMENU_VERSION") or read_cargo_version(
        REPO_ROOT / "bin" / "dmenu" / "Cargo.toml"
    )
    default_prefix = os.environ.get("PREFIX") or "/usr/local"
    default_manprefix = os.environ.get("MANPREFIX") or ""
    default_destdir = os.environ.get("DESTDIR") or ""

    parser = argparse.ArgumentParser(description="Build and install or uninstall dwm and dmenu.")
    parser.add_argument(
        "--prefix",
        default=default_prefix,
        help="Installation prefix (default: $PREFIX or /usr/local)",
    )
    parser.add_argument(
        "--manprefix",
        default=default_manprefix,
        help="Man page prefix (default: $MANPREFIX or <prefix>/share/man)",
    )
    parser.add_argument(
        "--destdir",
        default=default_destdir,
        help="Staging root directory (default: $DESTDIR or empty)",
    )
    parser.add_argument(
        "--version",
        default=default_version,
        help="Version string substituted into dwm.1 (default: Cargo.toml)",
    )
    parser.add_argument(
        "--dmenu-version",
        default=default_dmenu_version,
        help="Version string substituted into dmenu.1 and stest.1 (default: bin/dmenu/Cargo.toml)",
    )
    parser.add_argument("--no-build", action="store_true", help="Skip running `cargo build --release`")
    parser.add_argument("--dry-run", action="store_true", help="Print actions without modifying files")
    parser.add_argument(
        "--uninstall",
        action="store_true",
        help="Uninstall dwm, dmenu, stest, man pages, and autostart symlink",
    )
    args = parser.parse_args()

    user_home = resolve_user_home()
    prefix = Path(args.prefix)
    manprefix = Path(args.manprefix) if args.manprefix else (prefix / "share" / "man")
    if args.destdir:
        destdir = Path(args.destdir)
        bin_dir = destdir / str(prefix).lstrip("/") / "bin"
        man_dir = destdir / str(manprefix).lstrip("/") / "man1"
    else:
        bin_dir = prefix / "bin"
        man_dir = manprefix / "man1"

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
        REPO_ROOT / "target" / "release" / "dwm",
        REPO_ROOT / "target" / "release" / "dmenu",
        REPO_ROOT / "target" / "release" / "stest",
        REPO_ROOT / "target" / "release" / "capture-menu",
        REPO_ROOT / "target" / "release" / "ocr-select",
        REPO_ROOT / "target" / "release" / "tpop",
        REPO_ROOT / "bin" / "dmenu" / "sh" / "dmenu_path",
        REPO_ROOT / "bin" / "dmenu" / "sh" / "dmenu_run",
        REPO_ROOT / "bin" / "ghosttmux",
        REPO_ROOT / "bin" / "remapkey",
        REPO_ROOT / "bin" / "volume",
        REPO_ROOT / "bin" / "brightness",
    ]

    for src in install_sources:
        if not args.dry_run and not src.exists():
            print(f"Error: expected artifact not found at {src}", file=sys.stderr)
            return 1

    man_specs = [
        (REPO_ROOT / "dwm.1", "dwm.1", args.version),
        (REPO_ROOT / "bin" / "dmenu" / "man" / "dmenu.1", "dmenu.1", args.dmenu_version),
        (REPO_ROOT / "bin" / "dmenu" / "man" / "stest.1", "stest.1", args.dmenu_version),
    ]

    if not args.destdir and autostart_target.exists():
        if autostart_link.exists() and not autostart_link.is_symlink():
            kind = "directory" if autostart_link.is_dir() else "file"
            print(
                f"Error: {autostart_link} already exists as a real {kind} (not a symlink). "
                "Move or remove it before installing.",
                file=sys.stderr,
            )
            return 1

    sudo_bin = ["sudo"] if needs_sudo(bin_dir) else []
    run_cmd(sudo_bin + ["install", "-d", str(bin_dir)], dry_run=args.dry_run)
    run_cmd(
        sudo_bin + ["install", "-m755", *[str(src) for src in install_sources], f"{bin_dir}/"],
        dry_run=args.dry_run,
    )

    try:
        install_manpages(man_specs, man_dir, args.dry_run)
    except FileNotFoundError as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 1

    if not args.destdir and autostart_target.exists():
        share_dir = autostart_link.parent
        as_user = ["sudo", "-u", sudo_user] if (sudo_user and os.geteuid() == 0) else []
        run_cmd(as_user + ["mkdir", "-p", str(share_dir)], dry_run=args.dry_run)
        if autostart_link.is_symlink():
            run_cmd(as_user + ["rm", "-f", str(autostart_link)], dry_run=args.dry_run)
        run_cmd(as_user + ["ln", "-s", str(autostart_target), str(autostart_link)], dry_run=args.dry_run)

    print(f"Installed {', '.join(bin_names)} to {bin_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
