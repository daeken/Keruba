OUT ?= build
GLSLC ?= glslc
CFLAGS ?= -O2 -Wall -Wextra -Wpedantic

all: $(OUT)/nvk-triangle

$(OUT):
	mkdir -p "$@"

$(OUT)/vert.inc: triangle.vert | $(OUT)
	$(GLSLC) --target-env=vulkan1.0 -Os -mfmt=c "$<" -o "$@"

$(OUT)/frag.inc: triangle.frag | $(OUT)
	$(GLSLC) --target-env=vulkan1.0 -Os -mfmt=c "$<" -o "$@"

$(OUT)/nvk-triangle: triangle.c $(OUT)/vert.inc $(OUT)/frag.inc
	$(CC) $(CPPFLAGS) $(CFLAGS) -std=c11 -I"$(OUT)" "$<" $(LDFLAGS) -lvulkan -o "$@"

.PHONY: all
