"""Verify boot 111's simultaneous NVK rendering and KMS scanout."""
import argparse
from hashlib import sha256
import gzip
from pathlib import Path
import re
import runpy
import subprocess

ROOT = Path(__file__).parent
ORBIT = runpy.run_path(str(ROOT / "../orbit/check.py"))
check, digest, ordered, rows = (ORBIT[name] for name in ("check", "digest", "ordered", "rows"))
PASS = "NVIDIA_NVK_HARDWARE PASS"
PNG, MP4 = "orbital-live.png", "orbital-live.mp4"
MILESTONE = "first-live-hdmi.bin"
STABLE = "live-through-restore"
MEDIA = (PNG, MP4)
FRAME_BYTES = 1920 * 1080 * 3 // 2
TIMES = re.compile(r"clip (\d\d) us ((?:[0-9]+ ?){8})")
RUNS = (("first", 0, 6, 0, "modeset"), ("flip", 41, 8, 1, "page-flip"),
        ("live", 0, 135, 0, "modeset"))


def read_record(git):
    tree, *lines = (ROOT / "board-111.txt").read_text().splitlines()
    check(re.fullmatch(r"tree [0-9a-f]{40}", tree), "kernel tree ID")
    if git:
        revision = subprocess.check_output(
            ["git", "rev-parse", "1044dd4^{tree}"], cwd=ROOT, text=True
        ).strip()
        check(tree == f"tree {revision}", "boot 111 kernel tree")
    recorded = {}
    for name in (STABLE, MILESTONE, *MEDIA):
        match = re.fullmatch(re.escape(name) + r" sha256 ([0-9a-f]{64})", lines.pop(0))
        check(match, f"{name} digest")
        recorded[name] = match[1]
    guest = {}
    for line in lines:
        if match := re.fullmatch(r"([0-9a-f]{64})  (\S+)", line):
            check(guest.setdefault(match[2], match[1]) == match[1], f"transfer digest for {match[2]}")
    for name in MEDIA:
        check(digest((ROOT / name).read_bytes()) == recorded[name], f"public {name} digest")
    return tree, lines, recorded, guest


def read_frames():
    header, *lines = (ROOT / "frames.tsv").read_text().splitlines()
    check(header == "frame\tread_return_us\ti420_sha256", "capture manifest header")
    arrival, hashes = [], []
    for i, row in enumerate(lines):
        frame, timestamp, fingerprint = row.split("\t")
        check(int(frame) == i and re.fullmatch(r"[0-9a-f]{64}", fingerprint),
              f"capture manifest frame {i}")
        arrival.append(int(timestamp))
        hashes.append(fingerprint)
    check(len(hashes) == 64 and len(set(hashes)) == 55, "55 unique captures out of 64")
    check(arrival[0] == 25772 and arrival[-1] == 7905979
          and all(a < b for a, b in zip(arrival, arrival[1:])), "capture read timestamps")
    return arrival, hashes


def check_log(data, start, count, priming, operation):
    lines = rows(data)
    ordered(lines, (
        f"requested_frames={count}", "hdmi_open=ok", "mode=NVIDIA_NVK_HARDWARE",
        "NVK is not a conformant Vulkan implementation",
        'name="GV11B Tegra (NVK GV11B)"',
        f"hdmi_first_frame={start} operation={operation}", PASS,
        f"hdmi_frames={count} priming_frames={priming}",
    ))
    check(lines[-1].endswith("restore=ok"), "HDMI restore status")
    if priming:
        check("hdmi_black_before_vulkan=ok" in lines, "display-first black priming")
    samples = [ORBIT["FRAME"].fullmatch(line) for line in lines if line.startswith("frame=")]
    check(len(samples) == count and all(s and int(s[1]) == start + i
                                        for i, s in enumerate(samples)),
          "rendered frame sequence, opacity and guards")
    poses = [s[2] for s in samples]
    check(len(set(poses)) == min(count, 120)
          and all(pose == poses[index % 120] for index, pose in enumerate(poses)),
          "rendered pose uniqueness and period")


def check_capture(path, hashes, guest):
    check(digest(path.read_bytes()) == guest["motion.gz"], "transferred gzip digest")
    with gzip.open(path, "rb") as stream:
        header = stream.readline()
        expected = b"YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
        check(header == expected, "1080p I420 capture header")
        fingerprint = sha256(header)
        for index, frame_hash in enumerate(hashes):
            marker, frame = stream.readline(), stream.read(FRAME_BYTES)
            check(marker == b"FRAME\n" and len(frame) == FRAME_BYTES
                  and digest(frame) == frame_hash, f"captured frame {index}")
            fingerprint.update(marker + frame)
        check(not stream.read(1) and fingerprint.hexdigest() == guest["live.y4m"],
              "transferred uncompressed Y4M digest")


def check_media(path):
    ffmpeg = ["ffmpeg", "-nostdin", "-v", "error"]
    scale = ("scale=320:180:flags=area:in_color_matrix=bt709:"
             "in_range=limited:out_range=full,format=rgb24")
    output = ["-f", "rawvideo", "-pix_fmt", "rgb24", "-"]
    with subprocess.Popen(["gzip", "-dc", str(path)], stdout=subprocess.PIPE) as source:
        frames = subprocess.check_output(ffmpeg + ["-i", "-", "-vf", scale] + output,
                                         stdin=source.stdout)
        check(source.wait() == 0, "capture gzip stream")
    video = subprocess.check_output(ffmpeg + ["-i", str(ROOT / MP4), "-vf", scale] + output)
    tiles = subprocess.check_output(ffmpeg + ["-i", str(ROOT / PNG)] + output)
    size = 320 * 180 * 3
    check(len(frames) == len(video) == 64 * size and len(tiles) == 6 * size,
          "published media frame count and contact sheet")
    for i in range(64):
        offset = i * size
        mae = sum(abs(a - b) for a, b in zip(frames[offset:offset + size],
                                            video[offset:offset + size])) / size
        check(mae < 3, f"lossy MP4 frame {i}, mean RGB error {mae:.3f}")
    for tile, i in enumerate((0, 10, 20, 30, 40, 50)):
        x, y = tile % 3 * 320, tile // 3 * 180
        expected = b"".join(tiles[(r * 960 + x) * 3:(r * 960 + x + 320) * 3]
                            for r in range(y, y + 180))
        check(expected == frames[i * size:(i + 1) * size], f"exact contact sheet frame {i}")


def check_raw(source, tree, lines, recorded, guest, arrival, hashes):
    check(tree == "tree " + (source / "source-tree").read_text().strip(), "original kernel tree")
    first = (source / MILESTONE).read_bytes()
    check(digest(first) == recorded[MILESTONE]
          and first.rstrip().endswith(b"hdmi_frames=6 priming_frames=0 elapsed_ms=8614.752 restore=ok"),
          "first simultaneous HDMI milestone")
    live = (source / "live-first.rx").read_bytes()
    start = live.find(first)
    check(start >= 0, "milestone in live receive log")
    boundary = "\r\n".join(
        f"{guest[name]}  {name}" for name in ("post-live.y4m", "/dev/hdmi-boot.y4m")
    ).encode() + b"\r\n"
    end = live.find(boundary, start)
    check(end >= 0, "post-live restoration in live receive log")
    serial = live[start:end + len(boundary)]
    check(digest(serial) == recorded[STABLE], "live serial through post-live restore")
    ordered(rows(serial), lines, exact=True)
    for name in MEDIA:
        check(digest((source / name).read_bytes()) == recorded[name], f"original {name}")

    for name, start, count, priming, operation in RUNS:
        log = (source / f"{name}-111.log").read_bytes()
        check(digest(log) == guest[f"{name}.log"], f"transferred {name} log")
        check_log(log, start, count, priming, operation)
        if name != "live":
            image = (source / f"{name}-111.y4m").read_bytes()
            check(digest(image) == guest[f"{name}.y4m"], f"transferred {name} still")
    times = (source / "live-111.times").read_bytes()
    check(digest(times) == guest["live.times"], "transferred capture timestamps")
    raw_times = []
    for match in filter(None, (TIMES.fullmatch(row) for row in rows(times))):
        check(int(match[1]) == len(raw_times), "timestamp blocks in capture log")
        raw_times.extend(map(int, match[2].split()))
    check(raw_times == arrival, "capture timestamps match manifest")
    capture = source / "motion-111.y4m.gz"
    check_capture(capture, hashes, guest)
    check_media(capture)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", action="store_true", help="verify the committed kernel tree")
    parser.add_argument("--raw", type=Path, metavar="BOOT111",
                        help="verify original captures and media with FFmpeg")
    args = parser.parse_args()
    tree, lines, recorded, guest = read_record(args.git)
    ordered(lines, (
        "DRM /dev/dri/card0 HDMI-A-1 1920x1080 XR24 GV11B CE2",
        "DRM /dev/dri/renderD128 nouveau GV11B", "  orbit111",
        "first blit checked_bytes=8294400 wrong_u64=0",
        "first-kms-exit=0", "hdmi_first_frame=0 operation=modeset", PASS,
        "hdmi_frames=6 priming_frames=0 elapsed_ms=8614.752 restore=ok",
        "flip-kms-exit=0", "hdmi_first_frame=41 operation=page-flip", PASS,
        "hdmi_frames=8 priming_frames=1 elapsed_ms=7510.113 restore=ok",
        "render closed completions=138 gr=Ok(())", "clip=0", PASS,
        "hdmi_frames=135 priming_frames=0 elapsed_ms=12619.514 restore=ok",
        "clip frames=64 bytes=199066049", "  motion.gz", "  post-live.y4m",
    ))
    check(guest["post-live.y4m"] == guest["/dev/hdmi-boot.y4m"], "restored boot scanout")
    arrival, hashes = read_frames()
    if args.raw:
        check_raw(args.raw, tree, lines, recorded, guest, arrival, hashes)
    print("Three live HDMI runs, 55 unique frames in 64 captures, and display restoration checked.")


if __name__ == "__main__":
    main()
