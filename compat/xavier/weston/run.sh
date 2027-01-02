#!/bin/sh
set -eu
w=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
z=${WESTON_ZINK_ROOT:-/opt/zink}
if [ "${1:-}" = "--reference" ]; then
    shift
    [ -f "$z/lib/libvulkan_lvp.so" ] || { echo "Reference mode requires the reference Zink base" >&2; exit 2; }
    export LIBGL_ALWAYS_SOFTWARE=1 WESTON_RUNTIME_FLAG=--reference
    echo "mode=SOFTWARE_REFERENCE" >&2
else
    [ -f "$z/lib/libvulkan_nouveau.so" ] || { echo "Hardware mode requires the NVK base" >&2; exit 2; }
    unset WESTON_RUNTIME_FLAG LIBGL_ALWAYS_SOFTWARE D3D_ALWAYS_SOFTWARE GBM_ALWAYS_SOFTWARE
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
desktop_env() {
    [ -x "$w/desktop-client" ] || { echo "Build the add-on with --desktop" >&2; exit 2; }
    export WESTON_ZINK_ROOT="$z" WESTON_RUNTIME_ROOT="$w"
    export WESTON_RUNTIME_LOADER="$z/lib/$loader" WESTON_RUNTIME_LIBS="$z/lib:$w/lib"
    export FONTCONFIG_FILE="$w/fonts.conf" XDG_CACHE_HOME="$XDG_RUNTIME_DIR/cache"
    export LIBINPUT_QUIRKS_DIR="$w/libinput"
    export XCOMPOSEFILE="$w/Compose"
    export WESTON_CONFIG_FILE="$XDG_RUNTIME_DIR/keruba-weston.ini"
}
case "$mode" in
    desktop|desktop-headless)
        desktop_env
        cat > "$WESTON_CONFIG_FILE" <<EOF
[shell]
client=$w/desktop-client
locking=false
animation=none
startup-animation=none
close-animation=none
background-color=0xff17304c
background-image=$w/data/keruba.png
background-type=scale-crop
panel-color=0xff0b1424
clock-format=seconds-24h

[input-method]
path=

[terminal]
font=DejaVu Sans Mono
font-size=16

[launcher]
icon=$w/data/terminal.png
path=$w/terminal
displayname=Terminal

[launcher]
icon=$w/data/triangle.png
path=$w/triangle
displayname=OpenGL ES
EOF
        set -- --config="$WESTON_CONFIG_FILE" --shell=desktop-shell.so "$@"
        if [ "$mode" = desktop ]; then
            mode=drm
        else
            mode=headless
            set -- --width=1920 --height=1080 "$@"
        fi
        ;;
    headless|drm)
        set -- --no-config --shell=kiosk-shell.so "$@"
        [ "$mode" = drm ] || set -- --width=640 --height=480 "$@"
        ;;
esac
case "$mode" in
    headless)
        export EGL_PLATFORM=surfaceless GALLIUM_DRIVER=zink MESA_LOADER_DRIVER_OVERRIDE=zink
        launch weston --backend=headless --renderer=gl \
            --idle-time=0 --socket="$WAYLAND_DISPLAY" "$@"
        ;;
    drm)
        unset GALLIUM_DRIVER
        export MESA_LOADER_DRIVER_OVERRIDE=kmsro GBM_BACKEND=dri EGL_PLATFORM=drm
        export GBM_BACKENDS_PATH="$w/gbm" LIBGL_DRIVERS_PATH="$w/dri:$z/dri"
        export LIBSEAT_BACKEND=seatd SEATD_SOCK="${SEATD_SOCK:-/run/seatd.sock}"
        case "${WESTON_REQUIRE_INPUT:-0}" in
            0) set -- --continue-without-input "$@" ;;
            1)
                # A completely empty seat cannot start the DRM backend.
                # Check before taking DRM master. Leave seat assignment and
                # capability checks to the actual backend and libinput.
                found=0
                for device in /dev/input/event*; do
                    if [ -c "$device" ]; then found=1; break; fi
                done
                if [ "$found" = 0 ]; then
                    echo "Weston needs an input device. No /dev/input/event* nodes found." >&2
                    exit 69
                fi
                ;;
            *) echo "WESTON_REQUIRE_INPUT must be 0 or 1" >&2; exit 2 ;;
        esac
        launch weston --backend=drm --renderer=gl \
            --drm-device=card0 --idle-time=0 --socket="$WAYLAND_DISPLAY" "$@"
        ;;
    seatd)
        export SEATD_VTBOUND=0
        launch seatd "$@"
        ;;
    terminal)
        desktop_env
        launch weston-terminal "$@"
        ;;
    info) launch wayland-info "$@" ;;
    shm) launch weston-simple-shm "$@" ;;
    egl)
        export EGL_PLATFORM=wayland GALLIUM_DRIVER=zink MESA_LOADER_DRIVER_OVERRIDE=zink
        launch weston-simple-egl "$@"
        ;;
    *) echo "Use desktop, desktop-headless, terminal, headless, drm, seatd, info, shm or egl" >&2; exit 2 ;;
esac
