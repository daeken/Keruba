#!/usr/bin/env python3
"""Verify and host-test the linked geometry for shared anonymous and file-backed pages."""
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/shared_cache_geometry.rs")
ANONYMOUS = Path("kernel/linux/src/anonymous_geometry.rs")
PROOF = Path("verification/shared-cache/proof.rs")
HOST = Path("verification/shared-cache/host.rs")
MUTATIONS = (
    (ANONYMOUS, "admit the first private frame", "index < PAGES", "index <= PAGES"),
    (ANONYMOUS, "reject the final anonymous slot", "index < PAGES", "index < PAGES - 1"),
    (ANONYMOUS, "use half an anonymous page stride", "index * PAGE", "index * 2048"),
    (ANONYMOUS, "start in the preceding image block", "0x43e0_0000", "0x43c0_0000"),
    (ANONYMOUS, "alias every address onto a single slot", "START + index * PAGE", "START"),
    (ANONYMOUS, "reuse a valid page for rejected indices", "                    None", "                    Some(START)"),
    (SOURCE, "take the first optional index as a base page", "index < BASE_PAGES", "index <= BASE_PAGES"),
    (SOURCE, "use half the base page stride", "BASE_START + index * PAGE", "BASE_START + index * 2048"),
    (SOURCE, "admit optional pages in the base-only profile", "include_extra && extra < EXTRA_PAGES",
     "extra < EXTRA_PAGES"),
    (SOURCE, "admit the first excluded optional page", "extra < EXTRA_PAGES", "extra <= EXTRA_PAGES"),
    (SOURCE, "alias optional indices onto base pages", "EXTRA_START + extra * PAGE", "BASE_START + extra * PAGE"),
    (SOURCE, "treat an empty extent as overlapping", "start < end &&", "start <= end &&"),
    (SOURCE, "treat an extent starting at the exclusive end as overlapping", "start < EXTRA_END",
     "start <= EXTRA_END"),
    (SOURCE, "treat an extent ending at the first byte as overlapping", "EXTRA_START < end", "EXTRA_START <= end"),
    (SOURCE, "ignore a supplied initrd overlap", "!overlaps(initrd_start, initrd_end)",
     "!overlaps(initrd_end, initrd_start)"),
)


def main():
    verus, _, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, ANONYMOUS, PROOF)}
    target = Path(env.get("CARGO_TARGET_DIR", ROOT / "target/verification/shared-cache")).resolve()
    target.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix="keruba-shared-cache-", dir=target) as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        binary = scratch / "host-test"
        base = ["rustc", "--edition=2024", "--test", "-D", "warnings", str(HOST), "-o", str(binary)]
        disk = ["--cfg", 'feature="disk"']
        large = [*disk, "--cfg", "keruba_shared", "--cfg", 'feature="large-root"']
        for flags in ([], disk, large, [*large, "--cfg", 'feature="server-root"']):
            subprocess.run([*base, *flags], cwd=ROOT, env=env, check=True, timeout=60)
            subprocess.run([str(binary)], cwd=ROOT, env=env, check=True, timeout=60)


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"shared page geometry verification failed: {error}")
