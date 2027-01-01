# SPDX-License-Identifier: MIT
"""Recognize disk shutdown failures and unanswered block requests."""
import re


ERROR = re.compile(
    rb'^Keruba disk shutdown errno [0-9]+'
    rb'(?:, (?:shared writeback failed, )?offline check required)?\r?$',
    re.M,
)
TIMEOUT = re.compile(rb'^Keruba block timeout\b[^\r\n]*\r?$', re.M)


def disk_shutdown_error(serial: bytes) -> str | None:
    match = ERROR.search(serial) or TIMEOUT.search(serial)
    return match.group().rstrip(b'\r').decode('ascii', errors='replace') if match else None
