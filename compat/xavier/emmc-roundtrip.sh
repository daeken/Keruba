#!/bin/sh
# SPDX-License-Identifier: MIT
# Run from tmpfs on the guarded Alpine root after root_peer.py's transfer.
set -eu
umask 077
dir=/var/lib/keruba-emmc-run
seed=/var/lib/emmc-test.bin
out=$dir/data
small=fe83e4c3752d1e229f8b91aac63922ffb9cbdae6a6d8082c941cc95264f5c12b
large=43850995d0c607238842bb3542fe2245f2f0a1e22c32904b69546006afdcad28

check() {
    test -f "$1" && test ! -L "$1" || exit 1
    test "$(stat -c %s "$1")" = "$2"
    printf '%s  %s\n' "$3" "$1" | sha256sum -c -
    sha256sum "$1"
}

test "$#" = 1
case "$(uname -r)" in *-keruba) ;; *) exit 1 ;; esac
grep -q '^/dev/root / ext4 rw,' /proc/mounts
cmp -s /usr/local/share/xavier-ext4-marker /var/lib/xavier-ext4-marker
check "$seed" 2097289 "$small"
case "$1" in
    write)
        mkdir "$dir"
        # Keep the four partial tails so every join falls within a block.
        (set -C; cat "$seed" "$seed" "$seed" "$seed" > "$out")
        /bin/fsync "$out"
        sync
        ;;
    read|clean)
        test -d "$dir"
        test ! -L "$dir"
        ;;
    *) exit 1 ;;
esac
check "$out" 8389156 "$large"
if [ "$1" = clean ]; then
    rm "$out"
    rmdir "$dir"
    sync
    test ! -e "$dir"
fi
echo "PASS Xavier eMMC $1 8389156 bytes"
