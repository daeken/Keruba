#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Build the unmodified upstream tarballs offline on an x86-64 Linux host.
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
if [[ $# -ne 2 || $(uname -sm) != "Linux x86_64" ]]; then
    echo "usage on x86-64 Linux: $0 INPUT_DIR NEW_BUILD_DIR" >&2
    exit 2
fi
inputs=$(cd "$1" && pwd)
mkdir "$2"
cd "$2"
output=$PWD/guestbin
mkdir "$output"
export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=1700000000
export KBUILD_BUILD_TIMESTAMP='Tue Nov 14 22:13:20 UTC 2023'
export KBUILD_BUILD_USER=keruba KBUILD_BUILD_HOST=reference
# A fresh Linux source tree assigns #1 when the final version is linked.
# Setting it earlier also changes the first-pass version object.
unset KBUILD_BUILD_VERSION
jobs=${JOBS:-4}

# Keep the guest ABI independent of the distro's default PIE setting. BusyBox
# also needs selected Linux UAPI headers that musl-dev does not supply. Use a
# private include tree to keep glibc headers out of the guest build.
export GUEST_CC="$(command -v musl-gcc)" GUEST_HEADERS="$PWD/uapi"
test -x "$GUEST_CC"
mkdir "$GUEST_HEADERS" guest-tools
for dir in linux asm-generic mtd; do
    ln -s "/usr/include/$dir" "$GUEST_HEADERS/$dir"
done
ln -s "/usr/include/$(gcc -print-multiarch)/asm" "$GUEST_HEADERS/asm"
cat > guest-tools/musl-gcc <<'EOF'
#!/bin/sh
exec "$GUEST_CC" -fno-pie -no-pie -idirafter "$GUEST_HEADERS" "$@"
EOF
chmod +x guest-tools/musl-gcc
export PATH="$PWD/guest-tools:$PATH"

unpack() {
    printf '%s  %s\n' "$2" "$inputs/$1" | sha256sum -c -
    tar -xf "$inputs/$1"
}

unpack busybox-1.37.0.tar.bz2 3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4
(
    cd busybox-1.37.0
    make defconfig
    sed -i -e 's/^# CONFIG_STATIC is not set$/CONFIG_STATIC=y/' \
           -e 's/^CONFIG_\(TC\|SHA1_HWACCEL\|SHA256_HWACCEL\)=y$/# CONFIG_\1 is not set/' .config
    make oldconfig </dev/null
    make -j"$jobs" CC=musl-gcc HOSTCC=gcc
    test "$(./busybox --list | wc -l)" -eq 402
    cp busybox "$output/"
    cp .config "$output/busybox.config"
)
unpack dropbear-2026.95.tar.bz2 931b8ed5e8f5493951af656bf0e52164e7cc49a073f8942fabb580472680ad36
(
    cd dropbear-2026.95
    cp "$here/../dropbear/localoptions.h" .
    CC=musl-gcc CFLAGS="-O2 -static" LDFLAGS="-static" ./configure \
        --prefix=/usr --sysconfdir=/etc --enable-static --enable-bundled-libtom \
        --disable-zlib --disable-pam --disable-shadow --disable-syslog --disable-lastlog \
        --disable-utmp --disable-utmpx --disable-wtmp --disable-wtmpx
    make -j"$jobs" PROGRAMS="dropbear dropbearkey dbclient"
    make PROGRAMS="dropbear dropbearkey dbclient" strip
    cp dropbear dropbearkey dbclient "$output/"
)
unpack linux-6.12.121.tar.xz 7b2d2012e6ec4014dd5c4762100e110bc48ee03852ca687afde8a21e85d62608
(
    cd linux-6.12.121
    export ARCH=x86_64
    make KCONFIG_ALLCONFIG="$here/linux-6.12.121.defconfig" alldefconfig
    cp .config "$output/linux.config"
    make -j"$jobs" bzImage
    cp arch/x86/boot/bzImage "$output/"
)
cd "$output"
sha256sum -c "$here/artifacts.sha256"
printf 'Verified guest inputs in %s\n' "$output"
