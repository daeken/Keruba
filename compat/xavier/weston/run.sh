#!/bin/sh
set -eu
w=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
z=${WESTON_ZINK_ROOT:-/opt/zink}
if [ "${1:-}" = "--reference" ]; then
    shift
    [ -f "$z/lib/libvulkan_lvp.so" ] || { echo "Reference mode requires the reference Zink base" >&2; exit 2; }
    export LIBGL_ALWAYS_SOFTWARE=1
    echo "mode=SOFTWARE_REFERENCE" >&2
else
    [ -f "$z/lib/libvulkan_nouveau.so" ] || { echo "Hardware mode requires the NVK base" >&2; exit 2; }
    unset LIBGL_ALWAYS_SOFTWARE D3D_ALWAYS_SOFTWARE GBM_ALWAYS_SOFTWARE
    echo "mode=GV11B_HARDWARE" >&2
fi
if [ -z "${XDG_RUNTIME_DIR:-}" ]; then
    XDG_RUNTIME_DIR=/opt/xdg
fi
export XDG_RUNTIME_DIR
export WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-wayland-0}
umask 077
[ -d "$XDG_RUNTIME_DIR" ] || mkdir -m 700 "$XDG_RUNTIME_DIR"
export __EGL_VENDOR_LIBRARY_FILENAMES="$z/mesa-egl.json" LIBGL_DRIVERS_PATH="$z/dri"
export VK_DRIVER_FILES="$z/vulkan.json" VK_ICD_FILENAMES="$z/vulkan.json"
export NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1 MESA_SHADER_CACHE_DISABLE=true
export XKB_CONFIG_ROOT="$w/xkb" WESTON_DATA_DIR="$w/data"
mods=
for file in "$w"/modules/*.so; do
    mods="${mods}${mods:+;}${file##*/}=$file"
done
export WESTON_MODULE_MAP="$mods"
loader=ld-linux-aarch64.so.1
[ -f "$z/lib/$loader" ] || loader=ld-linux-x86-64.so.2
launch() {
    exe=$1
    shift
    exec "$z/lib/$loader" --inhibit-cache --library-path "$z/lib:$w/lib" "$w/bin/$exe" "$@"
}
mode=${1:-headless}
[ "$#" -eq 0 ] || shift
case "$mode" in
    headless)
        export EGL_PLATFORM=surfaceless GALLIUM_DRIVER=zink MESA_LOADER_DRIVER_OVERRIDE=zink
        launch weston --no-config --backend=headless --renderer=gl --shell=kiosk-shell.so \
            --width=640 --height=480 --idle-time=0 --socket="$WAYLAND_DISPLAY" "$@"
        ;;
    drm)
        unset GALLIUM_DRIVER
        export MESA_LOADER_DRIVER_OVERRIDE=kmsro GBM_BACKEND=dri EGL_PLATFORM=drm
        export GBM_BACKENDS_PATH="$w/gbm" LIBGL_DRIVERS_PATH="$w/dri:$z/dri"
        export LIBSEAT_BACKEND=seatd SEATD_SOCK="${SEATD_SOCK:-/run/seatd.sock}"
        launch weston --no-config --backend=drm --renderer=gl --shell=kiosk-shell.so \
            --drm-device=card0 --continue-without-input --idle-time=0 --socket="$WAYLAND_DISPLAY" "$@"
        ;;
    seatd)
        export SEATD_VTBOUND=0
        launch seatd "$@"
        ;;
    info) launch wayland-info "$@" ;;
    shm) launch weston-simple-shm "$@" ;;
    egl)
        export EGL_PLATFORM=wayland GALLIUM_DRIVER=zink MESA_LOADER_DRIVER_OVERRIDE=zink
        launch weston-simple-egl "$@"
        ;;
    *) echo "Use headless, drm, seatd, info, shm or egl" >&2; exit 2 ;;
esac
