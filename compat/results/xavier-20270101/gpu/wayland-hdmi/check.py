"""Verify the first Weston HDMI record, still and optional Boot 112 originals."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import struct
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL = "980cf77"
SERIAL = "first-serial.rx"
DRM, BRIDGE, EGL = LOGS = ("d1-112.log", "bridge-112.log", "bridgeegl-112.log")
Y4M, PNG = "firstshm-112.y4m", "firstshm-112.png"
Y4M_HEADER = b"YUV4MPEG2 W1920 H1080 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n"
FRAME_BYTES = 1920 * 1080 * 3 // 2
SCALE = "scale=640:-2:in_color_matrix=bt709:flags=area"
SEMAPHORE = "MESA: error: ZINK: vkGetSemaphoreFdKHR failed (VK_ERROR_UNKNOWN)"
SUMMARY = "weston-hdmi summary captures=26 changed=25 presented=25 restore=ok"
COUNTERS = re.compile(r"weston-hdmi captured=(\d+) changed=(\d+) presented=(\d+) "
                      r"rgb_fnv1a64=([a-f0-9]{16})")


def check(condition, detail):
    if not condition:
        raise ValueError(detail)


def digest(data):
    return sha256(data).hexdigest()


def ordered(lines, markers, *, substrings=True):
    cursor = iter(lines)
    for marker in markers:
        found = any(marker in line for line in cursor) if substrings else any(
            marker == line for line in cursor
        )
        check(found, f"missing or out of order: {marker}")


def record():
    header, *blocks = (ROOT / "board-112.txt").read_text().strip().split("\n\n")
    boot, kernel, tree_row, *fingerprints = header.splitlines()
    check((boot, kernel) == ("boot 112", f"kernel {KERNEL}"), "boot and kernel")
    tree = re.fullmatch(r"tree ([a-f0-9]{40})", tree_row)
    check(tree, "kernel tree")
    names = (SERIAL, *LOGS, Y4M, PNG, "preview rgb24")
    check(len(fingerprints) == len(names), "fingerprint count")
    digests = {}
    for name, row in zip(names, fingerprints):
        match = re.fullmatch(re.escape(name) + r" sha256 ([a-f0-9]{64})", row)
        check(match, f"{name} SHA-256")
        digests[name] = match[1]
    sections = {}
    for block in blocks:
        heading, *lines = block.splitlines()
        check(heading.startswith("[") and heading.endswith("]"), "excerpt heading")
        sections[heading[1:-1]] = lines
    check(tuple(sections) == ("serial", DRM, BRIDGE, "bridge totals", EGL),
          "excerpt sections")
    return tree[1], digests, sections


def check_excerpts(sections, digests):
    serial = sections["serial"]
    fingerprints = dict((match[2], match[1]) for line in serial
                        if (match := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line)))
    check(fingerprints["initial.y4m"] == fingerprints["post-bridge.y4m"]
          == fingerprints["/dev/hdmi-boot.y4m"], "boot and restored scanout fingerprints")
    check(fingerprints["firstshm.y4m"] == digests[Y4M] != fingerprints["initial.y4m"],
          "SHM capture fingerprint")
    ordered(serial, ("Keruba HDMI 1920x1080p60 RGB", "HDMI-A-1 1920x1080 XR24 GV11B CE2",
                     "zink2616.tgz", "weston-gbm.tgz", "drmexit=1", "weston-hdmi-arm64.tgz",
                     "/opt/weston-hdmi/weston-hdmi.so", "dd if=/dev/video0",
                     "I420 bytes=3110400", "client=0", "simple-shm exiting",
                     "firstshm.y4m", "ioctl=0xc0586442 result=Err(16)", "rc=134",
                     "Aborted", "0", "alive=0", "weston-exit=0", "post-bridge.y4m"))
    ordered(sections[DRM], ("--backend=drm --renderer=gl", "Seat opened with backend 'seatd'",
                            "using /dev/dri/card0", "does not support atomic modesetting",
                            "GL renderer: llvmpipe", "udev: failed to create the udev monitor",
                            "failed to create input devices",
                            "fatal: failed to create compositor backend"))
    bridge = sections[BRIDGE]
    check(any("--backend=headless --renderer=gl" in line for line in bridge),
          "headless GL backend")
    ordered(bridge, ("weston 14.0.2",
                     "--width=1920 --height=1080 --modules=/opt/weston-hdmi/weston-hdmi.so",
                     "Using rendering device: /dev/dri/renderD128", "Mesa 26.1.6-1~bpo13+1",
                     "GL renderer: zink Vulkan 1.3(GV11B Tegra (NVK GV11B)", "Using GL renderer",
                     "weston-hdmi mode=GV11B_HDMI", "capture_buffer=1920x1080 FourCC=0x34325241",
                     SEMAPHORE, "caught signal 15", SUMMARY))
    samples = [match.groups() for line in bridge if (match := COUNTERS.search(line))]
    check([sample[:3] for sample in samples] == [(str(n),) * 3 for n in range(1, 9)],
          "eight logged presentation samples")
    check(len({sample[3] for sample in samples}) == 8, "sample RGB hash diversity")
    black = 0xcbf29ce484222325 * pow(0x100000001b3, 1920 * 1080 * 3, 1 << 64) % (1 << 64)
    check(samples[0][3] == f"{black:016x}", "initial black output hash")
    check(sections["bridge totals"] == ["semaphore_fd_errors=26"], "semaphore error count")
    ordered(sections[EGL], ("create_pool(", ".resize(8832)", ".resize(18624)",
                            ".resize(38272)", "VK_ERROR_INITIALIZATION_FAILED",
                            "EGL_NOT_INITIALIZED", "Aborted"))


def check_png(expected):
    data = (ROOT / PNG).read_bytes()
    check(digest(data) == expected, f"{PNG} SHA-256")
    check(data[:16] == b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR"
          and struct.unpack(">IIBBBBB", data[16:29]) == (640, 360, 8, 2, 0, 0, 0),
          "640x360 RGB preview")


def pixels(path, *args):
    return subprocess.check_output(["ffmpeg", "-v", "error", "-i", str(path), *args,
                                    "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])


def verify_raw(directory, digests, sections):
    raw = {name: (directory / name).read_bytes() for name in (SERIAL, *LOGS, Y4M, PNG)}
    for name, content in raw.items():
        check(digest(content) == digests[name], f"raw {name} SHA-256")
    serial = [line.strip() for line in raw[SERIAL].decode(errors="replace").splitlines()]
    ordered(serial, sections["serial"])
    ordered(serial, ("$w drm >d1.log", "drmexit=1", "export XDG_RUNTIME_DIR=/opt/xdg",
                     "dmi/run >bridge.log", "$w shm >firstshm.log", "client=0",
                     "$w egl", "rc=134", "Aborted", "alive=0", "weston-exit=0",
                     "post-bridge.y4m"))
    for name in LOGS:
        lines = [line.strip() for line in raw[name].decode(errors="replace").splitlines()]
        ordered(lines, sections[name], substrings=False)
    check(raw[BRIDGE].count(SEMAPHORE.encode()) == 26, "raw semaphore error count")
    check(not re.search(rb"wl_surface#\d+\.commit\(", raw[EGL]), "raw EGL commits")
    check(raw[Y4M].startswith(Y4M_HEADER) and len(raw[Y4M]) == len(Y4M_HEADER) + FRAME_BYTES,
          "one full 1080p I420 capture")
    scaled = pixels(directory / Y4M, "-vf", SCALE)
    preview = pixels(ROOT / PNG)
    check(len(scaled) == 640 * 360 * 3 and scaled == preview
          and digest(scaled) == digests["preview rgb24"], "decoded source and preview pixels")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, metavar="DIR", help="verify originals with FFmpeg")
    parser.add_argument("--git", action="store_true", help="verify the local kernel Git tree")
    args = parser.parse_args()
    try:
        tree, digests, sections = record()
        check_excerpts(sections, digests)
        check_png(digests[PNG])
        if args.raw:
            verify_raw(args.raw, digests, sections)
        if args.git:
            rev = subprocess.check_output(
                ["git", "rev-parse", f"{KERNEL}^{{tree}}"], cwd=ROOT, text=True
            ).strip()
            check(tree == rev, "Boot 112 kernel Git tree")
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 112 Weston HDMI excerpts and 640x360 preview verified")
    if args.raw:
        print("Original logs, one 1080p HDMI capture, and decoded preview pixels verified")
    if args.git:
        print("Kernel Git tree verified")


if __name__ == "__main__":
    main()
