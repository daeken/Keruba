#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu
case "${ORBIT_VULKAN:-25}" in
    25) runtime=/opt/nvk; manifest="$runtime/nouveau_icd.json" ;;
    26) runtime=/opt/zink; manifest="$runtime/vulkan.json" ;;
    *) printf '%s\n' 'ORBIT_VULKAN must be 25 or 26' >&2; exit 2 ;;
esac
loader="$runtime/lib/ld-linux-aarch64.so.1"
if [ ! -x "$loader" ] || [ ! -r "$manifest" ]; then
    printf 'Vulkan runtime unavailable under %s\n' "$runtime" >&2
    exit 2
fi
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/tmp/weston-runtime}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-0}"
export NVK_I_WANT_A_BROKEN_VULKAN_DRIVER="${NVK_I_WANT_A_BROKEN_VULKAN_DRIVER:-1}"
export VK_DRIVER_FILES="$manifest"
exec "$loader" --inhibit-cache --library-path "/opt/wl-client/lib:$runtime/lib" \
    /opt/wl-client/bin/nvk-orbit-wayland "$@"
