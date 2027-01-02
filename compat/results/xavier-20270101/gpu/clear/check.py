"""Replay the January 2 Xavier first graphics clear serial excerpts."""
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).parent
REVISIONS = {101: "10371c8", 102: "23fb49e", 104: "f354b44"}


def check(ok, name):
    if not ok:
        raise ValueError(name)


def ordered(lines, *patterns):
    rows = iter(lines)
    for pattern in patterns:
        check(any(pattern in row for row in rows), pattern)


def read(n):
    lines = (ROOT / f"board-{n}.txt").read_text().splitlines()
    check(re.fullmatch(r"tree [0-9a-f]{40}", lines[0]), "source tree")
    check(re.fullmatch(r"first-serial.bin sha256 [0-9a-f]{64}", lines[1]), "serial digest")
    if n in REVISIONS and "--git" in sys.argv:
        tree = subprocess.check_output(["git", "rev-parse", REVISIONS[n] + "^{tree}"],
                                       cwd=ROOT, text=True).strip()
        check(lines[0] == f"tree {tree}", f"revision {n}")
    mc = "582011c0" if n == 104 else "58201100"
    ordered(lines, "GR runlist=0 async CE2 runlist=1", f"enabled MC/PMU engine=[{mc}, 0, 0, 0]",
            "PMU FECS and GPCCS acknowledged=[c,", "golden/ZCULL/PM bytes=[37d00, 28200, 1600, 0]",
            "device prepared intr/exception/status/engine=[0, 0, 0, 0]",
            "device tables intr/exception/status/engine=[0, 0, 0, 0]",
            "restored MC/PMU engine=[40200100, 0, 0, 0]",
            "released State { powered: false,", "live /dev/video0", "online=8",
            "Alpine Linux 3.25.1", "  initial.y4m", "parked=7", "Keruba power down")
    if n >= 102:
        ordered(lines, "FECS bound current", "golden tables intr/exception/status/engine=[0, 0, 0, 0]",
                "golden magic/GPC/bytes/nonzero words=[600dc0de, 1, 37d00, 13",
                "context intr/exception/status/engine=[0, 0, 0, 0]")
    if n != 103:
        ordered(lines, "management=Ok(())", "checked_pixels=1024 colors_and_border=true",
                "data_and_guards=true", "chipset=0x15b")
    return lines


def main():
    records = {n: read(n) for n in range(101, 105)}
    for n in [101, 102, 103]:
        check(not any("C397 pixels/" in s for s in records[n]), "premature result")
    ordered(records[103], "incomplete GET/PUT/report/token=[0, 1, 86a49482, 795b6b7d]",
            "PBDMA0 status/GP fetch/intr=[10013001, 0, 1000000, 0]", "Stop(PreemptTimeout)")
    lines = records[104]
    changed = (53 - 7) * (50 - 13)
    ordered(lines, "command/target/words/token=[3ae000, 3b5000, 39, 22616b73]",
            "C397 GET/PUT/report/token=[1, 1, 22616b73, 22616b73]",
            f"C397 pixels/changed/wrong/center=[{64*64:x}, {changed:x}, 0, e46389]",
            "management=Ok(())", "nvk-status=2", "mode=NVIDIA_NVK_HARDWARE",
            "libvulkan_nouveau.so", "Failed to detect any valid GPUs", "VkResult -3",
            "modetest=0", "checked_bytes=8294400 wrong_u64=0", "1920x1080-59.94Hz",
            "  bars.y4m", "  after.y4m")
    hashes = {s.split()[1]: s.split()[0] for s in lines if s.endswith(".y4m")}
    check(hashes["bars.y4m"] == "50ca1d0fdffd3e62b55ff451ef8e5edec5500059e85b17252e76b72c5cd3d9dc", "bars")
    check(hashes["initial.y4m"] == hashes["after.y4m"] != hashes["bars.y4m"], "restore")
    print(f"Four boots checked. C397 changed {changed} pixels, zero errors. NVK baseline and HDMI restore checked.")


if __name__ == "__main__":
    main()
