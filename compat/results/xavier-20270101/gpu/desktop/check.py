"""Verify the Boot 144 Xavier desktop record and its optional private capture."""

import argparse
import gzip
from hashlib import sha256
from pathlib import Path
import re
import subprocess
import zipfile

HERE = Path(__file__).resolve().parent
KERNEL = ("659f55e9", "fde6cb991abc2cb2ed172cfa61f8a67f6caeddd2")
CLIENT = ("77d80384", "61e3bb0249bb6cfb9b62ce9eae0c9fe69c004ae9")
REFERENCE = ("dbaf4724", "d585ba9ea7e57051f688fc19a206f93c0c91100b")
APP = "4ce8a8d76ada8f13f50c1f2c5ccea589a1d60e2c16e094ba6b0b73252fe6cce1"
SOURCES = {
    "compat/xavier/cuda/tide/tide.c": "1e0259f736d47fd2482f236bbda334c28bad1a3af9b441da341c22209516d592",
    "compat/xavier/wayland-client/window.c": "807b1d5c666cf0eca05f356d4fb9b3958e1aecca379fea7ad79b7576bb52d9af",
    "compat/xavier/wayland-client/titlebar.c": "48d5f49424287501a8bf4743cdabee1b9a9edcb299eb0233494c95d12a83c721",
    "compat/xavier/wayland-client/Makefile": "7711fb11d4960b0056e4245b689b47cacaceec89891df1f37e34d497e2f734e5",
}
PUBLIC = {
    "board-144.txt": "8a449b84ac7e891cccf31d6aec46607699a304230484fb041a5186e5aba23e73",
    "tide-144.txt": "a86ee2e1989923c664fb47a6542cc802292d6f63f06a914c70753e14730c03c1",
}
STILLS = {
    "first-terminal-144.png": "f78a93026a77e8c9ef53f6e4c3fbdd6b0cfb1a7b5800a993f5cba3c31fcbb791",
    "first-windows-144.png": "b4379785ac8561918704759247170dbd369146d0ce8bf864ce739059765274ac",
}
LOGS = {
    "deskfull": "55d5eb203fcd2aca6feec3f54a2e528d24a6f18d7640baec09cd46d59a08b987",
    "window": "77c81584d90d41f52ea8a594d3a3717a3abcc9a10eead111bda176938e83f8d0",
    "egl": "8c3e0f62f73e6f08505dd3c7fb17bbf3a63deed6d50f2fbd918e84ed4fe5c3d6",
    "eglonly": "dff838fb09ae57d2f694dc0059b3120d6aea5777fe6c1c9c2b1ebf9bb9ceff26",
    "term": "6fbcb97e032f366cea6b9f43d56c46a89855a416ce07f45f18d73f39fa9ab243",
    "tidewindow": "fd06849f3b6bd82f575a2721f7b3826a1daf02ddfcad0fe03959a4df132fbcaf",
    "drm": "4143aa76f872db270857f2cdf4f06759235c99c11611a24dba8f8914299faf4f",
    "stamps": "a899abf2d2b4aced08d8b6cc94fb132e93dd6efdd5955b17ab363b9bd0e9f325",
}
CAPTURE = "e460c22a5c27d48e8d68e1089806f18543f1be2e91c9e04b12578443066e2c87"
PREFIX = (b"wayland_xdg_shell=", b"nvmap_export ", b"wayland_dmabuf ", b"mapped_slot=", b"frame=",
          b"wayland_commits=", b"loop=", b"PASS tide ")
HEADER = b"YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
SIZE = 1920 * 1080 * 3 // 2


def check(ok, label):
    if not ok:
        raise ValueError(label)


def fingerprint(data):
    return sha256(data).hexdigest()


def sample_rows(data):
    return [line for line in data.splitlines() if line.startswith(b"frame=")]


def public():
    for name, expected in PUBLIC.items():
        data = (HERE / name).read_bytes()
        check(data.isascii() and fingerprint(data) == expected, name)
    for name, expected in STILLS.items():
        check(fingerprint((HERE / name).read_bytes()) == expected, name)
    tide = (HERE / "tide-144.txt").read_bytes()
    rows = tide.splitlines()
    for slot in (0, 1):
        check(f"nvmap_export slot={slot} plane_bytes=2076672 offset=0".encode() in rows
              and f"mapped_slot={slot} bytes=2080768 guard_offset=4096".encode() in rows, f"Tide slot {slot}")
    samples = [re.fullmatch(rb"frame=(\d+) phase=(\d+) fnv1a64=([0-9a-f]{16}) guards=pass alpha=pass", row)
               for row in sample_rows(tide)]
    check(all(samples) and [int(row[1]) for row in samples] == [1, *range(30, 241, 30)], "sample count")
    phases = {}
    for row in samples:
        phase = int(row[2])
        check(phase == (int(row[1]) - 1) % 120, "sample phase")
        check(phases.setdefault(phase, row[3]) == row[3], "sample repeated phase")
    check(b"wayland_commits=240 frame_callbacks=240 buffer_releases=240 peak_busy=2 elapsed_ms=24054" in rows
          and b"loop=pass unique_phases=120 repeated_frames=120 comparison=bytes" in rows
          and rows[-1] == b"PASS tide frames=240 rgba=960x540 elapsed_s=23.810 "
          b"stream_fnv1a64=4cdf3a10ab90e3d9 guards=pass alpha=pass", "Tide completed loop")
    return tide


def git_sources(repo, tide):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo)

    for commit, tree in (KERNEL, CLIENT, REFERENCE):
        check(git("rev-parse", f"{commit}^{{tree}}").decode().strip() == tree, commit + " tree")
    for name, expected in SOURCES.items():
        check(fingerprint(git("show", f"{CLIENT[0]}:{name}")) == expected, name)
    submit = git("show", f"{KERNEL[0]}:kernel/linux/src/nouveau/submit.rs")
    check(b"pub const EXEC: u32 = 0xc028_6452;" in submit, "Nouveau EXEC identity")
    ref = git("show", "4fb18162:compat/results/xavier-20270101/gpu/cuda-tide/dmabuf-143.txt")
    check(sample_rows(tide) == sample_rows(ref)
          and b"stream_fnv1a64=4cdf3a10ab90e3d9" in ref, "Boot 143 source hashes")
    check(b"wayland_commits=240 frame_callbacks=240 buffer_releases=240 peak_busy=2 elapsed_ms=23630" in ref
          and b"elapsed_s=23.476" in ref, "Boot 143 comparison timing")


def ordered(lines, *patterns):
    after = iter(lines)
    for pattern in patterns:
        check(any(re.search(pattern, line) for line in after), "missing ordered desktop evidence")


def capture(root, stamps):
    rows = stamps.splitlines()
    check(len(rows) == 9 and rows[-1] == b"clip frames=64 bytes=199066049", "capture timing count")
    times = []
    for start, row in enumerate(rows[:-1]):
        parts = row.split()
        check(len(parts) == 11 and parts[:3] == [b"clip", f"{start * 8:02}".encode(), b"us"], "capture timing group")
        times.extend(int(value) for value in parts[3:])
    check(0 <= times[0] < times[-1] < 8_100_000 and all(a < b for a, b in zip(times, times[1:])),
          "capture timing order")
    payloads = set()
    with (root / "desk-144.y4m.gz").open("rb") as data, gzip.GzipFile(fileobj=data) as stream:
        header = stream.readline()
        check(header == HEADER, "HDMI Y4M header")
        full = sha256(header)
        for _ in times:
            marker, pixels = stream.readline(), stream.read(SIZE)
            check(marker == b"FRAME\n" and len(pixels) == SIZE, "HDMI sample size")
            payloads.add(fingerprint(pixels))
            full.update(marker)
            full.update(pixels)
        check(not stream.read(1) and len(payloads) == 64 and full.hexdigest() == CAPTURE, "HDMI payloads")


def raw(root, tide):
    for name, expected in STILLS.items():
        check(fingerprint((root / name).read_bytes()) == expected, name + " private copy")
    check((root / "source-tree").read_text().strip() == KERNEL[1], "Boot 144 tree")
    logs = {name: (root / f"{name}-144.log").read_bytes() for name in LOGS}
    for name, expected in LOGS.items():
        check(fingerprint(logs[name]) == expected, name + " receipt fingerprint")
    selected = [line for line in logs["deskfull"].splitlines() if line.startswith(PREFIX)]
    check(b"\n".join(selected) + b"\n" == tide, "published Tide lines match")
    drm, term, window = (logs[name] for name in ("drm", "term", "tidewindow"))
    for marker in (b"weston 14.0.2", b"--backend=drm --renderer=gl", b"desktop-shell.so",
                   b"OpenGL ES 3.2 Mesa 26.1.6", b"zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))",
                   b"Output 'HDMI-A-1' enabled"):
        check(marker in drm, "Weston DRM desktop and renderer")
    ordered(term.splitlines(), rb'set_title\("Wayland Terminal"\)', rb'set_title\("Keruba  /  aarch64"\)',
            rb"wl_surface#\d+\.commit\(")
    check(len(re.findall(rb"wl_surface#\d+\.commit\(", term)) == 3, "terminal commits")
    check(window.count(b".created(new id wl_buffer") == 2 and b"CUDA on Wayland" in window
          and b"set_window_geometry(0, -32, 960, 572)" in window, "window geometry and imports")
    check(b"failed to create dri2 screen" in logs["egl"] and b"init_egl: Assertion" in logs["egl"],
          "overlap EGL failure")
    check(b"wayland_commits=120 frame_callbacks=120 buffer_releases=120" in logs["window"]
          and b"PASS tide frames=120" in logs["window"], "overlap Tide success")
    check(b"67 frames in 5 seconds: 13.400000 fps" in logs["eglonly"].splitlines(), "separate EGL progress")

    serial = (root / "first-serial.rx").read_bytes().splitlines()
    for name in ("deskfull", "window", "term", "tidewindow", "eglonly", "drm"):
        check(f"{LOGS[name]}  {name}.log".encode() in serial, f"{name} on-board fingerprint")
    check(f"{APP}  tide/tide-dmabuf".encode() in serial, "Tide executable fingerprint")
    check(f"{CAPTURE}  desk.y4m".encode() in serial, "HDMI on-board fingerprint")
    ordered(serial, rb"^terminal-status=0$", rb"^c\S+\s+\d+\s+root\s+tty\s+136,\s*\d+ ",
            rb"^tidewindow-exit=0$", rb"^egl=\d+$", rb"ioctl=0xc0286452 result=Err\(16\)",
            rb"^libEGL warning: egl: failed to create dri2 screen$", rb"^egl-exit=0$", rb"^tide=deskfull:0$",
            rb"^weston-exit=0$")
    check(any(b"--desktop --dmabuf" in line for line in serial), "recorded desktop invocation")
    capture(root, logs["stamps"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", type=Path, metavar="REPO", help="local checkout with the recorded revisions")
    parser.add_argument("--raw", type=Path, metavar="BOOT144", help="private archive or capture directory")
    args = parser.parse_args()
    try:
        tide = public()
        if args.git:
            git_sources(args.git, tide)
        if args.raw and args.raw.is_file():
            with zipfile.ZipFile(args.raw) as archive:
                raw(zipfile.Path(archive), tide)
        elif args.raw:
            raw(args.raw, tide)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 144 Weston desktop, PTY terminal, 240 Tide frames and separate EGL progress")


if __name__ == "__main__":
    main()
