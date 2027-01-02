#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu
base=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
z=/opt/zink
w=/opt/weston
loader=$z/lib/ld-linux-aarch64.so.1
libs=$z/lib:$w/lib

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/opt/xdg}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-0}"
export NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1 MESA_SHADER_CACHE_DISABLE=true
export VK_DRIVER_FILES="$z/vulkan.json" VK_ICD_FILENAMES="$z/vulkan.json"
export __EGL_VENDOR_LIBRARY_FILENAMES="$z/mesa-egl.json" LIBGL_DRIVERS_PATH="$z/dri"
export EGL_PLATFORM=wayland GALLIUM_DRIVER=zink MESA_LOADER_DRIVER_OVERRIDE=zink
unset LIBGL_ALWAYS_SOFTWARE GALLIUM_OVERRIDE_CPU_CAPS DRI_PRIME
unset VK_ADD_DRIVER_FILES VK_LOADER_DRIVERS_SELECT VK_LOADER_DRIVERS_DISABLE
unset __EGL_VENDOR_LIBRARY_DIRS LD_LIBRARY_PATH LD_PRELOAD

if [ ! -x "$loader" ] || [ ! -r "$z/lib/libvulkan_nouveau.so" ] ||
   [ ! -r "$z/vulkan.json" ] || [ ! -r "$z/mesa-egl.json" ]; then
    echo "Install the arm64 Zink 26 runtime under $z" >&2
    exit 2
fi

demo=${1:-glmark}
[ "$#" -eq 0 ] || shift
case "$demo" in
    scenes)
        exec "$loader" --inhibit-cache --library-path "$libs" \
            "$base/bin/glmark2-es2-wayland" --data-path "$base/data" --list-scenes
        ;;
    glmark)
        tool="$base/bin/glmark2-es2-wayland"
        [ "$#" -gt 0 ] || set -- --size 960x540 -b jellyfish:duration=12
        set -- --data-path "$base/data" "$@"
        identity='GL_RENDERER:[[:space:]]+zink.*GV11B.*MESA_NVK'
        ;;
    vkcube)
        tool="$base/bin/vkcube"
        for opt do
            case "$opt" in
                --wsi|--wsi=*)
                    echo "The vkcube launcher selects the Wayland WSI" >&2
                    exit 2
                    ;;
            esac
        done
        [ "$#" -gt 0 ] || set -- --width 960 --height 540 --c 120
        set -- --wsi wayland --suppress_popups "$@"
        identity='Selected GPU [0-9]+: .*GV11B.*NVK'
        ;;
    *)
        echo "Usage: $0 glmark [glmark2 arguments] | vkcube [vkcube arguments] | scenes" >&2
        exit 2
        ;;
esac

case "$WAYLAND_DISPLAY" in
    /*) socket=$WAYLAND_DISPLAY ;;
    *) socket=$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY ;;
esac
if [ ! -S "$socket" ]; then
    printf 'Wayland socket unavailable at %s\n' "$socket" >&2
    exit 2
fi
# A regular log works on minimal roots without named FIFO support.
log=$(mktemp "${TMPDIR:-/tmp}/wayland-demos.XXXXXXXX")
child=
cleanup() {
    [ -z "$child" ] || kill "$child" 2>/dev/null || :
    rm -f "$log"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
"$loader" --inhibit-cache --library-path "$libs" "$tool" "$@" >"$log" 2>&1 &
child=$!
status=0
wait "$child" || status=$?
child=
cat "$log"
[ "$status" -eq 0 ] || exit "$status"
# A compositor can reject an import after the renderer was identified.
# glmark2 2023.01 still prints a score and exits zero on this path.
if grep -Eiq '(: error [0-9]+:|protocol error|fatal display error|importing the supplied dmabufs failed|connection to (the )?wayland display (lost|failed))' "$log"; then
    echo "$demo reported a Wayland failure" >&2
    exit 2
fi
if ! grep -Eq "$identity" "$log"; then
    echo "$demo did not report a GV11B NVK renderer" >&2
    exit 2
fi
printf 'GV11B_NVK_WAYLAND_PASS %s\n' "$demo"
