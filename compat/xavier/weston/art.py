"""Build the Keruba desktop's original wallpaper and panel-size EGL icon."""

import math
from pathlib import Path
import struct
import zlib


def chunk(kind, payload):
    return (struct.pack(">I", len(payload)) + kind + payload
            + struct.pack(">I", zlib.crc32(kind + payload)))


def png(dest, width, height, channels, pixels):
    """RGB or RGBA, one scanline at a time with the PNG Sub filter."""
    rows = bytearray()
    for y in range(height):
        row = bytearray()
        for x in range(width):
            row.extend(pixels(x, y))
        rows.append(1)
        rows.extend(row[:channels])
        rows.extend((row[i] - row[i - channels]) & 255 for i in range(channels, len(row)))
    info = struct.pack(">2I5B", width, height, 8, {3: 2, 4: 6}[channels], 0, 0, 0)
    dest.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", info)
                     + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def triangle(x, y):
    """Three color stops at the three vertices, with a soft coverage edge."""
    t = (y - 2) / 19
    u = abs(x - 11.5) / 11
    alpha = max(0, min(1, 11 * (t - u) + 0.5)) if t <= 1 else 0
    return 120 + x * 5, 220 - x * 6, 252 - y * 5, round(255 * alpha)


def desktop(directory: Path):
    png(directory / "triangle.png", 24, 24, 4, triangle)
    width, height = 1920, 1080
    # A long lavender dusk over four ridges. Interpolate the sky and each
    # ridge along the same curves to keep the horizon smooth at full size.
    columns = []
    for i in range(width):
        x = i / width
        sun = math.exp(-12 * (x - .82)**2)
        coast = .54 + .10 * math.sin(4.9*x - 1) + .09 * math.sin(8*x - 2.2)
        columns.append((
            sun,
            (coast, .61 + .105 * math.sin(5*x - .8) + .083 * math.sin(6*x - 2.8),
             .72 + .121 * math.sin(6*x - 1.3) + .04 * math.cos(10*x),
             .80 + .138 * math.sin(5.7*x - 2.6) + .03 * math.cos(12*x - .65)),
        ))

    def color(i, j):
        light, ridges = columns[i]
        y = j / height
        t = y / ridges[0]
        if y < min(ridges):
            rim = t**3 * light
            return (round(13 + t * (54 + 49 * light) + rim * 116),
                    round(21 + t * (63 - 7 * light) + rim * 51),
                    round(52 + t * (106 + 4 * light) - rim * 30))
        for k in (3, 2, 1, 0):
            d = y - ridges[k]
            if d >= 0:
                break
        glow = math.exp(-d * (12 + 4*k))
        edge = max(0, 1 - d * height)
        blue = (1 - i / width) * glow
        return (round(6 + (41 - 11*k + 92*light) * glow + edge * 24),
                round(14 + (49 - 10*k) * glow + 58 * blue + edge * 23),
                round(35 + (101 - 24*k + 21*light) * glow + 48 * blue + edge * 30))

    png(directory / "keruba.png", width, height, 3, color)
