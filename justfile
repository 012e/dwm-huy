# dwm + dmenu - dynamic window manager and dynamic menu (Rust workspace)
# See LICENSE file for copyright and license details.

VERSION := env("VERSION", "")
DMENU_VERSION := env("DMENU_VERSION", "")
PREFIX := env("PREFIX", "/usr/local")
MANPREFIX := env("MANPREFIX", PREFIX + "/share/man")
DESTDIR := env("DESTDIR", "")

sudo_user := env("SUDO_USER", "")
user_home := if sudo_user != "" { shell("getent passwd \"$1\" | cut -d: -f6", sudo_user) } else { env("HOME") }
CARGO := env("CARGO", shell("command -v cargo 2>/dev/null || printf '%s/.cargo/bin/cargo' \"$1\"", user_home))
run_cargo := if sudo_user != "" { "sudo -u " + quote(sudo_user) + " env HOME=" + quote(user_home) + " PATH=" + quote(user_home + "/.cargo/bin") + ":\"$PATH\" " + quote(CARGO) } else { quote(CARGO) }

# Build all release binaries
all:
    {{ run_cargo }} build --release --bin dwm --bin dmenu --bin stest --bin capture-menu --bin ocr-select --bin tpop

# Build dwm release binary
dwm:
    {{ run_cargo }} build --release --bin dwm

# Build dmenu release binary
dmenu:
    {{ run_cargo }} build --release --bin dmenu

# Build stest release binary
stest:
    {{ run_cargo }} build --release --bin stest

# Build capture-menu release binary
capture-menu:
    {{ run_cargo }} build --release --bin capture-menu

# Build ocr-select release binary
ocr-select:
    {{ run_cargo }} build --release --bin ocr-select

# Build tpop release binary
tpop:
    {{ run_cargo }} build --release --bin tpop

# Build transient release binary
transient:
    {{ run_cargo }} build --release --bin transient

# Run workspace tests
test:
    {{ run_cargo }} test --workspace

# Run end-to-end tests
e2e:
    python3 scripts/e2e.py

# Run startup benchmarks
bench:
    python3 scripts/bench_startup.py

# Run spawn helper script
spawn:
    python3 scripts/spawn.py

# Remove build artifacts
clean:
    {{ run_cargo }} clean
    rm -f dwm transient

# Build and install binaries, scripts, man pages, and autostart symlink
install: all
    CARGO={{ quote(CARGO) }} VERSION={{ quote(VERSION) }} DMENU_VERSION={{ quote(DMENU_VERSION) }} python3 scripts/install.py \
        --no-build \
        --prefix {{ quote(PREFIX) }} \
        --manprefix {{ quote(MANPREFIX) }} \
        --destdir {{ quote(DESTDIR) }}

# Uninstall binaries, scripts, man pages, and autostart symlink
uninstall:
    python3 scripts/install.py \
        --uninstall \
        --prefix {{ quote(PREFIX) }} \
        --manprefix {{ quote(MANPREFIX) }} \
        --destdir {{ quote(DESTDIR) }}
