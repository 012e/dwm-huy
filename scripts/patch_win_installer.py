#!/usr/bin/env python3
"""Patch cargo-dist's generated dmenu-installer.ps1 to:
1. Stop any running dmenu daemon before overwriting dmenu.exe (avoids Windows file locks).
2. Register dmenu.exe in HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run for login startup.
3. Launch the windowless Win-key daemon immediately after installation.
"""

from pathlib import Path
import sys


TARGET = 'try {\n  Install-Binary "$Args"\n} catch {'

REPLACEMENT = '''try {
  if (-not $Help) {
    $running = Get-Process -Name dmenu -ErrorAction SilentlyContinue
    if ($running) {
      $running | Stop-Process -Force -ErrorAction SilentlyContinue
      $running | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
    }
  }
  Install-Binary "$Args"
  if (-not $Help) {
    $dmenu_bin = if ($env:DMENU_INSTALL_DIR) {
      Join-Path $env:DMENU_INSTALL_DIR "bin\\dmenu.exe"
    } elseif ($env:CARGO_DIST_FORCE_INSTALL_DIR) {
      Join-Path $env:CARGO_DIST_FORCE_INSTALL_DIR "bin\\dmenu.exe"
    } elseif ($env:DMENU_UNMANAGED_INSTALL) {
      Join-Path $env:DMENU_UNMANAGED_INSTALL "dmenu.exe"
    } elseif ($env:CARGO_HOME) {
      Join-Path $env:CARGO_HOME "bin\\dmenu.exe"
    } else {
      Join-Path $HOME ".cargo\\bin\\dmenu.exe"
    }
    if (Test-Path $dmenu_bin) {
      $run_key = "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run"
      New-Item -Path $run_key -Force | Out-Null
      Set-ItemProperty -Path $run_key -Name "dmenu" -Value "`"$dmenu_bin`""
      Start-Process -FilePath $dmenu_bin
      Write-Information "registered dmenu for Windows login startup and started Win-key daemon"
    }
  }
} catch {'''


def patch_installer(path: Path) -> None:
    raw = path.read_bytes()
    eol = "\r\n" if b"\r\n" in raw else "\n"
    text = raw.decode("utf-8").replace("\r\n", "\n")

    count = text.count(TARGET)
    if count != 1:
        raise SystemExit(
            f"Expected exactly 1 occurrence of Install-Binary handler in {path}, found {count}"
        )

    patched = text.replace(TARGET, REPLACEMENT, 1)
    if eol == "\r\n":
        patched = patched.replace("\n", "\r\n")
    path.write_bytes(patched.encode("utf-8"))


def main() -> int:
    installer = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("target/distrib/dmenu-installer.ps1")
    patch_installer(installer)
    print(f"Patched {installer} with Windows auto-start and Win-key daemon launch")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
