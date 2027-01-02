# SPDX-License-Identifier: MIT
# The optional pixel mouse uses wlroots' virtual pointer extension.
OUT ?= build
CC ?= cc
PKG_CONFIG ?= pkg-config
WAYLAND_SCANNER ?= wayland-scanner
WLR_PROTOCOLS ?= $(shell $(PKG_CONFIG) --variable=pkgdatadir wlr-protocols 2>/dev/null || echo /usr/share/wlr-protocols)
VIRTUAL_POINTER_XML ?= $(WLR_PROTOCOLS)/unstable/wlr-virtual-pointer-unstable-v1.xml
WAYLAND_PROTOCOLS ?= $(shell $(PKG_CONFIG) --variable=pkgdatadir wayland-protocols 2>/dev/null || echo /usr/share/wayland-protocols)
XDG_SHELL_XML ?= $(WAYLAND_PROTOCOLS)/stable/xdg-shell/xdg-shell.xml
CFLAGS ?= -O2 -Wall -Wextra -Wpedantic
WAYLAND_CFLAGS ?= $(shell $(PKG_CONFIG) --cflags wayland-client)
WAYLAND_LIBS ?= $(shell $(PKG_CONFIG) --libs wayland-client)
PROTOCOL := $(OUT)/wlr-virtual-pointer-unstable-v1
SEAT := keruba-seat.c uinput-devices.h seat-events.h seat-keys.h

.PHONY: all pixel calibration check
all: $(OUT)/keruba-seat
pixel: $(OUT)/keruba-seat-pixel

$(OUT):
	mkdir -p "$@"

$(OUT)/keruba-seat: $(SEAT) | $(OUT)
	$(CC) -std=c11 $(CPPFLAGS) $(CFLAGS) -static keruba-seat.c $(LDFLAGS) -o "$@"

$(PROTOCOL)-client-protocol.h: $(VIRTUAL_POINTER_XML) | $(OUT)
	$(WAYLAND_SCANNER) client-header "$<" "$@"

$(PROTOCOL)-protocol.c: $(VIRTUAL_POINTER_XML) | $(OUT)
	$(WAYLAND_SCANNER) private-code "$<" "$@"

$(OUT)/keruba-seat-pixel: $(SEAT) virtual-pointer.c virtual-pointer.h \
                         $(PROTOCOL)-client-protocol.h $(PROTOCOL)-protocol.c
	$(CC) -std=c11 $(CPPFLAGS) $(CFLAGS) $(WAYLAND_CFLAGS) -DKERUBA_PIXEL_MOUSE \
		-I"$(OUT)" keruba-seat.c virtual-pointer.c "$(PROTOCOL)-protocol.c" \
		$(LDFLAGS) $(WAYLAND_LIBS) -o "$@"

$(OUT)/xdg-shell-client-protocol.h: $(XDG_SHELL_XML) | $(OUT)
	$(WAYLAND_SCANNER) client-header "$<" "$@"

$(OUT)/xdg-shell-protocol.c: $(XDG_SHELL_XML) | $(OUT)
	$(WAYLAND_SCANNER) private-code "$<" "$@"

$(OUT)/pointer-check: calibration/pointer-check.c $(OUT)/xdg-shell-client-protocol.h $(OUT)/xdg-shell-protocol.c
	$(CC) -std=c11 $(CPPFLAGS) $(CFLAGS) $(WAYLAND_CFLAGS) -I"$(OUT)" \
		"$<" "$(OUT)/xdg-shell-protocol.c" $(LDFLAGS) $(WAYLAND_LIBS) -o "$@"

calibration: $(OUT)/pointer-check
	"$(OUT)/pointer-check" --self-test

$(OUT)/test-seat-%: test-seat-%.c seat-keys.h seat-events.h | $(OUT)
	$(CC) -std=c11 $(CPPFLAGS) $(CFLAGS) "$<" $(LDFLAGS) -o "$@"

check: $(OUT)/test-seat-keys $(OUT)/test-seat-events
	"$(OUT)/test-seat-keys"
	"$(OUT)/test-seat-events"
