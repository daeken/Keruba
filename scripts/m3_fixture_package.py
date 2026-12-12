#!/usr/bin/env python3
"""Keruba M3 fixture probe: admit the frozen fixture and generate its pages.

This is the one reviewed offline step that turns the frozen Linux fixture into
the two 4 KiB pages the opt-in `m3-fixture-probe` image carries. It is the only
place the fixture bytes are read for that image, and every path through it ends
in the same admission: exact length, exact full-file SHA-256, and the load span
derived from the file's own sole `PT_LOAD` (never from the section table, which
is not load authority for this ELF).

What it does
------------
`admit_path` opens the fixture once, reads at most 401 bytes, requires exactly
400 and EOF, requires the pinned digest, and requires the pinned `PT_LOAD`
geometry (`p_offset=0`, `p_vaddr=0x400000`, `p_filesz=p_memsz=0xbb`, read +
execute, `p_align=0x10000`) and the pinned entry (`e_entry=0x400078`, 4-byte
aligned, inside the load span). `extract` then returns that span as the load
image. `pages` builds the two 4 KiB pages and checks them against pinned
digests:

* code page: `[0,0xbb)` at page offset 0, zero to 4096;
* stack page: zeros `[0,0xf70)` then the fixed 144-byte suffix
  (sixteen little-endian `u64` and `/fixture\\0`), which is the stack state the
  Linux oracle booted.

`--emit` writes the two page arrays as one generated Rust source file: each
array is a `#[used]` `#[unsafe(no_mangle)]` static alone in its own named
section (`.m3fp_code`, `.m3fp_stack`) so `llvm-nm` can pin the symbol and the
linker script can refuse a section missing from a `PT_LOAD`. The file also
carries the admitted fixture's expected first-svc vector (ESR from the frozen
`svc` word's `imm16`, ELR = that word's VA + 4) so the image's stop gate is
built from the fixture rather than from a hand-written literal.

`--selftest` is the host negative set: the coverage vector (one byte inside the
non-loaded section-header table), the section/loader drift vector, the four
geometry vectors with their own digests pinned, two decoder vectors (a `nop`
where the prefix must hold a modelled instruction, and an `hvc` where the
terminator must be an `svc`), the planted duplicate page with its exempt
control, and the mutant-diff asserts.

What it does not do: no QEMU, no ELF execution, no network. It writes only the
`--emit` path it is given; the image's generated source lives under Cargo's
`OUT_DIR` and is never committed.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import stat
import struct
import sys

# --- The frozen input -------------------------------------------------------

FIXTURE_SIZE = 400
FIXTURE_SHA256 = "cd0543b5fcd847bbcb43e55d06c679898c3003b40b05d7680f28418ca677ca34"
FIXTURE_READ_CAP = FIXTURE_SIZE + 1

# The sole PT_LOAD of the frozen fixture, as the admission requires it.
LOAD_OFFSET = 0x0
LOAD_VADDR = 0x0000_0000_0040_0000
LOAD_FILESZ = 0xBB
LOAD_ALIGN = 0x1_0000
LOAD_FLAGS = 0x5  # PF_R | PF_X
ENTRY_VADDR = 0x0000_0000_0040_0078

# The probe's two chosen entry literals (the gate vector's spsr and sp_el0).
ENTRY_SP = 0x0000_0000_0040_2F70
ENTRY_SPSR = 0x3C0

# --- The generated pages ----------------------------------------------------

PAGE_SIZE = 0x1000
STACK_SUFFIX_OFFSET = 0xF70
# Sixteen little-endian u64 follow the ABI's initial process stack (argc, argv,
# envp, auxv) and then the program name; the Linux oracle booted exactly this.
STACK_SUFFIX = (
    struct.pack(
        "<16Q",
        1, 0x402FF0, 0, 0, 3, 0x400040, 4, 0x38,
        5, 1, 6, 0x1000, 9, 0x400078, 0, 0,
    )
    + b"/fixture\x00"
    + b"\x00" * 7
)

CODE_PAGE_SHA256 = "94499781cefd28599aa51fd410ec59b3cce4b4359d6b6d029751ec823777a1d6"
STACK_PAGE_SHA256 = "e3277935d1c3b2dd0dedc430f2f78a6f43a722122268c60f4af24359e36bb046"
STACK_SUFFIX_SHA256 = "43312bb9a6a449c4ff21c132b0c467f11b516e368127deb4ca23cddcbe035e4e"

# --- The runtime discriminators --------------------------------------------

# Encodings the probe's prefix decoder understands. `SVC` is the terminator:
# the prefix is the instructions executed strictly before the first `svc`.
# The acceptance set is closed: `movz` (hw=0) into x0, x2 or x8; `adr` into x1
# whose target is inside the loaded span; and `svc` (any imm16), which ends the
# prefix. Any other word refuses; nothing is skipped.
SVC_WORD_MASK = 0xFFE0_001F
SVC_WORD = 0xD400_0001
MOVZ_MASK = 0xFFE0_0000
MOVZ_WORD = 0xD280_0000  # sf=1, opc=10, hw=0; Rd and imm16 are read separately
MOVZ_REGISTERS = (0, 2, 8)
ADR_MASK = 0x9F00_0000
ADR_WORD = 0x1000_0000
ADR_REGISTER = 1

EC_SVC64 = 0x15
ESR_IL = 1 << 25

# Two-word discriminator pages. Each entry is exactly the set of 4-byte words
# that differs from the frozen code page, and nothing else.
MUTANTS = {
    # `svc #0` -> `svc #1`: the syndrome changes, nothing else does.
    "svc-imm": {0x88: 0xD400_0021},
    # `svc #0` moved one word early: the return address is off-site.
    "wrong-site": {0x84: 0xD400_0001, 0x88: 0xD280_0808},
    # `movz x2,#0xb` -> `movz x2,#0xa`: only the captured x2 changes.
    "movz-x2": {0x80: 0xD280_0142},
    # `movz x8,#0x40` -> `movz x8,#0x41`: the `elr` word is unchanged, so this
    # is the scenario that isolates the captured x8. `wrong-site` changes both
    # `elr` and `x8`, and cannot discriminate them one at a time.
    "movz-x8": {0x84: 0xD280_0828},
    # Service scenarios: the first `svc` is served, so these retarget the two
    # inputs the write path uses instead of the identity of the trap.
    # `adr x1,#0x401000`: the buffer points at the unmapped gap page.
    "service-guard": {0x7C: 0x1000_7C21},
    # `movz x2,#0x41`: one byte past the serve capacity.
    "service-bigcount": {0x80: 0xD280_0822},
    # `movz x2,#0`: the zero-length write.
    "service-zero": {0x80: 0xD280_0002},
    # `movz x0,#0x2b`: the exit code the second `svc` carries.
    "service-exitcode": {0x94: 0xD280_0560},
    # `movz x8,#0x41`: the same page bytes as `movz-x8`, under the name the
    # service build selects, so a service build enables no stop scenario.
    "service-nr": {0x84: 0xD280_0828},
}
MUTANT_CODE_PAGE_SHA256 = {
    "svc-imm": "aca97eb8c46c0b102dc853a1a5650f307005a1f3b5e7d3c5f77c58b794ac2aa5",
    "wrong-site": "300c5f5460252deaba8f817b50da5b2383a5a5c63612eb52973adb1506db82ba",
    "movz-x2": "e329a8e33053f57576e92b62c12616ea4e73e74bb08ea18eaa064a4b132f8597",
    "movz-x8": "56a77bbbd189a2ad63a4ee6b1384a0cdb96f2df6f295c9b2907d83e69ae49f74",
    "service-guard": "d1a81c59d3873661b8f35494096c6d82f6e95fd8ed3427566faf76ffacff3e0e",
    "service-bigcount": "5fc6380fa736598cabb5e66424e1b49f1dce3f09d24ccb43034516ee965e53ff",
    "service-zero": "3e2f1675bc6ef5477892ad8daf561c934720ee3556e98ccee29da8378ec46b9c",
    "service-exitcode": "5bc8415c755114dcd61fb62387b1818e77197afdc82978c33e23dd6ad15e2e7d",
    "service-nr": "56a77bbbd189a2ad63a4ee6b1384a0cdb96f2df6f295c9b2907d83e69ae49f74",
}

# --- The duplicate-page rule -----------------------------------------------

DUPLICATE_EXEMPT_SECTIONS = (".m3fp_code", ".m3fp_stack")
DUPLICATE_EXEMPT_SYMBOLS = ("M3FP_CODE_PAGE", "M3FP_STACK_PAGE")


def check_no_duplicate(sections, symbols, page):
    """Refuse any object (section or symbol) that embeds the expected page.

    `sections` and `symbols` are iterables of ``(name, bytes)``. An object is
    any alloc section other than the two page sections plus any symbol other
    than the two page symbols; a 4096-byte window equal to `page` inside one of
    them is a second copy, which could satisfy the readback or the stop vector
    while different bytes execute.
    """
    objects = [(name, blob) for name, blob in sections
               if name not in DUPLICATE_EXEMPT_SECTIONS]
    objects += [(name, blob) for name, blob in symbols
                if name not in DUPLICATE_EXEMPT_SYMBOLS]
    for name, blob in objects:
        at = blob.find(page)
        if at >= 0:
            raise Refused(
                "the expected page appears in %s at offset 0x%x" % (name, at))
    return True

ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")

ELFCLASS64, ELFDATA2LSB, EV_CURRENT = 2, 1, 1
ET_EXEC = 2
EM_AARCH64 = 183
PT_LOAD = 1

# The in-repo copy that makes the smoke hermetic. It is not a second source of
# truth: every read is admitted against the pinned digest above, and the smoke
# can be pointed at the original frozen artifact with `--fixture`.
DEFAULT_FIXTURE = os.path.normpath(os.path.join(
    os.path.dirname(os.path.abspath(__file__)),
    "..", "kernel", "m3-fixture-probe", "fixture", "fixture",
))

EXIT_OK, EXIT_REFUSED, EXIT_USAGE, EXIT_UNAVAILABLE = 0, 1, 2, 3


class Refused(Exception):
    """The candidate is not the frozen fixture, or violates its geometry."""


class Unavailable(Exception):
    """The candidate could not be read at all."""


class Misuse(Exception):
    """The command line was wrong."""


# --- Reading and admission --------------------------------------------------


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def read_regular(path, cap, what):
    """Read at most `cap` bytes of a regular file through one descriptor.

    Non-blocking open and `fstat` on the same descriptor: a FIFO cannot park the
    check, and the thing inspected is the thing read. Returns (data, total,
    size).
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


class Fixture:
    """An admitted frozen fixture: the snapshot, its digest and its load span."""

    def __init__(self, data, digest, load_va, load_offset, load_filesz, entry):
        self.data = data
        self.digest = digest
        self.load_va = load_va
        self.load_offset = load_offset
        self.load_filesz = load_filesz
        self.entry = entry

    @property
    def load_image(self):
        return self.data[self.load_offset:self.load_offset + self.load_filesz]


def admit_path(path):
    """Read the fixture once and admit that same snapshot."""
    data, total, size = read_regular(path, FIXTURE_READ_CAP, "fixture")
    if size > FIXTURE_READ_CAP:
        raise Refused(
            "the input is longer than %d bytes, expected the frozen fixture's %d"
            % (FIXTURE_READ_CAP, FIXTURE_SIZE)
        )
    if total != size:
        raise Refused(
            "the input reported %d bytes but yielded %d; it is not a stable file"
            % (size, total)
        )
    return admit_bytes(data)


def admit_bytes(data, expected_sha256=FIXTURE_SHA256):
    """Admit one snapshot: length, then digest, then the pinned geometry."""
    if len(data) != FIXTURE_SIZE:
        raise Refused(
            "the input is %d bytes, expected the frozen fixture's %d"
            % (len(data), FIXTURE_SIZE)
        )
    digest = sha256(data)
    if digest != expected_sha256:
        raise Refused(
            "the input is not the frozen fixture: sha256 %s, expected %s"
            % (digest, expected_sha256)
        )
    return extract(data, digest)


def extract(data, digest):
    """Return the load span of an admitted snapshot, from its sole `PT_LOAD`.

    The section header table is never read: for this ELF it starts at file 0x78
    and does not describe the load image (`docs/m3-fixture-probe.md`). A
    section-driven extractor would put `.text` at offset 0; the selftest's
    drift vector exists to forbid exactly that.
    """
    if len(data) < ELF_HEADER.size:
        raise Refused("the input is shorter than one ELF64 file header")
    fields = ELF_HEADER.unpack_from(data, 0)
    (ident, e_type, e_machine, e_version, e_entry, e_phoff, _e_shoff,
     _e_flags, e_ehsize, e_phentsize, e_phnum, _e_shentsize, _e_shnum,
     _e_shstrndx) = fields
    if ident[:4] != b"\x7fELF":
        raise Refused("the input does not begin with the ELF magic")
    if ident[4] != ELFCLASS64:
        raise Refused("the input is not ELFCLASS64")
    if ident[5] != ELFDATA2LSB:
        raise Refused("the input is not little-endian")
    if ident[6] != EV_CURRENT:
        raise Refused("the input does not use ELF version 1")
    if e_type != ET_EXEC:
        raise Refused(
            "the input is not an ET_EXEC executable (e_type %d)" % e_type)
    if e_machine != EM_AARCH64:
        raise Refused(
            "the input is not EM_AARCH64 (e_machine 0x%x)" % e_machine)
    if e_version != EV_CURRENT:
        raise Refused(
            "the input declares ELF version %d, expected 1" % e_version)
    if e_ehsize != ELF_HEADER.size:
        raise Refused(
            "the input declares ELF header size %d, expected %d"
            % (e_ehsize, ELF_HEADER.size))
    if e_phentsize != PROGRAM_HEADER.size:
        raise Refused(
            "the input declares program header entry size %d, expected %d"
            % (e_phentsize, PROGRAM_HEADER.size))
    if e_phnum != 1:
        raise Refused(
            "the input declares %d program headers, expected the frozen "
            "fixture's 1" % e_phnum)
    if e_phoff + PROGRAM_HEADER.size > len(data):
        raise Refused("the program header table runs past the end of the file")
    (p_type, p_flags, p_offset, p_vaddr, p_paddr, p_filesz, p_memsz,
     p_align) = PROGRAM_HEADER.unpack_from(data, e_phoff)
    if p_type != PT_LOAD:
        raise Refused(
            "the sole program header is not PT_LOAD (p_type %d)" % p_type)
    if p_offset != LOAD_OFFSET:
        raise Refused(
            "the sole PT_LOAD p_offset is %d, expected 0" % p_offset)
    if p_vaddr != LOAD_VADDR:
        raise Refused(
            "the sole PT_LOAD p_vaddr is 0x%x, expected 0x%x"
            % (p_vaddr, LOAD_VADDR))
    if p_paddr != p_vaddr:
        raise Refused(
            "the sole PT_LOAD p_paddr is 0x%x, expected p_vaddr 0x%x"
            % (p_paddr, p_vaddr))
    if p_filesz != LOAD_FILESZ:
        raise Refused(
            "the sole PT_LOAD declares 0x%x bytes, expected the frozen "
            "fixture's 0x%x" % (p_filesz, LOAD_FILESZ))
    if p_memsz != LOAD_FILESZ:
        raise Refused(
            "the sole PT_LOAD p_memsz is 0x%x, expected the frozen fixture's "
            "0x%x" % (p_memsz, LOAD_FILESZ))
    if p_align != LOAD_ALIGN:
        raise Refused(
            "the sole PT_LOAD p_align is 0x%x, expected 0x%x"
            % (p_align, LOAD_ALIGN))
    if p_flags != LOAD_FLAGS:
        raise Refused(
            "the sole PT_LOAD flags are 0x%x, expected read+execute (0x%x)"
            % (p_flags, LOAD_FLAGS))
    if p_offset + p_filesz > len(data):
        raise Refused(
            "the sole PT_LOAD runs past the end of the file (0x%x > 0x%x)"
            % (p_offset + p_filesz, len(data)))
    if e_entry != ENTRY_VADDR:
        raise Refused(
            "the input declares entry point 0x%x, expected the frozen "
            "fixture's 0x%x" % (e_entry, ENTRY_VADDR))
    if e_entry % 4 != 0 or not (LOAD_VADDR <= e_entry < LOAD_VADDR + LOAD_FILESZ):
        raise Refused(
            "the entry point 0x%x is not a 4-byte aligned address inside "
            "[0x%x, 0x%x)" % (e_entry, LOAD_VADDR, LOAD_VADDR + LOAD_FILESZ))
    return Fixture(data, digest, p_vaddr, p_offset, p_filesz, e_entry)


# --- Pages and the expected first-svc vector --------------------------------


def code_page(fixture, mutant=None):
    """The code page: the load span, the declared mutant words, zero to 4096."""
    load = fixture.load_image
    if len(load) != LOAD_FILESZ:
        raise Refused(
            "the load span is %d bytes, expected %d" % (len(load), LOAD_FILESZ))
    page = bytearray(load) + b"\x00" * (PAGE_SIZE - LOAD_FILESZ)
    for offset, word in (MUTANTS[mutant] if mutant is not None else {}).items():
        if offset % 4 != 0 or offset < 0 or offset + 4 > LOAD_FILESZ:
            raise Misuse(
                "mutant %r word offset 0x%x is not a 4-byte word inside the "
                "load span" % (mutant, offset))
        page[offset:offset + 4] = struct.pack("<I", word)
    return bytes(page)


def stack_page():
    """The stack page: zeros to 0xf70, then the fixed 144-byte suffix."""
    suffix = STACK_SUFFIX
    if len(suffix) != PAGE_SIZE - STACK_SUFFIX_OFFSET:
        raise Misuse("the stack suffix is not the expected 144 bytes")
    if sha256(suffix) != STACK_SUFFIX_SHA256:
        raise Misuse("the stack suffix does not match its pinned digest")
    return b"\x00" * STACK_SUFFIX_OFFSET + suffix


def pages(fixture, mutant=None):
    """Both pages, admitted against the pinned digests (frozen or mutant)."""
    code = code_page(fixture, mutant)
    stack = stack_page()
    code_sha = sha256(code)
    stack_sha = sha256(stack)
    if stack_sha != STACK_PAGE_SHA256:
        raise Refused(
            "the stack page is sha256 %s, not the pinned %s"
            % (stack_sha, STACK_PAGE_SHA256))
    if mutant is None:
        if code_sha != CODE_PAGE_SHA256:
            raise Refused(
                "the code page is sha256 %s, not the pinned %s"
                % (code_sha, CODE_PAGE_SHA256))
    else:
        expected = MUTANT_CODE_PAGE_SHA256[mutant]
        if code_sha != expected:
            raise Refused(
                "the %r code page is sha256 %s, not the pinned %s"
                % (mutant, code_sha, expected))
    return code, stack


def word_at(page, offset):
    return struct.unpack_from("<I", page, offset)[0]


def is_svc(word):
    return (word & SVC_WORD_MASK) == SVC_WORD


def decode_prefix(page, entry_offset, window=True):
    """Register state after executing `[entry, first svc)` from all-zero GPRs.

    The initial state is the entry scrub: the transition leaf zeroes every
    general register before `ERET`, so the fixture's first instruction sees
    zeros. Only the encodings the frozen prefix uses are understood; anything
    else is refused rather than approximated.

    `window` is the rule for an `adr` target: with it, the target must lie
    inside the loaded span, which is true of the frozen prefix and is what the
    image maps at EL0. A scenario page passes `window=False` because its whole
    point can be a buffer outside that span (`service-guard`); the target is
    then a captured input the runtime walk refuses, not a decoding fact. The
    `adr` word itself is still pinned, by the page's declared word set and its
    digest.
    """
    registers = [0] * 31
    offset = entry_offset
    pc = LOAD_VADDR + entry_offset
    while True:
        if offset < 0 or offset + 4 > PAGE_SIZE:
            raise Refused(
                "the execution prefix runs past the code page at 0x%x" % pc)
        word = word_at(page, offset)
        if is_svc(word):
            return registers
        rd = word & 0x1F
        if (word & MOVZ_MASK) == MOVZ_WORD and rd in MOVZ_REGISTERS:
            registers[rd] = (word >> 5) & 0xFFFF
        elif (word & ADR_MASK) == ADR_WORD and rd == ADR_REGISTER:
            immediate = (((word >> 5) & 0x7FFFF) << 2) | ((word >> 29) & 0x3)
            if immediate & (1 << 20):
                immediate -= 1 << 21
            target = (pc + immediate) & 0xFFFF_FFFF_FFFF_FFFF
            if window and not LOAD_VADDR <= target < LOAD_VADDR + LOAD_FILESZ:
                raise Refused(
                    "the execution prefix computes a target outside the loaded "
                    "span at 0x%x (0x%08x): 0x%x" % (pc, word, target))
            registers[rd] = target
        else:
            raise Refused(
                "the execution prefix holds an instruction the decoder does "
                "not model: 0x%08x at 0x%x" % (word, pc))
        offset += 4
        pc += 4


def svc_sites(page):
    """Every `svc` word offset in the loaded span, lowest first."""
    sites = []
    for offset in range(0, LOAD_FILESZ - 3, 4):
        if is_svc(word_at(page, offset)):
            sites.append(offset)
    return sites


class Expected:
    """The frozen fixture's expected first-svc vector."""

    def __init__(self, fixture):
        frozen = code_page(fixture)
        sites = svc_sites(frozen)
        if not sites:
            raise Refused("the frozen code page holds no `svc` word")
        self.sites = sites
        self.first = sites[0]
        word = word_at(frozen, self.first)
        self.imm16 = (word >> 5) & 0xFFFF
        self.esr = (EC_SVC64 << 26) | ESR_IL | self.imm16
        self.elr = LOAD_VADDR + self.first + 4
        self.gprs = decode_prefix(frozen, ENTRY_VADDR - LOAD_VADDR)

    def gate(self):
        """The nine-word gate vector, one constant per build.

        `esr`/`elr` and the five register words come from the frozen page;
        `spsr` and `sp_el0` are the probe's two chosen entry literals. No
        scenario input reaches this vector.
        """
        return (
            self.esr,
            self.elr,
            ENTRY_SPSR,
            ENTRY_SP,
            self.gprs[0],
            self.gprs[1],
            self.gprs[2],
            self.gprs[8],
            self.gprs[30],
        )

    def captured(self, scenario_page, installed_spsr, entry_sp=0x402F70):
        """The vector this scenario's page actually produces."""
        sites = svc_sites(scenario_page)
        if not sites:
            raise Refused("the scenario code page holds no `svc` word")
        first = sites[0]
        word = word_at(scenario_page, first)
        return {
            "esr": (EC_SVC64 << 26) | ESR_IL | ((word >> 5) & 0xFFFF),
            "elr": LOAD_VADDR + first + 4,
            "spsr": installed_spsr,
            "sp_el0": entry_sp,
            "gprs": decode_prefix(
                scenario_page, ENTRY_VADDR - LOAD_VADDR, window=False),
        }


# --- The service vector -----------------------------------------------------
#
# A service build serves the fixture's first `svc` and treats the second as its
# terminal observation. Both sites come from the page, and the four words
# between them are checked in shape rather than assumed: compare the write's
# return value against the count, branch away when they differ, load the exit
# code, load the exit number, then the `svc`. Anything else is refused, so the
# vector below is derived from this page and not from a remembered layout.

# `SUBS xzr, x0, #imm12` (the assembler's `cmp x0, #imm12`).
SUBS_MASK = 0xFFC0_0000
SUBS_WORD = 0xF100_0000
# `B.cond`; the condition field is read separately and must be NE.
BCOND_MASK = 0xFF00_0010
BCOND_WORD = 0x5400_0000
BCOND_NE = 0x1
BCOND_IMM_SHIFT = 5
BCOND_IMM_BITS = 19

SERVICE_WORDS = 14
SERVICE_BYTES = 8 * SERVICE_WORDS


def bcond_target(word, pc):
    """The branch target of a `B.cond` at `pc`, sign-extended from imm19."""
    immediate = (word >> BCOND_IMM_SHIFT) & ((1 << BCOND_IMM_BITS) - 1)
    if immediate & (1 << (BCOND_IMM_BITS - 1)):
        immediate -= 1 << BCOND_IMM_BITS
    return (pc + 4 * immediate) & 0xFFFF_FFFF_FFFF_FFFF


class Service:
    """The fourteen-word service vector one code page implies.

    Word 0..6 describe the first `svc` (the served write) and word 7..13 the
    second (the exit). `sp_el0` and `x30` are shared because the fixture reads
    neither, so the same captured value must appear in both.
    """

    def __init__(self, page, installed_spsr):
        sites = svc_sites(page)
        if len(sites) < 3:
            raise Refused(
                "the service page has %d `svc` sites; at least three are "
                "required" % len(sites))
        self.first, self.second = sites[0], sites[1]
        if self.second != self.first + 0x14:
            raise Refused(
                "the service page's second `svc` is at 0x%x, expected 0x%x"
                % (self.second, self.first + 0x14))
        if sites[2] != self.second + 0xC:
            raise Refused(
                "the service page's third `svc` is at 0x%x, expected 0x%x"
                % (sites[2], self.second + 0xC))
        subs = word_at(page, self.first + 4)
        if ((subs & SUBS_MASK) != SUBS_WORD
                or ((subs >> 5) & 0x1F) != 0 or (subs & 0x1F) != 31):
            raise Refused(
                "the word after the first `svc` is 0x%08x, not `cmp x0, #imm12`"
                % subs)
        self.compare = (subs >> 10) & 0xFFF
        branch = word_at(page, self.first + 8)
        if (branch & BCOND_MASK) != BCOND_WORD or (branch & 0xF) != BCOND_NE:
            raise Refused(
                "the word at 0x%x is 0x%08x, not `b.ne`"
                % (LOAD_VADDR + self.first + 8, branch))
        branch_pc = LOAD_VADDR + self.first + 8
        alternate = LOAD_VADDR + self.second + 4
        if bcond_target(branch, branch_pc) != alternate:
            raise Refused(
                "the `b.ne` at 0x%x targets 0x%x, expected 0x%x, the alternate "
                "exit past the second `svc`"
                % (branch_pc, bcond_target(branch, branch_pc), alternate))
        load_code = word_at(page, self.first + 0xC)
        load_nr = word_at(page, self.first + 0x10)
        # The alternate exit after the branch is unreachable while the write
        # returns the count, and it is still pinned in shape so it cannot be
        # repurposed without this vector moving.
        loads = (
            (self.first + 0xC, load_code, 0),
            (self.first + 0x10, load_nr, 8),
            (self.second + 4, word_at(page, self.second + 4), 0),
            (self.second + 8, word_at(page, self.second + 8), 8),
        )
        for offset, word, register in loads:
            if ((word & MOVZ_MASK) != MOVZ_WORD or (word >> 21) & 0x3
                    or word & 0x1F != register):
                raise Refused(
                    "the word at 0x%x is 0x%08x, not `movz x%d, #imm16`"
                    % (LOAD_VADDR + offset, word, register))
        self.code = (load_code >> 5) & 0xFFFF
        self.number = (load_nr >> 5) & 0xFFFF

        self.gprs = decode_prefix(page, ENTRY_VADDR - LOAD_VADDR, window=False)
        # The write returns the count, so the `cmp` sees the count: Z when they
        # are equal, C when the return value is not smaller. N and V stay clear.
        count = self.gprs[2]
        flags = ((1 << 30) if count == self.compare else 0)
        flags |= ((1 << 29) if count >= self.compare else 0)
        self.second_spsr = installed_spsr | flags
        word = word_at(page, self.first)
        self.first_esr = (EC_SVC64 << 26) | ESR_IL | ((word >> 5) & 0xFFFF)

    def vector(self, entry_sp=ENTRY_SP, installed_spsr=ENTRY_SPSR):
        # Word 7 is the second trap's `ESR_EL1`, and it reuses the first site's
        # immediate (`word_at(page, self.first)`): the second `svc`'s own word
        # at `self.second` is never read. The service mutants move `movz` and
        # `adr` words, never an `svc` word, so both sites carry the same
        # immediate in every service build; a page whose sites differed would
        # make this word wrong, and the one mutant that moves a `svc` immediate
        # (`svc-imm`) is a stop scenario.
        gprs = self.gprs
        return (
            self.first_esr,
            LOAD_VADDR + self.first + 4,
            installed_spsr,
            entry_sp,
            gprs[0],
            gprs[8],
            gprs[30],
            self.first_esr,
            LOAD_VADDR + self.second + 4,
            self.second_spsr,
            self.code,
            gprs[1],
            gprs[2],
            self.number,
        )

    def served(self, entry_sp=ENTRY_SP, installed_spsr=ENTRY_SPSR):
        """The fields the served terminal line reports."""
        gprs = self.gprs
        return {
            "buf": gprs[1],
            "count": gprs[2],
            "len": gprs[2],
            "code": self.code,
            "elr": LOAD_VADDR + self.second + 4,
            "x0": self.code,
            "x1": gprs[1],
            "x2": gprs[2],
            "x8": self.number,
            "x30": gprs[30],
            "spsr": self.second_spsr,
            "sp_el0": entry_sp,
            "sink": None,
        }


# --- Generated source -------------------------------------------------------


def rust_bytes(page, indent):
    lines = []
    for start in range(0, len(page), 16):
        chunk = page[start:start + 16]
        lines.append(indent + ", ".join("0x%02x" % byte for byte in chunk) + ",")
    return lines


def generated_source(fixture, mutant, service=False):
    code, stack = pages(fixture, mutant)
    expected = Expected(fixture)
    mutant_name = mutant if mutant is not None else "none"
    header = [
        "// @generated by scripts/m3_fixture_package.py: do not edit.",
        "// fixture sha256: %s" % fixture.digest,
        "// mutant: %s" % mutant_name,
        "// page-bytes: %d" % PAGE_SIZE,
        "// code-page sha256: %s" % sha256(code),
        "// stack-page sha256: %s" % sha256(stack),
        "// fixture entry: 0x%x" % fixture.entry,
        "// fixture first svc: 0x%x" % expected.first,
        "",
        "/// One 4 KiB page, page aligned so the linker can pin its address.",
        "#[repr(C, align(4096))]",
        "pub struct Page(pub [u8; %d]);" % PAGE_SIZE,
        "",
        "/// The frozen fixture's code page.",
        "#[unsafe(no_mangle)]",
        "#[used]",
        '#[unsafe(link_section = ".m3fp_code")]',
        "pub static M3FP_CODE_PAGE: Page = Page([",
    ]
    code_body = rust_bytes(code, "    ")
    stack_body = rust_bytes(stack, "    ")
    middle = [
        "]);",
        "",
        "/// The stack page the Linux oracle booted with.",
        "#[unsafe(no_mangle)]",
        "#[used]",
        '#[unsafe(link_section = ".m3fp_stack")]',
        "pub static M3FP_STACK_PAGE: Page = Page([",
    ]
    gate = expected.gate()
    tail = [
        "]);",
        "",
        "/// The gate vector: esr, elr, spsr, sp_el0, x0, x1, x2, x8, x30.",
        "/// One constant per build, derived from the frozen page; identical in",
        "/// every scenario build so a per-scenario gate is a static refusal.",
        "#[unsafe(no_mangle)]",
        "#[used]",
        '#[unsafe(link_section = ".m3fp_gate")]',
        "pub static M3FP_GATE: [u64; 9] = [",
    ] + ["    0x%x," % word for word in gate] + [
        "];",
        "",
        "/// `ESR_EL1` for the frozen fixture's first `svc`: EC 0x15, IL, imm16.",
        "pub const M3FP_FIXTURE_SVC_ESR: u64 = 0x%x;" % expected.esr,
        "/// `ELR_EL1` for that `svc`: its VA plus 4.",
        "pub const M3FP_FIXTURE_SVC_ELR: u64 = 0x%x;" % expected.elr,
        "/// The fixture's load and entry virtual addresses.",
        "pub const M3FP_FIXTURE_LOAD_VA: u64 = 0x%x;" % fixture.load_va,
        "pub const M3FP_FIXTURE_ENTRY_VA: u64 = 0x%x;" % fixture.entry,
        "/// Byte length of the loaded span and its page image.",
        "pub const M3FP_FIXTURE_LOAD_BYTES: usize = 0x%x;" % fixture.load_filesz,
        "pub const M3FP_PAGE_BYTES: usize = %d;" % PAGE_SIZE,
        "",
    ]
    if service:
        words = Service(code, ENTRY_SPSR).vector()
        tail += [
            "/// The service vector, one word per gate field of the two `svc`s",
            "/// this image serves: first esr/elr/spsr/sp_el0/x0/x8/x30, then",
            "/// second esr/elr/spsr/x0/x1/x2/x8. Derived from the page by",
            "/// `Service`: the exit code and number are the two `movz` words",
            "/// before the second `svc`, and the second `spsr` is the installed",
            "/// word with the compare's flags after a write of `count` bytes.",
            "#[unsafe(no_mangle)]",
            "#[used]",
            '#[unsafe(link_section = ".m3fp_service")]',
            "pub static M3FP_SERVICE: [u64; %d] = [" % SERVICE_WORDS,
        ] + ["    0x%x," % word for word in words] + [
            "];",
            "/// The number of words `M3FP_SERVICE` holds.",
            "pub const M3FP_SERVICE_WORDS: usize = %d;" % SERVICE_WORDS,
            "",
        ]
    return "\n".join(header + code_body + middle + stack_body + tail)


def emit(fixture, mutant, path, service=False):
    source = generated_source(fixture, mutant, service)
    temporary = path + ".tmp"
    with open(temporary, "w", encoding="utf-8", newline="\n") as handle:
        handle.write(source)
    os.replace(temporary, path)
    return source


# --- Self-test --------------------------------------------------------------


def expect_refusal(call, wanted, checks):
    """Run `call`, require the exact `Refused` text, record the check."""
    try:
        call()
    except Refused as refused:
        if str(refused) != wanted:
            raise SystemExit(
                "m3-fixture-package: selftest: refusal text is %r, expected %r"
                % (str(refused), wanted))
        checks.append(wanted)
        return
    raise SystemExit(
        "m3-fixture-package: selftest: the vector was admitted, expected %r"
        % wanted)


def selftest(fixture_path):
    checks = []
    frozen = admit_path(fixture_path)
    if frozen.digest != FIXTURE_SHA256:
        raise SystemExit("m3-fixture-package: selftest: wrong fixture digest")
    code, stack = pages(frozen)
    if sha256(code) != CODE_PAGE_SHA256 or sha256(stack) != STACK_PAGE_SHA256:
        raise SystemExit("m3-fixture-package: selftest: page digests drifted")
    expected = Expected(frozen)
    if expected.sites != [0x88, 0x9C, 0xA8]:
        raise SystemExit(
            "m3-fixture-package: selftest: svc sites are %r" % (expected.sites,))
    checks.append("pages")

    # Negative 1: coverage. One byte inside the non-loaded section header table
    # leaves the geometry and the loaded span identical, so only the full-file
    # digest can refuse this vector.
    coverage = bytearray(frozen.data)
    coverage[0x100] ^= 0xFF
    coverage = bytes(coverage)
    if coverage[:LOAD_FILESZ] != frozen.data[:LOAD_FILESZ]:
        raise SystemExit("m3-fixture-package: selftest: coverage vector changed "
                         "the loaded span")
    if len(coverage) != FIXTURE_SIZE:
        raise SystemExit("m3-fixture-package: selftest: coverage vector length")
    expect_refusal(
        lambda: admit_bytes(coverage),
        "the input is not the frozen fixture: sha256 %s, expected %s"
        % (sha256(coverage), FIXTURE_SHA256),
        checks)

    # Negative 2: section/loader drift. A synthetic vector whose `.text` section
    # header claims file [0x40, 0x60), admitted with its own digest pinned, must
    # still extract the load image from the PT_LOAD: page offset 0 is 0x7f and
    # page offset 0x78 is the entry word.
    drift = bytearray(frozen.data)
    e_shoff = ELF_HEADER.unpack_from(drift, 0)[6]
    e_shentsize = ELF_HEADER.unpack_from(drift, 0)[11]
    e_shnum = ELF_HEADER.unpack_from(drift, 0)[12]
    if e_shnum != 3:
        raise SystemExit("m3-fixture-package: selftest: unexpected section count")
    section = e_shoff + e_shentsize  # section header 1, `.text`
    # sh_flags, sh_addr, sh_offset, sh_size: the last two are what matter.
    struct.pack_into("<Q", drift, section + 16, LOAD_VADDR + 0x40)
    struct.pack_into("<Q", drift, section + 24, 0x40)
    struct.pack_into("<Q", drift, section + 32, 0x20)
    drift = bytes(drift)
    admitted = admit_bytes(drift, expected_sha256=sha256(drift))
    drift_page = code_page(admitted)
    if drift_page[0] != 0x7F:
        raise SystemExit("m3-fixture-package: selftest: drift vector page[0] is "
                         "0x%02x, expected 0x7f" % drift_page[0])
    if word_at(drift_page, 0x78) != 0xD280_0020:
        raise SystemExit("m3-fixture-package: selftest: drift vector page[0x78] "
                         "is 0x%08x" % word_at(drift_page, 0x78))
    if drift_page != code:
        raise SystemExit("m3-fixture-package: selftest: drift vector changed the "
                         "load image")
    expect_refusal(
        lambda: admit_bytes(drift),
        "the input is not the frozen fixture: sha256 %s, expected %s"
        % (sha256(drift), FIXTURE_SHA256),
        checks)
    checks.append("section-drift")

    # Negative 3: geometry. Each vector is passed with its own digest pinned so
    # the digest check cannot be the one that refuses.
    offset_vector = bytearray(frozen.data)
    struct.pack_into("<Q", offset_vector, 64 + 8, 4)
    offset_vector = bytes(offset_vector)
    expect_refusal(
        lambda: admit_bytes(offset_vector, sha256(offset_vector)),
        "the sole PT_LOAD p_offset is 4, expected 0",
        checks)

    span_vector = bytearray(frozen.data)
    struct.pack_into("<Q", span_vector, 64 + 32, 0xBA)
    span_vector = bytes(span_vector)
    expect_refusal(
        lambda: admit_bytes(span_vector, sha256(span_vector)),
        "the sole PT_LOAD declares 0xba bytes, expected the frozen fixture's 0xbb",
        checks)

    truncated = frozen.data[:FIXTURE_SIZE - 1]
    expect_refusal(
        lambda: admit_bytes(truncated, sha256(truncated)),
        "the input is 399 bytes, expected the frozen fixture's 400",
        checks)

    trailing = frozen.data + b"\x00"
    expect_refusal(
        lambda: admit_bytes(trailing, sha256(trailing)),
        "the input is 401 bytes, expected the frozen fixture's 400",
        checks)

    # Negative 4: a second copy of the expected page. The copy sits at offset
    # 0x100 of an ordinary section, which is what makes it reachable by a stale
    # readback or a second stop vector while different bytes execute.
    expect_refusal(
        lambda: check_no_duplicate(
            [(".rodata", b"\x00" * 0x100 + code), (".text", b"")], [], code),
        "the expected page appears in .rodata at offset 0x100",
        checks)
    # Same rule through a symbol rather than a section.
    expect_refusal(
        lambda: check_no_duplicate(
            [], [("SOMETHING_ELSE", b"\xAA" * 0x10 + stack)], stack),
        "the expected page appears in SOMETHING_ELSE at offset 0x10",
        checks)
    # Control: the one legitimate holder of each page is exempt, otherwise the
    # two checks above would pass on any object that carries the page at all.
    check_no_duplicate([(".m3fp_code", code), (".m3fp_stack", stack)],
                       [("M3FP_CODE_PAGE", code), ("M3FP_STACK_PAGE", stack)],
                       code)
    # Control: a 4096-byte window that differs in one byte is not a copy.
    near_miss = bytearray(code)
    near_miss[0x200] ^= 0x01
    check_no_duplicate([(".rodata", bytes(near_miss))], [], code)
    checks.append("duplicate-page")

    # Decoder: the acceptance set is closed, so a word the model does not
    # understand refuses at its own address instead of being skipped, and only
    # an `svc` ends the prefix (the fixture's second and third `svc` words sit
    # just past these vectors and must not be reached).
    stop = bytearray(code)
    struct.pack_into("<I", stop, 0x84, 0xD503_201F)  # `nop`
    expect_refusal(
        lambda: decode_prefix(bytes(stop), ENTRY_VADDR - LOAD_VADDR),
        "the execution prefix holds an instruction the decoder does not model: "
        "0xd503201f at 0x400084",
        checks)
    supervisor = bytearray(code)
    struct.pack_into("<I", supervisor, 0x88, 0xD400_0002)  # `hvc #0`
    expect_refusal(
        lambda: decode_prefix(bytes(supervisor), ENTRY_VADDR - LOAD_VADDR),
        "the execution prefix holds an instruction the decoder does not model: "
        "0xd4000002 at 0x400088",
        checks)
    # Control: the register set is a check and not a comment. A `movz` into a
    # register the model does not accept refuses even though the encoding is
    # one it knows.
    other_register = bytearray(code)
    struct.pack_into("<I", other_register, 0x84, 0xD280_0803)  # `movz x3,#0x40`
    expect_refusal(
        lambda: decode_prefix(bytes(other_register), ENTRY_VADDR - LOAD_VADDR),
        "the execution prefix holds an instruction the decoder does not model: "
        "0xd2800803 at 0x400084",
        checks)
    checks.append("decoder")

    # Mutant pages: each declared word set and nothing else.
    for mutant, words in MUTANTS.items():
        mutant_code, mutant_stack = pages(frozen, mutant)
        if mutant_stack != stack:
            raise SystemExit("m3-fixture-package: selftest: %r changed the stack "
                             "page" % mutant)
        if sha256(mutant_code) != MUTANT_CODE_PAGE_SHA256[mutant]:
            raise SystemExit("m3-fixture-package: selftest: %r page digest "
                             "drifted" % mutant)
        # Word level: the set of differing 4-byte words is exactly the declared
        # set. Byte level: every differing byte lies inside a declared word.
        differing_words = set()
        differing_bytes = set()
        for offset in range(0, PAGE_SIZE, 4):
            if mutant_code[offset:offset + 4] != code[offset:offset + 4]:
                differing_words.add(offset)
                for index in range(4):
                    if mutant_code[offset + index] != code[offset + index]:
                        differing_bytes.add(offset + index)
        if differing_words != set(words):
            raise SystemExit(
                "m3-fixture-package: selftest: %r changed words %r, expected "
                "%r" % (mutant, sorted(differing_words), sorted(words)))
        declared_bytes = set()
        for offset in words:
            declared_bytes.update(range(offset, offset + 4))
        if not differing_bytes <= declared_bytes:
            raise SystemExit(
                "m3-fixture-package: selftest: %r changed undeclared bytes %r"
                % (mutant, sorted(differing_bytes - declared_bytes)))
        for offset, word in words.items():
            if word_at(mutant_code, offset) != word:
                raise SystemExit(
                    "m3-fixture-package: selftest: %r word at 0x%x is not "
                    "0x%08x" % (mutant, offset, word))
        checks.append("mutant:%s" % mutant)

    # The service vector: one literal witness for the frozen page, then the
    # derivation's own rules, each refused at a page that differs in exactly the
    # word the rule reads.
    service = Service(code, ENTRY_SPSR)
    witness = (0x5600_0000, 0x4000_8C, 0x3C0, 0x402F70, 1, 0x40, 0, 0x5600_0000,
               0x4000_A0, 0x6000_03C0, 0x2A, 0x4000_B0, 0xB, 0x5D)
    if service.vector() != witness:
        raise SystemExit(
            "m3-fixture-package: selftest: the service vector is %r, expected the "
            "literal witness %r" % (service.vector(), witness))
    if len(service.vector()) != SERVICE_WORDS:
        raise SystemExit("m3-fixture-package: selftest: service vector length")

    def planted(words):
        page = bytearray(code)
        for offset, word in words.items():
            struct.pack_into("<I", page, offset, word)
        return Service(bytes(page), ENTRY_SPSR)

    expect_refusal(lambda: planted({0x8C: 0xD503_201F}),
                   "the word after the first `svc` is 0xd503201f, not "
                   "`cmp x0, #imm12`", checks)
    # cond = EQ instead of NE: the same branch shape, the opposite condition.
    expect_refusal(lambda: planted({0x90: 0x5400_0080}),
                   "the word at 0x400090 is 0x54000080, not `b.ne`", checks)
    # The same condition one word further on: the branch no longer skips the
    # exit code's load.
    expect_refusal(lambda: planted({0x90: 0x5400_00A1}),
                   "the `b.ne` at 0x400090 targets 0x4000a4, expected 0x4000a0, "
                   "the alternate exit past the second `svc`", checks)
    # The alternate exit's two loads are pinned in shape even though the pinned
    # write length makes that path unreachable.
    expect_refusal(lambda: planted({0xA0: 0xD280_0542}),
                   "the word at 0x4000a0 is 0xd2800542, not `movz x0, #imm16`",
                   checks)
    expect_refusal(lambda: planted({0xA4: 0xD280_0BA9}),
                   "the word at 0x4000a4 is 0xd2800ba9, not `movz x8, #imm16`",
                   checks)
    # One `svc` only: `nop` over both later sites, so there is no second site
    # to describe.
    expect_refusal(lambda: planted({0x9C: 0xD503_201F, 0xA8: 0xD503_201F}),
                   "the service page has 1 `svc` sites; at least three are "
                   "required", checks)
    # Controls: the second trap's flags are derived from the count the `cmp`
    # sees, not scripted. Below eleven clears both Z and C; above eleven sets
    # C and leaves Z clear; only equal to eleven sets Z.
    ten = planted({0x80: 0xD280_0142})
    if ten.vector()[12] != 0xA or ten.vector()[9] != 0x3C0:
        raise SystemExit("m3-fixture-package: selftest: the ten-byte vector is "
                         "%r, expected flags 0x3c0" % (ten.vector(),))
    more = planted({0x80: 0xD280_0182})
    if more.vector()[12] != 0xC or more.vector()[9] != 0x2000_03C0:
        raise SystemExit("m3-fixture-package: selftest: the twelve-byte vector "
                         "is %r, expected flags 0x200003c0" % (more.vector(),))
    if ten.served()["len"] != 0xA or ten.served()["code"] != 0x2A:
        raise SystemExit("m3-fixture-package: selftest: the count-differs served "
                         "fields are %r" % (ten.served(),))
    if service.served()["sink"] is not None:
        raise SystemExit("m3-fixture-package: selftest: the served fields carry a "
                         "sink address; that is the runner's to supply")
    checks.append("service")

    print("m3-fixture-package: selftest PASS (%s)" % ", ".join(checks))
    return EXIT_OK


# --- Command line -----------------------------------------------------------


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--fixture", default=DEFAULT_FIXTURE,
                        help="the frozen 400-byte fixture (default: the in-repo "
                             "copy)")
    parser.add_argument("--emit", metavar="PATH",
                        help="write the generated Rust page source here")
    parser.add_argument("--mutant", choices=sorted(MUTANTS),
                        help="emit a discriminator page instead of the frozen one")
    parser.add_argument("--service", action="store_true",
                        help="emit the fourteen-word service vector as well")
    parser.add_argument("--selftest", action="store_true",
                        help="run the host negative set")
    parser.add_argument("--check", action="store_true",
                        help="admit the fixture and print its digests")
    args = parser.parse_args(argv)
    if args.selftest and (args.emit or args.check):
        parser.error("--selftest is not combined with --emit or --check")
    if not args.selftest and not args.emit and not args.check:
        parser.error("one of --emit, --check or --selftest is required")

    try:
        if args.selftest:
            return selftest(args.fixture)
        fixture = admit_path(args.fixture)
        if args.check:
            code, stack = pages(fixture, args.mutant)
            expected = Expected(fixture)
            print("fixture: %s" % fixture.digest)
            print("mutant: %s" % (args.mutant or "none"))
            print("code-page: %s" % sha256(code))
            print("stack-page: %s" % sha256(stack))
            print("first-svc: 0x%x esr=0x%x elr=0x%x"
                  % (expected.first, expected.esr, expected.elr))
            if args.service:
                service = Service(code, ENTRY_SPSR)
                print("service: " + " ".join("0x%x" % word
                                             for word in service.vector()))
        if args.emit:
            emit(fixture, args.mutant, args.emit, args.service)
        return EXIT_OK
    except Refused as refused:
        print("m3-fixture-package: refused: %s" % refused, file=sys.stderr)
        return EXIT_REFUSED
    except Unavailable as unavailable:
        print("m3-fixture-package: unavailable: %s" % unavailable,
              file=sys.stderr)
        return EXIT_UNAVAILABLE
    except Misuse as misuse:
        print("m3-fixture-package: %s" % misuse, file=sys.stderr)
        return EXIT_USAGE


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
