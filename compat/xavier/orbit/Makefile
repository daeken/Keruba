OUT ?= build
GLSLC ?= glslc
CFLAGS ?= -O2 -Wall -Wextra -Wpedantic
LDLIBS ?= -lvulkan -lm

SHADERS = $(OUT)/sky-vert.inc $(OUT)/sky-frag.inc $(OUT)/mesh-vert.inc $(OUT)/mesh-frag.inc

all: $(OUT)/nvk-orbit

$(OUT):
	mkdir -p "$@"

$(OUT)/%-vert.inc: %.vert | $(OUT)
	$(GLSLC) --target-env=vulkan1.0 -Os -mfmt=c "$<" -o "$@"

$(OUT)/%-frag.inc: %.frag | $(OUT)
	$(GLSLC) --target-env=vulkan1.0 -Os -mfmt=c "$<" -o "$@"

$(OUT)/nvk-orbit: main.c orbit.c orbit.h scene.c scene.h $(SHADERS)
	$(CC) $(CPPFLAGS) $(CFLAGS) -std=c11 -I"$(OUT)" main.c orbit.c scene.c $(LDFLAGS) $(LDLIBS) -o "$@"

.PHONY: all
