OUT ?= build
PRESENT ?= ../present
PKG_CONFIG ?= pkg-config
WAYLAND_SCANNER ?= wayland-scanner
WESTON_CAPTURE_XML ?= /usr/share/libweston-14/protocols/weston-output-capture.xml
CFLAGS ?= -O2 -Wall -Wextra -Wpedantic
PKGS = libweston-14 wayland-client wayland-server pixman-1 glesv2 libdrm
BRIDGE_CFLAGS ?= $(shell $(PKG_CONFIG) --cflags $(PKGS))
BRIDGE_LIBS ?= $(shell $(PKG_CONFIG) --libs $(PKGS))
PRESENT_SRCS = $(PRESENT)/present.c $(PRESENT)/pixels.c
PRESENT_HEADERS = $(PRESENT)/present.h $(PRESENT)/image.h
PROTOCOL_H = $(OUT)/weston-output-capture-client-protocol.h
PROTOCOL_C = $(OUT)/weston-output-capture-protocol.c

all: $(OUT)/weston-hdmi.so

$(OUT):
	mkdir -p "$@"

$(PROTOCOL_H): $(WESTON_CAPTURE_XML) | $(OUT)
	$(WAYLAND_SCANNER) client-header "$<" "$@"

$(PROTOCOL_C): $(WESTON_CAPTURE_XML) | $(OUT)
	$(WAYLAND_SCANNER) private-code "$<" "$@"

$(OUT)/weston-hdmi.so: bridge.c $(PRESENT_SRCS) $(PRESENT_HEADERS) $(PROTOCOL_H) $(PROTOCOL_C)
	$(CC) $(CPPFLAGS) $(CFLAGS) $(BRIDGE_CFLAGS) -std=c11 -fPIC -fvisibility=hidden \
		-I"$(OUT)" -I"$(PRESENT)" -shared -Wl,-z,defs bridge.c "$(PROTOCOL_C)" \
		$(PRESENT_SRCS) $(LDFLAGS) $(BRIDGE_LIBS) -o "$@"

.PHONY: all
