#!/bin/sh
set -eu

# The display-only GBM fd needs Mesa's split render/display winsys. Zink's
# direct DRM constructor requires a render node belonging to that same fd.
z=/opt/zink
k=/opt/kmsc
export GBM_BACKEND=dri MESA_LOADER_DRIVER_OVERRIDE=kmsro EGL_PLATFORM=drm
unset GALLIUM_DRIVER LIBGL_ALWAYS_SOFTWARE GBM_ALWAYS_SOFTWARE D3D_ALWAYS_SOFTWARE
export __EGL_VENDOR_LIBRARY_FILENAMES="$z/mesa-egl.json" LIBGL_DRIVERS_PATH="$k/dri:$z/dri"
export GBM_BACKENDS_PATH="$k/gbm"
export VK_DRIVER_FILES="$z/vulkan.json" VK_ICD_FILENAMES="$z/vulkan.json"
export NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1 MESA_SHADER_CACHE_DISABLE=true
# The smooth cube uses no video decoders.
export GST_PLUGIN_SYSTEM_PATH_1_0= GST_PLUGIN_PATH_1_0= GST_REGISTRY_DISABLE=yes
# kmscube omits its first draw from the measured interval.
frames=${KMSCUBE_FRAMES-60}
case "$frames" in
    ''|0*|*[!0-9]*|???????*) echo "KMSCUBE_FRAMES must be 1..999999" >&2; exit 2 ;;
esac
umask 077
log=$(mktemp "${TMPDIR:-/tmp}/kmscube.XXXXXX")
trap 'rm -f "$log"' EXIT
rc=0
"$z/lib/ld-linux-aarch64.so.1" --inhibit-cache --library-path "$z/lib:$k/lib" \
    "$k/bin/kmscube" -D /dev/dri/card0 -f XR24 -m 0 -c "$((frames + 1))" >"$log" 2>&1 || rc=$?
cat "$log"
[ "$rc" -eq 0 ] || exit "$rc"
if ! grep -E 'renderer: "zink Vulkan .*NVK GV11B.*\(MESA_NVK\)' "$log" >/dev/null ||
   ! awk -v wanted="$frames" '/^Rendered [0-9]+ frames in / { last = $2 } END { exit !(last == wanted) }' "$log" ||
   grep -F 'user interrupted!' "$log" >/dev/null; then
    echo "Missing Xavier hardware renderer or completed flip count" >&2
    exit 1
fi
echo "PASS GV11B_HARDWARE_KMSCUBE"
