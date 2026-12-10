#!/usr/bin/env bash
# Full host gate for the M3 fixture planner.
#
#   bash crates/m3-fixture-plan/check.sh /path/to/frozen/fixture
#
# The synthetic tests need no external bytes and are also available as plain
# `cargo test` in this directory. The explicit real witness is mandatory here and
# is never skipped or substituted.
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

cd "$here"
export CARGO_TARGET_DIR="$here/target"

printf '== cargo test\n'
cargo test --locked --offline

printf '== cargo clippy\n'
cargo clippy --locked --offline --all-targets -- -D warnings

printf '== cargo fmt --check\n'
cargo fmt --check

printf '== structural probe\n'
src=src/lib.rs
grep -q '#!\[forbid(unsafe_code)\]' "$src"
if grep -nE '\bunsafe\s*(\{|fn|impl|extern|trait)' "$src"; then
    echo "$src contains an unsafe definition or block" >&2
    exit 1
fi
if grep -nE 'extern\s+crate|include_(bytes|str)!|\balloc::|\bstd::|#\[link' "$src"; then
    echo "$src depends on std/alloc, includes bytes, or links extern" >&2
    exit 1
fi
if grep -nE '^\[dependencies\]' Cargo.toml; then
    echo "the library must have no dependencies" >&2
    exit 1
fi

printf '== explicit real witness\n'
bash "$here/witness.sh" "$fixture"
