# dwm + dmenu - dynamic window manager and dynamic menu (Rust workspace)
# See LICENSE file for copyright and license details.

VERSION = 6.8
DMENU_VERSION = 5.5.3
PREFIX = /usr/local
MANPREFIX = ${PREFIX}/share/man

USER_HOME := $(if $(SUDO_USER),$(shell getent passwd $(SUDO_USER) | cut -d: -f6),$(HOME))
CARGO ?= $(shell command -v cargo 2>/dev/null || echo $(USER_HOME)/.cargo/bin/cargo)
RUN_CARGO = $(if $(SUDO_USER),sudo -u $(SUDO_USER) env HOME="$(USER_HOME)" PATH="$(USER_HOME)/.cargo/bin:$$PATH" "$(CARGO)","$(CARGO)")

all:
	$(RUN_CARGO) build --release --bin dwm --bin dmenu --bin stest --bin capture-menu --bin ocr-select --bin tpop

dwm:
	$(RUN_CARGO) build --release --bin dwm

dmenu:
	$(RUN_CARGO) build --release --bin dmenu

stest:
	$(RUN_CARGO) build --release --bin stest

capture-menu:
	$(RUN_CARGO) build --release --bin capture-menu

ocr-select:
	$(RUN_CARGO) build --release --bin ocr-select

tpop:
	$(RUN_CARGO) build --release --bin tpop

transient:
	$(RUN_CARGO) build --release --bin transient

test:
	$(RUN_CARGO) test --workspace

e2e:
	python3 scripts/e2e.py

bench:
	python3 scripts/bench_startup.py

spawn:
	python3 scripts/spawn.py

clean:
	$(RUN_CARGO) clean
	rm -f dwm transient

install: all
	mkdir -p ${DESTDIR}${PREFIX}/bin
	cp -f target/release/dwm target/release/dmenu target/release/stest \
		target/release/capture-menu target/release/ocr-select target/release/tpop \
		dmenu/sh/dmenu_path dmenu/sh/dmenu_run \
		bin/ghosttmux bin/remapkey bin/volume bin/brightness ${DESTDIR}${PREFIX}/bin/
	chmod 755 ${DESTDIR}${PREFIX}/bin/dwm \
		${DESTDIR}${PREFIX}/bin/dmenu \
		${DESTDIR}${PREFIX}/bin/stest \
		${DESTDIR}${PREFIX}/bin/capture-menu \
		${DESTDIR}${PREFIX}/bin/ocr-select \
		${DESTDIR}${PREFIX}/bin/tpop \
		${DESTDIR}${PREFIX}/bin/dmenu_path \
		${DESTDIR}${PREFIX}/bin/dmenu_run \
		${DESTDIR}${PREFIX}/bin/ghosttmux \
		${DESTDIR}${PREFIX}/bin/remapkey \
		${DESTDIR}${PREFIX}/bin/volume \
		${DESTDIR}${PREFIX}/bin/brightness
	mkdir -p ${DESTDIR}${MANPREFIX}/man1
	sed "s/VERSION/${VERSION}/g" < dwm.1 > ${DESTDIR}${MANPREFIX}/man1/dwm.1
	sed "s/VERSION/${DMENU_VERSION}/g" < dmenu/man/dmenu.1 > ${DESTDIR}${MANPREFIX}/man1/dmenu.1
	sed "s/VERSION/${DMENU_VERSION}/g" < dmenu/man/stest.1 > ${DESTDIR}${MANPREFIX}/man1/stest.1
	chmod 644 ${DESTDIR}${MANPREFIX}/man1/dwm.1 \
		${DESTDIR}${MANPREFIX}/man1/dmenu.1 \
		${DESTDIR}${MANPREFIX}/man1/stest.1
	if [ -z "${DESTDIR}" ]; then \
		$(if $(SUDO_USER),sudo -u $(SUDO_USER) )mkdir -p "$(USER_HOME)/.local/share" && \
		$(if $(SUDO_USER),sudo -u $(SUDO_USER) )rm -f "$(USER_HOME)/.local/share/dwm" && \
		$(if $(SUDO_USER),sudo -u $(SUDO_USER) )ln -s "$(CURDIR)/autostart" "$(USER_HOME)/.local/share/dwm"; \
	fi

uninstall:
	rm -f ${DESTDIR}${PREFIX}/bin/dwm \
		${DESTDIR}${PREFIX}/bin/dmenu \
		${DESTDIR}${PREFIX}/bin/stest \
		${DESTDIR}${PREFIX}/bin/capture-menu \
		${DESTDIR}${PREFIX}/bin/ocr-select \
		${DESTDIR}${PREFIX}/bin/tpop \
		${DESTDIR}${PREFIX}/bin/dmenu_path \
		${DESTDIR}${PREFIX}/bin/dmenu_run \
		${DESTDIR}${PREFIX}/bin/ghosttmux \
		${DESTDIR}${PREFIX}/bin/remapkey \
		${DESTDIR}${PREFIX}/bin/volume \
		${DESTDIR}${PREFIX}/bin/brightness \
		${DESTDIR}${MANPREFIX}/man1/dwm.1 \
		${DESTDIR}${MANPREFIX}/man1/dmenu.1 \
		${DESTDIR}${MANPREFIX}/man1/stest.1
	if [ -z "${DESTDIR}" ] && [ -L "$(USER_HOME)/.local/share/dwm" ]; then \
		rm -f "$(USER_HOME)/.local/share/dwm"; \
	fi

.PHONY: all dwm dmenu stest capture-menu ocr-select tpop transient test e2e bench spawn clean install uninstall
