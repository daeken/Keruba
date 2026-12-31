#!/bin/sh
# SPDX-License-Identifier: MIT
# Build only the reviewed commands in an offline, disposable Debian container.
set -eu
export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=1700000000 DEBIAN_FRONTEND=noninteractive
arch=$(dpkg --print-architecture)
cd /debs
sha256sum -c /recipe/"$arch".sha256
# Only packages named in the lock file enter the offline build.
set --
while read -r hash name; do set -- "$@" "$name"; done </recipe/"$arch".sha256
dpkg --force-unsafe-io -i "$@" > /tmp/pkgs.log 2>&1 || { tail -30 /tmp/pkgs.log; exit 1; }
gcc --version | head -1
make --version | head -1
cd /build
echo 'b9837481134fa6eabce91c2fba57d96695f81360468f83e11e6982584ad4d29d  /ltp.tar.xz' | sha256sum -c -
tar -xJf /ltp.tar.xz
cd ltp-full-20260930
test "$(cat VERSION)" = 20260930
./configure --prefix=/opt/ltp > /tmp/config.log 2>&1 || { tail -30 /tmp/config.log; exit 1; }
echo "Configured $arch"
make -j4 -C lib > /tmp/lib.log 2>&1 || { tail -30 /tmp/lib.log; exit 1; }
echo "Built libltp on $arch"
mkdir /out/bin
cp include/config.h /out/config.h
# Validate exact upstream ID/command pairs before invoking per-leaf targets.
awk -F '\t' 'FNR!=1 {
 if (NF!=5 || $1 !~ /^[a-z][a-z0-9_]*$/ || $2 !~ /^[a-z][a-z0-9_]*$/ || seen[$1]++) exit 1
 print $1, $2
}' /recipe/fd.tsv /recipe/path.tsv /recipe/process.tsv >/tmp/selected
while read -r id directory; do
    leaf="testcases/kernel/syscalls/$directory"
    test -f "$leaf/$id.c"
    awk -v id="$id" '$1==id && $2==id && NF==2 {n++} END {exit n!=1}' runtest/syscalls
    echo "Compiling $id"
    make -s -C "$leaf" "$id"
    # Keep the normal distro loader and remove only debug information.
    strip --strip-debug -o "/out/bin/$id" "$leaf/$id"
done </tmp/selected
cd /out
readelf -d bin/* | grep -E 'File:|NEEDED' >libraries.txt
sha256sum config.h bin/* >SHA256SUMS
wc -l SHA256SUMS
