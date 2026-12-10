#!/usr/bin/env bash
# Build the Keruba M1 image.
#
# No cross toolchain, no objcopy, no external downloads: the image is linked by
# `rust-lld` (shipped with rustc) against kernel/linker.ld, using only the stock
# aarch64-unknown-none-softfloat target. See docs/boot-contract.md.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

cargo build --release --locked --offline -p kernel "$@"

elf="target/aarch64-unknown-none-softfloat/release/kernel"
printf 'image: %s\n' "$elf"
if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$elf"
else
    sha256sum "$elf"
fi