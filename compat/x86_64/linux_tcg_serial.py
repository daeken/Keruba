# SPDX-License-Identifier: MIT
"""Narrow Linux printk filtering for local x86-64 TCG batch comparisons."""

import re

_TIMESTAMP = rb"\[ *[0-9]+\.[0-9]{6}\] "
_CALIBRATION = tuple(re.compile(_TIMESTAMP + message + rb"\r?") for message in (
    rb"tsc: Refined TSC clocksource calibration: [0-9]+\.[0-9]{3} MHz",
    rb"clocksource: tsc: mask: 0xffffffffffffffff max_cycles: 0x[0-9a-f]{1,16}, max_idle_ns: [0-9]+ ns",
    rb"clocksource: Switched to clocksource tsc",
))


def without_calibration_lines(raw: bytes, first_line: bytes, last_line: bytes) -> bytes:
    """Omit each known diagnostic at most once, in order, inside a batch."""
    lines = raw.split(b"\n")
    begin = first_line.removesuffix(b"\n")
    end = last_line.removesuffix(b"\n")
    complete = lines[:-1]
    if complete.count(begin) != 1 or complete.count(end) != 1:
        return raw
    first, last = complete.index(begin), complete.index(end)
    if first >= last:
        return raw

    kept = lines[:first + 1]
    next_message = 0
    for line in lines[first + 1:last]:
        for index in range(next_message, len(_CALIBRATION)):
            if _CALIBRATION[index].fullmatch(line):
                next_message = index + 1
                break
        else:
            kept.append(line)
    return b"\n".join(kept + lines[last:])
