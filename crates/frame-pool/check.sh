#!/usr/bin/env bash
# Full gate for the M2b scratch frame-pool slice.
#
#   bash crates/frame-pool/check.sh [smoke options]
#
# Options are forwarded to all three smoke runners, which accept the same
# surface (`--qemu`, `--timeout`, `--settle`, `--no-build`, `--log-dir`,
# `--run`). Each runner has its own default target and log directory, so no
# image can stand in for another. An option only one runner knows
# (`terminal_smoke.py`'s `--target-dir`, `vector_gate_smoke.py`'s
# `--build-root`) cannot be passed through this script: the earlier runners
# refuse an option they do not define.
#
# Host evidence: the pinned Rust compiler, the host unit tests of the lifecycle
# core, clippy and rustfmt, a structural probe that the core contains no
# unchecked memory access or escape hatch, a `no_std` build for the bare-metal
# target, a static audit of the vector table and the one recoverable handler
# (`handler_check.py`, which also rebuilds twelve broken sources), the composed
# QEMU probe (`frame_smoke.py`), which builds the opt-in `m2b-frame-probe` image,
# decodes every unit of its executable section including the `.word` literal
# pool, refuses atomic RMW and branches into data, and requires its exact serial
# lines, and the second, separately built terminal-slot panic image
# (`terminal_smoke.py`), which executes one of the fifteen terminal vector slots
# and must stop at the banner. Both runners also plant atomic encodings, an
# undecodable word nothing names, and a branch in their own non-instruction words
# and show the audit refusing them. The third runner (`vector_gate_smoke.py`)
# builds fourteen images - the four current-EL IRQ/FIQ rows and the six lower-EL
# slots (synchronous `svc`, IRQ and FIQ at EL0, three in AArch64 and three in
# AArch32, each entered by its own `eret`), with their GIC setup, and four
# deliberately wrong expectations, one per compared field - and requires each to
# reach the gate and compare slot kind, SPSR, ELR and acknowledged INTID.
# Nothing here is a proof: `docs/m2b-frame-pool.md` is the normative text and the
# inventory row stays `specified_unverified`.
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
if grep -nE '\bunsafe\b' "$here"/src/*.rs; then
    echo "the frame-pool core mentions unsafe" >&2
    exit 1
fi
if grep -nE '^[[:space:]]*(extern crate|use) ' "$here"/src/*.rs | grep -vE 'use (core|super|crate)::' ; then
    echo "the frame-pool core depends on something outside core" >&2
    exit 1
fi
if grep -nE '\b(std|alloc)::|include_(bytes|str)!|#\[link' "$here"/src/*.rs; then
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
grep -q '#!\[deny(unsafe_code)\]' kernel/m2b-frame-probe/src/panic_main.rs
grep -q '#!\[deny(unsafe_code)\]' kernel/m2b-frame-probe/src/vector_main.rs
# Only `image.rs` (the clean image), `panic_image.rs` (the terminal-slot panic
# image) and `vector_image.rs` (the vector-gate image) may contain unchecked
# memory access. The inert non-AArch64 stub
# uses `#[unsafe(naked)]`/`#[unsafe(no_mangle)]` attributes, which the lint
# requires of any naked function and which are not an unsafe block; the probe is
# for unsafe blocks, unsafe fns/impls and unsafe extern declarations.
if grep -nE '(^|[^\[])\bunsafe\s*(\{|fn\b|impl\b|extern\b)' \
        kernel/m2b-frame-probe/src/main.rs \
        kernel/m2b-frame-probe/src/panic_main.rs \
        kernel/m2b-frame-probe/src/vector_main.rs \
        kernel/m2b-frame-probe/src/other_arch.rs; then
    echo "only kernel/m2b-frame-probe/src/image.rs, src/panic_image.rs and" \
        "src/vector_image.rs may contain unsafe code" >&2
    exit 1
fi

printf '== vector and handler audit\n'
# The same compiler choice as every other gate: `scripts/rust_tools.py` resolves
# the LLVM tools beside the compiler cargo would run and refuses a compiler
# wrapper, so the object under audit and the tools that read it belong together.
tool_paths="$(python3 - <<'EOF' || exit 3
import sys
sys.path.insert(0, "scripts")
import rust_tools

for name in ("llvm-readobj", "llvm-objdump"):
    path, problem = rust_tools.llvm_tool(name)
    if problem is not None:
        print(problem, file=sys.stderr)
        sys.exit(1)
    print(path)
EOF
)" || { echo "frame-pool: environment problem: cannot resolve the pinned LLVM tools" >&2
       exit 3; }
readobj="$(printf '%s\n' "$tool_paths" | sed -n 1p)"
objdump="$(printf '%s\n' "$tool_paths" | sed -n 2p)"
if [ -z "$readobj" ] || [ -z "$objdump" ]; then
    echo "frame-pool: environment problem: the pinned toolchain has no llvm-readobj or llvm-objdump" >&2
    exit 3
fi
python3 "$here/handler_check.py" --mutations --readobj "$readobj" --objdump "$objdump"

printf '== composed QEMU probe\n'
# `--mutations` replays the executable-section evidence: three atomic encodings
# (one per family), one undecodable word nothing names, and one branch planted in
# the image's own non-instruction words must each be refused for the stated
# reason before the image boots.
python3 "$here/frame_smoke.py" --mutations "$@"

# The terminal-slot panic image is a second build of the same package with its
# own linker script, its own digest and its own exact oracle. `--mutations` also
# shows the audit refusing each planted image and oracle defect.
printf '== terminal-slot panic probe\n'
python3 "$here/terminal_smoke.py" --mutations "$@"

# The vector-gate probe is a third build of the same package: fourteen images,
# each with its own linker script, digest and exact oracle. `--mutations` also
# shows the audit refusing each planted image, oracle and word defect.
printf '== vector-gate probe (current-EL and lower-EL rows)\n'
python3 "$here/vector_gate_smoke.py" --mutations "$@"

printf 'ok: M2b frame-pool core host-tested, all three probe images booted\n'
