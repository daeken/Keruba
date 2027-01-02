#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
if [ -f "$root/lib/libvulkan_lvp.so" ]; then
    if [ "${1:-}" != "--reference" ]; then
        echo "The software reference requires --reference" >&2
        exit 2
    fi
    export LIBGL_ALWAYS_SOFTWARE=1
else
    unset LIBGL_ALWAYS_SOFTWARE D3D_ALWAYS_SOFTWARE
fi
loader=ld-linux-aarch64.so.1
[ -f "$root/lib/$loader" ] || loader=ld-linux-x86-64.so.2
export __EGL_VENDOR_LIBRARY_FILENAMES="$root/mesa-egl.json"
export LIBGL_DRIVERS_PATH="$root/dri"
export MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink EGL_PLATFORM=surfaceless
export VK_DRIVER_FILES="$root/vulkan.json" VK_ICD_FILENAMES="$root/vulkan.json"
export NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1
export MESA_SHADER_CACHE_DISABLE=true
exec "$root/lib/$loader" --inhibit-cache --library-path "$root/lib" "$root/bin/zink-scene" "$@"
