#!/bin/sh
# SPDX-License-Identifier: MIT
# Generate Keruba 4f701da Rust integration test prerequisites on an x86-64 Linux host.
# Invoke with a primary or supplementary kvm group. QEMU uses 1 vCPU and 512 MiB.
set -eu
if [ "$#" -ne 4 ]; then
    echo "usage: $0 NEW_OUTPUT_DIR PINNED_BUSYBOX LINUX_BZIMAGE QEMU_X86_64" >&2
    exit 2
fi

umask 027
repo=$(realpath "$(dirname "$0")/../..")
out=$(realpath -m "$1")
busybox=$(realpath -e "$2")
linux=$(realpath -e "$3")
qemu=$(realpath -se "$4")
export PATH="/usr/sbin:/sbin:$PATH" LC_ALL=C TZ=UTC
cd "$repo"
mkdir "$out"
mkdir "$out/inputs"
export TMPDIR="$out"
inputs="$out/inputs"
ext4="$repo/compat/ext4"

# Use the exact fixture geometry and feature profiles from test_host.py.
python3 -B - "$ext4" "$inputs" "$busybox" <<'PYTHON'
from pathlib import Path
import sys

sys.path.insert(0, sys.argv[1])
import fixture
import test_host

out, busybox = map(Path, sys.argv[2:])
common = {"busybox": busybox, "x86": True}
fixture.create(out / "classic.img", **common)
fixture.create(out / "modern.img", modern=True, **common)
fixture.create(out / "large.img", size_mib=8, inodes=4096, empty=True, modern=True, **common)
fixture.create(out / "grouped.img", modern=True, inodes=4096, blocks_per_group=1536, **common)
test_host.explicit_seed(out / "modern.img", out / "seed.img", x86=True)
for name in ("classic", "modern", "large", "grouped"):
    test_host.check_image(out / f"{name}.img", x86=True)
PYTHON

# Both project drivers boot only against disposable files with -nic none.
set -- --x86_64 --accel kvm --cpus 1 --inodes 4096 --timeout 80 \
    --busybox "$busybox" --linux-image "$linux" --qemu "$qemu"
python3 -B "$ext4/journal_specimen.py" "$@" --out "$out/journal"
python3 -B "$ext4/test_orphan.py" "$@" --linux-only --out "$out/orphan"

for name in clean forced recovered; do
    cp --reflink=auto --sparse=always "$out/journal/$name.img" "$inputs/$name.img"
done
cp --reflink=auto --sparse=always "$out/orphan/forced.img" "$inputs/orphan.img"
cp --reflink=auto --sparse=always "$out/orphan/recovered-linux.img" "$inputs/freed.img"

{
    mke2fs -V 2>&1
    "$qemu" --version
    sha256sum "$busybox" "$linux"
} > "$out/tools.txt"
cd "$inputs"
sha256sum -- *.img > SHA256SUMS
sha256sum -c SHA256SUMS
