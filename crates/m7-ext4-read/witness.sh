#!/usr/bin/env bash
# Explicit real-image witness for the closed ext4 read profile.
#
#   bash crates/m7-ext4-read/witness.sh /path/to/image-directory
#
# Builds the host harness offline, then hands the exact directory to witness.py,
# which owns custody and digest admission. The harness receives no path, no
# digest and no caller-selected executable; there is no path fallback, no mount
# and no QEMU.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [ "$#" -ne 1 ]; then
    echo "usage: $0 /path/to/image-directory" >&2
    exit 2
fi

# Anchor relative paths at the physical caller cwd without normalizing their
# components: the original lookup may traverse a symlink before `..`.
case "$1" in
    /*) images="$1" ;;
    *) images="$(pwd -P)/$1" ;;
esac

host="$(rustc -vV | sed -n 's/^host: //p')"
if [ -z "$host" ]; then
    echo "cannot determine the host target from rustc -vV" >&2
    exit 1
fi

cd "$here"
export CARGO_TARGET_DIR="$here/target"
cargo build --locked --offline --quiet --manifest-path "$here/Cargo.toml" \
    --bin ext4-witness --target "$host"

# witness.py derives the same harness path from this directory and the host
# triple, and accepts no executable override.
exec python3 "$here/witness.py" "--dir=$images"