# dwm + dmenu - dynamic window manager and dynamic menu (Rust workspace)
# See LICENSE file for copyright and license details.

VERSION := env("VERSION", "6.8")
DMENU_VERSION := env("DMENU_VERSION", "5.5.3")
PREFIX := env("PREFIX", "/usr/local")
MANPREFIX := env("MANPREFIX", PREFIX + "/share/man")
DESTDIR := env("DESTDIR", "")

sudo_user := env("SUDO_USER", "")
user_home := if sudo_user != "" { shell("getent passwd \"$1\" | cut -d: -f6", sudo_user) } else { env("HOME") }
CARGO := env("CARGO", shell("command -v cargo 2>/dev/null || printf '%s/.cargo/bin/cargo' \"$1\"", user_home))
run_cargo := if sudo_user != "" { "sudo -u " + quote(sudo_user) + " env HOME=" + quote(user_home) + " PATH=" + quote(user_home + "/.cargo/bin") + ":\"$PATH\" " + quote(CARGO) } else { quote(CARGO) }
as_user := if sudo_user != "" { "sudo -u " + quote(sudo_user) + " " } else { "" }

bin_dir := DESTDIR + PREFIX + "/bin"
man_dir := DESTDIR + MANPREFIX + "/man1"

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
    mkdir -p {{ quote(bin_dir) }}
    install -m755 \
        target/release/dwm \
        target/release/dmenu \
        target/release/stest \
        target/release/capture-menu \
        target/release/ocr-select \
        target/release/tpop \
        bin/dmenu/sh/dmenu_path \
        bin/dmenu/sh/dmenu_run \
        bin/ghosttmux \
        bin/remapkey \
        bin/volume \
        bin/brightness \
        {{ quote(bin_dir) }}/
    mkdir -p {{ quote(man_dir) }}
    sed "s/VERSION/{{ VERSION }}/g" < dwm.1 > {{ quote(man_dir + "/dwm.1") }}
    sed "s/VERSION/{{ DMENU_VERSION }}/g" < bin/dmenu/man/dmenu.1 > {{ quote(man_dir + "/dmenu.1") }}
    sed "s/VERSION/{{ DMENU_VERSION }}/g" < bin/dmenu/man/stest.1 > {{ quote(man_dir + "/stest.1") }}
    chmod 644 \
        {{ quote(man_dir + "/dwm.1") }} \
        {{ quote(man_dir + "/dmenu.1") }} \
        {{ quote(man_dir + "/stest.1") }}
    if [ -z {{ quote(DESTDIR) }} ]; then \
        {{ as_user }}mkdir -p {{ quote(user_home + "/.local/share") }} && \
        {{ as_user }}rm -f {{ quote(user_home + "/.local/share/dwm") }} && \
        {{ as_user }}ln -s {{ quote(justfile_directory() + "/autostart") }} {{ quote(user_home + "/.local/share/dwm") }}; \
    fi

# Uninstall binaries, scripts, man pages, and autostart symlink
uninstall:
    rm -f \
        {{ quote(bin_dir + "/dwm") }} \
        {{ quote(bin_dir + "/dmenu") }} \
        {{ quote(bin_dir + "/stest") }} \
        {{ quote(bin_dir + "/capture-menu") }} \
        {{ quote(bin_dir + "/ocr-select") }} \
        {{ quote(bin_dir + "/tpop") }} \
        {{ quote(bin_dir + "/dmenu_path") }} \
        {{ quote(bin_dir + "/dmenu_run") }} \
        {{ quote(bin_dir + "/ghosttmux") }} \
        {{ quote(bin_dir + "/remapkey") }} \
        {{ quote(bin_dir + "/volume") }} \
        {{ quote(bin_dir + "/brightness") }} \
        {{ quote(man_dir + "/dwm.1") }} \
        {{ quote(man_dir + "/dmenu.1") }} \
        {{ quote(man_dir + "/stest.1") }}
    if [ -z {{ quote(DESTDIR) }} ] && [ -L {{ quote(user_home + "/.local/share/dwm") }} ]; then \
        {{ as_user }}rm -f {{ quote(user_home + "/.local/share/dwm") }}; \
    fi
