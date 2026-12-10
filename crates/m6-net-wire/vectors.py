#!/usr/bin/env python3
"""Independently rebuild the committed ARP reply vector from RFC 826.

This is a second implementation in a different language. It does not call the
Rust crate; it decodes the committed request with `struct.unpack`, applies the
field swap, packs a reply, and requires the result to equal the committed reply
bytes exactly. Python standard library only, no network and no external files.
"""

import struct
from pathlib import Path


HERE = Path(__file__).resolve().parent
LOCAL_MAC = bytes([0x02, 0x00, 0x00, 0x00, 0x00, 0x01])
LOCAL_IPV4 = bytes([192, 0, 2, 10])


def load(name: str) -> bytes:
    return bytes.fromhex((HERE / "testdata" / name).read_text())


def main() -> None:
    request = load("broadcast-request.hex")
    expected = load("broadcast-reply.hex")
    if len(request) != 42 or len(expected) != 42:
        raise SystemExit("vectors must be exactly 42 bytes")

    destination, source, ethertype = struct.unpack("!6s6sH", request[:14])
    htype, ptype, hlen, plen, operation, sha, spa, _tha, tpa = struct.unpack(
        "!HHBBH6s4s6s4s", request[14:]
    )

    # The committed request is the literal case stated in the README.
    assert ethertype == 0x0806
    assert (htype, ptype, hlen, plen, operation) == (1, 0x0800, 6, 4, 1)
    assert destination == b"\xff" * 6
    assert source == sha
    assert tpa == LOCAL_IPV4

    reply = struct.pack("!6s6sH", sha, LOCAL_MAC, 0x0806)
    reply += struct.pack(
        "!HHBBH6s4s6s4s",
        1,
        0x0800,
        6,
        4,
        2,
        LOCAL_MAC,
        LOCAL_IPV4,
        sha,
        spa,
    )

    if len(reply) != 42:
        raise SystemExit("independently built reply is not 42 bytes")
    if reply != expected:
        raise SystemExit(
            "independent reply does not match committed vector: "
            f"built {reply.hex()} expected {expected.hex()}"
        )
    print("ok: independent RFC 826 reply matches the committed 42-byte vector")


if __name__ == "__main__":
    main()
