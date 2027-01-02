OUT ?= build
GLSLC ?= glslc
CFLAGS ?= -O2 -Wall -Wextra -Wpedantic

all: $(OUT)/nvk-compute

$(OUT):
	mkdir -p "$@"

$(OUT)/vector.h: vector.comp | $(OUT)
	$(GLSLC) --target-env=vulkan1.0 -Os -mfmt=c "$<" -o "$@"

$(OUT)/multiply.h: tiled.comp tiled-layout.h | $(OUT)
	$(GLSLC) --target-env=vulkan1.1 -Os -mfmt=c -DMULTIPLY "$<" -o "$@"

$(OUT)/bias.h: tiled.comp tiled-layout.h | $(OUT)
	$(GLSLC) --target-env=vulkan1.1 -Os -mfmt=c "$<" -o "$@"

$(OUT)/nvk-compute: vector.c tiled-layout.h $(OUT)/vector.h $(OUT)/multiply.h $(OUT)/bias.h
	$(CC) $(CPPFLAGS) $(CFLAGS) -std=c11 -I"$(OUT)" "$<" $(LDFLAGS) -lvulkan -o "$@"

.PHONY: all
