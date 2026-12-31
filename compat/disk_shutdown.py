# SPDX-License-Identifier: MIT
"""Recognize Keruba's disk shutdown diagnostic in a raw serial capture."""
import re


ERROR = re.compile(
    rb'^Keruba disk shutdown errno [0-9]+'
    rb'(?:, (?:shared writeback failed, )?offline check required)?\r?$',
    re.M,
)


def disk_shutdown_error(serial: bytes) -> str | None:
    match = ERROR.search(serial)
    return match.group().rstrip(b'\r').decode('ascii') if match else None
