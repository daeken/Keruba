#!/usr/bin/env python3
"""Independent offline byte-binding check for the Keruba M3 fixture segment.

    python3 scripts/m3_fixture_segment_check.py \
        --fixture /path/to/frozen/fixture \
        --elf /path/to/fixture-segment.elf

This is an OFFLINE STRUCTURAL CHECK and nothing more. It opens the frozen input
and a candidate image, and it decides one question:

    are exactly the bytes of the frozen fixture the whole file extent of one
    read-only, non-writable, non-executable PT_LOAD, reached through exactly one
    section into a destination nothing else claims, with no second section or
    segment able to replace them in the file or at that destination?

It boots nothing, maps nothing into any address space, owns no frame, and
proves nothing. The images it is expected to inspect have no code and no entry
path, so the check can never be mistaken for a runtime claim.

Both pinned facts about the frozen input - its size and its digest - live here.
The caller supplies neither, so a caller cannot widen the check by passing a
digest that matches whatever bytes it happens to have.

Exit codes
    0  the binding holds
    1  the binding does not hold, or the input is not the frozen fixture
    3  the check could not be performed (missing, unreadable or special input)
    4  this script was called wrongly
"""

import hashlib
import os
import stat
import struct
import sys

PROGRAM = "m3-fixture-segment"

# --- the frozen input, pinned here and supplied by nobody -------------------
FIXTURE_SIZE = 400
FIXTURE_SHA256 = "cd0543b5fcd847bbcb43e55d06c679898c3003b40b05d7680f28418ca677ca34"
# One byte past the expected size is enough to detect an oversized input, and
# the read loop never asks for more than this.
FIXTURE_READ_CAP = FIXTURE_SIZE + 1

# --- the single load destination this image is allowed to have -------------
PAGE_SIZE = 0x1000
LOAD_OFFSET = 0x1000
LOAD_VADDR = 0x410000
LOAD_FILESZ = FIXTURE_SIZE
LOAD_MEMSZ = 0x1000
LOAD_ALIGN = 0x1000
ELF_READ_CAP = 1 << 20
SECTION_NAME = ".m3_fixture"
SECTION_ALIGN = 8

# --- ELF64 little-endian constants -----------------------------------------
ELFCLASS64 = 2
ELFDATA2LSB = 1
EV_CURRENT = 1
ET_EXEC = 2
EM_AARCH64 = 0xB7
PT_LOAD = 1
PF_X = 0x1
PF_W = 0x2
PF_R = 0x4
SHT_PROGBITS = 1
SHT_NOBITS = 8
SHF_ALLOC = 0x2

ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")
SECTION_HEADER = struct.Struct("<IIQQQQIIQQ")


class Refused(Exception):
    """The candidate does not satisfy the binding."""


class Unavailable(Exception):
    """The check could not be performed at all."""


class Misuse(Exception):
    """The command line was wrong."""


def read_regular(path, cap, what):
    """Read at most `cap` bytes of a regular file through one descriptor.

    The descriptor is opened non-blocking so a FIFO cannot park the check, and
    the type test uses fstat on the same descriptor that is then read, so the
    thing inspected is the thing that was opened. Returns (data, total, size).
    """
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
    except OSError as exc:
        raise Unavailable(
            "cannot open the %s %r: %s" % (what, path, exc.strerror or exc)
        )
    try:
        try:
            info = os.fstat(fd)
        except OSError as exc:
            raise Unavailable(
                "cannot stat the %s %r: %s" % (what, path, exc.strerror or exc)
            )
        if not stat.S_ISREG(info.st_mode):
            raise Unavailable("the %s %r is not a regular file" % (what, path))
        chunks = []
        total = 0
        while total < cap:
            try:
                chunk = os.read(fd, cap - total)
            except OSError as exc:
                raise Unavailable(
                    "cannot read the %s %r: %s" % (what, path, exc.strerror or exc)
                )
            if not chunk:
                break
            chunks.append(chunk)
            total += len(chunk)
        return b"".join(chunks), total, info.st_size
    finally:
        os.close(fd)


def load_fixture(path):
    """Read and pin the frozen input: exact size, then exact digest."""
    data, total, size = read_regular(path, FIXTURE_READ_CAP, "fixture")
    if total >= FIXTURE_READ_CAP or size > FIXTURE_SIZE:
        raise Refused(
            "the input is longer than the frozen fixture's %d bytes" % FIXTURE_SIZE
        )
    if total != FIXTURE_SIZE:
        raise Refused(
            "the input is %d bytes, expected the frozen fixture's %d"
            % (total, FIXTURE_SIZE)
        )
    digest = hashlib.sha256(data).hexdigest()
    if digest != FIXTURE_SHA256:
        raise Refused(
            "the input is not the frozen fixture: sha256 %s, expected %s"
            % (digest, FIXTURE_SHA256)
        )
    return data, digest


def load_image(path):
    data, total, size = read_regular(path, ELF_READ_CAP, "image")
    if total >= ELF_READ_CAP or size > ELF_READ_CAP:
        raise Refused("the image is larger than %d bytes" % ELF_READ_CAP)
    if total != size:
        raise Refused(
            "the image reported %d bytes but yielded %d; it is not a stable file"
            % (size, total)
        )
    return data


def parse_header(blob):
    if len(blob) < ELF_HEADER.size:
        raise Refused("the image is shorter than one ELF64 file header")
    (
        ident,
        e_type,
        e_machine,
        e_version,
        e_entry,
        e_phoff,
        e_shoff,
        e_flags,
        e_ehsize,
        e_phentsize,
        e_phnum,
        e_shentsize,
        e_shnum,
        e_shstrndx,
    ) = ELF_HEADER.unpack_from(blob, 0)
    if ident[0:4] != b"\x7fELF":
        raise Refused("the image does not begin with the ELF magic")
    if ident[4] != ELFCLASS64:
        raise Refused("the image is not ELFCLASS64")
    if ident[5] != ELFDATA2LSB:
        raise Refused("the image is not little-endian")
    if ident[6] != EV_CURRENT:
        raise Refused("the image does not use ELF version 1")
    if e_type != ET_EXEC:
        raise Refused("the image is not an ET_EXEC executable (e_type %d)" % e_type)
    if e_machine != EM_AARCH64:
        raise Refused("the image is not EM_AARCH64 (e_machine 0x%x)" % e_machine)
    if e_version != EV_CURRENT:
        raise Refused("the image declares ELF version %d, expected 1" % e_version)
    if e_entry != 0:
        raise Refused(
            "the image declares entry point 0x%x, expected 0: this image has no "
            "entry path" % e_entry
        )
    if e_ehsize != ELF_HEADER.size:
        raise Refused(
            "the image declares ELF header size %d, expected %d"
            % (e_ehsize, ELF_HEADER.size)
        )
    if e_phentsize != PROGRAM_HEADER.size:
        raise Refused(
            "the image declares program header entry size %d, expected %d"
            % (e_phentsize, PROGRAM_HEADER.size)
        )
    if e_shentsize != SECTION_HEADER.size:
        raise Refused(
            "the image declares section header entry size %d, expected %d"
            % (e_shentsize, SECTION_HEADER.size)
        )
    if e_shnum == 0:
        raise Refused("the image has no section header table")
    if e_shstrndx >= e_shnum:
        raise Refused(
            "the section name table index %d is outside the %d section headers"
            % (e_shstrndx, e_shnum)
        )
    if e_phoff + e_phnum * PROGRAM_HEADER.size > len(blob):
        raise Refused("the program header table runs past the end of the file")
    if e_shoff + e_shnum * SECTION_HEADER.size > len(blob):
        raise Refused("the section header table runs past the end of the file")
    return {
        "ident": ident,
        "e_entry": e_entry,
        "e_phoff": e_phoff,
        "e_phnum": e_phnum,
        "e_shoff": e_shoff,
        "e_shnum": e_shnum,
        "e_shstrndx": e_shstrndx,
        "e_flags": e_flags,
    }


def parse_program_headers(blob, header):
    segments = []
    for index in range(header["e_phnum"]):
        offset = header["e_phoff"] + index * PROGRAM_HEADER.size
        (
            p_type,
            p_flags,
            p_offset,
            p_vaddr,
            p_paddr,
            p_filesz,
            p_memsz,
            p_align,
        ) = PROGRAM_HEADER.unpack_from(blob, offset)
        segments.append(
            {
                "index": index,
                "p_type": p_type,
                "p_flags": p_flags,
                "p_offset": p_offset,
                "p_vaddr": p_vaddr,
                "p_paddr": p_paddr,
                "p_filesz": p_filesz,
                "p_memsz": p_memsz,
                "p_align": p_align,
            }
        )
    return segments


def parse_sections(blob, header):
    raw = []
    for index in range(header["e_shnum"]):
        offset = header["e_shoff"] + index * SECTION_HEADER.size
        (
            sh_name,
            sh_type,
            sh_flags,
            sh_addr,
            sh_offset,
            sh_size,
            sh_link,
            sh_info,
            sh_addralign,
            sh_entsize,
        ) = SECTION_HEADER.unpack_from(blob, offset)
        raw.append(
            {
                "index": index,
                "sh_name": sh_name,
                "sh_type": sh_type,
                "sh_flags": sh_flags,
                "sh_addr": sh_addr,
                "sh_offset": sh_offset,
                "sh_size": sh_size,
                "sh_addralign": sh_addralign,
                "sh_entsize": sh_entsize,
            }
        )

    names = raw[header["e_shstrndx"]]
    if names["sh_type"] == SHT_NOBITS or names["sh_offset"] + names["sh_size"] > len(blob):
        raise Refused("the section name table does not lie inside the file")
    table = blob[names["sh_offset"] : names["sh_offset"] + names["sh_size"]]

    for section in raw:
        start = section["sh_name"]
        if start >= len(table):
            section["name"] = ""
            continue
        end = table.find(b"\x00", start)
        if end < 0:
            raise Refused(
                "section header %d has a name that is not NUL terminated"
                % section["index"]
            )
        section["name"] = table[start:end].decode("ascii", "replace")
    return raw


def overlaps(low, high, other_low, other_high):
    """Half-open extent overlap, with empty extents overlapping nothing."""
    if high <= low or other_high <= other_low:
        return False
    return low < other_high and other_low < high


def check(blob, fixture, fixture_digest):
    """Return evidence lines, or raise Refused naming the first broken rule."""
    header = parse_header(blob)
    segments = parse_program_headers(blob, header)
    sections = parse_sections(blob, header)

    # No part of this image may be executable. A read-only fixture segment has
    # no reason to carry PF_X, and an inherited PF_R|PF_X is exactly the kind of
    # accident this check exists to catch.
    for segment in segments:
        if segment["p_flags"] & PF_X:
            raise Refused(
                "program header %d is executable (p_flags 0x%x)"
                % (segment["index"], segment["p_flags"])
            )

    loads = [segment for segment in segments if segment["p_type"] == PT_LOAD]
    if len(loads) != 1:
        raise Refused(
            "the image has %d PT_LOAD segments, expected exactly 1" % len(loads)
        )
    load = loads[0]

    if load["p_offset"] != LOAD_OFFSET:
        raise Refused(
            "the fixture load is at file offset 0x%x, expected 0x%x"
            % (load["p_offset"], LOAD_OFFSET)
        )
    if load["p_vaddr"] != LOAD_VADDR:
        raise Refused(
            "the fixture load is at address 0x%x, expected 0x%x"
            % (load["p_vaddr"], LOAD_VADDR)
        )
    if load["p_filesz"] != LOAD_FILESZ:
        raise Refused(
            "the fixture load has file size 0x%x, expected 0x%x"
            % (load["p_filesz"], LOAD_FILESZ)
        )
    if load["p_memsz"] != LOAD_MEMSZ:
        raise Refused(
            "the fixture load has memory size 0x%x, expected 0x%x"
            % (load["p_memsz"], LOAD_MEMSZ)
        )
    if load["p_align"] != LOAD_ALIGN:
        raise Refused(
            "the fixture load has alignment 0x%x, expected 0x%x"
            % (load["p_align"], LOAD_ALIGN)
        )
    if load["p_flags"] & PF_W:
        raise Refused("the fixture load is writable (p_flags 0x%x)" % load["p_flags"])
    if load["p_flags"] != PF_R:
        raise Refused(
            "the fixture load's flags are 0x%x, expected PF_R (0x%x)"
            % (load["p_flags"], PF_R)
        )
    if load["p_offset"] % PAGE_SIZE != 0:
        raise Refused(
            "the fixture load's file offset 0x%x is not page aligned"
            % load["p_offset"]
        )
    if load["p_vaddr"] % PAGE_SIZE != 0:
        raise Refused(
            "the fixture load's address 0x%x is not page aligned" % load["p_vaddr"]
        )
    if load["p_filesz"] == 0:
        raise Refused("the fixture load has an empty file extent")
    if load["p_filesz"] > load["p_memsz"]:
        raise Refused(
            "the fixture load's file extent 0x%x exceeds its memory extent 0x%x"
            % (load["p_filesz"], load["p_memsz"])
        )

    span_start = load["p_offset"]
    span_end = load["p_offset"] + load["p_filesz"]
    if span_end > len(blob):
        raise Refused("the fixture load's file extent runs past the end of the file")

    # The fixture bytes occupy the first p_filesz bytes of the load's
    # destination; the rest of p_memsz is zero fill and carries nothing.
    destination_start = load["p_vaddr"]
    destination_end = load["p_vaddr"] + load["p_filesz"]

    # Nothing else may claim any of the bound file bytes, so no other load
    # destination and no note or other file-backed segment can shadow them.
    for segment in segments:
        if segment is load or segment["p_filesz"] == 0:
            continue
        other_start = segment["p_offset"]
        other_end = other_start + segment["p_filesz"]
        if overlaps(span_start, span_end, other_start, other_end):
            raise Refused(
                "program header %d (p_type 0x%x) claims file extent 0x%x..0x%x, "
                "which overlaps the bound span 0x%x..0x%x"
                % (
                    segment["index"],
                    segment["p_type"],
                    other_start,
                    other_end,
                    span_start,
                    span_end,
                )
            )

    # The file extent is only half of the binding: a second destination over the
    # same bytes can replace them at load time whatever the file says, so no
    # other segment may have one.
    for segment in segments:
        if segment is load or segment["p_memsz"] == 0:
            continue
        other_start = segment["p_vaddr"]
        other_end = other_start + segment["p_memsz"]
        if overlaps(destination_start, destination_end, other_start, other_end):
            raise Refused(
                "program header %d (p_type 0x%x) has destination 0x%x..0x%x, which "
                "overlaps the fixture's destination 0x%x..0x%x"
                % (
                    segment["index"],
                    segment["p_type"],
                    other_start,
                    other_end,
                    destination_start,
                    destination_end,
                )
            )

    # Exactly one section may be named for the fixture.
    named = [section for section in sections if section["name"] == SECTION_NAME]
    if not named:
        raise Refused("the image has no section named %s" % SECTION_NAME)
    if len(named) != 1:
        raise Refused(
            "the image has %d sections named %s, expected exactly 1"
            % (len(named), SECTION_NAME)
        )
    fixture_section = named[0]

    if fixture_section["sh_type"] != SHT_PROGBITS:
        raise Refused(
            "the %s section is not SHT_PROGBITS (sh_type %d)"
            % (SECTION_NAME, fixture_section["sh_type"])
        )
    # SHF_ALLOC and nothing else: not writable, not executable.
    if fixture_section["sh_flags"] != SHF_ALLOC:
        raise Refused(
            "the %s section's flags are 0x%x, expected SHF_ALLOC (0x%x) only"
            % (SECTION_NAME, fixture_section["sh_flags"], SHF_ALLOC)
        )
    if fixture_section["sh_size"] != LOAD_FILESZ:
        raise Refused(
            "the %s section has size 0x%x, expected 0x%x"
            % (SECTION_NAME, fixture_section["sh_size"], LOAD_FILESZ)
        )
    if fixture_section["sh_addralign"] != SECTION_ALIGN:
        raise Refused(
            "the %s section has alignment %d, expected %d"
            % (SECTION_NAME, fixture_section["sh_addralign"], SECTION_ALIGN)
        )

    # --- checked file extent ------------------------------------------------
    section_start = fixture_section["sh_offset"]
    section_end = section_start + fixture_section["sh_size"]
    if section_start < span_start:
        raise Refused(
            "the %s section starts at file offset 0x%x, before the fixture load's "
            "file extent 0x%x..0x%x"
            % (SECTION_NAME, section_start, span_start, span_end)
        )
    if section_end > span_end:
        raise Refused(
            "the %s section's file extent 0x%x..0x%x runs past the fixture load's "
            "file extent 0x%x..0x%x"
            % (SECTION_NAME, section_start, section_end, span_start, span_end)
        )
    if section_end != span_end:
        raise Refused(
            "the %s section covers 0x%x bytes of the fixture load's 0x%x-byte file "
            "extent, so the load carries more than the section"
            % (
                SECTION_NAME,
                fixture_section["sh_size"],
                load["p_filesz"],
            )
        )
    if section_end > len(blob):
        raise Refused("the %s section's file extent runs past the end of the file" % SECTION_NAME)

    # --- checked loader destination extent and the projection --------------
    offset_delta = section_start - load["p_offset"]
    destination_delta = fixture_section["sh_addr"] - load["p_vaddr"]
    if fixture_section["sh_addr"] < load["p_vaddr"]:
        raise Refused(
            "the %s section has address 0x%x, below the fixture load's address 0x%x"
            % (SECTION_NAME, fixture_section["sh_addr"], load["p_vaddr"])
        )
    if offset_delta != destination_delta:
        raise Refused(
            "the %s section's file extent is 0x%x past the load's file offset and "
            "its destination is 0x%x past the load's address, so the section does "
            "not project into the load"
            % (SECTION_NAME, offset_delta, destination_delta)
        )
    destination_end = fixture_section["sh_addr"] + fixture_section["sh_size"]
    if destination_end > load["p_vaddr"] + load["p_memsz"]:
        raise Refused(
            "the %s section's destination 0x%x..0x%x runs past the fixture load's "
            "memory extent 0x%x..0x%x"
            % (
                SECTION_NAME,
                fixture_section["sh_addr"],
                destination_end,
                load["p_vaddr"],
                load["p_vaddr"] + load["p_memsz"],
            )
        )

    # --- one unambiguous destination ---------------------------------------
    # A file-backed section over the bound destination would rewrite the bytes
    # and a SHT_NOBITS section would zero-fill them, so only the fixture section
    # may have a destination there.
    for section in sections:
        if section is fixture_section or section["sh_size"] == 0:
            continue
        if not section["sh_flags"] & SHF_ALLOC:
            continue
        other_start = section["sh_addr"]
        other_end = other_start + section["sh_size"]
        if overlaps(destination_start, destination_end, other_start, other_end):
            raise Refused(
                "section %r has destination 0x%x..0x%x, which overlaps the fixture's "
                "destination 0x%x..0x%x, so a write or a zero fill could replace the "
                "bound bytes"
                % (
                    section["name"],
                    other_start,
                    other_end,
                    destination_start,
                    destination_end,
                )
            )

    # --- one unambiguous projection: nothing else may claim these bytes -----
    for section in sections:
        if section is fixture_section or section["sh_type"] == SHT_NOBITS:
            continue
        if section["sh_size"] == 0:
            continue
        other_start = section["sh_offset"]
        other_end = other_start + section["sh_size"]
        if overlaps(span_start, span_end, other_start, other_end):
            raise Refused(
                "section %r also occupies the fixture load's file extent "
                "(0x%x..0x%x), so the bytes are not reached through one section"
                % (section["name"], other_start, other_end)
            )

    # --- content ------------------------------------------------------------
    embedded = blob[section_start:section_end]
    if len(embedded) != FIXTURE_SIZE:
        raise Refused(
            "the %s section yields %d bytes, expected %d"
            % (SECTION_NAME, len(embedded), FIXTURE_SIZE)
        )
    embedded_digest = hashlib.sha256(embedded).hexdigest()
    if embedded_digest != FIXTURE_SHA256:
        raise Refused(
            "the %s section's bytes do not have the frozen fixture digest "
            "(sha256 %s, expected %s)"
            % (SECTION_NAME, embedded_digest, FIXTURE_SHA256)
        )
    # Defensive: with a digest match this cannot fire, and it is here so that a
    # digest implementation that quietly disagrees cannot pass unnoticed.
    if embedded != fixture:
        raise Refused(
            "the %s section's bytes differ from the frozen fixture bytes"
            % SECTION_NAME
        )

    return [
        "fixture %d bytes sha256 %s" % (len(fixture), fixture_digest),
        "image %d bytes sha256 %s"
        % (len(blob), hashlib.sha256(blob).hexdigest()),
        "ELF64 little-endian ET_EXEC, EM_AARCH64, entry 0x0, %d program header(s), "
        "%d section(s)" % (len(segments), len(sections)),
        "load PT_LOAD p_flags 0x%x (PF_R only), file 0x%x..0x%x -> memory "
        "0x%x..0x%x, align 0x%x, page aligned on both sides"
        % (
            load["p_flags"],
            span_start,
            span_end,
            load["p_vaddr"],
            load["p_vaddr"] + load["p_memsz"],
            load["p_align"],
        ),
        "section %s SHT_PROGBITS sh_flags 0x%x (SHF_ALLOC only), align %d, file "
        "0x%x..0x%x -> destination 0x%x..0x%x, the whole file extent"
        % (
            SECTION_NAME,
            fixture_section["sh_flags"],
            fixture_section["sh_addralign"],
            section_start,
            section_end,
            fixture_section["sh_addr"],
            destination_end,
        ),
        "projection: one load, one section, one file-backed span, one destination, "
        "no overlapping segment or section",
        "offline byte binding holds: the %d frozen fixture bytes are the whole file "
        "extent of the one read-only, non-writable, non-executable PT_LOAD, are "
        "reached through exactly one section into a destination nothing else "
        "claims, and no other section or segment can claim them" % FIXTURE_SIZE,
    ]


def parse_arguments(argv):
    """Accept exactly --fixture and --elf, each once, in either form."""
    wanted = {"fixture": None, "elf": None}
    index = 0
    while index < len(argv):
        argument = argv[index]
        if not argument.startswith("--"):
            raise Misuse("unexpected positional argument %r" % argument)
        name, sep, value = argument[2:].partition("=")
        if name not in wanted:
            raise Misuse("unknown option %r" % argument)
        if not sep:
            index += 1
            if index >= len(argv):
                raise Misuse("option --%s needs a value" % name)
            value = argv[index]
        if not value:
            raise Misuse("option --%s needs a non-empty value" % name)
        if wanted[name] is not None:
            raise Misuse("option --%s was given twice" % name)
        wanted[name] = value
        index += 1
    for name, value in wanted.items():
        if value is None:
            raise Misuse("option --%s is required" % name)
    return wanted["fixture"], wanted["elf"]


def main(argv):
    try:
        fixture_path, image_path = parse_arguments(argv)
    except Misuse as exc:
        sys.stderr.write("%s: %s\n" % (PROGRAM, exc))
        sys.stderr.write(
            "usage: %s --fixture /path/to/frozen/fixture --elf /path/to/image\n"
            % PROGRAM
        )
        return 4
    try:
        fixture, fixture_digest = load_fixture(fixture_path)
        blob = load_image(image_path)
        evidence = check(blob, fixture, fixture_digest)
    except Refused as exc:
        sys.stderr.write("%s: refused: %s\n" % (PROGRAM, exc))
        return 1
    except Unavailable as exc:
        sys.stderr.write("%s: %s\n" % (PROGRAM, exc))
        return 3
    for line in evidence:
        sys.stdout.write("%s: %s\n" % (PROGRAM, line))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))