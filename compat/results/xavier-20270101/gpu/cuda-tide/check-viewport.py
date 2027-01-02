#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the boot 139 Tide viewporter receipts and, optionally, its physical capture."""

import argparse
import json
from pathlib import Path
import subprocess
import zipfile

from tide_capture import HERE, check, check_archive, check_video, digest, media, replay, samples

RECORD = "712fc883185bbf92a13fcc639cd097a2584d0f8da058aa08bb12d309db0e338a"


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
    return samples("frames-139.tsv", 61)


def archive(root, record, rows, decode):
    check_archive(root, record)
    check((root / "td-139.log").read_bytes() == (HERE / "wayland-139.txt").read_bytes(), "Wayland receipt")
    check_video(root, rows, decode, "cuda-viewport", "direct-139.y4m.gz", "dtime-139.log")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", type=Path, help="local checkout containing the kernel and presenter revisions")
    parser.add_argument("--media", action="store_true", help="decode the public PNG and MP4 with FFmpeg")
    parser.add_argument("--raw", "--raw-viewport", type=Path, help="private boot 139 ZIP or capture directory")
    args = parser.parse_args()
    try:
        path = HERE / "record-139.json"
        check(digest(path) == RECORD, "record fingerprint")
        record = json.loads(path.read_text())
        rows = public(record)
        if args.media:
            media("cuda-viewport")
        replay(args, record, rows, archive)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 139 CUDA Tide viewporter, 240 commits and 61 distinct HDMI samples")


if __name__ == "__main__":
    main()
