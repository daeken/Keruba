#!/usr/bin/env bash
# Build either a raw arm64 Image or an x86-64 PVH ELF.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
profile=image
target=aarch64-unknown-none-softfloat
disk=
dynamic=
large=
server=
bootstrap=
trace=
diagnostics=
paired=
provenance=
objcopy=
usage() {
    echo "usage: $0 [--x86_64] [--network] [--disk] [--dynamic-ram | --dynamic-disk] [--large-root | --server-root | --bootstrap] [--trace] [--diagnostics] [--paired] [--provenance FILE]" >&2
    exit 2
}
while [[ $# -gt 0 ]]; do
    case "$1" in
        --network) profile=network ;;
        --x86_64) target=x86_64-unknown-none ;;
        --disk) disk=,disk ;;
        --dynamic-ram) dynamic=,dynamic-ram ;;
        --dynamic-disk) disk=,disk; dynamic=,dynamic-disk ;;
        --large-root) disk=,disk; large=,large-root ;;
        --server-root) disk=,disk; large=,large-root; server=,server-root ;;
        --bootstrap) profile=network; disk=,disk; large=,large-root; server=,server-root; bootstrap=,bootstrap ;;
        --trace) trace=,trace ;;
        --diagnostics) diagnostics=,diagnostics ;;
        --paired) paired=,pair-stats ;;
        --provenance)
            [[ -z $provenance && -n ${2:-} ]] || usage
            provenance="$2"
            shift ;;
        *) usage ;;
    esac
    shift
done
if [[ -n $dynamic && -n $bootstrap ]]; then
    echo '--bootstrap uses its own memory banks' >&2
    exit 2
fi
if [[ -n $dynamic && -n $disk ]]; then dynamic=,dynamic-disk; fi
if [[ -n $provenance && ( -n $dynamic || $profile != network || -z $server || -n $bootstrap || -n $trace || -n $diagnostics || -n $paired ) ]]; then
    echo '--provenance requires the standard --network --server-root build' >&2
    exit 2
fi
if [[ $target != x86_64-unknown-none ]]; then
    objcopy="$(python3 -B - <<'PY'
from scripts.rust_tools import llvm_tool
tool, error = llvm_tool("llvm-objcopy")
if error:
    raise SystemExit(error)
print(tool)
PY
)"
fi
dest="$PWD/target/linux/$profile$disk$dynamic$large$server$bootstrap$trace$diagnostics$paired"
if [[ $target == x86_64-unknown-none ]]; then dest="$dest/x86_64"; fi
if [[ -n $provenance ]]; then
    metadata=(python3 -B scripts/linux_build_provenance.py "${target%%-*}" "$provenance")
    if [[ -n $objcopy ]]; then metadata+=(--objcopy "$objcopy"); fi
    context="$("${metadata[@]}")"
    mkdir -p "$dest"
    dest="$(mktemp -d "$dest/provenance.XXXXXXXX")"
    export CARGO_INCREMENTAL=0
fi
if [[ $profile == network ]]; then
    build=(--manifest-path kernel/linux-net/Cargo.toml)
    # Dependency panic locations would otherwise embed the builder's home
    # directory. Append to the target flags already set in .cargo/config.toml.
    registry_flags="$(python3 -B - "$target" <<'PY'
import json
import os
import sys
from pathlib import Path

home = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
# Cargo can preserve a symlink spelling such as /tmp on macOS.
src = home.absolute() / "registry/src"
paths = dict.fromkeys((src, src.resolve()))
flags = [f"--remap-path-prefix={p}=/cargo/registry/src" for p in paths]
print(f"target.{sys.argv[1]}.rustflags=" + json.dumps(flags, ensure_ascii=False))
PY
)"
    build+=(--config "$registry_flags")
    if [[ -n $trace ]]; then build+=(--features trace); fi
    if [[ -n $diagnostics ]]; then build+=(--features diagnostics); fi
    if [[ -n $paired ]]; then build+=(--features pair-stats); fi
    if [[ -n $disk ]]; then build+=(--features disk); fi
    if [[ -n $dynamic ]]; then build+=(--features "${dynamic#,}"); fi
    if [[ -n $large ]]; then build+=(--features large-root); fi
    if [[ -n $server ]]; then build+=(--features server-root); fi
    if [[ -n $bootstrap ]]; then build+=(--features bootstrap); fi
else
    build=(-p keruba-linux --features "image$disk$dynamic$large$server$trace$diagnostics$paired")
fi
CARGO_TARGET_DIR="$dest" cargo build --offline --locked --release --target "$target" --bin keruba-linux "${build[@]}"
elf="$dest/$target/release/keruba-linux"
image="$elf"
if [[ $target != x86_64-unknown-none ]]; then
    tmp="$(mktemp "$dest/Image.XXXXXXXX")"
    trap 'rm -f "$tmp"' EXIT
    "$objcopy" -O binary "$elf" "$tmp"
    mv "$tmp" "$dest/Image"
    image="$dest/Image"
fi
if [[ -n $diagnostics ]]; then
    python3 -B scripts/linux_diagnostics.py layout "$elf" "$image"
fi
if [[ -n $provenance ]]; then
    "${metadata[@]}" --kernel "$image" <<< "$context"
fi
printf "%s\n" "$image"
