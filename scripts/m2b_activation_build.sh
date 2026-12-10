#!/usr/bin/env bash
#
# Keruba M2b activation-only image: build and static contract check.
#
# This is a STATIC-ONLY command. It compiles the private `m2b-activation`
# crate for the pinned AArch64 bare-metal target, runs the synthetic
# loader-view regression `scripts/m2b_activation_static_test.py`, and then
# examines the linked ELF with `scripts/m2b_activation_static.py`. It never
# starts QEMU, never resumes a CPU and never takes any runtime evidence.
#
# Reasons this is deliberately not a boot script:
# * `docs/m2b-platform.md` section 1 requires a qualified same-child launcher
#   that does not exist yet, so there is no admissible way to run this image;
# * even a future qualified run would test activation only, not authority,
#   allocation, scoped retirement, or EL0.
#
# Exit codes
#   0  the image built and every static check passed
#   1  the build, the view regression or a static check failed
#   3  the environment is unusable (toolchain, target or disassembler missing,
#      a tool version differs from the pinned one, or a compiler override is set)
#   4  this script was called wrongly (it takes no arguments)

set -euo pipefail

if [ "$#" -ne 0 ]; then
    echo "usage: scripts/m2b_activation_build.sh" >&2
    exit 4
fi

cd "$(dirname "$0")/.."

# This pipeline pins the compiler `PATH` resolves and cannot vouch for an image
# another compiler built: cargo honours the five variables below, and the version
# checked here and the `llvm-objdump` the static check runs would then belong to
# a compiler that did not produce this ELF. Refusing before the build also keeps
# such an artifact out of the private target directory entirely.
for variable in RUSTC CARGO_BUILD_RUSTC RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER \
        CARGO_BUILD_RUSTC_WRAPPER; do
    value="${!variable-}"
    case "$value" in
        *[![:space:]]*) ;;
        # No non-space character: a blank value counts as unset, as in
        # `scripts/rust_tools.py` and `scripts/m2b_activation_static.py`.
        *) continue ;;
    esac
    echo "m2b-activation-build: $variable is set to '$value': this pipeline pins the compiler PATH resolves and cannot vouch for an image another one built - unset it" >&2
    exit 3
done

pinned_rustc='rustc 1.100.1 '
if ! version=$(rustc --version 2>/dev/null); then
    echo "m2b-activation-build: no rustc on PATH" >&2
    exit 3
fi
case "$version" in
    "$pinned_rustc"*) ;;
    *)
        echo "m2b-activation-build: rustc is not pinned 1.100.1: $version" >&2
        exit 3
        ;;
esac

# This target is part of the root pin (`rust-toolchain.toml`
# `targets = ["aarch64-unknown-none-softfloat"]`); only `x86_64-unknown-none`
# is an explicit `rustup target add` opt-in, and nothing here needs it. A
# missing core library for this target therefore means the pinned toolchain is
# broken: report it as an environment problem and never install or work around
# it.
target=aarch64-unknown-none-softfloat
if ! rustc --print target-list | grep -qx "$target"; then
    echo "m2b-activation-build: rustc does not know $target" >&2
    exit 3
fi
libdir=$(rustc --print target-libdir --target "$target")
shopt -s nullglob
cores=("$libdir"/libcore-*.rlib)
shopt -u nullglob
if [ "${#cores[@]}" -eq 0 ]; then
    echo "m2b-activation-build: the pinned toolchain has no core library for $target; the pin in rust-toolchain.toml is not intact" >&2
    exit 3
fi

# One private target directory: no shared or ambient CARGO_TARGET_DIR, and no
# artifacts that could be confused with the M1/M2 images under target/.
export CARGO_TARGET_DIR="$PWD/target/m2b-activation-static"

if ! cargo build --release --locked --offline --target "$target" \
        -p m2b-activation --features image; then
    echo "m2b-activation-build: build failed" >&2
    exit 1
fi

image="$CARGO_TARGET_DIR/$target/release/m2b-activation"
if [ ! -f "$image" ]; then
    echo "m2b-activation-build: no linked image at $image" >&2
    exit 1
fi

# The linked image is one section/load view; the rejection arms are exercised
# on synthetic views that need no toolchain.
if ! python3 scripts/m2b_activation_static_test.py; then
    echo "m2b-activation-build: loader-view regression failed" >&2
    exit 1
fi

exec python3 scripts/m2b_activation_static.py "$image"
