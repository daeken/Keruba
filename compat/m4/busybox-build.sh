#!/bin/sh
# SPDX-License-Identifier: MIT
# Run in the pinned Alpine aarch64 container with the recipe mounted read-only.
set -eu
export LC_ALL=C TZ=UTC KBUILD_BUILD_TIMESTAMP='Tue Nov 14 22:13:20 UTC 2023'
export KBUILD_BUILD_USER=keruba KBUILD_BUILD_HOST=reference
export SOURCE_DATE_EPOCH=1700000000
umask 022
cd /m4/inputs/apk
lock=$(dirname "$0")/busybox-toolchain.sha256
sha256sum -c "$lock"
set --
while read -r _ apk; do
    set -- "$@" "$apk"
done < "$lock"
apk add --no-network "$@"
mkdir -p /usr/src
cd /usr/src
printf '%s  %s\n' 3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4 /m4/inputs/busybox-1.37.0.tar.bz2 | sha256sum -c -
tar -xf /m4/inputs/busybox-1.37.0.tar.bz2
cd busybox-1.37.0
gcc --version
ld --version
apk info -v | sort
make defconfig
sed -i 's/^# CONFIG_STATIC is not set$/CONFIG_STATIC=y/' .config
# The SHA instructions here are x86-only. Linux 6.14 headers removed CBQ.
sed -i -e 's/^CONFIG_SHA1_HWACCEL=y$/# CONFIG_SHA1_HWACCEL is not set/' \
       -e 's/^CONFIG_TC=y$/# CONFIG_TC is not set/' .config
yes "" | make oldconfig
grep -qx 'CONFIG_STATIC=y' .config
make -j4
mkdir -p /m4/build
cp busybox .config /m4/build/
sha256sum /m4/build/busybox /m4/build/.config
