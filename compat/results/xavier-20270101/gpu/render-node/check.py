"""Check the first physical Xavier NVK enumeration serial excerpts."""
import argparse
import hashlib
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).parent
REVISIONS = {105: "562b611", 106: "f78c56b"}
NVK_CANDIDATE = 'name="GV11B Tegra (NVK GV11B)"'
NVK_DEVICE_FAILURE = "vkCreateDevice(gpu->physical, &info, NULL, &gpu->dev) failed (VkResult -1)"


def check(ok, name):
    if not ok:
        raise ValueError(name)


def ordered(lines, *patterns, exact=False):
    rows = iter(lines)
    for pattern in patterns:
        found = any(row == pattern for row in rows) if exact else any(
            pattern in row for row in rows
        )
        check(found, f"missing or out of order: {pattern}")


def read(boot, git, original):
    rows = (ROOT / f"board-{boot}.txt").read_text().splitlines()
    tree = rows.pop(0)
    check(re.fullmatch(r"tree [0-9a-f]{40}", tree), "source tree")
    if git:
        expected = subprocess.check_output(
            ["git", "rev-parse", REVISIONS[boot] + "^{tree}"], cwd=ROOT, text=True
        ).strip()
        check(tree == f"tree {expected}", f"revision {boot}")
    if original:
        check(tree == "tree " + (original / "source-tree").read_text().strip(),
              f"original tree for boot {boot}")

    record_names = ["first-serial.bin"]
    if boot == 106:
        record_names.append("first-nvk-device.bin")
    recordings = {}
    for name in record_names:
        row = rows.pop(0)
        match = re.fullmatch(re.escape(f"{name} sha256 ") + r"([0-9a-f]{64})", row)
        check(match, f"SHA-256 of {name}")
        if original:
            raw = (original / name).read_bytes()
            check(match[1] == hashlib.sha256(raw).hexdigest(), f"original digest of {name}")
            recordings[name] = raw

    if boot == 106:
        check(re.fullmatch(r"render-check\.c tested sha256 [0-9a-f]{64}", rows.pop(0)),
              "tested C snapshot digest")
    if original:
        serial = recordings["first-serial.bin"]
        ordered([line.rstrip() for line in serial.decode("utf-8", errors="replace").splitlines()],
                *rows, exact=True)
        if boot == 106:
            milestone = recordings["first-nvk-device.bin"]
            check(serial.startswith(milestone) and NVK_CANDIDATE.encode() in milestone,
                  "first enumeration serial prefix")
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", action="store_true", help="verify committed tree IDs")
    parser.add_argument("--raw", nargs=2, type=Path, metavar=("BOOT105", "BOOT106"),
                        help="check against the two original boot directories")
    args = parser.parse_args()
    originals = args.raw or (None, None)
    old, new = (read(boot, args.git, directory)
                for boot, directory in zip(REVISIONS, originals))

    bundles = [line for line in old if line.endswith(("  nvk-runtime.tgz", "  nvk/bin/nvk-triangle"))]
    check(len(bundles) == 2, "two NVK bundle digests")
    ordered(new, *bundles, exact=True)
    ordered(old, "Keruba DRM /dev/dri/renderD128 nouveau GV11B", "nvk-status=2",
            "mode=NVIDIA_NVK_HARDWARE", "Found ICD manifest file /opt/nvk/nouveau_icd.json",
            "vkEnumeratePhysicalDevices(instance, &count, NULL) failed (VkResult -3)",
            "stat /dev/dri/renderD128 ret=0 err=0 mode=20600 dev=226:128",
            "open: No such device or address", "drmGetDevices2=1",
            "bus=2 avail=4 node=/dev/dri/renderD128", "compatible 'nvidia,gv11b'",
            "drmGetDeviceFromDevId=0", "status=0")
    ordered(new, "Keruba DRM /dev/dri/renderD128 nouveau GV11B",
            "ofd=9 ioctl=0xc0586442 result=Ok(0)", "ofd=9 ioctl=0x40046443 result=Ok(0)",
            "ofd=9 ioctl=0xc0586442 result=Ok(0)",
            "GEM bytes=4096 domain=0x2c", "ofd=9 ioctl=0xc0286451 result=Ok(0)",
            "GEM bytes=32768 domain=0x2c", "ofd=9 ioctl=0xc0286451 result=Ok(0)",
            "GEM bytes=131072 domain=0x2c", "ofd=9 ioctl=0xc0286451 result=Ok(0)",
            "ofd=9 ioctl=0xc0586442 result=Err(16)", "nvk-status=2",
            "mode=NVIDIA_NVK_HARDWARE", "Found ICD manifest file /opt/nvk/nouveau_icd.json",
            NVK_CANDIDATE, "selected=0 graphics_queue_family=0",
            'with driver: "/opt/nvk/lib/libvulkan_nouveau.so"', NVK_DEVICE_FAILURE,
            "render-check nouveau 1.3.1 chipset=0x15b",
            "render-check discovery PASS channel=1 classes=5", "render-check PASS", "discovery=0",
            "ioctl=0xc0286484 result=Err(2)",
            "render-check buffers PASS shared aliases, offset pages and close lifetime",
            "render-check PASS", "buffers=0",
            *["ioctl=0xc0286451 result=Ok(0)"] * 3,
            "render-check bindings PASS sparse reserve, replace, release",
            "render-check PASS", "bindings=0",
            "command VA=0x112345000 color VA=0x4034679000", "ioctl=0xc02064c3 result=Err(62)",
            "ioctl=0xc0286452 result=Err(95)",
            "render-check FAIL NOUVEAU_EXEC errno=95 (Operation not supported)", "render-exit=1")
    candidate = next(line for line in new if NVK_CANDIDATE in line)
    for field in ("vendor=0x10de", "api=1.3.305", 'driver_id=24 driver="NVK"',
                  'info="Mesa 25.0.7-2+deb13u1"'):
        check(field in candidate, field)
    check(not any("render-check draw " in line or "NVIDIA_NVK_HARDWARE PASS" in line
                  for line in new), "unexpected userspace GPU draw")
    print("Boot 105 render-node discovery and boot 106 NVK enumeration checked.")
    print("Three standalone passes and the vkCreateDevice and EXEC failures checked.")


if __name__ == "__main__":
    main()
