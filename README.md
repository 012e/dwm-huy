# dwm-huy

Rust workspace containing `dwm` (X11 dynamic window manager) and `dmenu` (cross-platform dynamic menu for Linux X11 and Windows).

## Install `dmenu`

### Linux / Unix

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/012e/dwm-huy/releases/latest/download/dmenu-installer.sh | sh
```

### Windows (PowerShell)

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/012e/dwm-huy/releases/latest/download/dmenu-installer.ps1 | iex"
```

Installs `dmenu`, enables login auto-start, and starts the background bare-`Win` launcher automatically (`Win+<key>` shortcuts continue to work normally).

## Build from source

```sh
cargo build --release        # build dwm, dmenu, stest, capture-menu, ocr-select, and tpop
cargo test --workspace       # run workspace tests
python3 scripts/install.py   # build & install binaries, helper scripts (bin/), and man pages (Linux)
```

## License

GPL-3.0-only (see [LICENSE](LICENSE); original suckless `dwm` license preserved in [LICENSE-MIT](LICENSE-MIT)).
