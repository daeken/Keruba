"""Replay the January 2 Xavier graphics-controller serial excerpts."""
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).parent
REVISIONS = {96: "daab2be", 98: "234fc50", 100: "10c5eec"}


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
    ordered(lines, "preflight nonctx/ctx/method/bundle(1) ops=Ok([325, 789, 1775, 2194])",
            "enabled MC/PMU engine=[58201100, 0, 0, 0]",
            "GPCCS/FECS/PMU offsets and bytes=[1000, 5000, c000, 23a00]",
            "ACR before CPU/mailboxes/IRQ=[10, 0, 0, 0]",
            "restored MC/PMU engine=[40200100, 0, 0, 0]",
            "checked_pixels=1024 colors_and_border=true", "data_and_guards=true",
            "chipset=0x15b", "live /dev/video0", "online=8", "Alpine Linux 3.25.1", "  initial.y4m",
            "parked=7", "Keruba power down")
    if n >= 96:
        ordered(lines, "ACR halted CPU/mailboxes/IRQ=[50, 0, 0, 10]",
                "PMU message tail/head/header/type=[4d2c, 4d5c, 43007, 0]")
    if n >= 98:
        ordered(lines, "tail/head/header/type=[4d2c, 4d5c, 43007, 0]",
                "trailing sizes and managed base=[0, 0, 80, 4dac]",
                "command and message ranges=[4c2c, 4cac, 4d2c, 4dac]",
                "offset/end/head/tail=[4c2c, 4cac, 4c2c, 4c2c]",
                "tail/head/header/type=[4d5c, 4d68, 10c0a, 0]", "PMU region acknowledged=")
    if n >= 99:
        ordered(lines, "prepared writes/engine/fifo/intr=[145, 0,", "FECS arbiter instance",
                "offset/end/head/tail=[4c2c, 4cac, 4c3c, 4c3c]",
                "tail/head/header/type=[4d68, 4d74, 1010c0a, 3]")
    return lines


def main():
    records = {n: read(n) for n in range(95, 101)}
    ordered(records[95], "Err(Management(Start))")
    check(not any("ACR halted" in s for s in records[95]), "early stop")
    for n in [96, 97]:
        ordered(records[n], "Err(Management(Queues))")
    ordered(records[98], "management=Ok(())")
    ordered(records[99], "Err(Controllers(Bootstrap(Reply(3, 12))))")
    check(not any("FECS ready" in s for s in records[99]), "controller start deferred")
    lines = records[100]
    ordered(lines, "PMU FECS and GPCCS acknowledged=[c, 4c3c, 4d68, 4d74]",
            "FECS ready mailboxes and intr=[1, 0, 0,", "golden/ZCULL/PM bytes=[37d00, 28200, 1600, 0]",
            "management=Ok(())", "modetest=0", "checked_bytes=8294400 wrong_u64=0",
            "1920x1080-59.94Hz", "  bars.y4m", "  after.y4m")
    hashes = {s.split()[1]: s.split()[0] for s in lines if s.endswith(".y4m")}
    check(hashes["bars.y4m"] == "50ca1d0fdffd3e62b55ff451ef8e5edec5500059e85b17252e76b72c5cd3d9dc", "bars")
    check(hashes["initial.y4m"] == hashes["after.y4m"] != hashes["bars.y4m"], "restore")
    print("Six boots checked. PMU, FECS and GPCCS handshake, context sizes and HDMI restore passed.")


if __name__ == "__main__":
    main()
