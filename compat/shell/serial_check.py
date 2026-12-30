# SPDX-License-Identifier: MIT
"""Poweroff contract for the direct BusyBox login archive."""
import re


def check_poweroff(guest, raw, tail):
    if guest == "keruba":
        if tail != b"Keruba power down\n":
            raise ValueError("unexpected output before Keruba poweroff")
    elif not re.fullmatch(rb"(?:\[ *[0-9]+\.[0-9]+\] [^\r\n]*\r\n)*\[ *[0-9]+\.[0-9]+\] reboot: Power down\r\n", tail):
        raise ValueError("unexpected output before Linux poweroff")
    if re.search(rb"Kernel panic|Oops:|BUG:|Call trace:|Keruba fault|Keruba boot refused", raw, re.I):
        raise ValueError(f"{guest} boot error")
