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
PEER_MAC = bytes([0x02, 0x00, 0x00, 0x00, 0x00, 0x02])
PEER_IPV4 = bytes([192, 0, 2, 20])
ICMP_PAYLOAD = b"keruba!"  # seven bytes: odd, so checksums need a zero pad


def load(name: str) -> bytes:
    return bytes.fromhex((HERE / "testdata" / name).read_text())


def checksum(data: bytes) -> int:
    """RFC 1071 one's complement sum; a signed message sums to zero."""
    total = 0
    for index in range(0, len(data) - 1, 2):
        total += (data[index] << 8) | data[index + 1]
    if len(data) % 2:
        total += data[-1] << 8
    while total > 0xFFFF:
        total = (total & 0xFFFF) + (total >> 16)
    return (~total) & 0xFFFF


def check_icmp_echo() -> None:
    request = load("icmp-echo-request.hex")
    expected = load("icmp-echo-reply.hex")
    if len(request) != 49 or len(expected) != 49:
        raise SystemExit("ICMP vectors must be exactly 49 bytes")

    destination, source, ethertype = struct.unpack("!6s6sH", request[:14])
    version_ihl, _tos, total_length, _ident, _flags, _ttl, protocol, _hdr, src, dst = (
        struct.unpack("!BBHHHBBH4s4s", request[14:34])
    )
    icmp_type, code, _icmp, identifier, sequence = struct.unpack("!BBHHH", request[34:42])
    payload = request[42:]

    assert ethertype == 0x0800
    assert destination == LOCAL_MAC
    assert source == PEER_MAC
    assert version_ihl == 0x45
    assert total_length == len(request) - 14
    assert protocol == 1
    assert (icmp_type, code) == (8, 0)
    assert src == PEER_IPV4
    assert dst == LOCAL_IPV4
    assert payload == ICMP_PAYLOAD

    # The committed request must itself be well signed.
    if checksum(request[14:34]) != 0 or checksum(request[34:]) != 0:
        raise SystemExit("committed ICMP request does not verify")

    reply_icmp = struct.pack("!BBHHH", 0, 0, 0, identifier, sequence) + payload
    reply_icmp = reply_icmp[:2] + struct.pack("!H", checksum(reply_icmp)) + reply_icmp[4:]
    header = struct.pack(
        "!BBHHHBBH4s4s", 0x45, 0, 20 + 8 + len(payload), 0, 0, 64, 1, 0, LOCAL_IPV4, src
    )
    reply_ip = header[:10] + struct.pack("!H", checksum(header)) + header[12:] + reply_icmp
    reply = PEER_MAC + LOCAL_MAC + struct.pack("!H", 0x0800) + reply_ip

    if len(reply) != 49 or checksum(reply[14:34]) != 0 or checksum(reply[34:]) != 0:
        raise SystemExit("independently built ICMP reply is not a valid 49-byte frame")
    if reply != expected:
        raise SystemExit(
            "independent ICMP reply does not match committed vector: "
            f"built {reply.hex()} expected {expected.hex()}"
        )
    print("ok: independent ICMPv4 echo reply matches the committed 49-byte vector")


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
    check_icmp_echo()


if __name__ == "__main__":
    main()
