#!/usr/bin/env python3
"""Keruba M2b activation-only static contract check.

Examines one already-linked AArch64 ELF and nothing else. No machine is
started, no CPU is resumed, and QEMU is unknown to this script. Every fact is
decoded from the file's own bytes, or from the raw instruction bytes the pinned
LLVM disassembler reports -- and those bytes are compared against the file's
bytes at the same address, so the disassembly view is the loader view.

What this check establishes
---------------------------
* the ELF shape: exactly three static identity PT_LOADs (R-X, R--, RW-) at the
  contract addresses and sizes, page congruent, non-overlapping, W^X, with no
  interpreter, dynamic section, relocation or allocated orphan section;
* that each allocated section is backed by exactly one PT_LOAD: memory bounds
  against p_memsz, file bounds against p_filesz and the file itself, and the
  offset relation sh_offset == p_offset + (sh_addr - p_vaddr); the NOBITS BSS
  and 64 KiB stack sections lie inside the RW memory range and outside its
  file-backed bytes;
* that every disassembly line lies inside the RX load's file-backed bytes and
  that each line's bytes equal the file's bytes at the same address, so the
  disassembler's view is the loader's view (this is not a byte-coverage claim);
* the linked symbols, the 40 descriptor words, the 36 table-description
  entries, the 16 vector slots, the 21-byte marker and the single initialised
  RW word, each compared to a checker-owned expectation;
* exact local instruction sequences for DAIF masking, IC IALLU, the four
  translation register writes, TLBI and the adjacent SCTLR_EL1 switch, plus
  the fixed PSCI call and the return-to-park branch.

This is static lint, not a launch gate or an AArch64 verifier. It cannot
establish which instructions execute or in what dynamic order. In particular
it does not check GIC/UART address flow, validation branches, stack limits,
post-switch observations, or the effective cache and translation state.
`docs/m2b-platform.md` is normative; the linker script and the pinned toolchain
are trusted inputs and this script audits their output.

The compiler is pinned by `PATH`, not chosen. `scripts/m2b_activation_build.sh`
builds with the `rustc` that `PATH` resolves and this check reports the version
that compiler gives and runs the `llvm-objdump` installed beside its own target
libdir; the two are the same compiler by construction only while no override is
in play. So a set `RUSTC` or `CARGO_BUILD_RUSTC`, or one of the three compiler
wrapper variables cargo honours, is an environment problem (exit `3`) naming the
variable and its value - not a pass. The version this check would confirm and
the disassembler it would run could otherwise belong to a compiler that did not
build the image. `scripts/rust_tools.py` is the shared choice the smoke scripts
use, and they do follow `RUSTC` and say so; this audit deliberately does not.

Exit codes
----------
  0  every static check passed
  1  a static check failed (wrong bytes, layout, symbol or instruction)
  3  the environment is unusable (pinned toolchain or disassembler missing, or
     a compiler override is set)
  4  usage error (expected one linked ELF path)
"""

from __future__ import annotations

import hashlib
import os
import re
import struct
import subprocess
import sys

# --- Fixed contract layout (docs/m2b-platform.md sections 1-3) --------------

PAGE = 0x1000
IMAGE_START = 0x0000_0000_4008_0000
IMAGE_END = 0x0000_0000_4009_6000
VECTORS = 0x0000_0000_4008_1000
RO_START = 0x0000_0000_4008_4000
RO_END = 0x0000_0000_4008_5000
DATA_START = 0x0000_0000_4008_5000
BSS_START = 0x0000_0000_4008_5008
BSS_END = 0x0000_0000_4008_5048
STACK_BOTTOM = 0x0000_0000_4008_6000
STACK_TOP = 0x0000_0000_4009_6000
ARENA_START = 0x0000_0000_4020_0000
ARENA_END = 0x0000_0000_4021_0000
RAM_LO = 0x0000_0000_4000_0000
RAM_HI = 0x0000_0000_4800_0000
POOL_LO = 0x0000_0000_4400_0000
POOL_HI = 0x0000_0000_4400_2000
UART_LO = 0x0000_0000_0900_0000
UART_HI = 0x0000_0000_0900_1000
TABLE_ADDR = RO_START + 0x140
MARKER_ADDR = RO_START + 0x380
SCTLR_VALUE = 0x0000_0000_30d8_180d
TCR_VALUE = 0x0000_0000_b599_3519
SYSTEM_OFF = 0x0000_0000_8400_0008

# flags, file offset, vaddr, filesz, memsz
EXPECTED_LOADS = (
    (5, 0x1000, IMAGE_START, 0x4000, 0x4000),
    (4, 0x5000, RO_START, 0x1000, 0x1000),
    (6, 0x6000, DATA_START, 0x8, STACK_TOP - DATA_START),
)

SHT_PROGBITS, SHT_SYMTAB, SHT_STRTAB, SHT_NOBITS = 1, 2, 3, 8
SHF_WRITE, SHF_ALLOC, SHF_EXECINSTR = 0x1, 0x2, 0x4
# name -> (address, size, type, flags, owning PT_LOAD index)
EXPECTED_SECTIONS = {
    ".m2b_rx": (IMAGE_START, 0x4000, SHT_PROGBITS,
                SHF_ALLOC | SHF_EXECINSTR, 0),
    ".m2b_ro": (RO_START, 0x1000, SHT_PROGBITS, SHF_ALLOC, 1),
    ".m2b_data": (DATA_START, 0x8, SHT_PROGBITS, SHF_ALLOC | SHF_WRITE, 2),
    ".m2b_bss": (BSS_START, STACK_BOTTOM - BSS_START, SHT_NOBITS,
                 SHF_ALLOC | SHF_WRITE, 2),
    ".m2b_stack": (STACK_BOTTOM, STACK_TOP - STACK_BOTTOM, SHT_NOBITS,
                   SHF_ALLOC | SHF_WRITE, 2),
}
ALLOWED_NON_ALLOC = {".symtab": SHT_SYMTAB, ".shstrtab": SHT_STRTAB,
                     ".strtab": SHT_STRTAB}

# name -> (value or None, size or None, section)
REQUIRED_SYMBOLS = {
    "_start": (IMAGE_START, None, ".m2b_rx"),
    "__image_start": (IMAGE_START, 0, ".m2b_rx"),
    "__image_end": (IMAGE_END, 0, ".m2b_stack"),
    "__stack_bottom": (STACK_BOTTOM, 0, ".m2b_stack"),
    "__stack_top": (STACK_TOP, 0, ".m2b_stack"),
    "__bss_start": (BSS_START, 0, ".m2b_bss"),
    "__bss_end": (BSS_END, 0, ".m2b_bss"),
    "__m2b_vectors": (VECTORS, 0x800, ".m2b_rx"),
    "__m2b_park": (None, 8, ".m2b_rx"),
    "__m2b_marker": (MARKER_ADDR, 21, ".m2b_ro"),
    "M2B_DESCRIPTOR": (RO_START, 320, ".m2b_ro"),
    "M2B_TABLE_ENTRIES": (TABLE_ADDR, 36 * 16, ".m2b_ro"),
    "M2B_DATA_WORD": (DATA_START, 8, ".m2b_data"),
    "M2B_BSS_WORDS": (BSS_START, 64, ".m2b_bss"),
    "m2b_preflight": (None, None, ".m2b_rx"),
    "m2b_write_tables": (None, None, ".m2b_rx"),
    "m2b_scan": (None, None, ".m2b_rx"),
    "__m2b_rx_used_end": (None, 0, ".m2b_rx"),
    "__m2b_ro_used_end": (None, 0, ".m2b_ro"),
    "__m2b_data_end": (None, 0, ".m2b_data"),
}
FUNCTIONS = ("_start", "__m2b_park", "m2b_preflight", "m2b_write_tables",
             "m2b_scan")

# The one fixed descriptor, word for word (checker-owned, not regenerated).
MAGIC = int.from_bytes(b"KRBM2BDS", "little")
PROFILE_LO = int.from_bytes(b"virt10-m", "little")
PROFILE_HI = int.from_bytes(b"2b-v1\0\0\0", "little")
DATA_WORD = int.from_bytes(b"M2B_DATA", "little")
NON_RAM = (
    (0x0000_0000_0000_0000, 0x0000_0000_0800_0000),  # flash
    (0x0000_0000_0800_0000, 0x0000_0000_0801_0000),  # GICD
    (0x0000_0000_080a_0000, 0x0000_0000_080c_0000),  # GICR
    (UART_LO, UART_HI),                              # PL011
    (0x0000_0000_0901_0000, 0x0000_0000_0901_1000),  # RTC
    (0x0000_0000_0902_0000, 0x0000_0000_0902_1000),  # fw_cfg page
    (0x0000_0000_0903_0000, 0x0000_0000_0903_1000),  # GPIO
    (0x0000_0000_0c00_0000, 0x0000_0000_0e00_0000),  # platform bus
    (0x0000_0000_1000_0000, 0x0000_0000_4000_0000),  # PCI MMIO/PIO/ECAM
    (0x0000_0040_0000_0000, 0x0000_0040_0010_0000),  # built-in CXL window
)
EXPECTED_DESCRIPTOR = (
    MAGIC, 1, PROFILE_LO, PROFILE_HI, 320,
    1, 1, 1, 3,                      # inert C1 manifest fields
    RAM_LO, RAM_HI, RAM_LO, IMAGE_START,
    IMAGE_START, IMAGE_END,
    ARENA_START, ARENA_END,
    POOL_LO, POOL_HI,
    len(NON_RAM),
) + tuple(value for span in NON_RAM for value in span)

# The fixed table description: six links and thirty leaves, ascending.
LINKS = {
    0x0000: 0x0000_0000_4020_1003,   # p0 L1[0] -> p1 (UART L2)
    0x0008: 0x0000_0000_4020_3003,   # p0 L1[1] -> p3 (RAM/scratch L2)
    0x1240: 0x0000_0000_4020_2003,   # p1 L2[0x48] -> p2 (UART L3)
    0x3000: 0x0000_0000_4020_4003,   # p3 L2[0] -> p4 (image L3)
    0x3008: 0x0000_0000_4020_5003,   # p3 L2[1] -> p5 (arena L3)
    0x3400: 0x0000_0000_4020_6003,   # p3 L2[0x80] -> p6 (scratch L3)
}
# Leaf attribute patterns (low bits fixed, output PA OR'ed in).
RX_LEAF = 0x0040_0000_0000_0f83     # AttrIdx 0, PXN 0, UXN 1, AP[2] 1, SH 3
RO_LEAF = 0x0060_0000_0000_0f83     # AttrIdx 0, PXN 1, UXN 1, AP[2] 1, SH 3
RW_LEAF = 0x0060_0000_0000_0f03     # AttrIdx 0, PXN 1, UXN 1, AP[2] 0, SH 3
UART_LEAF = 0x0060_0000_0000_0c07   # AttrIdx 1, Device-nGnRnE, RW, XN

LEAVES = {0x2000: UART_LEAF | UART_LO}
for _n in range(4):                  # image RX pages 0x80..0x83
    LEAVES[0x4400 + _n * 8] = RX_LEAF | (IMAGE_START + _n * PAGE)
LEAVES[0x4420] = RO_LEAF | RO_START  # RO/XN
for _n in range(0x85, 0x96):         # data, BSS and stack pages 0x85..0x95
    LEAVES[0x4000 + _n * 8] = RW_LEAF | (IMAGE_START + (_n - 0x80) * PAGE)
for _n in range(7):                  # active arena pages 0..6
    LEAVES[0x5000 + _n * 8] = RW_LEAF | (ARENA_START + _n * PAGE)
EXPECTED_TABLE = tuple(sorted((*LINKS.items(), *LEAVES.items())))

MARKER = b"M2B-ACTIVATE-ONLY OK\n"

EXIT_OK, EXIT_FAIL, EXIT_ENV, EXIT_USAGE = 0, 1, 3, 4


class CheckFailure(Exception):
    """A static contract condition did not hold."""


class EnvironmentProblem(Exception):
    """The pinned toolchain or disassembler is unusable."""


def require(condition, message):
    if not condition:
        raise CheckFailure(message)


# What cargo honours instead of the `rustc` on `PATH`. The first two name an
# executable; the three wrappers choose or wrap the compiler itself.
COMPILER_SELECTOR_VARIABLES = ("RUSTC", "CARGO_BUILD_RUSTC")
COMPILER_WRAPPER_VARIABLES = ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
                              "CARGO_BUILD_RUSTC_WRAPPER")


def compiler_override_problem(environ=None):
    """Why a caller-chosen compiler leaves this audit unusable, or None.

    This check pins the compiler `PATH` resolves: it reads that one's version,
    asks it for a target libdir, and disassembles with the `llvm-objdump`
    installed beside that libdir. Cargo instead honours `RUSTC` and
    `CARGO_BUILD_RUSTC`, and a wrapper can pick or wrap the compiler on its own,
    so an image built under any of them is an image whose compiler this check
    cannot name. A non-empty value (after stripping, as in
    `scripts/rust_tools.py`) is what counts as set, and the sentence names the
    variable and its value so a caller can say what to unset.
    """
    environ = os.environ if environ is None else environ
    for name in (*COMPILER_SELECTOR_VARIABLES, *COMPILER_WRAPPER_VARIABLES):
        value = (environ.get(name) or "").strip()
        if value:
            return (f"`{name}` is set to {value!r}: this check pins the compiler "
                    "`PATH` resolves and cannot audit an image another compiler "
                    "built - unset it and run scripts/m2b_activation_build.sh")
    return None


# --- Minimal ELF64 little-endian reader -------------------------------------

class Elf:
    """Header, loader view, sections and symbols; this view is ours alone."""

    def __init__(self, data):
        self.data = data
        require(len(data) >= 64 and data[:4] == b"\x7fELF", "not an ELF file")
        require(data[4:8] == b"\x02\x01\x01\x00", "not ELF64 little-endian v1")
        (self.e_type, machine, version, self.e_entry, phoff, shoff, flags,
         ehsize, phentsize, phnum, shentsize, shnum, shstrndx
         ) = struct.unpack_from("<HHIQQQIHHHHHH", data, 16)
        require((self.e_type, machine, version, flags) == (2, 183, 1, 0),
                "not a static AArch64 ET_EXEC with zero e_flags")
        require(ehsize == 64 and phentsize == 56 and shentsize == 64,
                "unexpected ELF header entry sizes")
        require(phnum and shnum and phoff + phnum * phentsize <= len(data)
                and shoff + shnum * shentsize <= len(data),
                "truncated header tables")
        self.phdrs = [struct.unpack_from("<IIQQQQQQ", data, phoff + i * phentsize)
                      for i in range(phnum)]
        self.raw = [struct.unpack_from("<IIQQQQIIQQ", data, shoff + i * shentsize)
                    for i in range(shnum)]
        names = self.raw[shstrndx]
        require(names[1] == SHT_STRTAB, "section name table is not a strtab")
        table = data[names[4]:names[4] + names[5]]
        self.sections = []
        for section in self.raw:
            end = table.find(b"\0", section[0])
            require(end >= 0, "unterminated section name")
            self.sections.append(
                (table[section[0]:end].decode("ascii", "strict"), section[1],
                 section[2], section[3], section[4], section[5]))
        self.symbols = self._symbols()

    def _symbols(self):
        found = []
        for section in self.raw:
            if section[1] != SHT_SYMTAB:
                continue
            strings = self.raw[section[6]]
            require(strings[1] == SHT_STRTAB, "symtab strings are not a strtab")
            table = self.data[strings[4]:strings[4] + strings[5]]
            require(section[5] % 24 == 0, "symtab entry size")
            for offset in range(0, section[5], 24):
                name, info, _other, shndx, value, size = struct.unpack_from(
                    "<IBBHQQ", self.data, section[4] + offset)
                end = table.find(b"\0", name)
                require(end >= 0, "unterminated symbol name")
                found.append((table[name:end].decode("ascii", "strict"), info,
                              shndx, value, size))
        return found

    def section_index(self, name):
        matches = [i for i, s in enumerate(self.sections) if s[0] == name]
        require(len(matches) == 1, f"section {name!r} is not unique")
        return matches[0]

    def symbol_entry(self, name):
        matches = [s for s in self.symbols if s[0] == name]
        require(len(matches) == 1, f"symbol {name!r} is not unique")
        return matches[0]

    def symbol(self, name):
        entry = self.symbol_entry(name)
        return entry[3], entry[4]

    def loads(self):
        return [(p[1], p[2], p[3], p[5], p[6]) for p in self.phdrs
                if p[0] == 1]

    def read(self, address, length):
        matches = [(offset + address - vaddr) for _f, offset, vaddr, filesz, _m
                   in self.loads() if vaddr <= address and address + length <= vaddr + filesz]
        require(len(matches) == 1,
                f"0x{address:x} ({length} bytes) is not file-backed by one load")
        return self.data[matches[0]:matches[0] + length]


def bind_sections(loads, sections, file_size):
    """Bind every allocated section to exactly one PT_LOAD.

    `loads` are (flags, offset, vaddr, filesz, memsz) and `sections` are
    (name, type, flags, addr, offset, size). A file-backed section must satisfy
    the memory bound against p_memsz, the file bound against p_filesz and the
    file itself, and the offset relation

        sh_offset == p_offset + (sh_addr - p_vaddr).

    A NOBITS section must lie inside the memory range and outside the load's
    file-backed bytes, so no file content is claimed for it. Anything covered
    by zero loads, or by more than one (a split section, an overlap, an
    ambiguous view), fails. Returns {section name: load index}.
    """
    bindings = {}
    for name, sh_type, sh_flags, addr, offset, size in sections:
        if not sh_flags & SHF_ALLOC:
            continue
        candidates = []
        for index, (_flags, lo_off, lo_addr, filesz, memsz) in enumerate(loads):
            if addr < lo_addr or addr + size > lo_addr + memsz:
                continue
            if sh_type == SHT_NOBITS:
                if addr >= lo_addr + filesz:
                    candidates.append(index)
                continue
            if addr + size > lo_addr + filesz or offset + size > file_size:
                continue
            if offset != lo_off + (addr - lo_addr):
                continue
            candidates.append(index)
        require(len(candidates) == 1,
                f"section {name!r} is backed by {len(candidates)} PT_LOADs")
        bindings[name] = candidates[0]
    return bindings


def check_elf(elf):
    require(elf.e_entry == IMAGE_START, f"e_entry is 0x{elf.e_entry:x}")
    require(len(elf.phdrs) == 3, f"{len(elf.phdrs)} program headers")
    for index, phdr in enumerate(elf.phdrs):
        p_type, p_flags, p_offset, p_vaddr, p_paddr, p_filesz, p_memsz, p_align = phdr
        require(p_type == 1, f"program header {index} is not PT_LOAD")
        require((p_flags, p_offset, p_vaddr, p_filesz, p_memsz) ==
                EXPECTED_LOADS[index], f"PT_LOAD {index} is not the contract segment")
        require(p_paddr == p_vaddr, f"PT_LOAD {index} is not identity mapped")
        require(p_align == PAGE and p_offset % PAGE == p_vaddr % PAGE,
                f"PT_LOAD {index} is not 4 KiB congruent")
        require(p_offset + p_filesz <= len(elf.data),
                f"PT_LOAD {index} exceeds the file")
    loads = elf.loads()
    for i, a in enumerate(loads):
        for b in loads[i + 1:]:
            require(a[1] + a[3] <= b[1] or b[1] + b[3] <= a[1],
                    "PT_LOAD file ranges overlap")
            require(a[2] + a[4] <= b[2] or b[2] + b[4] <= a[2],
                    "PT_LOAD memory ranges overlap")

    require(elf.sections[0] == ("", 0, 0, 0, 0, 0),
            "section zero is not the null section")
    bindings = bind_sections(loads, elf.sections, len(elf.data))
    for name, expected in EXPECTED_SECTIONS.items():
        require(name in bindings, f"missing allocated section {name}")
        section = next(s for s in elf.sections if s[0] == name)
        address, size, sh_type, sh_flags = section[3], section[5], section[1], section[2]
        require((address, size, sh_type, sh_flags) == expected[:4],
                f"{name} is not the contract section")
        require(bindings[name] == expected[4],
                f"{name} is not backed by PT_LOAD {expected[4]}")
    require(sorted(bindings) == sorted(EXPECTED_SECTIONS),
            f"allocated sections are {sorted(bindings)}")
    for name, sh_type, sh_flags, _a, _o, _s in elf.sections[1:]:
        if sh_flags & SHF_ALLOC:
            continue
        require(name in ALLOWED_NON_ALLOC and sh_type == ALLOWED_NON_ALLOC[name],
                f"unexpected non-allocated section {name!r}")
    require(len(elf.sections) == 9, f"{len(elf.sections)} sections")

    declared = {s[0] for s in elf.symbols if s[1] >> 4 and s[0] not in ("", "$x", "$d")}
    require(declared <= set(REQUIRED_SYMBOLS),
            f"unexpected global symbols: {sorted(declared - set(REQUIRED_SYMBOLS))}")
    for name, (value, size, section_name) in REQUIRED_SYMBOLS.items():
        entry = elf.symbol_entry(name)
        require(entry[1] >> 4, f"{name} is not global")
        require(entry[2] == elf.section_index(section_name),
                f"{name} is not in {section_name}")
        if value is not None:
            require(entry[3] == value, f"{name} = 0x{entry[3]:x}")
        if size is not None:
            require(entry[4] == size, f"{name} size 0x{entry[4]:x}")
    for name in FUNCTIONS:
        value, size = elf.symbol(name)
        require(size > 0 and IMAGE_START <= value < IMAGE_START + 0x4000
                and value % 4 == 0,
                f"{name} is not a sized, aligned RX function")
    require(not [s for s in elf.symbols if s[2] == 0 and s[0]],
            "undefined symbols")


def check_content(elf):
    # Entry bytes: MSR DAIFSet, #0xf (0xd503_4fdf); ISB (0xd503_3fdf).
    require(elf.read(IMAGE_START, 8) == bytes.fromhex("df4f03d5df3f03d5"),
            "entry does not start with MSR DAIFSet, ISB")

    # Vector table: sixteen slots 0x80 apart, each one B to the park and zero.
    park = elf.symbol("__m2b_park")[0]
    vectors = elf.read(VECTORS, 0x800)
    for slot in range(16):
        base = slot * 0x80
        instruction = struct.unpack_from("<I", vectors, base)[0]
        delta = instruction & 0x03FF_FFFF
        if delta & 0x0200_0000:
            delta -= 0x0400_0000
        require(instruction & 0xFC00_0000 == 0x1400_0000
                and VECTORS + base + delta * 4 == park
                and vectors[base + 4:base + 0x80] == bytes(0x7C),
                f"vector slot {slot} is not one B to the park plus zeros")

    require(elf.read(MARKER_ADDR, 21) == MARKER, "marker bytes changed")
    require(struct.unpack("<Q", elf.read(DATA_START, 8))[0] == DATA_WORD,
            "RW data word changed")

    words = struct.unpack("<40Q", elf.read(RO_START, 320))
    require(words == EXPECTED_DESCRIPTOR,
            "decoded descriptor words differ from the contract")

    raw = elf.read(TABLE_ADDR, 36 * 16)
    entries = []
    for index in range(36):
        offset, reserved, value = struct.unpack_from("<IIQ", raw, index * 16)
        require(reserved == 0 and offset % 8 == 0 and offset < 0x6000,
                f"table entry {index} is malformed")
        entries.append((offset, value))
    require(tuple(entries) == EXPECTED_TABLE,
            "decoded table entries differ from the contract")


# --- Disassembly audit ------------------------------------------------------

LITERAL = re.compile(r"^ldr\s+(x\d+),\s+(0x[0-9a-f]+)$")
# The disassembler separates the byte field from the mnemonic with a tab.
LINE = re.compile(r"^\s*([0-9a-f]+):([^\t]*)\t(.*)$")

def pinned_objdump():
    try:
        version = subprocess.run(["rustc", "--version"], capture_output=True,
                                 text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError) as error:
        raise EnvironmentProblem(f"cannot run rustc: {error}")
    if not version.startswith("rustc 1.100.1 "):
        raise EnvironmentProblem(f"rustc is not pinned 1.100.1: {version.strip()}")
    try:
        libdir = subprocess.run(["rustc", "--print", "target-libdir"],
                                capture_output=True, text=True,
                                check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError) as error:
        raise EnvironmentProblem(f"cannot locate target-libdir: {error}")
    tool = os.path.join(os.path.dirname(libdir), "bin", "llvm-objdump")
    if not os.access(tool, os.X_OK):
        raise EnvironmentProblem(f"no executable {tool}")
    banner = subprocess.run([tool, "--version"], capture_output=True,
                            text=True, check=True).stdout
    if "LLVM version 23.1.5-rust-1.100.1" not in banner:
        raise EnvironmentProblem(
            f"disassembler is not the pinned LLVM: {banner.splitlines()[:2]}")
    return tool


def disassemble(tool, elf, path):
    """Instructions as (address, body), each bound to the loader's own bytes."""
    try:
        dump = subprocess.run([tool, "-d", path], capture_output=True,
                              text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError) as error:
        raise EnvironmentProblem(f"cannot disassemble: {error}")
    instructions = []
    for line in dump.splitlines():
        match = LINE.match(line)
        if not match:
            continue
        address = int(match.group(1), 16)
        token = match.group(2).strip()
        body = match.group(3).split("//")[0]
        body = " ".join(re.sub(r"\s*<[^>]*>", "", body).split()).lower()
        # Instruction lines print one 32-bit word value; data lines print the
        # bytes in file order. Both are compared to the loader's own bytes.
        if " " in token:
            raw = bytes.fromhex(token.replace(" ", ""))
            require(elf.read(address, len(raw)) == raw,
                    f"disassembler bytes at 0x{address:x} are not the loader's")
        else:
            require(len(token) == 8 and address % 4 == 0,
                    f"non-4-byte instruction line at 0x{address:x}")
            require(struct.unpack("<I", elf.read(address, 4))[0] == int(token, 16),
                    f"disassembler bytes at 0x{address:x} are not the loader's")
        instructions.append((address, body))
    require(instructions, "empty disassembly")
    return instructions


def audit_disassembly(elf, path):
    instructions = disassemble(pinned_objdump(), elf, path)
    by_address = dict(instructions)
    require(len(by_address) == len(instructions), "duplicate instruction addresses")
    require(all(IMAGE_START <= a < IMAGE_START + 0x4000 for a, _ in instructions),
            "disassembly leaves the RX file bytes")

    start, start_size = elf.symbol("_start")
    park = elf.symbol("__m2b_park")[0]
    entry = [(a, b) for a, b in instructions if start <= a < start + start_size]

    def expect(address, *bodies):
        for offset, body in enumerate(bodies):
            pc = address + 4 * offset
            require(by_address.get(pc) == body, f"expected {body} at 0x{pc:x}")

    def literal(address, register, value):
        match = LITERAL.fullmatch(by_address.get(address, ""))
        require(match is not None and match.group(1) == register,
                f"expected a literal load into {register} at 0x{address:x}")
        require(elf.read(int(match.group(2), 16), 8) == struct.pack("<Q", value),
                f"wrong literal at 0x{address:x}: expected 0x{value:x}")

    def one(mnemonic):
        found = [a for a, b in entry if b == mnemonic or b.startswith(mnemonic + " ")]
        require(len(found) == 1, f"expected one {mnemonic} in _start; got {len(found)}")
        return found[0]

    expect(start, "msr daifset, #0xf", "isb")
    ic = one("ic")
    expect(ic - 4, "dsb sy", "ic iallu", "dsb sy", "isb",
           "mov x0, #0xff", "msr mair_el1, x0")
    literal(ic + 20, "x0", TCR_VALUE)
    expect(ic + 24, "msr tcr_el1, x0", "mov x0, #0x40200000",
           "msr ttbr0_el1, x0", "msr ttbr1_el1, xzr", "isb")
    tlbi = one("tlbi")
    require(ic + 40 < tlbi, "TLBI does not follow the translation register writes")
    expect(tlbi - 4, "dsb sy", "tlbi vmalle1", "dsb sy", "isb")
    literal(tlbi + 12, "x0", SCTLR_VALUE)
    expect(tlbi + 16, "msr sctlr_el1, x0", "isb")
    sctlr_writes = [a for a, b in instructions if b.startswith("msr sctlr_el1,")]
    require(sctlr_writes == [tlbi + 16], "expected exactly one SCTLR_EL1 write")

    hvc = one("hvc")
    require(hvc > tlbi + 16, "HVC does not follow the SCTLR_EL1 write")
    expect(hvc - 20, "mov x1, #0x0", "mov x2, #0x0", "mov x3, #0x0", "dsb sy")
    literal(hvc - 4, "x0", SYSTEM_OFF)
    expect(hvc, "hvc #0", f"b 0x{park:x}")
    expect(park, "wfe", f"b 0x{park:x}")

def main(argv):
    if len(argv) != 2:
        print("usage: m2b_activation_static.py <linked-elf>", file=sys.stderr)
        return EXIT_USAGE
    path = argv[1]
    try:
        override = compiler_override_problem()
        if override is not None:
            raise EnvironmentProblem(override)
        if not os.path.isfile(path):
            raise EnvironmentProblem(f"no such file: {path}")
        with open(path, "rb") as handle:
            data = handle.read()
        elf = Elf(data)
        check_elf(elf)
        check_content(elf)
        audit_disassembly(elf, path)
    except CheckFailure as failure:
        print(f"m2b-activation-static: FAIL: {failure}", file=sys.stderr)
        return EXIT_FAIL
    except EnvironmentProblem as problem:
        print(f"m2b-activation-static: environment problem: {problem}", file=sys.stderr)
        return EXIT_ENV
    except (struct.error, IndexError, UnicodeDecodeError) as error:
        print(f"m2b-activation-static: FAIL: malformed ELF: {error}", file=sys.stderr)
        return EXIT_FAIL
    digest = hashlib.sha256(data).hexdigest()
    print(f"m2b-activation-static: OK ({len(data)} bytes, sha256={digest})")
    return EXIT_OK


if __name__ == "__main__":
    sys.exit(main(sys.argv))
