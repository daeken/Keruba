OUT ?= build
GLSLC ?= glslc
PKG_CONFIG ?= pkg-config
CFLAGS ?= -O2 -Wall -Wextra -Wpedantic
LDLIBS ?= -lvulkan -lm
DRM_CFLAGS ?= $(shell $(PKG_CONFIG) --cflags libdrm)
DRM_LIBS ?= $(shell $(PKG_CONFIG) --libs libdrm)

SHADERS = $(OUT)/sky-vert.inc $(OUT)/sky-frag.inc $(OUT)/mesh-vert.inc $(OUT)/mesh-frag.inc
PRESENT = ../present
PRESENT_SRCS = $(PRESENT)/present.c $(PRESENT)/pixels.c
PRESENT_HEADERS = $(PRESENT)/present.h $(PRESENT)/image.h

all: $(OUT)/nvk-orbit

kms: $(OUT)/nvk-orbit-kms

$(OUT):
	mkdir -p "$@"

$(OUT)/%-vert.inc: %.vert | $(OUT)
	$(GLSLC) --target-env=vulkan1.0 -Os -mfmt=c "$<" -o "$@"

$(OUT)/%-frag.inc: %.frag | $(OUT)
	$(GLSLC) --target-env=vulkan1.0 -Os -mfmt=c "$<" -o "$@"

$(OUT)/nvk-orbit: main.c orbit.c orbit.h scene.c scene.h $(SHADERS)
	$(CC) $(CPPFLAGS) $(CFLAGS) -std=c11 -I"$(OUT)" main.c orbit.c scene.c $(LDFLAGS) $(LDLIBS) -o "$@"

$(OUT)/nvk-orbit-kms: kms.c orbit.c orbit.h scene.c scene.h $(SHADERS) $(PRESENT_SRCS) $(PRESENT_HEADERS)
	$(CC) $(CPPFLAGS) $(CFLAGS) $(DRM_CFLAGS) -std=c11 -I"$(OUT)" -I"$(PRESENT)" \
		kms.c orbit.c scene.c $(PRESENT_SRCS) $(LDFLAGS) $(LDLIBS) $(DRM_LIBS) -o "$@"

.PHONY: all kms
