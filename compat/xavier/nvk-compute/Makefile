OUT ?= build
GLSLC ?= glslc
CFLAGS ?= -O2 -Wall -Wextra -Wpedantic

all: $(OUT)/nvk-compute

$(OUT):
	mkdir -p "$@"

$(OUT)/vector.h: vector.comp | $(OUT)
	$(GLSLC) --target-env=vulkan1.0 -Os -mfmt=c "$<" -o "$@"

$(OUT)/nvk-compute: vector.c $(OUT)/vector.h
	$(CC) $(CPPFLAGS) $(CFLAGS) -std=c11 -I"$(OUT)" "$<" $(LDFLAGS) -lvulkan -o "$@"

.PHONY: all
