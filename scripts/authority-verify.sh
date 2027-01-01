#!/usr/bin/env bash
# Verify and host-test the M2a authority slice (docs/authority-slice.md).
#
# The same Verus source is verified, compiled as host tests and executed.
# Negative compile probes then confirm that handles, contexts and the core state
# cannot be constructed outside the crate and that the host instance-id source is
# private, and a positive probe confirms the documented public API is usable. No
# cargo and no network access.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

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
        echo "wrong rustc for the compile probes: need $rust_pin, got '$rustc_version'" >&2
        exit 1
        ;;
    esac

case "$verus" in
    */*) verus_dir="$(cd "$(dirname "$verus")" && pwd)" ;;
    *) verus_dir="$(dirname "$(command -v "$verus")")" ;;
esac

# Scratch space: never delete a caller-supplied path, only the run directory
# this invocation creates.
base="${AUTHORITY_OUT:-target/authority-slice}"
mkdir -p "$base"
out="$(mktemp -d "$base/run.XXXXXX")"
trap 'rm -rf "$out"' EXIT
mkdir -p "$out/tests" "$out/rlib"

src=crates/authority/src/lib.rs

printf '== verify %s\n' "$src"
"$verus" --no-cheating --crate-type=lib --multiple-errors 5 "$src"

printf '== host tests\n'
"$verus" --no-cheating --compile --test --out-dir "$out/tests" "$src"
chmod +x "$out/tests/lib"
"$out/tests/lib"

printf '== external construction\n'
"$verus" --no-cheating --compile --crate-type=lib --out-dir "$out/rlib" "$src"
libraries=("$out"/rlib/*.rlib)
if [[ ${#libraries[@]} != 1 || ! -f "${libraries[0]}" ]]; then
    echo "expected one compiled authority library" >&2
    exit 1
fi
cp "${libraries[0]}" "$out/rlib/libauthority.rlib"

rustc_probe=(rustc --edition 2021 --emit=metadata
    -L "dependency=$verus_dir"
    --extern "authority=$out/rlib/libauthority.rlib")

expect_rejected() {
    local probe="$1" code="$2" output="$out/diagnostic"
    if "${rustc_probe[@]}" -o "$out/$(basename "$probe" .rs).rmeta" "$probe" >"$output" 2>&1; then
        echo "$probe compiled; external construction must be rejected" >&2
        exit 1
    fi
    # With pipefail, an early grep match can otherwise turn a successful
    # check into a broken pipe in the writer of a long diagnostic.
    if ! grep -q "^error\[$code\]:" "$output"; then
        echo "$probe was rejected for an unexpected reason:" >&2
        cat "$output" >&2
        exit 1
    fi
    printf 'rejected %s (%s)\n' "$(basename "$probe")" "$code"
}

probes=crates/authority/tests/privacy
expect_rejected "$probes/forge_handle.rs" E0451
expect_rejected "$probes/construct_dispatcher.rs" E0451
expect_rejected "$probes/construct_authctx.rs" E0603
expect_rejected "$probes/construct_receipt.rs" E0603
expect_rejected "$probes/construct_instance.rs" E0451
expect_rejected "$probes/host_issuer_private.rs" E0603
expect_rejected "$probes/boot_with_instance_private.rs" E0603
expect_rejected "$probes/construct_done.rs" E0603
expect_rejected "$probes/construct_ticket.rs" E0451
expect_rejected "$probes/driver_deliver_private.rs" E0624
expect_rejected "$probes/driver_finalize_private.rs" E0624
expect_rejected "$probes/no_deliver_request.rs" E0599
expect_rejected "$probes/no_finalize_request.rs" E0599

printf '== public API\n'
rustc --edition 2021 -L "dependency=$verus_dir" \
    --extern "authority=$out/rlib/libauthority.rlib" \
    -o "$out/public_api" "$probes/public_api.rs"
"$out/public_api"

printf '== cross-instance identity\n'
rustc --edition 2021 -L "dependency=$verus_dir" \
    --extern "authority=$out/rlib/libauthority.rlib" \
    -o "$out/instance_identity" crates/authority/tests/external/instance_identity.rs
"$out/instance_identity"

printf 'ok: authority slice verified and tested\n'
