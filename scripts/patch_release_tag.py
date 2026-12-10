#!/usr/bin/env python3
"""Rewrite cargo-dist generated installers and dist-manifest.json to use a custom
GitHub release tag (e.g. `nightly`) while keeping cargo-dist's internal SemVer tag
during build/host steps.
"""

import argparse
import json
from pathlib import Path


def replace_exact(text: str, old: str, new: str, *, path: Path, expected: int | None = None) -> str:
    count = text.count(old)
    if expected is not None:
        if count != expected:
            raise SystemExit(
                f"Expected exactly {expected} occurrence(s) of {old!r} in {path}, found {count}"
            )
    elif count < 1:
        raise SystemExit(f"Expected at least 1 occurrence of {old!r} in {path}, found 0")
    return text.replace(old, new)


def patch_text_file(path: Path, replacements: list[tuple[str, str, int | None]]) -> None:
    raw = path.read_bytes()
    eol = "\r\n" if b"\r\n" in raw else "\n"
    text = raw.decode("utf-8").replace("\r\n", "\n")

    for old, new, expected in replacements:
        text = replace_exact(text, old, new, path=path, expected=expected)

    if eol == "\r\n":
        text = text.replace("\n", "\r\n")
    path.write_bytes(text.encode("utf-8"))


def patch_shell_installer(path: Path, dist_tag: str, release_tag: str, app_version: str) -> None:
    patch_text_file(
        path,
        [
            (f"/releases/download/{dist_tag}", f"/releases/download/{release_tag}", None),
            (f'APP_VERSION="{app_version}"', f'APP_VERSION="{release_tag}"', 1),
            (f"The installer for dmenu {app_version}", f"The installer for dmenu {release_tag}", 1),
        ],
    )
    print(f"Patched {path} to use release tag '{release_tag}'")


def patch_ps1_installer(path: Path, dist_tag: str, release_tag: str, app_version: str) -> None:
    patch_text_file(
        path,
        [
            (f"/releases/download/{dist_tag}", f"/releases/download/{release_tag}", None),
            (f"$app_version = '{app_version}'", f"$app_version = '{release_tag}'", 1),
            (f"The installer for dmenu {app_version}", f"The installer for dmenu {release_tag}", 1),
        ],
    )
    print(f"Patched {path} to use release tag '{release_tag}'")


def patch_manifest(path: Path, dist_tag: str, release_tag: str, app_version: str) -> None:
    data = json.loads(path.read_text(encoding="utf-8"))
    old_dl = f"/releases/download/{dist_tag}"
    new_dl = f"/releases/download/{release_tag}"

    data["announcement_tag"] = release_tag
    data["announcement_title"] = release_tag

    body = data.get("announcement_github_body")
    if isinstance(body, str):
        body = body.replace(old_dl, new_dl)
        body = body.replace(f"## Install dmenu {app_version}", f"## Install dmenu {release_tag}")
        body = body.replace(f"## Download dmenu {app_version}", f"## Download dmenu {release_tag}")
        data["announcement_github_body"] = body

    for rel in data.get("releases", []):
        gh = rel.get("hosting", {}).get("github", {})
        if isinstance(gh.get("artifact_download_path"), str):
            gh["artifact_download_path"] = gh["artifact_download_path"].replace(old_dl, new_dl)

    for art in data.get("artifacts", {}).values():
        if isinstance(art.get("install_hint"), str):
            art["install_hint"] = art["install_hint"].replace(old_dl, new_dl)

    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    print(f"Patched {path} to use release tag '{release_tag}'")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Rewrite cargo-dist installers and manifest for a custom release tag."
    )
    parser.add_argument("--dist-tag", required=True, help="SemVer tag passed to cargo-dist")
    parser.add_argument("--release-tag", required=True, help="Target GitHub release tag (e.g. nightly)")
    parser.add_argument("--app-version", required=True, help="Package version from Cargo.toml")
    parser.add_argument("--sh", type=Path, help="Path to dmenu-installer.sh")
    parser.add_argument("--ps1", type=Path, help="Path to dmenu-installer.ps1")
    parser.add_argument("--manifest", type=Path, help="Path to dist-manifest.json")
    args = parser.parse_args()

    if not args.release_tag or args.dist_tag == args.release_tag:
        return 0

    if args.sh:
        patch_shell_installer(args.sh, args.dist_tag, args.release_tag, args.app_version)
    if args.ps1:
        patch_ps1_installer(args.ps1, args.dist_tag, args.release_tag, args.app_version)
    if args.manifest:
        patch_manifest(args.manifest, args.dist_tag, args.release_tag, args.app_version)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
