#!/usr/bin/env python3
"""Check linked CLOSEFB operations, mutation controls and native DRM tests."""
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import CONTRACT_FAILURE, ROOT, pinned, verus_timeout

HERE = Path("verification/drm-closefb")
BUFFERS = Path("kernel/linux/src/drm/buffers.rs")
DEVICE = Path("kernel/linux/src/drm.rs")
VFS = Path("kernel/linux/src/vfs.rs")
LOOP = """
            invariant
                i <= FB_SLOTS, unique(self.framebuffers@),
                forall|j:int| 0 <= j < i ==> !#[trigger] hit(self.framebuffers@, j, id),
            decreases FB_SLOTS - i,
"""


def one(pattern, text):
    matches = re.findall(pattern, text, re.M | re.S)
    if len(matches) != 1:
        raise ValueError(f"expected one match for {pattern!r}")
    return matches[0]


def replace(text, before, after):
    if text.count(before) != 1:
        raise ValueError(f"expected one source occurrence of {before!r}")
    return text.replace(before, after)


def prepare(sources):
    buffers = sources[BUFFERS]
    constants = [one(rf"^const {key}: [^;]+;", buffers)
                 for key in ("ENOENT", "EBUSY", "DUMB_SLOTS", "FB_SLOTS")]
    vfs = sources[VFS]
    aliases = [one(r"^pub type Result<T> = [^;]+;", vfs),
               one(r"^#\[cfg\(keruba_dynamic_ram\)\]\n(type InodeIndex = [^;]+;)", vfs),
               one(r"^#\[cfg\(keruba_dynamic_ram\)\]\n(use core::num::\w+ as NodeGeneration;)", vfs)]
    records = []
    for path, names in [(VFS, ("Node",)), (BUFFERS, ("Object", "Framebuffer", "Buffers"))]:
        for name in names:
            records.append(one(rf"^(?:#\[derive\([^\n]*?\)\]\n)?(?:pub(?:\(crate\))? )?struct {name} \{{.*?^\}}",
                               sources[path]))
    harness = (ROOT / HERE / "proof.rs.in").read_text().replace("@decls@", "\n".join(aliases + constants + records))
    device = one(r"^pub struct Device \{.*?^\}", sources[DEVICE])
    fields = [one(rf"^    {name}: [^,\n]+,$", device) for name in ("buffers", "active")]
    harness = harness.replace("@selection_fields@", "\n".join(fields))
    for name in ("framebuffer_slot", "framebuffer", "active_framebuffer", "release_closed_active",
                 "remove_fb", "close_fb", "select_active"):
        text = sources[DEVICE] if name == "select_active" else buffers.split("#[cfg(test)]\nmod tests", 1)[0]
        signature, body = one(rf"^    (?:pub\(\w+\) )?(fn {name}\([^\n]*?\) -> [^\n]*?) (\{{.*?^    \}})$", text)
        header, result = signature.split(" -> ")
        if name == "framebuffer_slot":
            body = replace(body, "while i < self.framebuffers.len() {",
                           "while i < self.framebuffers.len()" + LOOP + "{")
            body = replace(body, "return Ok(i);", """proof {
                    assert(hit(self.framebuffers@, i as int, id));
                    assert(public(self.framebuffers@, id));
                    assert(hit(self.framebuffers@, index(self.framebuffers@, id), id));
                }
                return Ok(i);""")
        elif name == "close_fb":
            body = replace(body, "if !active {", """proof {
                let slots = self.framebuffers@;
                if public(slots, id) { erase_slot(slots, index(slots, id), id); }
            }
            if !active {""")
        harness = harness.replace(f"@sig:{name}@", f"{header} -> (result: {result})")
        harness = harness.replace(f"@body:{name}@", body)
    arm = one(r"^            Action::CloseFb \{ fb \} => ([^\n]+),$", sources[DEVICE])
    return harness.replace("@primary_close@", arm)



MUTATIONS = (
    (BUFFERS, "look up a different public ID", "Some(framebuffer) if framebuffer.id == id)",
     "Some(framebuffer) if framebuffer.id != id)"),
    (BUFFERS, "expose a different retained ID", "Some(framebuffer) if framebuffer.id == id =>",
     "Some(framebuffer) if framebuffer.id != id =>"),
    (BUFFERS, "keep a second public descriptor", "self.closed_active = self.framebuffers[slot].take();",
     "self.closed_active = self.framebuffers[slot];"),
    (BUFFERS, "overwrite an outstanding release", "if self.closed_active.is_some() {", "if false {"),
    (BUFFERS, "also release the selected backing during CLOSEFB",
     "self.closed_active = self.framebuffers[slot].take();",
     "fs.release(self.framebuffers[slot].unwrap().node)?; self.closed_active = self.framebuffers[slot].take();"),
    (BUFFERS, "forget the debt on failure", "fs.release(framebuffer.node)?;\n            self.closed_active = None;",
     "self.closed_active = None; fs.release(framebuffer.node)?;"),
    (BUFFERS, "retain the debt after success", "            self.closed_active = None;",
     "            self.closed_active = Some(framebuffer);"),
    (BUFFERS, "clear an unrelated public slot", "self.framebuffers[slot] = None;", "self.framebuffers[0] = None;"),
    (DEVICE, "publish the replacement before release", "self.buffers.release_closed_active(fs)?;\n            self.active = active;",
     "self.active = active; self.buffers.release_closed_active(fs)?;"),
    (DEVICE, "route selected closes to immediate release", "self.buffers.close_fb(fs, fb, self.active == Some(fb))?",
     "self.buffers.close_fb(fs, fb, false)?"),
)

NATIVE = (
    "drm::abi::tests::closefb_decodes_the_id_and_requires_zero_padding",
    "drm::buffers::tests::closefb_keeps_one_backing_pin_through_a_failed_release_and_retry",
    "drm::tests::closefb_preserves_selected_storage_and_pending_flip_until_replacement",
    "drm::tests::closefb_releases_unselected_storage_and_drops_selected_storage_on_disable_or_close",
)


def main():
    verus, host, env = pinned()
    sources = {p: (ROOT / p).read_text() for p in (BUFFERS, DEVICE, VFS)}
    with TemporaryDirectory(prefix="keruba-drm-closefb-") as directory:
        work = Path(directory)
        harness = work / "closefb.rs"
        command = [verus, "--no-cheating", "--edition=2024", "--crate-type=lib",
                   "--triggers-mode", "silent", harness.name]

        def verify(inputs, mutation=None):
            harness.write_text(prepare(inputs))
            run = subprocess.run(command, cwd=work, env=env, text=True, timeout=verus_timeout(env),
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if mutation is None:
                if run.returncode or "verification results:: 24 verified, 0 errors" not in run.stdout:
                    raise ValueError(f"missing positive proof\n{run.stdout[-2000:]}")
                print(run.stdout.strip(), flush=True)
            else:
                if (run.returncode != 1 or not CONTRACT_FAILURE.search(run.stdout)
                        or not re.search(r"verification results:: \d+ verified, [1-9]\d* errors", run.stdout)):
                    raise ValueError(f"missing contract failure for {mutation}\n{run.stdout[-1600:]}")
                print(f"proof rejected {mutation}", flush=True)

        verify(sources)
        for path, name, before, after in MUTATIONS:
            verify({**sources, path: replace(sources[path], before, after)}, name)

        binary = work / "drm-tests"
        cfg = ("keruba_dynamic_ram", "keruba_dynamic_disk", "keruba_network",
               'feature="disk"', 'feature="xavier-kms"', 'feature="xavier-root"')
        flags = [arg for key in cfg for arg in ("--cfg", key)]
        subprocess.run(["rustc", "--edition=2024", "--test", "--target", host, "-Cdebuginfo=0",
                        "-Coverflow-checks=yes", *flags, str(ROOT / "kernel/linux/src/lib.rs"), "-o", binary],
                       cwd=work, env=env, timeout=120, check=True)
        native = subprocess.check_output([binary, "closefb", "--test-threads=1"], cwd=work,
                                         env=dict(env, RUST_MIN_STACK="33554432"), text=True, timeout=60)
        print(native, end="")
        for name in NATIVE:
            if f"test {name} ... ok" not in native:
                raise ValueError(f"missing native test {name}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"DRM CLOSEFB verification failed: {error}")
