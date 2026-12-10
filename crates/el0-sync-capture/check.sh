#!/usr/bin/env bash
# Full gate for the M3 lower-AArch64 synchronous capture fragment.
#
#   bash crates/el0-sync-capture/check.sh
#
# This gate is static: it assembles one non-bootable AArch64 `ET_REL` object with
# the pinned toolchain, audits every saved register, offset, relocation and
# branch against `docs/m3-el0-sync-capture.md`, and then rebuilds eighteen
# deliberately broken sources to show each check is load-bearing. Nothing is
# booted, no vector table is installed and no guest runs: there is no image, no
# linker script and no launcher, by construction and by design.
#
# Nothing here is a proof. The contract stays `specified_unverified` in
# `verification/inventory.json`.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
here=crates/el0-sync-capture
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

# One compiler choice for the whole gate: `scripts/rust_tools.py` resolves it the
# same way every other smoke does and refuses a compiler-wrapper variable, so the
# assembler below and the LLVM tools that audit it are the same toolchain.
tools="$(python3 - "$here" <<'EOF' || exit 3
import sys
sys.path.insert(0, "scripts")
import rust_tools

readobj, problem = rust_tools.llvm_tool("llvm-readobj")
if problem is not None:
    print(problem, file=sys.stderr)
    sys.exit(1)
objdump, problem = rust_tools.llvm_tool("llvm-objdump")
if problem is not None:
    print(problem, file=sys.stderr)
    sys.exit(1)
objcopy, problem = rust_tools.llvm_tool("llvm-objcopy")
if problem is not None:
    print(problem, file=sys.stderr)
    sys.exit(1)
print(readobj)
print(objdump)
print(objcopy)
EOF
)" || { echo "el0-sync-capture: environment problem: cannot resolve the pinned LLVM tools" >&2
       exit 3; }

readobj="$(printf '%s\n' "$tools" | sed -n 1p)"
objdump="$(printf '%s\n' "$tools" | sed -n 2p)"
objcopy="$(printf '%s\n' "$tools" | sed -n 3p)"
if [ -z "$readobj" ] || [ -z "$objdump" ] || [ -z "$objcopy" ]; then
    echo "el0-sync-capture: environment problem: the pinned toolchain is missing one of llvm-readobj, llvm-objdump or llvm-objcopy" >&2
    exit 3
fi

printf '== assembler and tools (%s)\n' "$rust_pin"
# The compiler that assembles the bytes has to be the pinned one, not merely one
# that satisfies `rust-version`: `RUSTC` may name another release, and the object
# this gate audits would then be that compiler's output while
# `TOOL-RUST-LLVM-SYNC` names the pin. A mismatch is an environment problem
# (exit 3), as in the other pinned gates.
python3 - "$rust_pin" <<'EOF'
import sys
sys.path.insert(0, "scripts")
import rust_tools

pin = sys.argv[1]
exe, source = rust_tools.rustc_program()
# `compiler_version` returns `(line, attribution)`: the second value names the
# variable that chose the compiler (None when the choice was plain `rustc` on
# PATH). It is not an error report - reading it as one made this check exit 3
# for every override, including the pinned binary itself.
version, attribution = rust_tools.compiler_version()
if not version.startswith("rustc "):
    print("cannot read the compiler version: %s (chosen by %s)"
          % (version, source), file=sys.stderr)
    sys.exit(3)
if not version.startswith("rustc %s " % pin):
    print("the compiler is %r, not the pinned %s (chosen by %s)"
          % (version, pin, source), file=sys.stderr)
    sys.exit(3)
print("  rustc: %s" % version)
print("  chosen by: %s" % source)
EOF

printf '== static audit and mutations\n'
python3 "$here/capture_check.py" --mutations --readobj "$readobj" --objdump "$objdump" \
    --objcopy "$objcopy" --crate "$here"

printf 'el0-sync-capture: PASS\n'
