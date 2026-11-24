# dwm - dynamic window manager (Lean 4 port)
# See LICENSE file for copyright and license details.

VERSION = 6.8
PREFIX = /usr/local
MANPREFIX = ${PREFIX}/share/man

USER_HOME := $(if $(SUDO_USER),$(shell getent passwd $(SUDO_USER) | cut -d: -f6),$(HOME))
LAKE ?= $(shell command -v lake 2>/dev/null || echo $(USER_HOME)/.elan/bin/lake)
RUN_LAKE = $(if $(SUDO_USER),sudo -u $(SUDO_USER) env HOME="$(USER_HOME)" PATH="$(USER_HOME)/.elan/bin:$$PATH" "$(LAKE)","$(LAKE)")

all: dwm

dwm:
	$(RUN_LAKE) build dwm
	cp -f .lake/build/bin/dwm $@

transient:
	$(RUN_LAKE) build transient
	cp -f .lake/build/bin/transient $@

test:
	$(RUN_LAKE) test

e2e:
	$(RUN_LAKE) run e2e

spawn:
	$(RUN_LAKE) run spawn

clean:
	$(RUN_LAKE) clean
	rm -f dwm transient

install: all
	mkdir -p ${DESTDIR}${PREFIX}/bin
	cp -f dwm ${DESTDIR}${PREFIX}/bin
	chmod 755 ${DESTDIR}${PREFIX}/bin/dwm
	mkdir -p ${DESTDIR}${MANPREFIX}/man1
	sed "s/VERSION/${VERSION}/g" < dwm.1 > ${DESTDIR}${MANPREFIX}/man1/dwm.1
	chmod 644 ${DESTDIR}${MANPREFIX}/man1/dwm.1
	rm -f dwm
	if [ -z "${DESTDIR}" ]; then \
		$(if $(SUDO_USER),sudo -u $(SUDO_USER) )mkdir -p "$(USER_HOME)/.local/share" && \
		$(if $(SUDO_USER),sudo -u $(SUDO_USER) )rm -f "$(USER_HOME)/.local/share/dwm" && \
		$(if $(SUDO_USER),sudo -u $(SUDO_USER) )ln -s "$(CURDIR)/autostart" "$(USER_HOME)/.local/share/dwm"; \
	fi

uninstall:
	rm -f ${DESTDIR}${PREFIX}/bin/dwm\
		${DESTDIR}${MANPREFIX}/man1/dwm.1
	if [ -z "${DESTDIR}" ] && [ -L "$(USER_HOME)/.local/share/dwm" ]; then \
		rm -f "$(USER_HOME)/.local/share/dwm"; \
	fi

.PHONY: all dwm transient test e2e spawn clean install uninstall
