#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Build the q35 distro oracle offline in a fresh directory, unprivileged.
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
if [[ $# -ne 2 || $(uname -sm) != "Linux x86_64" ]]; then
    echo "usage on x86-64 Linux: $0 INPUT_DIR NEW_BUILD_DIR" >&2
    exit 2
fi
inputs=$(cd "$1" && pwd)
tarball="$inputs/linux-6.12.121.tar.xz"
config="$here/linux-6.12.121.defconfig"
printf '%s  %s\n' 7b2d2012e6ec4014dd5c4762100e110bc48ee03852ca687afde8a21e85d62608 "$tarball" \
    3c26d84eb4dcfcb6112babfb4dfad8578ea7b8f2ab7fcf81674e6903242c284b "$config" | sha256sum -c -
mkdir "$2"
cd "$2"
export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=1700000000 ARCH=x86_64
export KBUILD_BUILD_TIMESTAMP='Tue Nov 14 22:13:20 UTC 2023'
export KBUILD_BUILD_USER=keruba KBUILD_BUILD_HOST=reference
unset KBUILD_BUILD_VERSION
tar -xf "$tarball"
(
    cd linux-6.12.121
    make KCONFIG_ALLCONFIG="$config" alldefconfig
    cp .config ../linux.config
    make -j"${JOBS:-4}" bzImage
    cp arch/x86/boot/bzImage ../bzImage
)
# The paired runners also check the exact image before launching QEMU.
printf '%s  %s\n' de4b2524ede31d3645f4ab80cff8503f98f1164b44e737fcea0972ad751b3802 linux.config \
    8a666e952fbc3f0a646c3c080f4fa04efff23da1200c13f06b1ae4d8f398d32b bzImage | sha256sum -c -
