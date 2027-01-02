"""Check the first physical Xavier userspace graphics execution serial excerpt."""

import argparse
import hashlib
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).parent
REVISION = "10a3206"
RECORDINGS = ("first-serial.bin", "first-userspace-gr.bin", "first-channel-switch.bin")
DRAW_2 = "render-check draw 2 PASS changed=2214 untouched=1882 guards=ok"
DRAW_3 = "render-check draw 3 PASS changed=2214 untouched=1882 guards=ok"
NVK_FAILURE = "vkCreateDevice(gpu->physical, &info, NULL, &gpu->dev) failed (VkResult -4)"


def check(ok, message):
    if not ok:
        raise ValueError(message)


def ordered(lines, expected, *, exact=False):
    rows = iter(lines)
    for pattern in expected:
        found = any(row == pattern for row in rows) if exact else any(
            pattern in row for row in rows
        )
        check(found, f"missing or out of order: {pattern}")


def read(git, original):
    tree, *rows = (ROOT / "board-107.txt").read_text().splitlines()
    check(re.fullmatch(r"tree [0-9a-f]{40}", tree), "source tree")
    if git:
        expected = subprocess.check_output(
            ["git", "rev-parse", REVISION + "^{tree}"], cwd=ROOT, text=True
        ).strip()
        check(tree == f"tree {expected}", f"revision {REVISION}")
    if original:
        check(tree == "tree " + (original / "source-tree").read_text().strip(),
              "original source tree")

    originals = []
    for name in RECORDINGS:
        match = re.fullmatch(re.escape(name) + r" sha256 ([0-9a-f]{64})", rows.pop(0))
        check(match, f"SHA-256 of {name}")
        if original:
            raw = (original / name).read_bytes()
            check(match[1] == hashlib.sha256(raw).hexdigest(), f"original digest of {name}")
            originals.append(raw)

    if original:
        serial, first_draws, switched = originals
        ordered([line.rstrip() for line in serial.decode("utf-8", errors="replace").splitlines()],
                rows, exact=True)
        check(switched.startswith(first_draws) and serial.startswith(switched),
              "milestone recordings are successive serial prefixes")
        check(first_draws.rstrip().endswith(DRAW_2.encode()), "first two draws milestone")
        check(switched.rstrip().endswith(DRAW_3.encode()), "channel switching milestone")
    return rows


def draw(number, channel, push_bytes, pixels):
    return (
        "ioctl=0xc02064c3 result=Err(62)",
        f"EXEC channel={channel} pushes=1 first=0x112345000/{push_bytes}",
        f"EXEC done={number} channel={channel} token=",
        "ioctl=0xc0286452 result=Ok(0)",
        "ioctl=0xc02064c3 result=Ok(0)",
        f"render-check draw {number} PASS changed={pixels} untouched={64 * 64 - pixels} guards=ok",
    )


def nvk_failure(status):
    return (
        "EXEC channel=2 pushes=1 first=0x3ffffc4000/7436",
        "GR EXEC FIFO/GR/channel/engine fault=[0, 80000, 16000003, 90013001]",
        "GR EXEC PBDMA0/PBDMA1 interrupts=[0, 0, 0, 0]",
        "GR EXEC MMU/instance/runlist/preempt=[0,",
        "EXEC failed Execute(Fault)",
        "ioctl=0xc0286452 result=Err(5)",
        status,
        "mode=NVIDIA_NVK_HARDWARE",
        'candidate=0 name="GV11B Tegra (NVK GV11B)"',
        "selected=0 graphics_queue_family=0",
        NVK_FAILURE,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", action="store_true", help="verify the committed kernel tree")
    parser.add_argument("--raw", type=Path, metavar="BOOT107",
                        help="verify the excerpt against the original recordings")
    args = parser.parse_args()
    lines = read(args.git, args.raw)
    first = (53 - 7) * (50 - 13)
    second = (62 - 25) * (37 - 5)
    overlap = (53 - 25) * (37 - 13)
    union = first + second - overlap
    ordered(lines, (
        "Keruba DRM /dev/dri/renderD128 nouveau GV11B",
        "  initial.y4m",
        "  nvk-runtime.tgz",
        "  nvk/bin/nvk-triangle",
        "  render107",
        "render-check nouveau 1.3.1 chipset=0x15b",
        "render-check discovery PASS channel=1 classes=5",
        "render-check buffers PASS shared aliases, offset pages and close lifetime",
        "command VA=0x112345000 color VA=0x4034679000",
        *draw(1, 1, 208, first),
        *draw(2, 1, 208, union),
        "render-check PASS",
        "driver-exit=0",
        *nvk_failure("nvk-status=2"),
        "  context107",
        "command VA=0x112345000 color VA=0x4034679000",
        *draw(1, 2, 208, first),
        *draw(2, 1, 208, union),
        *draw(3, 2, 32, union),
        "render-check PASS",
        "switch=0",
        *nvk_failure("result=2"),
        "modetest=0",
        "first blit checked_bytes=8294400 wrong_u64=0",
        "setting mode 1920x1080-59.94Hz",
        "  bars.y4m",
        "  after.y4m",
        "  /dev/hdmi-boot.y4m",
    ))
    hashes = {}
    for line in lines:
        match = re.fullmatch(r"([0-9a-f]{64})  (\S+)", line)
        if match:
            hashes[match[2]] = match[1]
    check(hashes["initial.y4m"] == hashes["after.y4m"] == hashes["/dev/hdmi-boot.y4m"]
          != hashes["bars.y4m"], "HDMI capture and restoration")
    candidates = [line for line in lines if line.startswith("candidate=")]
    check(len(candidates) == 2 and candidates[0] == candidates[1]
          and 'info="Mesa 25.0.7-2+deb13u1"' in candidates[0], "same Debian NVK candidate")
    check(sum(line == NVK_FAILURE for line in lines) == 2, "two failed device creations")
    check(not any("NVIDIA_NVK_HARDWARE PASS" in line for line in lines), "unexpected NVK draw")
    print("Boot 107 checked. Two first clears and the 2/1/2 channel switch passed.")
    print("Both NVK failures and subsequent HDMI restoration verified.")


if __name__ == "__main__":
    main()
