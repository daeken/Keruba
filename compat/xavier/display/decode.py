#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Decode a live display-capture stream without buffering the next input block."""
from compression import zstd
from hashlib import sha256
import os
import sys
import time

HEADER = b"YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
FRAME = 6 + 1920 * 1080 * 3 // 2


def frames(read):
    """Require the exact wire format, including a final zstd checksum."""
    decoder = zstd.ZstdDecompressor()
    buf = bytearray()
    have_header = False
    delivered = False
    while True:
        chunk = read(65536)
        if not chunk:
            break
        if decoder.eof:
            raise ValueError("trailing display data")
        while True:
            buf.extend(decoder.decompress(chunk, 256 * 1024))
            chunk = b""
            if not have_header and len(buf) >= len(HEADER):
                if not buf.startswith(HEADER):
                    raise ValueError("invalid display header")
                del buf[:len(HEADER)]
                have_header = True
            if len(buf) >= FRAME:
                if not buf.startswith(b"FRAME\n"):
                    raise ValueError("invalid display frame")
                yield bytes(buf[:FRAME])
                delivered = True
                del buf[:FRAME]
            if decoder.eof or decoder.needs_input:
                break
    if not delivered or not decoder.eof or decoder.unused_data or buf:
        raise ValueError("incomplete or trailing display data")


def run(metrics=False):
    count = 0
    start = None
    for frame in frames(lambda n: os.read(0, n)):
        if not count:
            start = time.monotonic_ns()
            sys.stdout.buffer.write(HEADER)
        if metrics:
            delta = (time.monotonic_ns() - start) // 1000
            print(count, delta, sha256(frame).hexdigest(), file=sys.stderr, flush=True)
        sys.stdout.buffer.write(frame)
        sys.stdout.buffer.flush()
        count += 1


if __name__ == "__main__":
    if sys.argv[1:] not in ([], ["--metrics"]) or sys.stdout.isatty():
        sys.exit("usage: decode.py [--metrics] < video.y4m.zst > video.y4m")
    try:
        run(bool(sys.argv[1:]))
    except (OSError, ValueError, zstd.ZstdError) as error:
        sys.exit(f"ERROR Display stream ended: {error}")
