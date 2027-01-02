"""Verify Boot 117's stable native Weston session and its HDMI motion capture."""

import argparse
from hashlib import sha256
import gzip
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL = "9cf4002"
SERIAL, POSTBOOT = "first-serial.rx scoped", "postboot-ubuntu.txt"
DMA, DRM, SEAT, EGL, SHM, CUBE, SCENE, GL, EG1, EG2, EG3 = LOGS = (
    "dma-117.log", "drm-117.log", "seat-117.log", "egl-117.log", "tos-117.log", "cube-117.log",
    "scene-117.log", "gl-117.log", "eg1-117.log", "eg2-117.log", "eg3-117.log",
)
START_TIMES, STARTUP = "startup-117.times", "startup-117.y4m.gz"
MOTION_TIMES, MOTION = "motion-117.times", "motion-117.y4m.gz"
POST, MONTAGE, VIDEO = "post-117.y4m", "wayland-jelly.png", "wayland-jelly.mp4"
NAMES = (SERIAL, *LOGS, START_TIMES, STARTUP, MOTION_TIMES, MOTION, POST, MONTAGE, VIDEO, POSTBOOT)
COUNTS = ((EGL, 184, 185, 182, 4, 0), (SHM, 64, 65, 63, 0, 1), (CUBE, 160, 161, 158, 4, 0))
Y4M = "YUV4MPEG2 W1920 H1080 F{}:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
AREA = 1920 * 1080
FRAME_SIZE = AREA * 3 // 2
BLACK = sha256(bytes([17]) * AREA + bytes([128]) * (AREA // 2)).hexdigest()
TILES = (0, 10, 20, 30, 40, 50)
RENDERER = "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
KCMP = "os_same_file_description couldn't determine if two DRM fds reference the same file description."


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
    header, *blocks = (ROOT / "board-117.txt").read_text().strip().split("\n\n")
    boot, kernel, tree_row, *fingerprints = header.splitlines()
    check((boot, kernel) == ("boot 117", f"kernel {KERNEL}"), "boot and kernel")
    tree = re.fullmatch(r"tree ([a-f0-9]{40})", tree_row)
    check(tree and len(fingerprints) == len(NAMES), "kernel tree and fingerprint count")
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
    check(tuple(sections) == ("serial", DRM, SEAT, EGL, SHM, CUBE, SCENE, GL, EG1, EG2, EG3, POSTBOOT),
          "excerpt sections")
    return tree[1], digests, sections


def manifests():
    header, *lines = (ROOT / "frames.tsv").read_text().splitlines()
    check(header == "sample\tread_return_us\ti420_sha256", "sample manifest header")
    times, hashes = [], []
    for index, line in enumerate(lines):
        match = re.fullmatch(r"(\d+)\t(\d+)\t([a-f0-9]{64})", line)
        check(match and int(match[1]) == index, f"sample manifest index {index}")
        times.append(int(match[2]))
        hashes.append(match[3])
    check(len(hashes) == len(set(hashes)) == 64 and BLACK not in hashes,
          "64 distinct active HDMI sample hashes")
    check(times[0] == 8772 and times[-1] == 7890217
          and all(a < b for a, b in zip(times, times[1:])), "ordered capture timestamps")
    return times, hashes


def verify_public(sections, digests):
    ordered(sections[POSTBOOT], ("/boot/Image: OK", "/boot/initrd: OK",
                                 "FIEMAP matched all 16386 pages", "checked117.img: OK",
                                 "keruba-xavier-ext4-persistence-v1"))
    for name in (MONTAGE, VIDEO):
        check(digest((ROOT / name).read_bytes()) == digests[name], f"public {name} SHA-256")
    ordered(sections[DRM], ("--backend=drm --renderer=gl", "Seat opened with backend 'seatd'",
                            "using /dev/dri/card0", "Using rendering device: /dev/dri/renderD128",
                            RENDERER, "1920x1080@59.9", "Output 'HDMI-A-1' enabled",
                            "caught signal 15", KCMP))
    ordered(sections[SEAT], ("seatd started", "Opened client 0", "Client disconnected", "seatd stopped"))
    check(sum("Opened client" in line for line in sections[SEAT]) == 1, "one Weston seat session")
    ordered(sections[EGL], ("50 frames in 5 seconds: 10.000000 fps",
                            "76 frames in 5 seconds: 15.200000 fps"))
    ordered(sections[SHM], ("create_buffer(new id wl_buffer", "simple-shm exiting"))
    ordered(sections[CUBE], ("Selected GPU 0: GV11B Tegra (NVK GV11B)",
                             "GV11B_NVK_WAYLAND_PASS vkcube"))
    for name, duration, fps in ((SCENE, 18, 15), (GL, 24, 16)):
        ordered(sections[name], (RENDERER, "OpenGL ES 3.2 Mesa 26.1.6-1~bpo13+1",
                                 "1920x1080 windowed", f"[jellyfish] duration={duration}: FPS: {fps}",
                                 "GV11B_NVK_WAYLAND_PASS glmark"))
    for name, frames in ((EG1, 86), (EG2, 87), (EG3, 86)):
        ordered(sections[name], ("Using config:", f"{frames} frames in 5 seconds:"))
    serial = sections["serial"]
    ordered(serial, ("dma=0", "wp=174", "egl=0", "185", "alive=0", "egl=0", "65",
                     "demo=0", "GV11B_NVK_WAYLAND_PASS vkcube", "alive=0", "scene=0",
                     "duration=18", "full=0", "duration=24", "repeat1=0", "repeat2=0",
                     "repeat3=0", "alive=0", "weston-exit=0", KCMP, "stop=0"))
    transfers = {}
    for line in serial:
        if match := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line):
            transfers.setdefault(match[2], []).append(match[1])
    for name in LOGS:
        check(transfers[name.replace("-117", "")][-1] == digests[name], f"{name} guest checksum")
    for name, key in (("motion.times", (START_TIMES, MOTION_TIMES)), ("motion.gz", (STARTUP, MOTION))):
        check(list(dict.fromkeys(transfers[name])) == [digests[k] for k in key],
              f"separate capture checksums for {name}")
    check(transfers["post-drm.y4m"] == transfers["/dev/hdmi-boot.y4m"] == [digests[POST]],
          "exact boot HDMI restoration")
    check(len(set(transfers["motion.y4m"])) == 2, "distinct startup and active capture streams")
    return transfers["motion.y4m"]


def verify_serial(raw, expected, excerpt):
    start = re.search(rb"(?m)^[a-f0-9]{64}  pr114\r\n", raw)
    post = re.search(rb"(?m)^([a-f0-9]{64})  post-drm\.y4m\r\n\1  /dev/hdmi-boot\.y4m\r\n", raw)
    check(start and post and start.start() < post.start(), "start and restoration boundaries")
    end = re.search(rb"(?m)^[a-f0-9]{64}  motion\.times\r\n", raw[post.end():])
    check(end, "final log checksum boundary")
    data = raw[start.start():post.end() + end.end()]
    check(digest(data) == expected, "bounded serial SHA-256")
    lines = data.decode(errors="replace").splitlines()
    ordered((line.strip() for line in lines), excerpt, exact=True)
    ordered(lines, ("$w drm >drm.log", "timeout -s INT -k 3 16 $w egl",
                    "timeout -s INT -k 3 6 $w shm", "timeout -k 3 55 $d vkcube",
                    "18 >scene.log", "24 >gl.log", "for i in 1 2 3; do timeout",
                    "repeat1=0", "repeat2=0", "repeat3=0", "weston-exit=0", "stop=0"))
    check(data.count(b"$w drm >drm.log") == 1 and b"weston_output_finish_frame: Assertion" not in data,
          "single Weston session without backwards timestamp abort")


def protocol(text, counts):
    name, attach, commit, release, dma, shm = counts
    patterns = (r"wl_surface#\d+\.attach\(", r"wl_surface#\d+\.commit\(",
                r"wl_buffer#\d+\.release\(", r"\.create_immed\(new id wl_buffer",
                r"wl_shm_pool#\d+\.create_buffer\(")
    observed = tuple(len(re.findall(pattern, text)) for pattern in patterns)
    check(observed == (attach, commit, release, dma, shm), f"{name} protocol counts")


def timing(path):
    lines = path.read_text().splitlines()
    check(lines[-1] == "clip frames=64 bytes=199066049", f"{path.name} capture summary")
    times = []
    for line in lines[:-1]:
        match = re.fullmatch(r"clip (\d\d) us((?: \d+){8})", line)
        check(match and int(match[1]) == len(times), f"{path.name} timestamp block")
        times.extend(map(int, match[2].split()))
    check(len(times) == 64 and all(a < b for a, b in zip(times, times[1:])), f"{path.name} spacing")
    return times


def capture(path, uncompressed):
    hashes = []
    with gzip.open(path, "rb") as stream:
        header = stream.readline()
        check(header == Y4M.format(8).encode(), f"{path.name} 1080p I420 header")
        hasher = sha256(header)
        for index in range(64):
            marker, frame = stream.readline(), stream.read(FRAME_SIZE)
            check(marker == b"FRAME\n" and len(frame) == FRAME_SIZE, f"{path.name} sample {index}")
            hasher.update(marker)
            hasher.update(frame)
            hashes.append(digest(frame))
        check(not stream.read(1) and hasher.hexdigest() == uncompressed, f"{path.name} expanded digest")
    return hashes


def rgb24(path, *, scale=False, stdin=None):
    command = ["ffmpeg", "-nostdin", "-v", "error", "-i", str(path)]
    if scale:
        command += ["-vf", "scale=320:180:flags=area:in_color_matrix=bt709:"
                    "in_range=limited:out_range=full,format=rgb24"]
    return subprocess.check_output(command + ["-f", "rawvideo", "-pix_fmt", "rgb24", "-"],
                                   stdin=stdin)


def verify_media(source):
    with subprocess.Popen(["gzip", "-dc", str(source / MOTION)], stdout=subprocess.PIPE) as helper:
        raw = rgb24("-", scale=True, stdin=helper.stdout)
        check(helper.wait() == 0, "motion capture gzip decode")
    video, montage = rgb24(ROOT / VIDEO, scale=True), rgb24(ROOT / MONTAGE)
    size = 320 * 180 * 3
    check(len(raw) == len(video) == 64 * size and len(montage) == 6 * size,
          "motion and montage dimensions")
    for index in range(64):
        lo, hi = index * size, (index + 1) * size
        mean = sum(abs(a - b) for a, b in zip(raw[lo:hi], video[lo:hi])) / size
        check(mean < 5, f"lossy MP4 sample {index} mean RGB error {mean:.3f}")
    for tile, index in enumerate(TILES):
        x, y = 320 * (tile % 3), 180 * (tile // 3)
        pixels = b"".join(montage[(row * 960 + x) * 3:(row * 960 + x + 320) * 3]
                          for row in range(y, y + 180))
        check(pixels == raw[index * size:(index + 1) * size], f"exact montage sample {index}")
    probe = subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0",
        "-show_entries", "stream=codec_name,width,height,avg_frame_rate,duration,nb_frames",
        "-of", "default=nw=1", str(ROOT / VIDEO),
    ], text=True)
    check(set(probe.splitlines()) == {"codec_name=h264", "width=1920", "height=1080",
          "avg_frame_rate=8/1", "duration=8.000000", "nb_frames=64"}, "8-second MP4 encoding")


def verify_raw(source, tree, sections, digests, uncompressed, times, hashes):
    check((source / "source-tree").read_text().strip() == tree, "archived kernel tree")
    verify_serial((source / "first-serial.rx").read_bytes(), digests[SERIAL], sections["serial"])
    for name in NAMES[1:]:
        data = (source / name).read_bytes()
        check(digest(data) == digests[name], f"original {name} SHA-256")
        if name in sections:
            ordered((line.strip() for line in data.decode().splitlines()), sections[name], exact=True)
    check((source / DRM).read_text().count("weston_output_finish_frame: Assertion") == 0,
          "no backwards timestamp assertion in Weston log")
    check((source / SEAT).read_text().count("Opened client") == 1, "single seatd connection")
    for counts in COUNTS:
        protocol((source / counts[0]).read_text(), counts)
    timing(source / START_TIMES)
    check(timing(source / MOTION_TIMES) == times, "active capture timing log matches manifest")
    startup = capture(source / STARTUP, uncompressed[0])
    check(startup[:13] == [BLACK] * 13 and BLACK not in startup[13:]
          and len(set(startup)) == 52, "13 black startup frames and 51 distinct active frames")
    check(capture(source / MOTION, uncompressed[1]) == hashes, "64 distinct active sample hashes")
    verify_media(source)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, metavar="DIR", help="verify originals with FFmpeg")
    parser.add_argument("--git", action="store_true", help="verify the local kernel Git tree")
    args = parser.parse_args()
    try:
        tree, digests, sections = record()
        times, hashes = manifests()
        uncompressed = verify_public(sections, digests)
        if args.raw:
            verify_raw(args.raw, tree, sections, digests, uncompressed, times, hashes)
        if args.git:
            rev = subprocess.check_output(["git", "rev-parse", f"{KERNEL}^{{tree}}"],
                                          cwd=ROOT, text=True).strip()
            check(rev == tree, "Boot 117 kernel Git tree")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 117 excerpts, HDMI media fingerprints, and 64 distinct sample hashes verified")
    if args.raw:
        print("One Weston session, 13 private startup samples, and all public HDMI media verified")
    if args.git:
        print("Kernel tree verified")


if __name__ == "__main__":
    main()
