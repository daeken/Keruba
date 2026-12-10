#!/usr/bin/env bash
# Full host gate for the closed ext4 read slice.
#
#   bash crates/m7-ext4-read/check.sh /path/to/image-directory
#
# The synthetic tests need no external bytes and are also available as plain
# `cargo test` in this directory. The explicit real witness is mandatory here and
# is never skipped or substituted.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [ "$#" -ne 1 ]; then
    echo "usage: $0 /path/to/image-directory" >&2
    exit 2
fi

case "$1" in
    /*) images="$1" ;;
    *) images="$(pwd -P)/$1" ;;
esac

cd "$here"
export CARGO_TARGET_DIR="$here/target"

printf '== cargo test\n'
cargo test --locked --offline

printf '== cargo clippy\n'
cargo clippy --locked --offline --all-targets -- -D warnings

printf '== cargo fmt --check\n'
cargo fmt --check

printf '== structural probe\n'
grep -q '#!\[forbid(unsafe_code)\]' src/lib.rs
if grep -nE '\bunsafe\s*(\{|fn|impl|extern|trait)' src/lib.rs src/bin/ext4_witness.rs; then
    echo "the crate contains an unsafe definition or block" >&2
    exit 1
fi
if grep -nE 'extern\s+crate|include_(bytes|str)!|\balloc::|\bstd::' src/lib.rs; then
    echo "the library depends on std/alloc, includes bytes, or links extern" >&2
    exit 1
fi
if grep -nE '#\[link' src/lib.rs src/bin/ext4_witness.rs; then
    echo "the crate links an external library" >&2
    exit 1
fi
# The harness must stay a stdin-only checker: no path, no filesystem, no child
# process, so it cannot be used as a generic image reader.
if grep -nE '\bfs::|File::|OpenOptions|Command::|read_to_string|std::env::args_os' src/bin/ext4_witness.rs; then
    echo "the harness opens paths or spawns processes" >&2
    exit 1
fi
if grep -nE '^\[dependencies\]' Cargo.toml; then
    echo "the library must have no dependencies" >&2
    exit 1
fi
# No image may ever be tracked: witness bytes stay external and caller-named.
if git -C "$here" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    if git -C "$here" ls-files -- '*.img' '*.ext4' '*.image' | grep -q .; then
        echo "a filesystem image is tracked in git" >&2
        exit 1
    fi
else
    echo "info: checkout is not a git work tree; tracked-image probe skipped" >&2
fi

printf '== explicit real witness\n'
bash "$here/witness.sh" "$images"