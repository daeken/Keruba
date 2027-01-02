"""Verify Boot 116's two native DRM Weston sessions and four HDMI stills."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL = "768fac5"
SERIAL, POSTBOOT = "first-serial.rx scoped", "postboot-ubuntu.txt"
DMA, FIRST, EGL, SECOND, SHM, GLMARK, CUBE, SEAT = LOGS = (
    "dma-116.log", "drm-116.log", "egl-116.log", "dshm-116.log",
    "tos-116.log", "jelly-116.log", "cube-116.log", "seat-116.log",
)
STILLS = {"egl": (894, 502), "tos": (535, 300), "jelly": (735, 414), "cube": (687, 386)}
MEDIA = tuple(f"{case}-116.{ext}" for case in STILLS for ext in ("y4m", "png"))
NAMES = (SERIAL, *LOGS, *MEDIA, "post-116.y4m", POSTBOOT)
COUNTS = ((EGL, 57, 58, 54, 4, 0, 4), (SHM, 75, 76, 74, 0, 1, 1),
          (CUBE, 160, 161, 158, 4, 0, 3))
Y4M = b"YUV4MPEG2 W1920 H1080 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n"
RENDERER = "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
ABORT = "weston_output_finish_frame: Assertion `timespec_sub_to_nsec(stamp, &output->frame_time) >= 0' failed."
KCMP = "os_same_file_description couldn't determine if two DRM fds reference the same file description."
IMPORT = "Keruba PRIME render=None ioctl=0xc00c642e result=Ok(0)"


def digest(data):
    return sha256(data).hexdigest()


def check(condition, detail):
    if not condition:
        raise ValueError(detail)


def ordered(lines, markers, *, exact=False):
    cursor = iter(lines)
    for marker in markers:
        found = any(line == marker for line in cursor) if exact else any(
            marker in line for line in cursor
        )
        check(found, f"missing or out of order: {marker}")


def record():
    header, *blocks = (ROOT / "board-116.txt").read_text().strip().split("\n\n")
    boot, kernel, tree_row, *fingerprints = header.splitlines()
    check((boot, kernel) == ("boot 116", f"kernel {KERNEL}"), "boot and kernel")
    tree = re.fullmatch(r"tree ([a-f0-9]{40})", tree_row)
    check(tree and len(fingerprints) == len(NAMES), "kernel tree and digest count")
    digests = {}
    for name, line in zip(NAMES, fingerprints):
        match = re.fullmatch(re.escape(name) + r" sha256 ([a-f0-9]{64})", line)
        check(match, f"{name} SHA-256")
        digests[name] = match[1]
    sections = {}
    for block in blocks:
        title, *lines = block.splitlines()
        check(title.startswith("[") and title.endswith("]"), "excerpt heading")
        sections[title[1:-1]] = lines
    check(tuple(sections) == ("serial", FIRST, SECOND, SEAT, POSTBOOT), "excerpt sections")
    return tree[1], digests, sections


def protocol(text, expected):
    name, attaches, commits, releases, dma, shm, distinct = expected
    attached = re.findall(r"wl_surface#\d+\.attach\(wl_buffer#(\d+),", text)
    dmabufs = re.findall(r"zwp_linux_buffer_params_v1#\d+\.create_immed\(new id wl_buffer#(\d+)", text)
    shmbufs = re.findall(r"wl_shm_pool#\d+\.create_buffer\(new id wl_buffer#(\d+)", text)
    counts = (len(attached), len(re.findall(r"wl_surface#\d+\.commit\(", text)),
              len(re.findall(r"wl_buffer#\d+\.release\(", text)), len(dmabufs), len(shmbufs),
              len(set(attached)))
    check(counts == (attaches, commits, releases, dma, shm, distinct)
          and set(attached) <= set(dmabufs + shmbufs), f"{name} buffer lifecycle")
    check(len(re.findall(r"zwp_linux_buffer_params_v1#\d+\.add\(fd ", text)) == dma,
          f"{name} DMA-BUF descriptors")


def verify_public(digests, sections):
    for name in (DMA, GLMARK, *(f"{case}-116.png" for case in STILLS)):
        check(digest((ROOT / name).read_bytes()) == digests[name], f"public {name} digest")
    dma = (ROOT / DMA).read_text()
    results = re.findall(r"verified_bytes=(\d+) mismatches=(\d+)", dma)
    check(len(results) == 10 and {pair[0] for pair in results} == {"8294400", "12288"}
          and all(pair[1] == "0" for pair in results), "cross-process pattern checks")
    ordered(dma.splitlines(), ("completed_sync_file_roundtrip=pass", "PASS dma-buf kms-to-render",
                               "completed_sync_file_roundtrip=pass", "imported_kms_map_dumb=pass",
                               "PASS dma-buf render-to-kms"))
    for counts in COUNTS:
        protocol((ROOT / counts[0]).read_text(), counts)
    ordered((ROOT / EGL).read_text().splitlines(), ("Using config: r8g8b8a8",
                                                    "54 frames in 5 seconds: 10.800000 fps"))
    ordered((ROOT / GLMARK).read_text().splitlines(),
            (RENDERER, "OpenGL ES 3.2 Mesa 26.1.6-1~bpo13+1", "960x540 windowed",
             "[jellyfish] duration=10: FPS: 21 FrameTime: 49.918 ms", "GV11B_NVK_WAYLAND_PASS glmark"))
    ordered((ROOT / CUBE).read_text().splitlines(),
            ("Selected GPU 0: GV11B Tegra (NVK GV11B), type: IntegratedGpu", "GV11B_NVK_WAYLAND_PASS vkcube"))
    for name, tail in ((FIRST, (ABORT,)), (SECOND, ("caught signal 15", KCMP))):
        ordered(sections[name], ("--backend=drm --renderer=gl", "Seat opened with backend 'seatd'",
                                 "using /dev/dri/card0", "Using rendering device: /dev/dri/renderD128",
                                 RENDERER, "1920x1080@59.9", "Output 'HDMI-A-1' enabled", *tail))
    ordered(sections[SEAT], ("seatd started", "Opened client 0", "Client disconnected",
                             "Opened client 1", "Client disconnected", "seatd stopped"))
    serial = sections["serial"]
    ordered(serial, ("dma=0", "wp=174", IMPORT, "Keruba HDMI frame=3", "egl=0", "58",
                     "Aborted", ABORT, "wp=283", "Keruba HDMI frame=4", "egl=0", "76",
                     "Keruba HDMI frame=5", "demo=0", "GV11B_NVK_WAYLAND_PASS glmark",
                     "Keruba HDMI frame=6", "demo=0", "GV11B_NVK_WAYLAND_PASS vkcube",
                     "Keruba GPU CE2 stream closed=446", "weston-exit=0", KCMP, "stop=0"))
    guest = {m[2]: m[1] for line in serial if (m := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line))}
    check(guest["post-dshm.y4m"] == guest["/dev/hdmi-boot.y4m"] == digests["post-116.y4m"],
          "boot HDMI image restored")
    for name in STILLS:
        check(guest[f"{name}.y4m"] == digests[f"{name}-116.y4m"], f"{name} transfer checksum")
    for name in LOGS:
        if name != SEAT:
            check(guest[name.replace("-116", "")] == digests[name], f"{name} transfer checksum")


def verify_serial(data, expected, excerpt):
    start = re.search(rb"(?m)^[a-f0-9]{64}  pr114\r\n", data)
    end = re.search(rb"(?m)^([a-f0-9]{64})  post-dshm\.y4m\r\n\1  /dev/hdmi-boot\.y4m\r\n", data)
    check(start and end and start.start() < end.start(), "bounded serial anchors")
    scoped = data[start.start():end.end()]
    check(digest(scoped) == expected, "bounded serial SHA-256")
    text = scoped.decode(errors="replace")
    ordered((line.strip() for line in text.splitlines()), excerpt, exact=True)
    windows = (("timeout -s INT -k 3 11 $w egl", "egl=0", 4),
               ("timeout -s INT -k 3 7 $w shm", "egl=0", 0),
               ("timeout -k 3 45 $d glmark", "demo=0", 4),
               ("timeout -k 3 58 $d vkcube", "demo=0", 4))
    for launch, status, imports in windows:
        run = text.split(launch, 1)[1]
        check(run.split(f"\n{status}\r", 1)[0].count(IMPORT) == imports,
              f"{launch} primary-node PRIME imports")
    ordered(text.splitlines(), ("$w drm >drm.log", windows[0][0], "Aborted", "$w drm >dshm.log",
                                windows[1][0], windows[2][0], windows[3][0], "weston-exit=0"))


def pixels(path, *args):
    return subprocess.check_output(["ffmpeg", "-nostdin", "-v", "error", "-i", str(path),
                                    *args, "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])


def verify_raw(source, tree, digests, sections):
    check((source / "source-tree").read_text().strip() == tree, "archived kernel tree")
    verify_serial((source / "first-serial.rx").read_bytes(), digests[SERIAL], sections["serial"])
    for name in NAMES[1:]:
        data = (source / name).read_bytes()
        check(digest(data) == digests[name], f"raw {name} digest")
        if name in sections:
            ordered((line.strip() for line in data.decode().splitlines()), sections[name], exact=True)
    for counts in COUNTS:
        name = counts[0]
        raw = (source / name).read_text()
        ordered(raw.splitlines(), (ROOT / name).read_text().splitlines()[1:], exact=True)
        protocol(raw, counts)
    for case, (width, height) in STILLS.items():
        raw = source / f"{case}-116.y4m"
        with raw.open("rb") as stream:
            check(stream.read(len(Y4M)) == Y4M and raw.stat().st_size == len(Y4M) + 3110400,
                  f"{case} full 1080p capture")
        preview = pixels(ROOT / f"{case}-116.png")
        check(len(preview) == width * height * 3 and preview == pixels(
            raw, "-vf", f"scale={width}:{height}:in_color_matrix=bt709:flags=area"),
              f"{case} exact HDMI preview pixels")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, metavar="DIR", help="verify originals with FFmpeg")
    parser.add_argument("--git", action="store_true", help="verify the local kernel tree")
    args = parser.parse_args()
    try:
        tree, digests, sections = record()
        verify_public(digests, sections)
        if args.raw:
            verify_raw(args.raw, tree, digests, sections)
        if args.git:
            rev = subprocess.check_output(["git", "rev-parse", f"{KERNEL}^{{tree}}"],
                                          cwd=ROOT, text=True).strip()
            check(rev == tree, "Boot 116 kernel Git tree")
    except (IndexError, KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 116 native Weston sessions, protocol counts, and HDMI fingerprints verified")
    if args.raw:
        print("Bounded serial, native PRIME imports, four exact HDMI previews and restored output verified")
    if args.git:
        print("Kernel tree verified")


if __name__ == "__main__":
    main()
