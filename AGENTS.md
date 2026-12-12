# AGENTS.md

Guidelines for coding agents working in `dwm-huy`.

## Overview

`dwm-huy` is a Rust workspace containing an idiomatic Rust port of `dwm` (X11 dynamic window manager), a cross-platform `dmenu` (Linux X11 and Windows Win32), and companion desktop utilities.

### Workspace Layout

- `.` (`dwm`, edition 2024): X11 dynamic window manager (`src/main.rs`, `src/lib.rs`) plus `transient` test binary (`src/bin/transient.rs`).
- `bin/`: Companion binary crates and helper shell scripts installed alongside `dwm`:
  - `bin/dmenu` (edition 2021): Cross-platform dynamic menu (`src/core`, `src/platform`, `src/render`), shell wrappers (`bin/dmenu/sh/dmenu_path`, `bin/dmenu/sh/dmenu_run`), and man pages (`bin/dmenu/man/`). Only crate published via `cargo-dist` (`dist-workspace.toml`).
  - `bin/dmenu/stest` (`stest`, edition 2021): File filter utility used by `dmenu_path`.
  - `bin/capture-menu` (edition 2024): X11 screenshot/capture overlay with arrow annotation, OCR, and QR scanning; depends on root `dwm` crate.
  - `bin/ocr-select` (edition 2024): X11 fullscreen OCR overlay with interactive text selection; depends on root `dwm` crate.
  - `bin/tpop` (edition 2021): Per-window persistent tmux popup session manager.
  - Helper shell scripts: `bin/brightness`, `bin/ghosttmux`, `bin/remapkey`, `bin/volume`.
- `autostart/`: Autostart assets (wallpapers, sounds, `play-sound-on-connect.py`); symlinked to `~/.local/share/dwm` on install.
- `scripts/`: Python automation for e2e tests (`e2e.py`), benchmarks (`bench_startup.py`), nested X11 sessions (`spawn.py`), installation (`install.py`), and release patching.
- `patches/`: Historical reference patches from the original C `dwm` setup (not actively applied).

## Common Commands

Task automation uses `just` (see `justfile`):

```sh
just                    # Build all release binaries (dwm, dmenu, stest, capture-menu, ocr-select, tpop)
just <bin>              # Build a single release binary (dwm, dmenu, stest, capture-menu, ocr-select, tpop, transient)
just test               # Run cargo test --workspace
just e2e                # Run headless X11 end-to-end test suite (scripts/e2e.py)
just bench              # Run startup benchmarks (scripts/bench_startup.py)
just spawn              # Launch a nested X11 session for manual testing (scripts/spawn.py)
just clean              # cargo clean + remove stray binaries
just install            # Build and install binaries, helper scripts, man pages, and autostart symlink
just uninstall          # Remove installed binaries, scripts, man pages, and autostart symlink
```

- `just install` / `just uninstall` respect `PREFIX`, `MANPREFIX`, `DESTDIR`, `VERSION`, `DMENU_VERSION`, `CARGO`, and `SUDO_USER` (via env vars or `just VAR=val <recipe>`).
- `python3 scripts/install.py` provides an equivalent Python installer with `--dry-run`, `--no-build`, and automatic `sudo` escalation.

## Architecture & Conventions

- **No `unsafe` in Rust 2024 & `tpop` crates**: `dwm`, `capture-menu`, `ocr-select`, and `tpop` set `unsafe_code = "forbid"`. Keep them 100% safe Rust. (`dmenu` uses FFI for X11/Win32 platform bindings.)
- **`dwm` testability**: Keep window-manager logic decoupled from raw X11 calls via `src/x11/mod.rs` (`X11Backend` trait). Implement pure helpers in `src/pure.rs` and test WM state transitions against `MockBackend` (`src/x11/mock.rs`) in `tests/`.
- **Cross-platform `dmenu`**: `dmenu` targets both Linux (`x11`) and Windows (`windows-sys`) and is built on both platforms in CI (`.github/workflows/release.yml`). Gate OS-specific code behind `#[cfg(unix)]` / `#[cfg(windows)]`.
- **Keep installers in sync**: Whenever adding, renaming, or removing an installed binary, helper script in `bin/`, or man page, update **both** `justfile` (`all`, `install`, `uninstall`) and `scripts/install.py` (and `Cargo.toml` workspace members if adding a crate).
- **Formatting**: Follow standard `rustfmt` (`bin/tpop/rustfmt.toml` applies inside `bin/tpop/`) and `.editorconfig` (`justfile` uses 4-space indentation; validate with `just --fmt --unstable --check`).

## Verification

- Run `just test` after Rust changes.
- For changes to `dwm` window management, keybindings, bar, or X11 handling, also run `just e2e` when headless X11 (`Xvfb`) is available.
- For changes to install/uninstall logic, verify against a temporary staging directory (`just DESTDIR="$(mktemp -d)" install` and `uninstall`) instead of modifying `/usr/local` or `~/.local/share/dwm`.
