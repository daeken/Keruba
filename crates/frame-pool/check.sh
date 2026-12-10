#!/usr/bin/env bash
# Full gate for the M2b scratch frame-pool slice.
#
#   bash crates/frame-pool/check.sh [frame_smoke.py options]
#
# Host evidence: the pinned Rust compiler, the host unit tests of the lifecycle
# core, clippy and rustfmt, a structural probe that the core contains no
# unchecked memory access or escape hatch, a `no_std` build for the bare-metal
# target, and finally the composed QEMU probe (`frame_smoke.py`), which builds the
# opt-in `m2b-frame-probe` image and requires its exact serial lines. Nothing here
# is a proof: `docs/m2b-frame-pool.md` is the normative text and the inventory row
# stays `specified_unverified`.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
here=crates/frame-pool
lock=verification/toolchain.lock.json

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
# The export and the version check above bind the `rustc` PATH resolves with
# RUSTUP_TOOLCHAIN set; an exported RUSTC is not checked here. Cargo honours
# RUSTC, so a compiler outside the pinned rust-version stops the build below with
# "rustc ... is not supported" (exit 101); one that satisfied rust-version would
# go unchecked.
host="$(rustc -vV | sed -n 's/^host: //p')"
if [ -z "$host" ]; then
    echo "cannot determine the host triple" >&2
    exit 1
fi

# Scratch space: only the run directory this invocation creates is removed.
base=target/frame-pool
mkdir -p "$base"
# Absolute: the `no_std` build below runs from another directory.
out="$(mktemp -d "$PWD/$base/run.XXXXXX")"
trap 'rm -rf "$out"' EXIT

printf '== host tests (%s)\n' "$host"
(
    cd "$here"
    CARGO_TARGET_DIR="$PWD/target" cargo test --locked --offline --target "$host"
) | tee "$out/tests.log"
if ! grep -q '^test result: ok\.' "$out/tests.log"; then
    echo "host tests did not report a clean result" >&2
    exit 1
fi
# The A/B discriminator is the witness: it walks the whole section-4 model. If it
# were renamed, deleted or filtered out the run would still be clean, so require
# the exact line the harness emits for it.
witness='the_ab_discriminator_produces_b_and_refuses_a'
if ! grep -qxE "^test (tests::)?$witness \.\.\. ok$" "$out/tests.log"; then
    echo "the witness test '$witness' did not run and pass" >&2
    exit 1
fi

printf '== clippy and formatting\n'
(
    cd "$here"
    CARGO_TARGET_DIR="$PWD/target" cargo clippy --locked --offline \
        --all-targets --target "$host" -- -D warnings
    cargo fmt --check
)

printf '== structural probe\n'
lib="$here/src/lib.rs"
grep -q '#!\[forbid(unsafe_code)\]' "$lib"
grep -q '#!\[cfg_attr(not(test), no_std)\]' "$lib"
if grep -nE '\bunsafe\b' "$lib" "$here/src/tests.rs"; then
    echo "the frame-pool core mentions unsafe" >&2
    exit 1
fi
if grep -nE '^(extern crate|use) ' "$lib" | grep -v '^.*use core::' ; then
    echo "the frame-pool core depends on something outside core" >&2
    exit 1
fi
if grep -nE '\b(std|alloc)::|include_(bytes|str)!|#\[link' "$lib" "$here/src/tests.rs"; then
    echo "the frame-pool core uses std/alloc, includes bytes or links a library" >&2
    exit 1
fi
if grep -nE '^\[dependencies\]' "$here/Cargo.toml"; then
    echo "the frame-pool core must have no dependencies" >&2
    exit 1
fi

printf '== no_std build for the bare-metal target\n'
(
    cd "$here"
    CARGO_TARGET_DIR="$out/bare" cargo build --lib --release --locked --offline \
        --target aarch64-unknown-none-softfloat
)
test -f "$out/bare/aarch64-unknown-none-softfloat/release/libframe_pool.rlib"

printf '== image hygiene\n'
grep -q '#!\[deny(unsafe_code)\]' kernel/m2b-frame-probe/src/main.rs
# Only `image.rs` may contain unchecked memory access. The inert non-AArch64
# stub uses `#[unsafe(naked)]`/`#[unsafe(no_mangle)]` attributes, which the lint
# requires of any naked function and which are not an unsafe block; the probe is
# for unsafe blocks, unsafe fns/impls and unsafe extern declarations.
if grep -nE '(^|[^\[])\bunsafe\s*(\{|fn\b|impl\b|extern\b)' \
        kernel/m2b-frame-probe/src/main.rs \
        kernel/m2b-frame-probe/src/other_arch.rs; then
    echo "only kernel/m2b-frame-probe/src/image.rs may contain unsafe code" >&2
    exit 1
fi

printf '== composed QEMU probe\n'
python3 "$here/frame_smoke.py" "$@"

printf 'ok: M2b frame-pool core host-tested and the probe booted\n'
