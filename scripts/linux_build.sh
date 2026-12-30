#!/usr/bin/env bash
# Build a raw arm64 Image and keep its ELF for inspection.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
profile=image
trace=
for arg; do
    case "$arg" in
        --network) profile=network ;;
        --trace) trace=,trace ;;
        *) echo "usage: $0 [--network] [--trace]" >&2; exit 2 ;;
    esac
done
objcopy="$(python3 -B - <<'PY'
from scripts.rust_tools import llvm_tool
tool, error = llvm_tool("llvm-objcopy")
if error:
    raise SystemExit(error)
print(tool)
PY
)"
dest="$PWD/target/linux/$profile$trace"
if [[ $profile == network ]]; then
    build=(--manifest-path kernel/linux-net/Cargo.toml)
    if [[ -n $trace ]]; then build+=(--features trace); fi
else
    build=(-p keruba-linux --features "image$trace")
fi
CARGO_TARGET_DIR="$dest" cargo build --offline --locked --release --bin keruba-linux "${build[@]}"
elf="$dest/aarch64-unknown-none-softfloat/release/keruba-linux"
tmp="$(mktemp "$dest/Image.XXXXXXXX")"
trap 'rm -f "$tmp"' EXIT
"$objcopy" -O binary "$elf" "$tmp"
mv "$tmp" "$dest/Image"
printf "%s\n" "$dest/Image"
