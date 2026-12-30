#!/bin/sh
# SPDX-License-Identifier: MIT
# Run inside the pinned native AArch64 Alpine container, offline.
set -eu
export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=1796827427
umask 022

version=2026.95
tarball="/dropbear/inputs/dropbear-$version.tar.bz2"
source_sha=931b8ed5e8f5493951af656bf0e52164e7cc49a073f8942fabb580472680ad36
printf '%s  %s\n' "$source_sha" "$tarball" | sha256sum -c -

cd /dropbear/inputs/apk
sha256sum -c /toolchain.sha256
set --
while read -r _ apk; do
    set -- "$@" "$apk"
done < /toolchain.sha256
apk add --no-network "$@"
test "$(uname -m)" = aarch64
export CC=gcc
export CFLAGS='-Os'
gcc --version
ld --version
apk info -v | sort

mkdir -p /usr/src
cd /usr/src
tar -xf "$tarball"
cd "dropbear-$version"
cp /recipe/localoptions.h .

./configure --prefix=/usr --sysconfdir=/etc --enable-static --enable-bundled-libtom \
    --disable-zlib --disable-pam --disable-shadow --disable-syslog \
    --disable-lastlog --disable-utmp --disable-utmpx --disable-wtmp --disable-wtmpx
set -- dropbear dropbearkey dbclient
make -j4 PROGRAMS="$*"
make PROGRAMS="$*" strip
# Required executables plus recorded generated configuration.
for program do
    cp "$program" "/dropbear/build/$program"
    readelf -W -h -l -d -r "$program" > "/dropbear/build/$program.elf.txt"
done
cp config.h config.log config.status localoptions.h /dropbear/build/
cd /dropbear/build
sha256sum "$@" config.h localoptions.h > SHA256SUMS
cat SHA256SUMS
