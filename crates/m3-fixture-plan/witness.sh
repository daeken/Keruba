#!/usr/bin/env bash
# Explicit real-artifact witness for the frozen M3 fixture.
#
#   bash crates/m3-fixture-plan/witness.sh /path/to/fixture
#
# Builds the host harness offline, then hands the exact path to witness.py, which
# owns custody and digest admission. No path fallback, no re-bake, no QEMU.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [ "$#" -ne 1 ]; then
    echo "usage: $0 /path/to/frozen/fixture" >&2
    exit 2
fi

# Resolve the caller's path before any chdir, so a relative argument keeps
# meaning what it meant in the caller's working directory.
case "$1" in
    /*) fixture="$1" ;;
    *) fixture="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")" ;;
esac

host="$(rustc -vV | sed -n 's/^host: //p')"
if [ -z "$host" ]; then
    echo "cannot determine the host target from rustc -vV" >&2
    exit 1
fi

cd "$here"
export CARGO_TARGET_DIR="$here/target"
cargo build --locked --offline --quiet --manifest-path "$here/Cargo.toml" \
    --bin m3-real-witness --target "$host"

# The harness is fixed by this directory and the host triple; witness.py derives
# the same path and accepts no executable override.
exec python3 "$here/witness.py" "--path=$fixture"
