OUT ?= build
ORBIT ?= ../orbit
TIDE ?= ../cuda/tide
GLSLC ?= glslc
PKG_CONFIG ?= pkg-config
WAYLAND_SCANNER ?= wayland-scanner
PROTOCOLS_DIR ?= $(shell $(PKG_CONFIG) --variable=pkgdatadir wayland-protocols)
VIEWPORTER ?= $(PROTOCOLS_DIR)/stable/viewporter/viewporter.xml
XDG_SHELL ?= $(PROTOCOLS_DIR)/stable/xdg-shell/xdg-shell.xml
LINUX_DMABUF ?= $(PROTOCOLS_DIR)/stable/linux-dmabuf/linux-dmabuf-v1.xml
CFLAGS ?= -O2 -Wall -Wextra -Wpedantic
WAYLAND_CFLAGS ?= $(shell $(PKG_CONFIG) --cflags wayland-client)
WAYLAND_LIBS ?= $(shell $(PKG_CONFIG) --libs wayland-client)
LDLIBS ?= -lvulkan -lm

SHADERS = $(OUT)/sky-vert.inc $(OUT)/sky-frag.inc $(OUT)/mesh-vert.inc $(OUT)/mesh-frag.inc
PROTOCOL_H = $(OUT)/xdg-shell-client-protocol.h $(OUT)/viewporter-client-protocol.h
PROTOCOL_C = $(OUT)/xdg-shell-protocol.c $(OUT)/viewporter-protocol.c
DMABUF_H = $(OUT)/linux-dmabuf-v1-client-protocol.h
DMABUF_C = $(OUT)/linux-dmabuf-v1-protocol.c
ORBIT_SRC = $(ORBIT)/orbit.c $(ORBIT)/scene.c
WINDOW_SRC = window.c titlebar.c
WINDOW_HEADERS = window.h titlebar.h
TIDE_HOST = $(TIDE)/tide.c $(TIDE)/controls.h
ORBIT_HEADERS = $(ORBIT)/orbit.h $(ORBIT)/scene.h

all: $(OUT)/nvk-orbit-wayland

$(OUT):
	mkdir -p "$@"

$(OUT)/%-vert.inc: $(ORBIT)/%.vert | $(OUT)
	$(GLSLC) --target-env=vulkan1.0 -Os -mfmt=c "$<" -o "$@"

$(OUT)/%-frag.inc: $(ORBIT)/%.frag | $(OUT)
	$(GLSLC) --target-env=vulkan1.0 -Os -mfmt=c "$<" -o "$@"

$(OUT)/xdg-shell-client-protocol.h $(OUT)/xdg-shell-protocol.c: $(XDG_SHELL)
$(OUT)/viewporter-client-protocol.h $(OUT)/viewporter-protocol.c: $(VIEWPORTER)

$(DMABUF_H) $(DMABUF_C): $(LINUX_DMABUF)

$(PROTOCOL_H) $(DMABUF_H): | $(OUT)
	$(WAYLAND_SCANNER) client-header "$<" "$@"

$(PROTOCOL_C) $(DMABUF_C): | $(OUT)
	$(WAYLAND_SCANNER) private-code "$<" "$@"

$(OUT)/nvk-orbit-wayland: client.c $(WINDOW_SRC) $(WINDOW_HEADERS) $(ORBIT_SRC) $(ORBIT_HEADERS) $(SHADERS) $(PROTOCOL_H) $(PROTOCOL_C)
	$(CC) $(CPPFLAGS) $(CFLAGS) $(WAYLAND_CFLAGS) -std=c11 -I"$(OUT)" -I"$(ORBIT)" \
		client.c $(WINDOW_SRC) $(ORBIT_SRC) $(PROTOCOL_C) $(LDFLAGS) $(LDLIBS) $(WAYLAND_LIBS) -o "$@"

tide: $(OUT)/tide-wayland

$(OUT)/tide-wayland: $(WINDOW_SRC) $(WINDOW_HEADERS) $(TIDE_HOST) $(PROTOCOL_H) $(PROTOCOL_C)
	$(CC) $(CPPFLAGS) $(CFLAGS) $(WAYLAND_CFLAGS) -std=c11 -DTIDE_WAYLAND -I"$(OUT)" -I. \
		$(WINDOW_SRC) "$(TIDE)/tide.c" $(PROTOCOL_C) $(LDFLAGS) -ldl $(WAYLAND_LIBS) -o "$@"

tide-dmabuf: $(OUT)/tide-wayland-dmabuf

$(OUT)/tide-wayland-dmabuf: $(WINDOW_SRC) $(WINDOW_HEADERS) $(TIDE_HOST) $(PROTOCOL_H) $(PROTOCOL_C) $(DMABUF_H) $(DMABUF_C)
	$(CC) $(CPPFLAGS) $(CFLAGS) $(WAYLAND_CFLAGS) -std=c11 -DTIDE_WAYLAND -DTIDE_DMABUF -I"$(OUT)" -I. \
		$(WINDOW_SRC) "$(TIDE)/tide.c" $(PROTOCOL_C) $(DMABUF_C) $(LDFLAGS) -ldl $(WAYLAND_LIBS) -o "$@"

$(OUT)/test-controls: $(TIDE)/test-controls.c $(TIDE)/controls.h window.h | $(OUT)
	$(CC) $(CPPFLAGS) $(CFLAGS) -std=c11 -I. "$<" $(LDFLAGS) -o "$@"

check-controls: $(OUT)/test-controls
	"$(OUT)/test-controls"

.PHONY: all tide tide-dmabuf check-controls
