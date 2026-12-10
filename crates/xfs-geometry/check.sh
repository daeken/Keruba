#!/usr/bin/env bash
# Host-test the offline XFS v5 primary-superblock geometry decoder
# (`crates/xfs-geometry`, `docs/xfs-geometry.md`).
#
# Pinned Rust from `verification/toolchain.lock.json`, the host test target
# derived from the toolchain itself, a `no_std` build of the same source for the
# kernel target, a byte-for-byte check that the checked-in synthetic witness is
# exactly what `fixture/generate.py` produces, and structural probes for the two
# properties the claim depends on: no unchecked code and no dependencies.
#
# Host evidence only: nothing here reads a device, mounts a filesystem or runs a
# kernel, and nothing here proves anything. No network access.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

lock="verification/toolchain.lock.json"

# No fallback: the decoder is only meaningful under the pinned Rust, so an
# unreadable lock is a hard failure, not a default.
if [ ! -r "$lock" ]; then
    echo "cannot read $lock; the pinned toolchain is required" >&2
    exit 1
fi
rust_pin="$(python3 - "$lock" <<'EOF'
import json, sys
print(json.load(open(sys.argv[1]))["rust"])
EOF
)" || { echo "cannot parse $lock; the pinned toolchain is required" >&2; exit 1; }
if [ -z "$rust_pin" ]; then
    echo "$lock does not name a Rust pin" >&2
    exit 1
fi

export RUSTUP_TOOLCHAIN="$rust_pin"

rustc_version="$(rustc --version)" || { echo "cannot run rustc" >&2; exit 1; }
case "$rustc_version" in
    "rustc $rust_pin "*) ;;
    *)
        echo "wrong rustc: need $rust_pin, got '$rustc_version'" >&2
        exit 1
        ;;
esac

# The repository pins the AArch64 kernel target for every build, so the host
# test target must be named explicitly. Ask the toolchain rather than guessing.
host_triple="$(rustc -vV | sed -n 's/^host: //p')"
if [ -z "$host_triple" ]; then
    echo "cannot determine the host target from rustc -vV" >&2
    exit 1
fi

# Scratch space: never delete a caller-supplied path, only the run directory
# this invocation creates. The shared workspace target directory is left alone.
base="${XFS_GEOMETRY_OUT:-target/xfs-geometry}"
mkdir -p "$base"
out="$(mktemp -d "$base/run.XXXXXX")"
trap 'rm -rf "$out"' EXIT

# Cold build directory, so this also shows the crate builds offline from nothing.
export CARGO_TARGET_DIR="$out/target"
export CARGO_TERM_COLOR=never
# The source is warning-free; a new warning should fail the check rather than
# scroll past.
export RUSTFLAGS="${RUSTFLAGS:-} -D warnings"

printf '== host tests (%s)\n' "$host_triple"
cargo test --offline --locked --target "$host_triple" -p xfs-geometry \
    | tee "$out/host.log"
if ! grep -qE '^test result: ok\.' "$out/host.log"; then
    echo "host tests did not report a clean result" >&2
    exit 1
fi
if grep -qE '^test result: FAILED|^failures:' "$out/host.log"; then
    echo "host tests reported failures" >&2
    exit 1
fi
# The witness tests are what keep the suite non-vacuous: a decoder that always
# rejected would still report a clean result. Require the exact lines the harness
# prints for them, so a rename, deletion or filter cannot pass unnoticed.
for witness in fixture_decodes_to_exact_declared_profile \
               non_power_of_two_groups_decode_the_encoded_log_start \
               checksum_mismatch_is_only_a_rejection_when_demanded \
               fixture_geometry_is_independent_of_the_checksum_demand \
               hostile_bytes_are_rejected_or_decoded_without_trapping; do
    if ! grep -qxE "^test (tests::)?$witness \.\.\. ok$" "$out/host.log"; then
        echo "the witness test '$witness' did not run and pass" >&2
        exit 1
    fi
done

printf '== no_std build (aarch64-unknown-none-softfloat)\n'
cargo build --offline --locked --release -p xfs-geometry \
    --target aarch64-unknown-none-softfloat

printf '== fixture witness\n'
python3 crates/xfs-geometry/fixture/generate.py "$out/primary-sb-v5.bin"
if ! cmp -s "$out/primary-sb-v5.bin" crates/xfs-geometry/fixture/primary-sb-v5.bin; then
    echo "the fixture generator no longer produces the checked-in sector" >&2
    exit 1
fi
digest="$(python3 - "$out/primary-sb-v5.bin" <<'EOF'
import hashlib, sys
print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())
EOF
)"
if [ "$digest" != "e028cd9cc89db79026153f86b367bcfbd10aae51d337991c6562acf76174be1d" ]; then
    echo "fixture SHA-256 is $digest, not the pinned value" >&2
    exit 1
fi

printf '== structural probe\n'
src=crates/xfs-geometry/src
# No unchecked code, no trusted escape hatch and no panic path in the decoder.
# (`unsafe_code` in the forbid attribute is the only permitted spelling.)
if grep -nE '\bunsafe[[:space:]]*(\{|fn|impl|trait)|extern crate|\bassume\(|unimplemented!|unreachable!|panic!|todo!|std::arch' "$src/lib.rs"; then
    echo "$src/lib.rs contains a forbidden construct" >&2
    exit 1
fi
# Tests may assert by panicking; they must still not use unchecked code.
if grep -nE '\bunsafe[[:space:]]*(\{|fn|impl|trait)|extern crate|std::arch' "$src/tests.rs"; then
    echo "$src/tests.rs contains unchecked code" >&2
    exit 1
fi
if ! grep -q '^#!\[forbid(unsafe_code)\]$' "$src/lib.rs"; then
    echo "$src/lib.rs no longer forbids unsafe code" >&2
    exit 1
fi
# The `[dependencies]` section must stay empty: a dependency would enter the
# kernel image and the claim without review.
deps="$(sed -n '/^\[dependencies\]/,/^\[/p' crates/xfs-geometry/Cargo.toml | grep -vE '^\[dependencies\]$|^\[|^#|^$' || true)"
if [ -n "$deps" ]; then
    printf '%s\n' "$deps" >&2
    echo "crates/xfs-geometry/Cargo.toml declares a dependency" >&2
    exit 1
fi
tables="$(grep -cE '^\[(dev-|build-)?dependencies(\.[^]]*)?\]' crates/xfs-geometry/Cargo.toml || true)"
if [ "$tables" != "1" ]; then
    echo "crates/xfs-geometry/Cargo.toml must have exactly one [dependencies] table, found $tables" >&2
    exit 1
fi
# No hidden host I/O: the decoder must not reach a filesystem, process, thread,
# network or environment. Tests may only use std for their own assertions.
if grep -nE 'std::(fs|process|thread|net|env|io)\b' "$src/lib.rs"; then
    echo "$src/lib.rs reaches host I/O" >&2
    exit 1
fi

printf 'ok: XFS v5 geometry decoder host-tested, no_std, dependency-free\n'