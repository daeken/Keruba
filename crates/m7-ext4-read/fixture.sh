#!/usr/bin/env bash
# Generate the two real ext4 witness images for the m7-ext4-read slice.
#
#   bash crates/m7-ext4-read/fixture.sh <outdir>
#
# The images are *not* tracked in this repository. This script rebuilds them from
# scratch inside a digest-pinned Debian image with no network access, no package
# installation, no root on the host, no mount and no loop device, and then
# requires the result to match the pinned SHA-256 values below byte for byte.
# A successful run is the offline replay: same tool, same recipe, same bytes.
#
# Determinism comes from two documented e2fsprogs behaviours plus a fixed input
# tree: `E2FSPROGS_FAKE_TIME` (the variable e2fsprogs' own regression tests use to
# pin timestamps) and `-U`/`-E hash_seed=` for the UUID and directory hash seed.
# The image is only reproducible under this pinned container; a different
# e2fsprogs may lay out the same content differently.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# Pinned provenance: the Debian arm64 bookworm image already present locally.
container="debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f"
fake_time=1700000000
uuid=11111111-2222-4333-8444-555555555555

# Pinned results. Regenerating on a different tool must fail here, loudly,
# instead of silently changing the bytes the witness admitted.
expected_1k="98d63809fa6a033952c6ee0107920d79e5e553185f2e6cf9a56969ba508cc75f"
expected_htree="5ddd0c2b5ae2f507be3e00167e97690cd1c2d35eb2443baa54a68e89b07ded83"

if [ "${1:-}" = "--inside" ]; then
    # ---- container side ---------------------------------------------------
    export E2FSPROGS_FAKE_TIME="$fake_time"
    export TZ=UTC
    out=/out
    work=/work
    rm -rf "$work"
    mkdir -p "$work"

    # Deterministic payloads. Nothing here is copied from an existing
    # filesystem: `mke2fs -d` walks a directory in readdir order, which is not
    # stable across container runs, so population uses an explicit-order
    # `debugfs` command file instead and the result is byte-reproducible.
    printf 'KERUBA-M7-EXT4\n' > "$work/hello.txt"
    perl -e 'print map { chr(($_ * 7 + 3) % 256) } 0 .. 1499' > "$work/two.bin"
    : > "$work/empty.bin"

    suffix=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
    for i in $(seq -w 0 79); do
        printf 'entry %s\n' "$i" > "$work/item-$i-$suffix"
    done

    {
        echo 'cd /'
        echo 'write /work/hello.txt hello'
        echo 'write /work/two.bin two'
        echo 'write /work/empty.bin empt'
        # debugfs takes `<name> <target>` for symlink, not the other way round.
        echo 'symlink link hello'
    } > "$work/cmds-1k.txt"
    {
        echo 'cd /'
        echo 'write /work/hello.txt hello'
        for i in $(seq -w 0 79); do
            echo "write /work/item-$i-$suffix item-$i-$suffix"
        done
    } > "$work/cmds-htree.txt"

    mkfs_1k=(
        mke2fs -q -F -t ext4 -b 1024 -I 128 -N 24
        -U "$uuid"
        -E "hash_seed=$uuid,root_owner=0:0,nodiscard"
        -O ^has_journal,^flex_bg,^metadata_csum,^64bit,^resize_inode,^orphan_file,^large_file,^huge_file,^sparse_super2
    )
    mkfs_htree=(
        mke2fs -q -F -t ext4 -b 1024 -I 128 -N 128
        -U "$uuid"
        -E "hash_seed=$uuid,root_owner=0:0,nodiscard"
        -O ^has_journal,^flex_bg,^metadata_csum,^64bit,^resize_inode,^orphan_file,^large_file,^huge_file,^sparse_super2
    )

    truncate -s 512k "$out/keruba-ext4-1k.img"
    "${mkfs_1k[@]}" "$out/keruba-ext4-1k.img"
    debugfs -w -f "$work/cmds-1k.txt" "$out/keruba-ext4-1k.img" \
        > "$work/debugfs-1k.log" 2>&1
    truncate -s 1024k "$out/keruba-ext4-1k-htree.img"
    "${mkfs_htree[@]}" "$out/keruba-ext4-1k-htree.img"
    debugfs -w -f "$work/cmds-htree.txt" "$out/keruba-ext4-1k-htree.img" \
        > "$work/debugfs-htree.log" 2>&1

    cd "$out"
    manifest="$out/MANIFEST.txt"
    {
        echo "m7-ext4-read witness fixture manifest"
        echo
        echo "generator: crates/m7-ext4-read/fixture.sh"
        echo "generator sha256: $(sha256sum /gen.sh | cut -d' ' -f1)"
        echo "container: $container"
        echo "container debian_version: $(cat /etc/debian_version)"
        echo "container arch: $(uname -m)"
        echo "mke2fs: $(mke2fs -V 2>&1 | sed -n 1p)"
        echo "debugfs: $(debugfs -V 2>&1 | sed -n 1p)"
        echo "e2fsprogs package: $(dpkg-query -W -f='${Version}' e2fsprogs)"
        echo "env: E2FSPROGS_FAKE_TIME=$fake_time TZ=UTC"
        echo "payload: item name suffix is $suffix (${#suffix} bytes)"
        echo
        echo "recipe 1k:"
        echo "  truncate -s 512k keruba-ext4-1k.img"
        echo "  ${mkfs_1k[*]} keruba-ext4-1k.img"
        echo "  debugfs -w -f <commands below> keruba-ext4-1k.img"
        sed 's/^/    /' "$work/cmds-1k.txt"
        echo "  debugfs output:"
        sed 's/^/    /' "$work/debugfs-1k.log"
        echo "recipe htree:"
        echo "  truncate -s 1024k keruba-ext4-1k-htree.img"
        echo "  ${mkfs_htree[*]} keruba-ext4-1k-htree.img"
        echo "  debugfs -w -f <commands below> keruba-ext4-1k-htree.img"
        sed 's/^/    /' "$work/cmds-htree.txt"
        echo "  debugfs output:"
        sed 's/^/    /' "$work/debugfs-htree.log"
        echo "payload 1k: hello (15 bytes), two (1500 bytes pattern), empt (0 bytes), link -> hello (fast symlink)"
        echo "payload htree: hello, plus 80 files item-NN-$suffix containing 'entry NN'"
        echo "payload generation: printf/perl only, no external fixture is copied"
        echo
        for image in keruba-ext4-1k.img keruba-ext4-1k-htree.img; do
            echo "== $image"
            echo "size: $(stat -c %s "$image") bytes"
            echo "sha256: $(sha256sum "$image" | cut -d' ' -f1)"
            echo "e2fsck -fn (a read-only consistency check, not our code):"
            e2fsck -fn "$image" 2>&1 | sed 's/^/  /'
            echo "dumpe2fs -h (selected):"
            dumpe2fs -h "$image" 2>/dev/null | grep -E \
                'Filesystem features|Filesystem state|Block count|Inode count|First block|Block size|Inode size|Inode blocks per group|Inodes per group|Blocks per group|Directory Hash Seed' \
                | sed 's/^/  /'
            echo "debugfs ls -l /:"
            debugfs -R 'ls -l /' "$image" 2>/dev/null | sed 's/^/  /'
            echo "debugfs ex /:"
            debugfs -R 'ex /' "$image" 2>/dev/null | sed 's/^/  /'
            echo "debugfs stat /:"
            debugfs -R 'stat /' "$image" 2>/dev/null | sed 's/^/  /'
            for name in hello two empt link; do
                echo "debugfs stat /$name:"
                debugfs -R "stat /$name" "$image" 2>/dev/null | sed 's/^/  /'
            done
            echo
        done
    } > "$manifest"

    echo "== generated"
    sha256sum keruba-ext4-1k.img keruba-ext4-1k-htree.img MANIFEST.txt
    exit 0
fi

if [ "$#" -ne 1 ]; then
    echo "usage: $0 <outdir>" >&2
    exit 2
fi

command -v docker >/dev/null 2>&1 || {
    echo "docker is required to regenerate the witness images; nothing is installed" >&2
    exit 1
}

outdir="$1"
mkdir -p "$outdir"
outdir="$(cd "$outdir" && pwd)"

rm -f "$outdir/keruba-ext4-1k.img" "$outdir/keruba-ext4-1k-htree.img" "$outdir/MANIFEST.txt"

docker run --rm --network none \
    -v "$here/fixture.sh:/gen.sh:ro" \
    -v "$outdir:/out" \
    "$container" bash /gen.sh --inside

hash_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}

actual_1k=$(hash_file "$outdir/keruba-ext4-1k.img")
actual_htree=$(hash_file "$outdir/keruba-ext4-1k-htree.img")
actual_manifest=$(hash_file "$outdir/MANIFEST.txt")

status=0
check() {
    if [ "$2" = "$3" ]; then
        echo "ok   $1 $2"
    else
        echo "FAIL $1: recipe produced $2, pinned $3" >&2
        status=1
    fi
}
check keruba-ext4-1k.img "$actual_1k" "$expected_1k"
check keruba-ext4-1k-htree.img "$actual_htree" "$expected_htree"
# The manifest embeds this script's digest, so it changes with any edit here;
# it is reported for the record, not used as a tripwire.
echo "info MANIFEST.txt $actual_manifest (recorded, not pinned)"
echo "manifest: $outdir/MANIFEST.txt"
exit "$status"
