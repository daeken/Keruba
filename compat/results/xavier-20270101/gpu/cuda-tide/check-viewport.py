#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the boot 139 Tide viewporter receipts and, optionally, its physical capture."""

import argparse
import csv
import gzip
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import zipfile

HERE = Path(__file__).resolve().parent
RECORD = "712fc883185bbf92a13fcc639cd097a2584d0f8da058aa08bb12d309db0e338a"
SIZE = 1920 * 1080 * 3 // 2
HEADER = b"YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
GALLERY = "select=not(mod(n\\,10)),scale=320:180:in_color_matrix=bt709:flags=area,tile=3x2"


def check(ok, label):
    if not ok:
        raise ValueError(label)


def digest(path):
    h = sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def public(record):
    check(record["boot"] == 139, "boot number")
    for name, expected in record["public"].items():
        check(digest(HERE / name) == expected, name + " fingerprint")
    text = (HERE / "wayland-139.txt").read_text().splitlines()
    reference = (HERE / "linux-tide.txt").read_text().splitlines()
    check([line for line in text if line.startswith("frame=")] ==
          [line for line in reference if line.startswith("frame=")], "CUDA sample hashes match Linux")
    check(text.count("wayland_shm width=960 height=540 stride=3840 bytes=2073600 seals=0x7") == 2
          and "wayland_xdg_shell=configured width=1920 height=1080" in text, "native source buffers and output size")
    check("wayland_commits=240 frame_callbacks=240 buffer_releases=240 peak_busy=1 elapsed_ms=24946" in text,
          "Wayland counters and elapsed time")
    check("loop=pass unique_phases=120 repeated_frames=120 comparison=bytes" in text
          and text[-1] == "PASS tide frames=240 rgba=960x540 elapsed_s=24.810 "
          "stream_fnv1a64=4cdf3a10ab90e3d9 guards=pass alpha=pass", "CUDA loop and stream")
    with (HERE / "frames-139.tsv").open() as f:
        rows = list(csv.DictReader(f, delimiter="\t"))
    check([int(r["sample"]) for r in rows] == list(range(64)), "capture indices")
    times = [int(r["elapsed_us"]) for r in rows]
    check(0 <= times[0] < times[-1] < 8_100_000 and all(a < b for a, b in zip(times, times[1:])),
          "capture timestamps")
    ids = [r["i420_sha256"] for r in rows]
    check(len(set(ids)) == 61 and all(re.fullmatch("[0-9a-f]{64}", h) for h in ids), "capture uniqueness")
    return rows


def sources(record, repo):
    for source in record["sources"].values():
        def git(*args):
            return subprocess.check_output(["git", *args], cwd=repo)
        commit = source["commit"]
        check(git("rev-parse", commit + "^{tree}").decode().strip() == source["tree"], commit)
        for name, expected in source.get("files", {}).items():
            check(sha256(git("show", commit + ":" + name)).hexdigest() == expected, name)


def mean_error(a, b):
    check(len(a) == len(b) and len(a) > 0, "decoded pixel count")
    return sum(abs(x - y) for x, y in zip(a, b)) / len(a)


def media():
    movie, image = (str(HERE / name) for name in ("cuda-viewport.mp4", "cuda-viewport.png"))
    probe = subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0", "-of", "default=nw=1",
        "-show_entries", "stream=codec_name,width,height,pix_fmt,color_range,color_space,avg_frame_rate,duration,nb_frames",
        movie], text=True)
    check(set(probe.splitlines()) == {"codec_name=h264", "width=1920", "height=1080", "pix_fmt=yuv420p",
          "color_range=tv", "color_space=bt709", "avg_frame_rate=8/1", "duration=8.000000", "nb_frames=64"},
          "HDMI video metadata")

    def rgb(source, *options):
        return subprocess.check_output(["ffmpeg", "-v", "error", "-nostdin", "-i", source, *options,
                                        "-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])

    preview = rgb(image)
    check(len(preview) == 960 * 360 * 3, "six-sample preview size")
    # H.264 quantization and RGB conversion differ from the Y4M-based PNG.
    check(mean_error(preview, rgb(movie, "-vf", GALLERY)) < 6, "preview matches HDMI video")


def archive(root, record, rows, decode):
    manifest = root / "checksums.json"
    if manifest.is_file():
        check(digest(manifest) == record["private_manifest"], "archive checksum manifest")
        saved = json.loads(manifest.read_text())
        for name, expected in record["raw"].items():
            check(saved[name]["sha256"] == expected, name + " manifest fingerprint")
    for name, expected in record["raw"].items():
        check(digest(root / name) == expected, name + " archive fingerprint")
    check((root / "source-tree").read_text().strip() == record["sources"]["kernel"]["tree"], "kernel tree")
    check((root / "td-139.log").read_bytes() == (HERE / "wayland-139.txt").read_bytes(), "Wayland receipt")
    timings = (root / "dtime-139.log").read_text().splitlines()
    check(len(timings) == 9 and timings[-1] == "clip frames=64 bytes=199066049", "capture count")
    for i, line in enumerate(timings[:-1]):
        expected = [r["elapsed_us"] for r in rows[i * 8:i * 8 + 8]]
        check(line.split() == ["clip", f"{i * 8:02}", "us", *expected], "capture timing")
    movie = None
    if decode:
        movie = subprocess.Popen(["ffmpeg", "-v", "error", "-nostdin", "-i", str(HERE / "cuda-viewport.mp4"),
                                  "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"], stdout=subprocess.PIPE)
    try:
        with (root / "direct-139.y4m.gz").open("rb") as compressed, gzip.GzipFile(fileobj=compressed) as stream:
            check(stream.readline() == HEADER, "Y4M header")
            for row in rows:
                marker, pixels = stream.readline(), stream.read(SIZE)
                check(marker == b"FRAME\n" and len(pixels) == SIZE, "Y4M frame size")
                check(sha256(pixels).hexdigest() == row["i420_sha256"], "Y4M sample fingerprint")
                if movie:
                    frame = movie.stdout.read(SIZE)
                    check(len(frame) == SIZE and mean_error(pixels[::101], frame[::101]) < 4,
                          "HDMI video sample fidelity")
            check(not stream.read(1), "Y4M frame count")
        if movie:
            check(not movie.stdout.read(1) and movie.wait() == 0, "HDMI video decoded through last frame")
    finally:
        if movie:
            movie.stdout.close()
            if movie.poll() is None:
                movie.kill()
                movie.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", type=Path, help="local checkout containing the kernel and presenter revisions")
    parser.add_argument("--media", action="store_true", help="decode the public PNG and MP4 with FFmpeg")
    parser.add_argument("--raw-viewport", "--raw", type=Path, help="private boot 139 ZIP or capture directory")
    args = parser.parse_args()
    try:
        path = HERE / "record-139.json"
        check(digest(path) == RECORD, "record fingerprint")
        record = json.loads(path.read_text())
        rows = public(record)
        if args.git:
            sources(record, args.git)
        if args.media:
            media()
        if args.raw_viewport and args.raw_viewport.is_file():
            check(digest(args.raw_viewport) == record["private_zip"], "private ZIP fingerprint")
            with zipfile.ZipFile(args.raw_viewport) as z:
                archive(zipfile.Path(z), record, rows, args.media)
        elif args.raw_viewport:
            archive(args.raw_viewport, record, rows, args.media)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 139 CUDA Tide viewporter, 240 commits and 61 distinct HDMI samples")


if __name__ == "__main__":
    main()
