"""Verify Boot 113's concurrent GPU Wayland runs and HDMI media."""

import argparse
from collections import Counter
import gzip
from hashlib import sha256
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL = "e4b2e7c"
SERIAL = "live-first.rx scoped"
BRIDGE, DUAL25, DUAL26, VISIBLE, MOTION, EGL = LOGS = (
    "bridge-113.log", "dual-113.log", "dual26-113.log", "visible-113.log",
    "motion-113.log", "bridgeegl-113.log",
)
TIMES, STILL, CAPTURE = "motion-113.times", "visible-113.y4m", "motion-113.y4m.gz"
PREVIEW, MONTAGE, VIDEO = MEDIA = "visible-113.png", "wayland-live.png", "wayland-live.mp4"
NAMES = (SERIAL, *LOGS, TIMES, STILL, CAPTURE, *MEDIA)
RUNS = ((DUAL25, 12, 25, 4961), (DUAL26, 12, 26, 8292),
        (VISIBLE, 36, 25, 9600), (MOTION, 96, 25, 13522))
VERSIONS = {25: "25.0.7-2+deb13u1", 26: "26.1.6-1~bpo13+1"}
BASELINES = {25: "cycle-109.log.gz", 26: "cycle-110.log.gz"}
FRAME = re.compile(r"frame=(\d+) rgba_fnv1a64=([a-f0-9]{16}) .* nonopaque=0 guard_errors=0 "
                   r"submit_ms=\d+\.\d{3}")
PASS = "NVIDIA_NVK_HARDWARE PASS"
SUMMARY = "weston-hdmi summary captures=92 changed=88 presented=88 restore=ok"
EXEC = re.compile(r"EXEC done=\d+ channel=\d+ token=0x[a-f0-9]+ slot=(\d+) ofd=(\d+)")
EXPORT = "Keruba render ofd=16 ioctl=0xc01064c1 result=Ok(0)"
PRIME = "Keruba render ofd=31 ioctl=0xc00c642d result=Err(25)"
END = re.compile(rb"(?m)^[a-f0-9]{64}  post-bridge\.y4m\r\n"
                 rb"[a-f0-9]{64}  /dev/hdmi-boot\.y4m\r\n")
Y4M = "YUV4MPEG2 W1920 H1080 F{}:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
FRAME_BYTES = 1920 * 1080 * 3 // 2
TILES = (0, 10, 20, 30, 40, 50)


def check(condition, detail):
    if not condition:
        raise ValueError(detail)


def digest(data):
    return sha256(data).hexdigest()


def rows(data):
    return [line.strip() for line in data.decode(errors="replace").splitlines()]


def ordered(lines, expected, *, exact=False):
    cursor = iter(lines)
    for marker in expected:
        found = any(line == marker for line in cursor) if exact else any(
            marker in line for line in cursor
        )
        check(found, f"missing or out of order: {marker}")


def record():
    header, *blocks = (ROOT / "board-113.txt").read_text().strip().split("\n\n")
    boot, kernel, tree_row, *fingerprints = header.splitlines()
    check((boot, kernel) == ("boot 113", f"kernel {KERNEL}"), "boot and kernel")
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
    check(set(sections) == {"serial", *LOGS}, "excerpt sections")
    return tree[1], digests, sections


def manifests():
    header, *lines = (ROOT / "frames.tsv").read_text().splitlines()
    check(header == "sample\tread_return_us\ti420_sha256", "capture manifest header")
    arrival, hashes = [], []
    for i, line in enumerate(lines):
        match = re.fullmatch(r"(\d+)\t(\d+)\t([a-f0-9]{64})", line)
        check(match and int(match[1]) == i, f"capture manifest sample {i}")
        arrival.append(int(match[2]))
        hashes.append(match[3])
    check(len(hashes) == 64 and len(set(hashes)) == 39, "39 distinct captures among 64")
    check(arrival[0] == 26301 and arrival[-1] == 7886218
          and all(a < b for a, b in zip(arrival, arrival[1:])), "capture read timestamps")
    return arrival, hashes


def frame_rows(lines):
    result = []
    for line in lines:
        if line.startswith("frame="):
            match = FRAME.fullmatch(line)
            check(match, "rendered frame with opaque alpha and intact guards")
            result.append((int(match[1]), match[2]))
    return result


def check_client(lines, baseline, run, *, full=False):
    name, count, version, ms = run
    ordered(lines, (
        "wayland_xdg_shell=configured width=1920 height=1080",
        "wayland_shm width=1920 height=1080 stride=7680 bytes=8294400 seals=0x7",
        "wayland_shm width=1920 height=1080 stride=7680 bytes=8294400 seals=0x7",
        "mode=NVIDIA_NVK_HARDWARE scene=orbital-dawn width=960 height=540 period=120",
        f'driver_id=24 driver="NVK" info="Mesa {VERSIONS[version]}"',
        PASS,
        f"wayland_commits={count} frame_callbacks={count} buffer_releases={count} "
        f"peak_busy=1 elapsed_ms={ms}",
    ))
    frames = frame_rows(lines)
    expected = list(range(count)) if full else [0, 6, count - 1]
    check([frame for frame, _ in frames] == expected, f"{name} frame sequence")
    check(all(hash_value == baseline[frame] for frame, hash_value in frames),
          f"{name} hashes match the matching Mesa baseline")


def check_excerpts(sections, digests, baselines):
    serial = sections["serial"]
    guest = {m[2]: m[1] for line in serial
             if (m := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line))}
    check(guest["post-bridge.y4m"] == guest["/dev/hdmi-boot.y4m"] != digests[STILL],
          "boot scanout checksum restored")
    for remote, local in (("dual.log", DUAL25), ("dual26.log", DUAL26),
                          ("visible.y4m", STILL), ("motion.gz", CAPTURE)):
        check(guest[remote] == digests[local], f"{remote} transfer digest")
    ordered(serial, ("switching=0", "render-check PASS", "vk-exit=0",
                     "triangle_pixels=864 clear_pixels=3232 pixel_mismatches=0",
                     PASS, "render opened ofd=16 slot=0", "slot=0 ofd=16", EXPORT,
                     "render opened ofd=31 slot=1", "slot=1 ofd=31", "wl-exit=0",
                     "client=0", "clip=0", "run=0", "wl-exit=0", PRIME, "rc=137",
                     "alive=0", "render closed slot=0 completions=366",
                     "Keruba GPU CE2 stream closed=88", "weston-exit=0", SUMMARY))
    ordered(sections[BRIDGE], ("weston 14.0.2", "--backend=headless --renderer=gl",
                               "Using rendering device: /dev/dri/renderD128",
                               "GL renderer: zink Vulkan 1.3(GV11B Tegra (NVK GV11B)",
                               "weston-hdmi mode=GV11B_HDMI", "capture_buffer=1920x1080",
                               "presented=60", SUMMARY))
    ordered(sections[EGL], ("CreateSwapchainKHR failed with VK_ERROR_TOO_MANY_OBJECTS",
                            "zink: could not create swapchain"))
    for run in RUNS:
        check_client(sections[run[0]], baselines[run[2]], run)
    return guest


def check_serial(data, expected, serial_rows):
    start = data.find(b"\x1b[6n$r --switch")
    check(start >= 0, "switch probe start in live serial")
    start = data.rfind(b"\n", 0, start) + 1
    end = END.search(data, start)
    check(end, "post-bridge capture checksums in live serial")
    bounded = data[start:end.end()]
    check(digest(bounded) == expected, "bounded serial digest")
    ordered(rows(bounded), serial_rows, exact=True)
    serial = bounded.decode(errors="replace")
    check(serial.count(EXPORT) == 92 and not re.search(
        r"ofd=16 ioctl=0xc01064c1 result=Err", serial), "92 completed fence exports")
    launches = ("--frames 12 --hold-ms 200 >dual.log", "--frames 36 --hold-ms 2700",
                "--frames 96 --hold-ms 200", "ORBIT_VULKAN=26 timeout")
    indices = [serial.index(marker) for marker in launches]
    indices.append(serial.index("WAYLAND_DEBUG=1 EGL_LOG_LEVEL=debug"))
    check(indices == sorted(indices), "client launch order")
    for (start, stop), (ofd, client, compositor) in zip(
            zip(indices, indices[1:]), ((31, 15, 34), (30, 39, 86), (30, 99, 202), (31, 14, 38))):
        window = serial[start:stop]
        executed = Counter((int(slot), int(owner)) for slot, owner in EXEC.findall(window))
        check(executed == {(0, 16): compositor, (1, ofd): client}
              and f"render opened ofd={ofd} slot=1" in window
              and f"render closed slot=1 completions={client}" in window,
              f"independent and overlapping EXECs for client OFD {ofd}")
    check(serial[indices[-1]:].count(PRIME) == 2, "two unsupported EGL PRIME exports")


def check_capture(source, hashes, expected):
    with gzip.open(source, "rb") as stream:
        header = stream.readline()
        check(header == Y4M.format(8).encode(), "1080p I420 motion header")
        full = sha256(header)
        for index, hash_value in enumerate(hashes):
            marker, frame = stream.readline(), stream.read(FRAME_BYTES)
            check(marker == b"FRAME\n" and len(frame) == FRAME_BYTES
                  and digest(frame) == hash_value, f"HDMI capture sample {index}")
            full.update(marker)
            full.update(frame)
        check(not stream.read(1) and full.hexdigest() == expected,
              "complete uncompressed motion capture digest")


def rgb24(path, width=None, height=None, *, stdin=None):
    args = ["ffmpeg", "-nostdin", "-v", "error", "-i", str(path)]
    if width is not None:
        args += ["-vf", f"scale={width}:{height}:flags=area:in_color_matrix=bt709:"
                 "in_range=limited:out_range=full,format=rgb24"]
    return subprocess.check_output(args + ["-f", "rawvideo", "-pix_fmt", "rgb24", "-"], stdin=stdin)


def check_media(source):
    preview = rgb24(ROOT / PREVIEW)
    check(len(preview) == 960 * 540 * 3 and preview == rgb24(source / STILL, 960, 540),
          "exact HDMI still pixels")
    with subprocess.Popen(["gzip", "-dc", str(source / CAPTURE)], stdout=subprocess.PIPE) as handle:
        frames = rgb24("-", 320, 180, stdin=handle.stdout)
        check(handle.wait() == 0, "motion capture gzip stream")
    video = rgb24(ROOT / VIDEO, 320, 180)
    montage = rgb24(ROOT / MONTAGE)
    size = 320 * 180 * 3
    check(len(frames) == len(video) == 64 * size and len(montage) == 6 * size,
          "64 motion samples and six montage tiles")
    for i in range(64):
        lo, hi = i * size, (i + 1) * size
        mae = sum(abs(a - b) for a, b in zip(frames[lo:hi], video[lo:hi])) / size
        check(mae < 3, f"lossy video sample {i} mean RGB error {mae:.3f}")
    for tile, sample in enumerate(TILES):
        x, y = 320 * (tile % 3), 180 * (tile // 3)
        image = b"".join(montage[(r * 960 + x) * 3:(r * 960 + x + 320) * 3]
                         for r in range(y, y + 180))
        check(image == frames[sample * size:(sample + 1) * size], f"exact tile for sample {sample}")
    probe = subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0",
        "-show_entries", "stream=codec_name,width,height,avg_frame_rate,duration,nb_frames",
        "-of", "default=nw=1", str(ROOT / VIDEO)
    ], text=True)
    check(set(probe.splitlines()) == {"codec_name=h264", "width=1920", "height=1080",
          "avg_frame_rate=8/1", "duration=8.000000", "nb_frames=64"}, "MP4 video metadata")


def verify_raw(source, tree, digests, sections, guest, baselines, arrival, hashes):
    check((source / "source-tree").read_text().strip() == tree, "archived kernel tree")
    check_serial((source / "live-first.rx").read_bytes(), digests[SERIAL], sections["serial"])
    for name in NAMES[1:]:
        data = (source / name).read_bytes()
        check(digest(data) == digests[name], f"original {name} digest")
        if name in LOGS:
            ordered(rows(data), sections[name], exact=True)
    for run in RUNS:
        check_client(rows((source / run[0]).read_bytes()), baselines[run[2]], run, full=True)
    check(b"vkGetSemaphoreFdKHR" not in (source / BRIDGE).read_bytes(), "no semaphore export errors")
    egl = (source / EGL).read_bytes()
    check(len(re.findall(rb"wl_surface#\d+\.commit\(", egl)) == 1
          and not re.search(rb"wl_surface#\d+\.attach\(", egl), "EGL setup commit without a buffer attach")
    times = (source / TIMES).read_text().splitlines()
    check(times[-1] == "clip frames=64 bytes=199066049", "capture timing log summary")
    raw_times = []
    for line in times[:-1]:
        block = re.fullmatch(r"clip (\d\d) us((?: \d+){8})", line)
        check(block and int(block[1]) == len(raw_times), "capture timing block index")
        raw_times.extend(map(int, block[2].split()))
    check(raw_times == arrival, "capture timings match manifest")
    still = (source / STILL).read_bytes()
    header = Y4M.format(60).encode() + b"FRAME\n"
    check(still.startswith(header) and len(still) == len(header) + FRAME_BYTES,
          "one full 1080p HDMI still")
    check_capture(source / CAPTURE, hashes, guest["motion.y4m"])
    check_media(source)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, metavar="DIR", help="verify originals with FFmpeg")
    parser.add_argument("--git", action="store_true", help="verify the local kernel Git tree")
    args = parser.parse_args()
    try:
        tree, digests, sections = record()
        baselines = {}
        for version, file in BASELINES.items():
            with gzip.open(ROOT.parent / "zink" / file, "rb") as stream:
                baselines[version] = dict(frame_rows(rows(stream.read())))
        arrival, hashes = manifests()
        guest = check_excerpts(sections, digests, baselines)
        for name in MEDIA:
            check(digest((ROOT / name).read_bytes()) == digests[name], f"published {name} digest")
        if args.raw:
            verify_raw(args.raw, tree, digests, sections, guest, baselines, arrival, hashes)
        if args.git:
            rev = subprocess.check_output(
                ["git", "rev-parse", f"{KERNEL}^{{tree}}"], cwd=ROOT, text=True
            ).strip()
            check(tree == rev, "Boot 113 kernel Git tree")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 113 Wayland excerpts, media fingerprints and capture manifest verified")
    if args.raw:
        print("Concurrent GPU EXECs, sync-file exports, 156 readbacks and 64 HDMI samples verified")
    if args.git:
        print("Kernel Git tree verified")


if __name__ == "__main__":
    main()
