#!/usr/bin/env bash
# Host gate for the M6 ARP wire slice.
#
#   bash crates/m6-net-wire/check.sh
#
# Locked, offline, host-only evidence: pinned rustc, cargo test/clippy/fmt, a
# bare-metal `no_std` cross-build, a structural probe for unsafe/std/alloc or
# dependencies, the independent Python vector oracle, and a guard that the
# literal-vector and foreign-target tests actually ran. No QEMU, no device, no
# network, no packet is sent or captured.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
cd "$here"

printf '== revision\n'
git -C "$root" rev-parse HEAD
if [ -n "$(git -C "$root" status --porcelain --untracked-files=no)" ]; then
    echo 'warning: tracked files are dirty; this is not exact-commit evidence' >&2
fi

rust_pin="$(sed -n 's/^channel = "\(.*\)"$/\1/p' "$root/rust-toolchain.toml")"
if [ -z "$rust_pin" ]; then
    echo "cannot read the rust channel pin from $root/rust-toolchain.toml" >&2
    exit 1
fi
rust_actual="$(rustc --version)"
case "$rust_actual" in
    "rustc $rust_pin "*) ;;
    *)
        echo "wrong rustc: need $rust_pin, got '$rust_actual'" >&2
        exit 1
        ;;
    esac
printf 'rustc: %s\n' "$rust_actual"
printf 'cargo: %s\n' "$(cargo --version)"
printf 'python: %s\n' "$(python3 --version)"

host="$(rustc -vV | sed -n 's/^host: //p')"
if [ -z "$host" ]; then
    echo 'cannot determine the host target from rustc -vV' >&2
    exit 1
fi

printf '== dependency tree\n'
cargo tree --locked --offline
if cargo tree --locked --offline --edges normal 2>/dev/null | grep -qv '^m6-net-wire v'; then
    echo 'unexpected dependency in the normal graph' >&2
    exit 1
fi

printf '== cargo test (locked, offline, host %s)\n' "$host"
mkdir -p target
cargo test --locked --offline --target "$host" 2>&1 | tee target/test.log
witnesses='literal_broadcast_request_emits_exact_committed_reply foreign_target_protocol_address_is_refused_without_output'
for witness in $witnesses; do
    if ! grep -qxE "^test $witness \\.\\.\\. ok$" target/test.log; then
        echo "the required test '$witness' did not run and pass" >&2
        exit 1
    fi
done

printf '== cargo clippy\n'
cargo clippy --locked --offline --target "$host" --all-targets -- -D warnings

printf '== cargo fmt --check\n'
cargo fmt --check

printf '== bare-metal no_std build\n'
cargo build --locked --offline --lib --target aarch64-unknown-none-softfloat

printf '== vector digests\n'
shasum -a 256 testdata/broadcast-request.hex testdata/broadcast-reply.hex

printf '== independent Python vector oracle\n'
python3 vectors.py

printf '== structural probe\n'
src=src/lib.rs
grep -q '#!\[no_std\]' "$src"
grep -q '#!\[forbid(unsafe_code)\]' "$src"
if grep -nE '\bunsafe\s*(\{|fn|impl|extern|trait)' "$src"; then
    echo "$src contains an unsafe definition or block" >&2
    exit 1
fi
if grep -nE 'extern\s+crate|include_(bytes|str)!|\balloc::|\bstd::|#\[link' "$src"; then
    echo "$src depends on std/alloc, includes bytes, or links extern" >&2
    exit 1
fi
if grep -nE '^\s*\[(build-|dev-)?dependencies' Cargo.toml; then
    echo 'the library must have no dependencies' >&2
    exit 1
fi

printf 'ok: M6 ARP wire slice host-tested; no proof, no device, no packet\n'
