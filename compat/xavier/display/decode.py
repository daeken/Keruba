#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Decode a live display-capture stream without buffering the next input block."""
import argparse
from compression import zstd
from hashlib import sha256
import os
import sys
import time

HEADER = b"YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
FRAME = 6 + 1920 * 1080 * 3 // 2
HALF_HEADER = b"YUV4MPEG2 W960 H540 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
HALF_FRAME = 6 + 960 * 540 * 3 // 2
ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"
ZSTD_CHECKSUM = 1 << 2  # Content_Checksum_flag in the frame header descriptor.
WINDOW_LOG_MAX = 23


def checked_start(read, allow_empty):
    start = bytearray()
    while len(start) < len(ZSTD_MAGIC) + 1:
        chunk = read(65536)
        if not chunk:
            if allow_empty and not start:
                return None
            raise ValueError("incomplete zstd header")
        start.extend(chunk)
    if not start.startswith(ZSTD_MAGIC):
        raise ValueError("invalid zstd frame magic")
    if not start[len(ZSTD_MAGIC)] & ZSTD_CHECKSUM:
        raise ValueError("missing zstd checksum")
    return start


def frames(read, *, half=False, allow_empty=False):
    """Require the exact wire format, including a final zstd checksum."""
    header, frame_size = (HALF_HEADER, HALF_FRAME) if half else (HEADER, FRAME)
    chunk = checked_start(read, allow_empty)
    if chunk is None:  # The operator cancelled before the capture started.
        return
    decoder = zstd.ZstdDecompressor(
        options={zstd.DecompressionParameter.window_log_max: WINDOW_LOG_MAX}
    )
    buf = bytearray()
    have_header = False
    delivered = False
    while chunk:
        if decoder.eof:
            raise ValueError("trailing display data")
        while True:
            buf.extend(decoder.decompress(chunk, 256 * 1024))
            chunk = b""
            if not have_header and len(buf) >= len(header):
                if not buf.startswith(header):
                    raise ValueError("invalid display header")
                del buf[:len(header)]
                have_header = True
            while len(buf) >= frame_size:
                if not buf.startswith(b"FRAME\n"):
                    raise ValueError("invalid display frame")
                yield bytes(buf[:frame_size])
                delivered = True
                del buf[:frame_size]
            if decoder.eof or decoder.needs_input:
                break
        chunk = read(65536)
    if not delivered or not decoder.eof or decoder.unused_data or buf:
        raise ValueError("incomplete or trailing display data")


def run(metrics=False, *, half=False, allow_empty=False):
    count = 0
    start = None
    for frame in frames(lambda n: os.read(0, n), half=half, allow_empty=allow_empty):
        if not count:
            start = time.monotonic_ns()
            sys.stdout.buffer.write(HALF_HEADER if half else HEADER)
        if metrics:
            delta = (time.monotonic_ns() - start) // 1000
            print(count, delta, sha256(frame).hexdigest(), file=sys.stderr, flush=True)
        sys.stdout.buffer.write(frame)
        sys.stdout.buffer.flush()
        count += 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--metrics", action="store_true", help="report each frame on stderr")
    parser.add_argument("--half", action="store_true", help="require 960x540 input")
    parser.add_argument("--allow-empty", action="store_true", help="permit cancellation before the first byte")
    args = parser.parse_args()
    if sys.stdout.isatty():
        parser.error("redirect output to a file or pipe")
    try:
        run(args.metrics, half=args.half, allow_empty=args.allow_empty)
    except (OSError, ValueError, zstd.ZstdError) as error:
        sys.exit(f"ERROR Display stream ended: {error}")
