#!/usr/bin/env python3
"""Verify the compiled syncobj handle operations and run their native table tests."""
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import CONTRACT_FAILURE, ROOT, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/nouveau/syncobj.rs")
HERE = Path("verification/drm-syncobj-handles")
FIND_LOOP = """
        invariant
            low <= high <= objects.len(),
            sorted(objects@),
            forall|i:int| 0 <= i < low ==> objects@[i].handle < handle,
            forall|i:int| high <= i < objects.len() ==> objects@[i].handle > handle,
        decreases high - low,
"""
CLEAR_LOOP = """
        invariant
            i <= TIMELINE_POINTS,
            self.objects@ == old(self).objects@,
            self.next_handle == old(self).next_handle, self.high_water == old(self).high_water,
            same_jobs(old(self), self), index < self.objects.len(),
            handle == self.objects@[index as int].handle,
            forall|j:int| 0 <= j < TIMELINE_POINTS ==> #[trigger] self.points@[j]
                == (if j < i { cleared(old(self).points@[j], handle) } else { old(self).points@[j] }),
        decreases TIMELINE_POINTS - i,
"""


def one(pattern, source):
    matches = re.findall(pattern, source, re.MULTILINE | re.DOTALL)
    if len(matches) != 1:
        raise ValueError(f"expected one match for {pattern!r}")
    return matches[0]


def change(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"expected one occurrence of {old!r}")
    return source.replace(old, new)


def prepare(source):
    declarations = [one(rf"^const {n}: [^;]+;", source) for n in
                    ("ENOENT", "ENOMEM", "EOVERFLOW", "LIVE_FENCES", "TIMELINE_POINTS")]
    declarations.append(one(r"^type Jobs = [^;]+;", source))
    for k, n in [("enum", "Head"), ("struct", "Object"), ("struct", "TimelinePoint")]:
        declarations.append(one(rf"^#\[derive\(Clone, Copy\)\]\n{k} {n} \{{.*?^\}}", source))
    declarations.append(one(r"^pub struct Table \{.*?^\}", source))
    template = (ROOT / HERE / "proof.rs.in").read_text().replace("@types@", "\n".join(declarations))
    for name in ("find_handle", "new", "find", "insert_object", "set_head", "clear_timeline", "destroy_handle"):
        pad = "" if name == "find_handle" else "    "
        signature, body = one(rf"^{pad}((?:pub const )?fn {name}\([^\n]*?\)(?: -> [^\n]*?)?) (\{{.*?^{pad}\}})$", source)
        signature = signature.removeprefix("pub ")
        if " -> " in signature:
            header, result = signature.split(" -> ")
            signature = f"{header} -> (result: {result})"
        if name == "find_handle":
            body = change(body, "while low < high {", "while low < high" + FIND_LOOP + "{")
        elif name == "clear_timeline":
            body = change(body, "while i < self.points.len() {", "while i < self.points.len()" + CLEAR_LOOP + "{")
        template = template.replace(f"@sig:{name}@", signature).replace(f"@body:{name}@", body)
    return template


MUTATIONS = (
    ("skip matching key", "if key < handle {", "if key <= handle {"),
    ("return left bound", "return Ok(mid);", "return Ok(low);"),
    ("wrap the exhausted frontier", "handle.checked_add(1).ok_or(EOVERFLOW)?",
     "handle.wrapping_add(1)"),
    ("discard the supplied head", "self.objects.push(Object { handle, head });",
     "self.objects.push(Object { handle, head: Head::Empty });"),
    ("reset the head instead of publishing the supplied fence", "self.objects[index].head = head;",
     "self.objects[index].head = Head::Empty;"),
    ("lower the peak on reservation failure", "return Err(ENOMEM);",
     "self.high_water = 0; return Err(ENOMEM);"),
    ("underreport a new peak", "self.high_water.max(self.objects.len())", "self.high_water"),
    ("remove the first object instead", "self.objects.remove(index);", "self.objects.remove(0);"),
    ("reissue a retired handle", "self.objects.remove(index);",
     "self.objects.remove(index); self.next_handle = handle;"),
    ("clear unrelated timelines", "Some(point) if point.handle == handle",
     "Some(point) if point.handle != handle"),
)
REQUIRED_TESTS = (
    "handles_outlive_growth_and_unrelated_removals",
    "exhausted_handle_space_does_not_mutate_the_table_or_output",
)


def main():
    verus, host, env = pinned()
    source = (ROOT / SOURCE).read_text()
    with TemporaryDirectory(prefix="keruba-syncobj-handles-") as directory:
        work = Path(directory)
        harness = work / "handles.rs"
        command = [verus, "--no-cheating", "--edition=2024", "--crate-type=lib",
                   "--triggers-mode", "silent", harness.name]

        def verify(code, mutation=None):
            harness.write_text(prepare(code))
            run = subprocess.run(command, cwd=work, env=env, text=True, timeout=verus_timeout(env),
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if mutation is None:
                if run.returncode or "verification results:: 17 verified, 0 errors" not in run.stdout:
                    raise ValueError(f"missing positive proof\n{run.stdout[-2000:]}")
                print(run.stdout.strip(), flush=True)
            else:
                if (run.returncode != 1 or not CONTRACT_FAILURE.search(run.stdout)
                        or not re.search(r"verification results:: \d+ verified, [1-9]\d* errors", run.stdout)):
                    raise ValueError(f"missing contract failure for {mutation}\n{run.stdout[-1600:]}")
                print(f"proof rejected {mutation}", flush=True)

        verify(source)
        for name, before, after in MUTATIONS:
            verify(change(source, before, after), name)
        binary = work / "syncobj-tests"
        subprocess.run(["rustc", "--test", "--edition=2024", "--target", host, "-Dwarnings",
                        "-Coverflow-checks=yes", str(ROOT / SOURCE), "-o", binary],
                       cwd=work, env=env, timeout=60, check=True)
        native = subprocess.check_output([binary], cwd=work, env=env, timeout=60, text=True)
        print(native, end="")
        for test in REQUIRED_TESTS:
            if f"test tests::{test} ... ok" not in native:
                raise ValueError(f"missing native test {test}")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"DRM syncobj handle verification failed: {error}")
