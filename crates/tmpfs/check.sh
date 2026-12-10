#!/usr/bin/env bash
# Host-only: no Cargo workspace, guest, device, or kernel build.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

version="$(rustc --version)"
case "$version" in
    "rustc 1.100.1 "*) ;;
    *) echo "expected pinned Rust 1.100.1; got $version" >&2; exit 1 ;;
esac

out="$(mktemp -d "${TMPDIR:-/tmp}/keruba-tmpfs.XXXXXX")"
trap 'rm -rf -- "$out"' EXIT
rustc --edition 2024 --test -D warnings crates/tmpfs/src/lib.rs -o "$out/tmpfs-tests"
"$out/tmpfs-tests"
