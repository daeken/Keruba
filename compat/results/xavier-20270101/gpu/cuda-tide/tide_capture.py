# SPDX-License-Identifier: MIT
"""Common source, capture and video checks for physical Xavier Tide sessions."""

import csv
import gzip
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import zipfile

HERE = Path(__file__).resolve().parent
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


def samples(name, unique):
    with (HERE / name).open() as f:
        rows = list(csv.DictReader(f, delimiter="\t"))
    check([int(r["sample"]) for r in rows] == list(range(64)), "capture indices")
    times = [int(r["elapsed_us"]) for r in rows]
    check(0 <= times[0] < times[-1] < 8_100_000 and all(a < b for a, b in zip(times, times[1:])),
          "capture timestamps")
    ids = [r["i420_sha256"] for r in rows]
    check(len(set(ids)) == unique and all(re.fullmatch("[0-9a-f]{64}", h) for h in ids), "capture uniqueness")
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


def media(stem):
    movie, image = (str(HERE / name) for name in (stem + ".mp4", stem + ".png"))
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


def check_archive(root, record):
    manifest = root / "checksums.json"
    if manifest.is_file():
        check(digest(manifest) == record["private_manifest"], "archive checksum manifest")
        saved = json.loads(manifest.read_text())
        for name, expected in record["raw"].items():
            check(saved[name]["sha256"] == expected, name + " manifest fingerprint")
    for name, expected in record["raw"].items():
        check(digest(root / name) == expected, name + " archive fingerprint")
    check((root / "source-tree").read_text().strip() == record["sources"]["kernel"]["tree"], "kernel tree")


def check_video(root, rows, decode, stem, capture, times):
    timings = (root / times).read_text().splitlines()
    check(len(timings) == 9 and timings[-1] == "clip frames=64 bytes=199066049", "capture count")
    for i, line in enumerate(timings[:-1]):
        expected = [r["elapsed_us"] for r in rows[i * 8:i * 8 + 8]]
        check(line.split() == ["clip", f"{i * 8:02}", "us", *expected], "capture timing")
    movie = None
    if decode:
        movie = subprocess.Popen(["ffmpeg", "-v", "error", "-nostdin", "-i", str(HERE / (stem + ".mp4")),
                                  "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"], stdout=subprocess.PIPE)
    try:
        with (root / capture).open("rb") as compressed, gzip.GzipFile(fileobj=compressed) as stream:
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


def replay(args, record, rows, archive):
    if args.git:
        sources(record, args.git)
    if not args.raw:
        return
    if args.raw.is_file():
        check(digest(args.raw) == record["private_zip"], "private ZIP fingerprint")
        with zipfile.ZipFile(args.raw) as z:
            archive(zipfile.Path(z), record, rows, args.media)
    else:
        archive(args.raw, record, rows, args.media)
