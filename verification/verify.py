#!/usr/bin/env python3
"""Run Keruba's linked and standalone proof suites with the pinned Verus release."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys


if __package__:
    from . import profiles
else:
    import profiles

ROOT = Path(__file__).resolve().parent.parent
BOOTSTRAP_LINKED = (
    "frame-window", "retirement", "text-leaf", "shared-cache", "shared-budget", "x86-leaf", "x86-banks",
    "arm-bootstrap",
    "elf-load", "exec-stack", "heap", "file-tail", "sparse-bitmap",
    "frame-ids", "space", "geometry",
    "range", "virtqueue", "handoff", "exchange", "selection", "priority",
    "resource-lifetime", "file-copy",
    "thread-members", "cpu-timers", "futex-wake", "ext4-record",
    "block-range", "journal-plan", "journal-order", "journal-replay", "ext4-groups", "ext4-search", "ext4-packing",
    "ext4-window", "ext4-length",
)
COLD_LINKED = (*BOOTSTRAP_LINKED, "datagram-batch")
LINKED = (*COLD_LINKED, "pi-donation")


def linked_at(revision=None):
    """Only published bootstrap results can use the previous proof schedule."""
    if revision in (
        "4f701da821f7d87465d166659cbff473e9bace20",
        "3f38da8568300604958ed229bc2b85a72cde12af",
        "d2cdfb4666c9959d694da84851c71a313d7e9980",
    ):
        return BOOTSTRAP_LINKED
    if revision == "e98c618c523ce6a0142e4c22cc13b94c0eefd1c3":
        return COLD_LINKED
    return LINKED


def report(inventory):
    """Summarize recorded contracts independently of solver obligation counts."""
    if inventory["schema_version"] != 1:
        raise ValueError("unknown inventory schema")
    records = [row for rows in inventory.values() if isinstance(rows, list) for row in rows]
    ids = {row["id"] for row in records}
    if len(ids) != len(records):
        raise ValueError("duplicate inventory ID")
    missing = {dep for row in records for dep in row.get("depends_on", [])} - ids
    if missing:
        raise ValueError(f"unknown dependencies {sorted(missing)}")
    labels = {
        "verified": "verified",
        "conditionally_verified": "conditional",
        "specified_unverified": "specified but unproved",
        "unspecified": "unspecified",
    }
    claims = inventory["claims"]
    unknown = {c["status"] for c in claims} - labels.keys()
    if unknown:
        raise ValueError(f"unknown claim status {sorted(unknown)}")
    profiles.validate(claims)
    obligations = [row["id"] for row in inventory["proof_obligations"] if row["state"] == "open"]
    lines = ["Recorded proof inventory (no verifier run)", ""]
    for state, label in labels.items():
        group = [c for c in claims if c["status"] == state]
        if not group:
            continue
        lines.append(f"{len(group)} {label}")
        for c in group:
            if state == "verified":
                lines.append(f"  {c['id']}")
            elif state == "conditionally_verified":
                lines.append(f"  {c['id']} depends on {', '.join(c['depends_on'])}")
    m4 = [name for name in obligations if name.startswith("PO-M4-")]
    lines.append(f"{len(obligations)} open proof obligations, including {len(m4)} for M4")
    lines.extend(f"  {name}" for name in m4)
    lines.append("Builds and call sites in verification/profiles.md")
    lines.append("Full scope and assumptions in verification/inventory.json")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--linked", action="store_true",
                      help="run only contracts and tests for code linked into kernel images")
    mode.add_argument("--status", action="store_true",
                      help="show recorded proof claims, conditions and open M4 obligations without running Verus")
    args = parser.parse_args()
    if args.status:
        try:
            print(report(json.loads((ROOT / "verification/inventory.json").read_text())))
        except (OSError, ValueError, KeyError, TypeError) as error:
            sys.exit(f"cannot read proof inventory: {error}")
        return 0
    lock = json.loads((ROOT / "verification/toolchain.lock.json").read_text())
    verus = os.environ.get("VERUS", "verus")
    env = os.environ.copy()
    env["RUSTUP_TOOLCHAIN"] = lock["rust"]
    # Use the solver in the pinned Verus distribution, not a local override.
    env.pop("VERUS_Z3_PATH", None)
    try:
        version = json.loads(subprocess.check_output(
            [verus, "--version", "--output-json"], env=env, text=True,
        ))["verus"]
        if (version["version"], version["commit"]) != (
            lock["verus"]["release"], lock["verus"]["commit"],
        ):
            sys.exit(f"wrong Verus version: need {lock['verus']['tag']}")
        # Report failures in the active kernel before the longer standalone
        # authority checks. Each suite also runs its own integration tests.
        for suite in LINKED:
            print(f"== linked: {suite}", flush=True)
            status = subprocess.run(
                [sys.executable, "-B", f"verification/{suite}/verify.py"],
                cwd=ROOT, env=env, check=False,
            ).returncode
            if status:
                return status
        if args.linked:
            return 0
        print("== standalone proofs and tool checks", flush=True)
        status = subprocess.run(
            [verus, "--no-cheating", "--crate-type=lib", "verification/checked_byte_end.rs"],
            cwd=ROOT, env=env, check=False,
        ).returncode
        if status:
            return status
        status = subprocess.run(
            [sys.executable, "scripts/rust_tools_test.py"],
            cwd=ROOT, env=env, check=False,
        ).returncode
        if status:
            return status
        for script in ("scripts/authority-verify.sh", "crates/memory-plan/check.sh"):
            status = subprocess.run(
                ["bash", script], cwd=ROOT, env=env, check=False,
            ).returncode
            if status:
                return status
        return 0
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as error:
        sys.exit(f"cannot use pinned Verus (see docs/verification.md): {error}")


if __name__ == "__main__":
    sys.exit(main())
