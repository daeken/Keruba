#!/usr/bin/env python3
"""Write the declared XFS v5 primary-superblock witness for `PROFILE`.

This is *not* an `mkfs.xfs` output. It is a deterministic encoding of the declared profile in
`crates/xfs-geometry/src/lib.rs`, written field by field from the documented on-disk layout so that
the decoder can be exercised offline without a formatter. See `PROVENANCE.md` next to it.

Usage: generate.py [OUTPUT] (default: primary-sb-v5.bin beside this script)

Standard library only, no network, no timestamps: the output is a pure function of this file.
"""

import os
import struct
import sys

SECTOR_BYTES = 512
DSB_BYTES = 264
CRC_OFFSET = 224

XFS_SB_MAGIC = 0x58465342
XFS_SB_VERSION_5 = 5
# Legacy v4-era version bits that a v5 superblock carries for older readers: MOREBITS, DIRV2,
# EXTFLG, LOGV2, ALIGN, NLINK, plus the version nibble 5. Declared, not measured.
XFS_SB_VERSION_BITS = 0x8000 | 0x2000 | 0x1000 | 0x0400 | 0x0080 | 0x0020 | XFS_SB_VERSION_5

FEAT_RO_COMPAT_FINOBT = 1 << 0
FEAT_RO_COMPAT_REFLINK = 1 << 2
FEAT_INCOMPAT_FTYPE = 1 << 0
FEAT_INCOMPAT_SPINODES = 1 << 1

NULLFSINO = 0xFFFFFFFFFFFFFFFF

UUID = bytes((0x8F, 0x3A, 0x1C, 0x2B, 0x4D, 0x5E, 0x6F, 0x70,
              0x81, 0x92, 0xA3, 0xB4, 0xC5, 0xD6, 0xE7, 0xF8))

# (offset, width, byte order, value). Offsets and widths follow `struct xfs_dsb`.
FIELDS = [
    (0, 4, ">", XFS_SB_MAGIC),
    (4, 4, ">", 4096),                    # sb_blocksize
    (8, 8, ">", 131072),                  # sb_dblocks   (512 MiB / 4 KiB)
    (16, 8, ">", 0),                      # sb_rblocks
    (24, 8, ">", 0),                      # sb_rextents
    (32, 16, "s", UUID),                  # sb_uuid
    (48, 8, ">", 8),                      # sb_logstart
    (56, 8, ">", 128),                    # sb_rootino
    (64, 8, ">", NULLFSINO),              # sb_rbmino
    (72, 8, ">", NULLFSINO),              # sb_rsumino
    (80, 4, ">", 1),                      # sb_rextsize (blocks)
    (84, 4, ">", 32768),                  # sb_agblocks (128 MiB / 4 KiB)
    (88, 4, ">", 4),                      # sb_agcount
    (92, 4, ">", 0),                      # sb_rbmblocks
    (96, 4, ">", 2560),                   # sb_logblocks (10 MiB / 4 KiB)
    (100, 2, ">", XFS_SB_VERSION_BITS),   # sb_versionnum
    (102, 2, ">", 512),                   # sb_sectsize
    (104, 2, ">", 512),                   # sb_inodesize
    (106, 2, ">", 8),                     # sb_inopblock
    (108, 12, "s", b"keruba-geo\0\0"),    # sb_fname
    (120, 1, ">", 12),                    # sb_blocklog
    (121, 1, ">", 9),                     # sb_sectlog
    (122, 1, ">", 9),                     # sb_inodelog
    (123, 1, ">", 3),                     # sb_inopblog
    (124, 1, ">", 15),                    # sb_agblklog
    (125, 1, ">", 0),                     # sb_rextslog
    (126, 1, ">", 0),                     # sb_inprogress
    (127, 1, ">", 25),                    # sb_imax_pct
    (128, 8, ">", 0),                     # sb_icount  (deliberately zero: not interpreted)
    (136, 8, ">", 0),                     # sb_ifree   (deliberately zero: not interpreted)
    (144, 8, ">", 0),                     # sb_fdblocks(deliberately zero: not interpreted)
    (152, 8, ">", 0),                     # sb_frextents
    (160, 8, ">", NULLFSINO),             # sb_uquotino
    (168, 8, ">", NULLFSINO),             # sb_gquotino
    (176, 2, ">", 0),                     # sb_qflags
    (178, 1, ">", 0),                     # sb_flags
    (179, 1, ">", 0),                     # sb_shared_vn
    (180, 4, ">", 8),                     # sb_inoalignmt (64 * 512 / 4096)
    (184, 4, ">", 0),                     # sb_unit
    (188, 4, ">", 0),                     # sb_width
    (192, 1, ">", 0),                     # sb_dirblklog
    (193, 1, ">", 0),                     # sb_logsectlog (SECTORBIT clear: must be zero)
    (194, 2, ">", 0),                     # sb_logsectsize
    (196, 4, ">", 0),                     # sb_logsunit
    (200, 4, ">", 0),                     # sb_features2
    (204, 4, ">", 0),                     # sb_bad_features2
    (208, 4, ">", 0),                     # sb_features_compat
    (212, 4, ">", FEAT_RO_COMPAT_FINOBT | FEAT_RO_COMPAT_REFLINK),
    (216, 4, ">", FEAT_INCOMPAT_FTYPE | FEAT_INCOMPAT_SPINODES),
    (220, 4, ">", 0),                     # sb_features_log_incompat
    (224, 4, "<", 0),                     # sb_crc, filled in below (little-endian)
    (228, 4, ">", 1),                     # sb_spino_align
    (232, 8, ">", NULLFSINO),             # sb_pquotino
    (240, 8, ">", 0),                     # sb_lsn
    (248, 16, "s", UUID),                 # sb_meta_uuid (no META_UUID feature: equals sb_uuid)
]


def crc32c(data):
    """CRC-32C (Castagnoli), reflected, seed all ones, final complement."""
    crc = 0xFFFFFFFF
    for byte in data:
        crc ^= byte
        for _ in range(8):
            crc = (crc >> 1) ^ (0x82F63B78 if crc & 1 else 0)
    return crc ^ 0xFFFFFFFF


def build():
    sector = bytearray(SECTOR_BYTES)
    written = set()
    for offset, width, order, value in FIELDS:
        span = set(range(offset, offset + width))
        if span & written:
            raise SystemExit(f"field at {offset} overlaps an earlier field")
        written |= span
        if order == "s":
            raw = value
            if len(raw) != width:
                raise SystemExit(f"field at {offset} has the wrong width")
        else:
            raw = struct.pack(order + {1: "B", 2: "H", 4: "I", 8: "Q"}[width], value)
        sector[offset:offset + width] = raw
    if len(sector) != SECTOR_BYTES:
        raise SystemExit("sector size changed")
    # The checksum covers the whole sector with its own four bytes treated as zero.
    crc = crc32c(bytes(sector))
    sector[CRC_OFFSET:CRC_OFFSET + 4] = struct.pack("<I", crc)
    return bytes(sector)


def main(argv):
    if len(argv) > 2:
        raise SystemExit("usage: generate.py [OUTPUT]")
    out = argv[1] if len(argv) == 2 else os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                                     "primary-sb-v5.bin")
    data = build()
    if len(data) != SECTOR_BYTES:
        raise SystemExit("unexpected length")
    with open(out, "wb") as handle:
        handle.write(data)
    print(f"wrote {len(data)} bytes to {out}")
    print(f"crc32c {struct.unpack_from('<I', data, CRC_OFFSET)[0]:#010x}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
