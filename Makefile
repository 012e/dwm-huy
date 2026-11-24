# dwm - dynamic window manager (Rust port)
# See LICENSE file for copyright and license details.

VERSION = 6.8
PREFIX = /usr/local
MANPREFIX = ${PREFIX}/share/man

USER_HOME := $(if $(SUDO_USER),$(shell getent passwd $(SUDO_USER) | cut -d: -f6),$(HOME))
CARGO ?= $(shell command -v cargo 2>/dev/null || echo $(USER_HOME)/.cargo/bin/cargo)
RUN_CARGO = $(if $(SUDO_USER),sudo -u $(SUDO_USER) env HOME="$(USER_HOME)" PATH="$(USER_HOME)/.cargo/bin:$$PATH" "$(CARGO)","$(CARGO)")

all: dwm dwmbar

dwm:
	$(RUN_CARGO) build --release --bin dwm
	cp -f target/release/dwm $@

dwmbar:
	$(RUN_CARGO) build --release --bin dwmbar
	cp -f target/release/dwmbar $@

transient:
	$(RUN_CARGO) build --release --bin transient
	cp -f target/release/transient $@

test:
	$(RUN_CARGO) test

e2e:
	python3 scripts/e2e.py

bench:
	python3 scripts/bench_startup.py

spawn:
	python3 scripts/spawn.py

clean:
	$(RUN_CARGO) clean
	rm -f dwm dwmbar transient

install: all
	mkdir -p ${DESTDIR}${PREFIX}/bin
	cp -f dwm dwmbar ${DESTDIR}${PREFIX}/bin
	chmod 755 ${DESTDIR}${PREFIX}/bin/dwm ${DESTDIR}${PREFIX}/bin/dwmbar
	mkdir -p ${DESTDIR}${MANPREFIX}/man1
	sed "s/VERSION/${VERSION}/g" < dwm.1 > ${DESTDIR}${MANPREFIX}/man1/dwm.1
	chmod 644 ${DESTDIR}${MANPREFIX}/man1/dwm.1
	rm -f dwm dwmbar
	if [ -z "${DESTDIR}" ]; then \
		$(if $(SUDO_USER),sudo -u $(SUDO_USER) )mkdir -p "$(USER_HOME)/.local/share" && \
		$(if $(SUDO_USER),sudo -u $(SUDO_USER) )rm -f "$(USER_HOME)/.local/share/dwm" && \
		$(if $(SUDO_USER),sudo -u $(SUDO_USER) )ln -s "$(CURDIR)/autostart" "$(USER_HOME)/.local/share/dwm"; \
	fi

uninstall:
	rm -f ${DESTDIR}${PREFIX}/bin/dwm\
		${DESTDIR}${PREFIX}/bin/dwmbar\
		${DESTDIR}${MANPREFIX}/man1/dwm.1
	if [ -z "${DESTDIR}" ] && [ -L "$(USER_HOME)/.local/share/dwm" ]; then \
		rm -f "$(USER_HOME)/.local/share/dwm"; \
	fi

.PHONY: all dwm dwmbar transient test e2e bench spawn clean install uninstall
