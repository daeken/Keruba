#!/usr/bin/env bash
# Verify and host-test the M2b pure physical interval planner
# (`crates/memory-plan`, `docs/m2b-platform.md` §2).
#
# The same Verus source is verified with `--no-cheating`, compiled as host tests
# and executed. A structural probe then confirms the planner source contains no
# unchecked memory access or trusted escape hatch. No cargo and no network
# access. Host evidence only: nothing here runs a kernel or a guest.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

verus="${VERUS:-verus}"
lock="verification/toolchain.lock.json"

# No fallback: this slice is only meaningful under the pinned Rust and Verus
# release, so an unreadable lock is a hard failure, not a default.
if [ ! -r "$lock" ]; then
    echo "cannot read $lock; the pinned toolchain is required" >&2
    exit 1
fi
pins="$(python3 - "$lock" <<'EOF'
import json, sys
lock = json.load(open(sys.argv[1]))
print(lock["rust"], lock["verus"]["release"], lock["verus"]["commit"], sep="\t")
EOF
)" || { echo "cannot parse $lock; the pinned toolchain is required" >&2; exit 1; }
IFS=$'\t' read -r rust_pin verus_release verus_commit <<<"$pins"
if [ -z "$rust_pin" ] || [ -z "$verus_release" ] || [ -z "$verus_commit" ]; then
    echo "$lock does not name a Rust pin and a Verus release+commit" >&2
    exit 1
fi

export RUSTUP_TOOLCHAIN="$rust_pin"
# Use the solver in the pinned Verus distribution, not a local override.
unset VERUS_Z3_PATH

if ! "$verus" --version >/dev/null 2>&1; then
    echo "cannot run Verus at '$verus'; set VERUS (see docs/verification.md)" >&2
    exit 1
fi

actual="$(python3 - "$verus" <<'EOF'
import json, subprocess, sys
v = json.loads(subprocess.check_output([sys.argv[1], "--version", "--output-json"], text=True))["verus"]
print(v["version"], v["commit"], sep="\t")
EOF
)" || { echo "cannot read the Verus version at '$verus'" >&2; exit 1; }
IFS=$'\t' read -r actual_release actual_commit <<<"$actual"
if [ "$actual_release" != "$verus_release" ] || [ "$actual_commit" != "$verus_commit" ]; then
    echo "wrong Verus: need release $verus_release ($verus_commit)," >&2
    echo "got release $actual_release ($actual_commit)" >&2
    exit 1
fi

rustc_version="$(rustc --version)" || { echo "cannot run rustc" >&2; exit 1; }
case "$rustc_version" in
    "rustc $rust_pin "*) ;;
    *)
        echo "wrong rustc for the host tests: need $rust_pin, got '$rustc_version'" >&2
        exit 1
        ;;
    esac

# Scratch space: never delete a caller-supplied path, only the run directory
# this invocation creates.
base="${MEMORY_PLAN_OUT:-target/memory-plan}"
mkdir -p "$base"
out="$(mktemp -d "$base/run.XXXXXX")"
trap 'rm -rf "$out"' EXIT
mkdir -p "$out/tests"

src=crates/memory-plan/src/lib.rs

printf '== verify %s\n' "$src"
"$verus" --no-cheating --crate-type=lib --multiple-errors 5 --triggers-mode silent "$src"

printf '== host tests\n'
"$verus" --no-cheating --compile --test --triggers-mode silent --out-dir "$out/tests" "$src"
chmod +x "$out/tests/lib"
"$out/tests/lib" | tee "$out/tests.log"
if ! grep -q '^test result: ok\.' "$out/tests.log"; then
    echo "host tests did not report a clean result" >&2
    exit 1
fi
# The witness is what forbids a vacuous contract: an always-`Err` planner or a
# plan wide of the pinned geometry passes everything else. If the test were
# renamed, deleted or filtered out the run would still report a clean result, so
# require the exact line the harness emits for it.
witness='positive_witness_is_the_exact_literal_plan'
if ! grep -qxE "^test (tests::)?$witness \.\.\. ok$" "$out/tests.log"; then
    echo "the witness test '$witness' did not run and pass" >&2
    exit 1
fi

printf '== structural probe\n'
# The planner is geometry over plain values: no unchecked memory access, no
# trusted or unimplemented escape hatch (--no-cheating rejects those too), and no
# dependency on another Keruba crate.
forbidden='unsafe|#\[trusted\]|external_body|uninterp|admit\(|assume\('
if grep -nE "$forbidden" "$src"; then
    echo "$src contains a forbidden construct" >&2
    exit 1
fi
if grep -nE '^(extern crate|use) ' "$src" | grep -v 'use vstd::prelude::\*;' | grep -v 'extern crate std;'; then
    echo "$src must depend only on vstd and (in tests) std" >&2
    exit 1
fi

printf 'ok: M2b planner verified and host-tested\n'
