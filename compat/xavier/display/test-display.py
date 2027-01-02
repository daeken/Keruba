#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run with Python 3.14, optionally followed by a display-capture command."""

from compression import zstd
from io import BytesIO
from pathlib import Path
import random
import subprocess
import sys
import unittest

import decode


FULL = b"YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
HALF = b"YUV4MPEG2 W960 H540 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
MARKER = b"FRAME\n"
FULL_PIXELS = 1920 * 1080 * 3 // 2
HALF_PIXELS = 960 * 540 * 3 // 2
CAPTURE = sys.argv[1:]


def wire(payload, *, checksum=True, window_log=23):
    params = zstd.CompressionParameter
    encoder = zstd.ZstdCompressor(options={params.checksum_flag: int(checksum),
                                           params.window_log: window_log})
    # Flush a header block without pledging the full frame size, as capture.c does.
    offset = payload.index(b"\n") + 1
    return (encoder.compress(payload[:offset], encoder.FLUSH_BLOCK) +
            encoder.compress(payload[offset:]) + encoder.flush())


def read_frames(data, *, half=False, chunk_size=65536):
    stream = BytesIO(data)
    return list(decode.frames(lambda size: stream.read(min(size, chunk_size)), half=half))


def cli(data, *flags):
    path = Path(__file__).with_name("decode.py")
    return subprocess.run([sys.executable, path, *flags], input=data, capture_output=True)


class DecodeTest(unittest.TestCase):
    def test_exact_header_cli(self):
        for header, size, flags in ((FULL, FULL_PIXELS, []), (HALF, HALF_PIXELS, ["--half"])):
            payload = header + MARKER + bytes([128]) * size
            with self.subTest(header=header):
                result = cli(wire(payload), *flags, "--metrics")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, payload)
                self.assertEqual(len(result.stderr.splitlines()), 1)

    def test_mode_and_strict_headers(self):
        half_frame = MARKER + bytes(HALF_PIXELS)
        full_frame = MARKER + bytes(FULL_PIXELS)
        with self.assertRaisesRegex(ValueError, "invalid display header"):
            read_frames(wire(HALF + half_frame))
        with self.assertRaisesRegex(ValueError, "invalid display header"):
            read_frames(wire(FULL + full_frame), half=True)
        for modified in (HALF.replace(b"F8:1", b"F9:1"),
                         HALF.replace(b"C420mpeg2", b"C420jpeg"),
                         HALF.replace(b"LIMITED", b"FULL")):
            with self.subTest(header=modified), self.assertRaisesRegex(ValueError, "invalid display header"):
                read_frames(wire(modified + half_frame), half=True)

    def test_one_byte_splits(self):
        for header, size, half in ((FULL, FULL_PIXELS, False), (HALF, HALF_PIXELS, True)):
            first = MARKER + bytes([16]) * size
            second = MARKER + bytes([235]) * size
            encoded = wire(header + first + second)
            with self.subTest(header=header):
                self.assertEqual(read_frames(encoded, half=half, chunk_size=1), [first, second])

    def test_truncation_and_trailing_data(self):
        payload = HALF + MARKER + bytes(HALF_PIXELS)
        encoded = wire(payload)
        for malformed in (b"", encoded[:4], encoded[:len(encoded)//2], encoded[:-1],
                          wire(payload[:-1]), wire(HALF), wire(payload + b"\x00"),
                          encoded + b"\x00", encoded + encoded, wire(HALF + b"BAD!!\n" + bytes(HALF_PIXELS))):
            for chunk_size in (1, 65536):
                with self.subTest(length=len(malformed), chunk_size=chunk_size):
                    with self.assertRaises((ValueError, zstd.ZstdError)):
                        read_frames(malformed, half=True, chunk_size=chunk_size)

    def test_cancel_before_first_byte(self):
        self.assertNotEqual(cli(b"").returncode, 0)
        early = cli(b"", "--allow-empty")
        self.assertEqual(early.returncode, 0)
        self.assertEqual(early.stdout, b"")
        self.assertNotEqual(cli(decode.ZSTD_MAGIC, "--allow-empty").returncode, 0)

    def test_checksum_and_window(self):
        payload = HALF + MARKER + bytes(HALF_PIXELS)
        encoded = wire(payload)
        with self.assertRaisesRegex(ValueError, "missing zstd checksum"):
            read_frames(wire(payload, checksum=False), half=True, chunk_size=1)
        with self.assertRaises(zstd.ZstdError):
            read_frames(encoded[:-1] + bytes([encoded[-1] ^ 1]), half=True)
        with self.assertRaises(zstd.ZstdError):
            read_frames(wire(payload, window_log=24), half=True)


def sample_picture():
    """Create an I420 pattern and its independently constructed rounded averages."""
    original, half = bytearray(), bytearray()
    for plane, (width, height) in enumerate(((1920, 1080), (960, 540), (960, 540))):
        for y in range(height // 2):
            bottom = bytearray()
            for x in range(width // 2):
                sample = 16 + (7*x + 11*y + 53*plane) % 210
                extra = (x + y + plane) % 4
                original.extend((sample, sample + 1))
                bottom.extend((sample + 2, sample + extra))
                half.append(sample + (1 if extra < 3 else 2))
            original.extend(bottom)
    return original, half


@unittest.skipUnless(CAPTURE, "append a display-capture command to test the C producer")
class CaptureTest(unittest.TestCase):
    def test_capture_modes_and_box_rounding(self):
        original, half = sample_picture()
        self.assertEqual(len(original), FULL_PIXELS)
        self.assertEqual(len(half), HALF_PIXELS)
        for mode, pixels, header, flags in (("--stdin", original, FULL, []),
                                              ("--stdin-half", half, HALF, ["--half"])):
            with self.subTest(mode=mode):
                captured = subprocess.run([*CAPTURE, mode, "1"], input=original, capture_output=True)
                self.assertEqual(captured.returncode, 0, captured.stderr)
                decoded = cli(captured.stdout, *flags)
                self.assertEqual(decoded.returncode, 0, decoded.stderr)
                self.assertEqual(decoded.stdout, header + MARKER + pixels)

    def test_detailed_repeated_picture(self):
        # A narrow range with fine spatial detail, like still water in Tide.
        # A tiny match table can lose almost all of the previous picture.
        levels = bytes(64 + (x & 15) for x in range(256))
        picture = random.Random(181).randbytes(FULL_PIXELS).translate(levels)
        def encode(n):
            return subprocess.run([*CAPTURE, "--stdin-half", str(n)], input=picture * n,
                                  capture_output=True, check=True).stdout

        one = encode(1)
        three = encode(3)
        self.assertEqual(read_frames(three, half=True), read_frames(one, half=True) * 3)
        # Leave space for different zstd versions and block boundaries.
        self.assertLess(len(three), len(one) * 3 // 2)

    def test_capture_short_frame(self):
        for mode in ("--stdin", "--stdin-half"):
            with self.subTest(mode=mode):
                result = subprocess.run([*CAPTURE, mode, "1"], input=b"partial", capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(b"short display frame", result.stderr)


if __name__ == "__main__":
    unittest.main(argv=sys.argv[:1])
