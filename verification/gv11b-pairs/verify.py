#!/usr/bin/env python3
"""Explore every reachable six-slot reservation table and prove the lane decoder."""
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import CONTRACT_FAILURE, ROOT, pinned, verus_timeout

HERE = Path("verification/gv11b-pairs")
SOURCE = Path("kernel/linux/src/nvgpu/queues/pairs.rs")
CONFIG = SOURCE.parent.with_suffix(".rs")
VFS = Path("kernel/linux/src/vfs.rs")
FIND = "live.iter().flatten().find(|r| r.owner == owner).copied()"

# Each built mutant must reach the corresponding failing model check.
MUTATIONS = (
    ("duplicate live owner", "Self::find(live, owner).is_some()", "false",
     "model: busy owner or capacity"),
    ("short Tegra reservation", "if tegra { MAX_PAIRS }", "if tegra { MAX_PAIRS - 1 }",
     "model: requested pair count"),
    ("forget another owner's extensions", "r.pairs().any(|slot| slot == *i)", "r.primary() == *i",
     "model: overlapping or invalid pair"),
    ("claim an extension twice", "*slot = free.next_back()", "*slot = free.clone().next_back()",
     "model: overlapping or invalid pair"),
    ("require contiguous free slots", "slots[0] = free.next().ok_or(16)?;", """
        slots[0] = free.next().ok_or(16)?;
        if tegra && (slots[0]..slots[0] + count).any(|p|
            p >= live.len() || live.iter().flatten().any(|r| r.pairs().any(|x| x == p))) {
            return Err(16);
        }""", "model: sufficient free capacity"),
    ("change a survivor's primary after another slot empties", FIND, f"""
        let mut r = {FIND}?;
        if live[0].is_none() && r.count > 1 {{ r.slots.swap(0, 1); }}
        Some(r)""", "model: original primary"),
)


def exactly(pattern, text):
    items = re.findall(pattern, text, re.MULTILINE | re.DOTALL)
    if len(items) != 1:
        raise ValueError(f"expected exactly one source match for {pattern}")
    return items[0]


def mutated(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"expected one mutation site for {old!r}")
    return source.replace(old, new)


def lane_source(source, capacity):
    # Fail closed if a declaration changes shape. The balanced method body
    # is included verbatim, including the opening and closing braces.
    body = exactly(r"^    pub fn lane\(self, lane: u32\) -> Result<\(usize, usize\)> (\{.*?^    \})$", source)
    template = (ROOT / HERE / "lane.rs.in").read_text()
    return (template.replace("@CAPACITY@", capacity)
            .replace("@WIDTH@", exactly(r"^const MAX_PAIRS: usize = [^;]+;", source))
            .replace("@RESERVATION@", exactly(r"^pub struct Reservation \{.*?^\}", source))
            .replace("@BODY@", body))


def main():
    verus, host, env = pinned()
    source = (ROOT / SOURCE).read_text()
    config = (ROOT / CONFIG).read_text()
    capacity = "\n".join(exactly(rf"^pub const {k}: u32 = [^;]+;", config) for k in ("LANES", "CHANNELS"))
    result = exactly(r"^pub type Result<T> = core::result::Result<T, i32>;", (ROOT / VFS).read_text())
    with TemporaryDirectory(prefix="keruba-gv11b-pairs-") as folder:
        work = Path(folder)
        (work / SOURCE.parent).mkdir(parents=True)
        (work / HERE).mkdir(parents=True)
        (work / HERE / "model.rs").write_bytes((ROOT / HERE / "model.rs").read_bytes())
        (work / HERE / "capacity.rs").write_text(capacity + "\n" + result)
        build = ["rustc", "--edition=2024", "--target", host, "-Dwarnings", "-Copt-level=2",
                 "-Coverflow-checks=yes", str(HERE / "model.rs"), "-o", "model"]

        def model(code, *, failure=None):
            (work / SOURCE).write_text(code)
            subprocess.run(build, cwd=work, env=env, timeout=60, check=True)
            run = subprocess.run([work / "model"], cwd=work, env=env, text=True, timeout=60,
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if failure is None:
                run.check_returncode()
                print(run.stdout, end="", flush=True)
            elif run.returncode != 101 or failure not in run.stdout:
                raise ValueError(f"missing expected model failure {failure!r}\n{run.stdout[-1000:]}")

        def prove(code, *, reject=False):
            (work / "lane.rs").write_text(lane_source(code, capacity))
            run = subprocess.run([verus, "--no-cheating", "--crate-type=lib", "lane.rs"],
                                 cwd=work, env=env, text=True, timeout=verus_timeout(env),
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if reject:
                if (run.returncode != 1 or not CONTRACT_FAILURE.search(run.stdout)
                        or not re.search(r"verification results:: \d+ verified, [1-9]\d* errors", run.stdout)):
                    raise ValueError(f"missing lane contract failure\n{run.stdout[-1000:]}")
            elif run.returncode or not re.search(r"verification results:: 4 verified, 0 errors", run.stdout):
                raise ValueError(f"missing lane proof\n{run.stdout[-1600:]}")
            else:
                print(run.stdout.strip(), flush=True)

        model(source)
        prove(source)
        for name, old, new, failure in MUTATIONS:
            model(mutated(source, old, new), failure=failure)
            print(f"model rejected {name}", flush=True)
        for name, old, new in (("one extra lane", "index / 2 >= self.count", "index / 2 > self.count"),
                               ("swapped channel within pair", "index % 2", "1 - index % 2")):
            prove(mutated(source, old, new), reject=True)
            print(f"lane proof rejected {name}", flush=True)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"GV11B pair verification failed: {error}")
