#!/usr/bin/env bash
# Host gate for the M6 wire codecs: RFC 826 ARP and IPv4 ICMPv4 echo.
#
#   bash crates/m6-net-wire/check.sh
#
# Locked, offline, host-only evidence: pinned rustc, cargo test/clippy/fmt, a
# bare-metal `no_std` cross-build, a structural probe for unsafe/std/alloc or
# dependencies, the independent Python vector oracle, and a guard that the
# literal-vector and foreign-target tests actually ran. No QEMU, no device, no
# network, no packet is sent or captured.
#
# A checkout run refuses to proceed when this crate has modified or untracked
# non-ignored files: an untracked `build.rs`, test or source file would silently
# join the build and the test count. It still reads parent files (the
# rust-toolchain.toml pin, any .cargo configuration, the toolchain itself), so a
# run from a checked-out tree is not exact evidence even when this crate is
# clean. That guard and the fingerprints below are DIAGNOSTICS, not proof that
# the inputs are controlled. Git status does not list ignored files; the digest
# covers the contents of every regular file in this crate except target/, tracked
# or ignored (no symlinks, file modes, parent configuration, no environment), so
# it is neither a complete nor a controlled identity. KERUBA_REVISION is an
# unauthenticated caller label. Exact evidence requires an independently obtained
# archive of the exact commit under a controlled toolchain and environment.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
cd "$here"

printf '== revision and source identity\n'
if git -C "$root" rev-parse --git-dir >/dev/null 2>&1; then
    git -C "$root" rev-parse HEAD
    dirt="$(git -C "$root" status --porcelain --untracked-files=all -- "$here")"
    if [ -n "$dirt" ]; then
        printf '%s\n' "$dirt" >&2
        echo 'error: this crate has modified or untracked (non-ignored) files' >&2
        echo '       above. They would join the build and the tests, so a run from' >&2
        echo '       this tree is not trusted evidence. Commit them, or run the' >&2
        echo '       check from an independently obtained archive of the commit.' >&2
        exit 1
    fi
    echo 'diagnostic: no modified or untracked non-ignored files (ignored files, symlinks, modes, parent config and environment are not covered)'
    if [ -n "$(git -C "$root" status --porcelain --untracked-files=no)" ]; then
        echo 'warning: tracked files outside this crate are dirty; a run from this tree is not exact evidence, since parent files (rust-toolchain.toml, .cargo config) can differ from the commit' >&2
    fi
elif [ -n "${KERUBA_REVISION:-}" ]; then
    printf 'declared revision (unauthenticated caller label): %s\n' "$KERUBA_REVISION"
else
    echo 'no git metadata and KERUBA_REVISION unset: this tree has no revision identity; the digest below is diagnostic only'
fi

printf '== source tree (regular-file contents except target/, diagnostic only)\n'
find . -type f -not -path './target/*' | LC_ALL=C sort | while IFS= read -r f; do
    printf '%s\n' "${f#./}"
done
printf 'source-tree regular-file sha256 (diagnostic): %s\n' "$(find . -type f -not -path './target/*' | LC_ALL=C sort | while IFS= read -r f; do shasum -a 256 "$f"; done | shasum -a 256 | awk '{print $1}')"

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
witnesses='literal_broadcast_request_emits_exact_committed_reply foreign_target_protocol_address_is_refused_without_output icmp_echo_literal_vector_is_exact every_icmp_input_byte_is_handled_without_panic_or_partial_output'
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
shasum -a 256 testdata/broadcast-request.hex testdata/broadcast-reply.hex \
    testdata/icmp-echo-request.hex testdata/icmp-echo-reply.hex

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

printf 'ok: M6 wire codecs host-tested; no proof, no device, no packet\n'
