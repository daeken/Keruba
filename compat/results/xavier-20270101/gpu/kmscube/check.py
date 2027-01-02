"""Verify Boot 115 stock GBM kmscube, the separate Weston run, and HDMI media."""

import argparse
from hashlib import sha256
import gzip
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL, LAUNCHER = "522a743", "999f355"
SERIAL = "first-serial.rx scoped"
SHORT, STILL_RUN, LONG, DRM, EGL, SHM = LOGS = (
    "kg-115.log", "kms-115.log", "long-115.log", "drm-115.log", "egl-115.log", "tos-115.log",
)
STILL, TIMES, CAPTURE = "kms-115.y4m", "motion-115.times", "motion-115.y4m.gz"
PREVIEW, MONTAGE, VIDEO = MEDIA = "kms-115.png", "kmscube-live.png", "kmscube-live.mp4"
POSTBOOT = "postboot-ubuntu.txt"
NAMES = (SERIAL, *LOGS, STILL, TIMES, CAPTURE, *MEDIA, POSTBOOT)
RUNS = ((SHORT, 60, "2.065674", "29.046213", "PASS GV11B_HARDWARE_KMSCUBE"),
        (STILL_RUN, 419, "13.323905", "31.447237",
         "Missing Xavier hardware renderer or completed flip count"),
        (LONG, 419, "12.431446", "33.704849", "PASS GV11B_HARDWARE_KMSCUBE"))
RENDERER = 'zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))'
Y4M = "YUV4MPEG2 W1920 H1080 F{}:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
FRAME_BYTES = 1920 * 1080 * 3 // 2
SAMPLES = (0, 10, 20, 30, 40, 50)


def digest(data):
    return sha256(data).hexdigest()


def check(condition, description):
    if not condition:
        raise ValueError(description)


def ordered(lines, markers, *, exact=False):
    remaining = iter(lines)
    for marker in markers:
        match = any(marker == line for line in remaining) if exact else any(
            marker in line for line in remaining
        )
        check(match, f"missing or out of order: {marker}")


def record():
    header, *blocks = (ROOT / "board-115.txt").read_text().strip().split("\n\n")
    boot, kernel, launcher, tree_row, *fingerprints = header.splitlines()
    check((boot, kernel, launcher) == ("boot 115", f"kernel {KERNEL}",
                                       f"count-aware launcher {LAUNCHER}"), "boot and revisions")
    tree = re.fullmatch(r"tree ([a-f0-9]{40})", tree_row)
    check(tree and len(fingerprints) == len(NAMES), "tree and fingerprint count")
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
    check(tuple(sections) == ("serial", *LOGS, POSTBOOT), "excerpt sections")
    return tree[1], digests, sections


def manifest():
    header, *lines = (ROOT / "frames.tsv").read_text().splitlines()
    check(header == "sample\tread_return_us\ti420_sha256", "sample manifest header")
    times, hashes = [], []
    for i, line in enumerate(lines):
        match = re.fullmatch(r"(\d+)\t(\d+)\t([a-f0-9]{64})", line)
        check(match and int(match[1]) == i, f"sample manifest index {i}")
        times.append(int(match[2]))
        hashes.append(match[3])
    check(len(hashes) == len(set(hashes)) == 64, "64 distinct HDMI sample hashes")
    check(times[0] == 8069 and times[-1] == 7897869
          and all(a < b for a, b in zip(times, times[1:])), "ordered capture timestamps")
    return times, hashes


def check_excerpts(sections, digests):
    serial = sections["serial"]
    guest = {match[2]: match[1] for line in serial
             if (match := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line))}
    for name, count, sec, fps, result in RUNS:
        rows = sections[name]
        ordered(rows, ("WARNING: NVK", "OpenGL ES 3.2 Mesa 26.1.6-1~bpo13+1", RENDERER,
                       f"Rendered {count} frames in {sec} sec ({fps} fps)", result))
    ordered(serial, ("kmsc-gbm.tgz", "first blit checked_bytes=8294400 wrong_u64=0",
                     "DRM flip=1 ", "cube=0", "Rendered 60 frames", "demo=1",
                     "Rendered 419 frames in 13.323905", "weston-exit=139", "  kms115",
                     "ioctl=0xc00c642d result=Ok(0)", "ioctl=0xc00c642e result=Ok(0)",
                     "DRM flip=512 ", "HDMI frame=64 ", "DRM flip=896 ",
                     "CE2 stream closed=421", "clip=0", "count=0",
                     "Rendered 419 frames in 12.431446", "PASS GV11B_HARDWARE_KMSCUBE"))
    ordered(sections[DRM], ("--backend=drm --renderer=gl", "Seat opened with backend 'seatd'",
                            "using /dev/dri/card0", "Using rendering device: /dev/dri/renderD128",
                            RENDERER, "1920x1080@59.9", "Output 'HDMI-A-1' enabled", "caught signal 15"))
    for name in (EGL, SHM):
        text = "\n".join(sections[name])
        check(len(re.findall(r"wl_surface#\d+\.commit\(", text)) == 2
              and len(re.findall(r"wl_surface#\d+\.attach\(", text)) == 1,
              f"{name} empty and buffer-bearing commits")
    check(serial.count("egl=137") == 2, "separate EGL and SHM probe timeout exits")
    check(guest["post-drm.y4m"] == guest["/dev/hdmi-boot.y4m"], "post-Weston boot HDMI checksum")
    check(guest["egl.y4m"] == guest["tos.y4m"] != guest["post-drm.y4m"],
          "both stalled Weston probes captured the same output")
    for filename, download in zip((*LOGS, STILL, TIMES, CAPTURE),
                                  ("kg.log", "kms.log", "long.log", "drm.log", "egl.log",
                                   "tos.log", "kms.y4m", "motion.times", "motion.gz")):
        check(digests[filename] == guest[download], f"guest transfer digest {download}")
    for name in MEDIA:
        check(digest((ROOT / name).read_bytes()) == digests[name], f"published {name} SHA-256")
    return guest


def check_serial(data, expected, excerpt):
    start = re.search(rb"(?m)^[a-f0-9]{64}  zink2616\.tgz\r\n", data)
    check(start, "first driver bundle digest")
    end = re.search(rb"(?m)^[a-f0-9]{64}  motion\.gz\r\n", data[start.start():])
    check(end, "motion capture digest boundary")
    data = data[start.start():start.start() + end.end()]
    check(digest(data) == expected, "bounded serial digest")
    lines = data.decode(errors="replace").splitlines()
    ordered((line.strip() for line in lines), excerpt, exact=True)
    ordered(lines, ("/opt/kmsc/run >kg.log", "cube=0", "sh ./kr  >kms.log", "demo=1",
                    "$w drm >drm.log", "weston-exit=139",
                    "KMSCUBE_FRAMES=419 ./kms115 >long.log",
                    "./hdmi-clip motion.y4m >motion.times", "clip=0", "count=0"))


def check_capture(source, times, hashes, uncompressed_sha):
    timing_log = (source / TIMES).read_text().splitlines()
    check(timing_log[-1] == "clip frames=64 bytes=199066049", "capture timing summary")
    raw_times = []
    for line in timing_log[:-1]:
        match = re.fullmatch(r"clip (\d\d) us((?: \d+){8})", line)
        check(match and int(match[1]) == len(raw_times), "capture timing block index")
        raw_times.extend(map(int, match[2].split()))
    check(raw_times == times, "capture times match recorded reads")
    with gzip.open(source / CAPTURE, "rb") as stream:
        header = stream.readline()
        check(header == Y4M.format(8).encode(), "motion capture header")
        complete = sha256(header)
        for sample, expected in enumerate(hashes):
            marker, pixels = stream.readline(), stream.read(FRAME_BYTES)
            check(marker == b"FRAME\n" and len(pixels) == FRAME_BYTES
                  and digest(pixels) == expected, f"motion capture sample {sample}")
            complete.update(marker)
            complete.update(pixels)
        check(not stream.read(1) and complete.hexdigest() == uncompressed_sha,
              "uncompressed motion capture")
    still = (source / STILL).read_bytes()
    header = Y4M.format(60).encode() + b"FRAME\n"
    check(still.startswith(header) and len(still) == len(header) + FRAME_BYTES,
          "one full 1080p HDMI still")


def rgb24(path, scale=None, *, stdin=None):
    command = ["ffmpeg", "-nostdin", "-v", "error", "-i", str(path)]
    if scale is not None:
        command += ["-vf", scale]
    return subprocess.check_output(command + ["-f", "rawvideo", "-pix_fmt", "rgb24", "-"],
                                   stdin=stdin)


def check_media(source):
    still = rgb24(source / STILL, "scale=912:514:in_color_matrix=bt709:flags=area")
    check(len(still) == 912 * 514 * 3 and still == rgb24(ROOT / PREVIEW),
          "exact standalone still pixels")
    scale = ("scale=320:180:flags=area:in_color_matrix=bt709:"
             "in_range=limited:out_range=full,format=rgb24")
    with subprocess.Popen(["gzip", "-dc", str(source / CAPTURE)], stdout=subprocess.PIPE) as helper:
        raw = rgb24("-", scale, stdin=helper.stdout)
        check(helper.wait() == 0, "motion capture gzip decode")
    video = rgb24(ROOT / VIDEO, scale)
    tiles = rgb24(ROOT / MONTAGE)
    size = 320 * 180 * 3
    check(len(raw) == len(video) == 64 * size and len(tiles) == 6 * size,
          "motion and contact sheet dimensions")
    for index in range(64):
        lo, hi = index * size, (index + 1) * size
        mean = sum(abs(a - b) for a, b in zip(raw[lo:hi], video[lo:hi])) / size
        check(mean < 3, f"lossy MP4 sample {index} mean RGB error {mean:.3f}")
    for tile, index in enumerate(SAMPLES):
        x, y = 320 * (tile % 3), 180 * (tile // 3)
        pixels = b"".join(tiles[(row * 960 + x) * 3:(row * 960 + x + 320) * 3]
                          for row in range(y, y + 180))
        check(pixels == raw[index * size:(index + 1) * size], f"exact contact sheet sample {index}")
    probe = subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0",
        "-show_entries", "stream=codec_name,width,height,avg_frame_rate,duration,nb_frames",
        "-of", "default=nw=1", str(ROOT / VIDEO),
    ], text=True)
    check(set(probe.splitlines()) == {"codec_name=h264", "width=1920", "height=1080",
          "avg_frame_rate=8/1", "duration=8.000000", "nb_frames=64"}, "8-second MP4 encoding")


def verify_raw(source, tree, sections, digests, guest, times, hashes):
    check((source / "source-tree").read_text().strip() == tree, "archived source tree")
    check_serial((source / "first-serial.rx").read_bytes(), digests[SERIAL], sections["serial"])
    for name in NAMES[1:]:
        data = (source / name).read_bytes()
        check(digest(data) == digests[name], f"original {name} digest")
        if name in sections:
            ordered((line.strip() for line in data.decode().splitlines()), sections[name], exact=True)
    for name, guest_name in (("egl-115.y4m", "egl.y4m"), ("tos-115.y4m", "tos.y4m")):
        check(digest((source / name).read_bytes()) == guest[guest_name], "stalled Weston HDMI sample")
    check_capture(source, times, hashes, guest["motion.y4m"])
    check_media(source)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, metavar="DIR", help="verify originals with FFmpeg")
    parser.add_argument("--git", action="store_true", help="verify revisions in local history")
    args = parser.parse_args()
    try:
        tree, digests, sections = record()
        times, hashes = manifest()
        guest = check_excerpts(sections, digests)
        if args.raw:
            verify_raw(args.raw, tree, sections, digests, guest, times, hashes)
        if args.git:
            revision = subprocess.check_output(
                ["git", "rev-parse", f"{KERNEL}^{{tree}}"], cwd=ROOT, text=True
            ).strip()
            launcher = subprocess.check_output(
                ["git", "show", f"{LAUNCHER}:compat/xavier/kmscube/run.sh"], cwd=ROOT
            )
            check(revision == tree and digest(launcher) == guest["kms115"], "kernel and launcher")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 115 kmscube results and published HDMI media hashes verified")
    if args.raw:
        print("Original bounded evidence, exact still and montage, and 64 distinct clip samples verified")
    if args.git:
        print("Kernel tree and corrected launcher revision verified")


if __name__ == "__main__":
    main()
