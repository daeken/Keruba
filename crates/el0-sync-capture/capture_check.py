#!/usr/bin/env python3
"""Static audit of the M3 lower-AArch64 synchronous capture fragment.

`docs/m3-el0-sync-capture.md` is the normative text; this script is the gate.

    python3 capture_check.py --build
    python3 capture_check.py --object OBJ
    python3 capture_check.py --mutations

`--build` and `--mutations` assemble the fragment with the pinned toolchain in a
scratch directory; `--object` audits an object that already exists. The audit
reads the assembled instructions, sections, symbols and relocations - not the
source - so a fragment can only pass by having the bytes the document
describes, and `--mutations` rebuilds deliberately broken sources to show every
check is load-bearing.

Nothing here runs the object: it is not bootable, and no VM, loader, vector
table or guest is involved. No proof is claimed and the inventory row stays
`specified_unverified`.
"""

import argparse
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile

TARGET = "aarch64-unknown-none-softfloat"
ENTRY = "KerubaEl0SyncCapture"
PARK = "KerubaEl0SyncCapturePark"
CONTINUATION = "KerubaEl0SyncContinuation"

# The pinned frame layout: GPR `i` at `8*i` for i in 0..=30 (x0..x30 ->
# 0x00..0xf0), then SP_EL0, ELR_EL1, SPSR_EL1, ESR_EL1, FAR_EL1.
FRAME_BYTES = 0x120
GPR_SLOTS = {8 * reg: reg for reg in range(31)}
SPECIALS = [("SP_EL0", 0xF8), ("ELR_EL1", 0x100), ("SPSR_EL1", 0x108),
            ("ESR_EL1", 0x110), ("FAR_EL1", 0x118)]

# The exact section table, in order and ignoring SHT_NULL: name, type and every
# flag. `.text` holds the fragment, `.rela.text` holds its one external edge's
# relocation, `.comment` holds the assembler's identity string, `.note.GNU-stack`
# is the empty marker rustc emits, and the two string and symbol tables are
# ordinary. Sizes are pinned where they carry the contract (below); the rest are
# inert, but a change to any of them means a different toolchain or a source
# change that this gate should not pass silently.
EXPECTED_SECTIONS = [
    (".strtab", "SHT_STRTAB", ()),
    (".text", "SHT_PROGBITS", ("SHF_ALLOC", "SHF_EXECINSTR")),
    (".rela.text", "SHT_RELA", ("SHF_INFO_LINK",)),
    (".comment", "SHT_PROGBITS", ("SHF_MERGE", "SHF_STRINGS")),
    (".note.GNU-stack", "SHT_PROGBITS", ()),
    (".symtab", "SHT_SYMTAB", ()),
]

# Every relocation, by the instruction offset it patches and the instruction
# that must be there: the two halves that build the park address in `x1`, and the
# one external edge. A relocation anywhere else, of another type, or on another
# instruction is a fragment this gate does not describe.
EXPECTED_RELOCATIONS = [
    (0x70, "adrp", "R_AARCH64_ADR_PREL_PG_HI21", ".text"),
    (0x74, "add", "R_AARCH64_ADD_ABS_LO12_NC", ".text"),
    (0x7C, "b", "R_AARCH64_JUMP26", CONTINUATION),
]

# Instructions this fragment must never contain: calls, returns, exception
# returns, exception entries, system-register writes, atomics and - through the
# `ld` prefix - every load form, so a fragment that reads the frame it just
# wrote is rejected.
FORBIDDEN = {"ret", "eret", "eretaa", "eretab", "bl", "blr", "br", "braa",
             "brab", "svc", "hvc", "smc", "brk", "msr", "sys", "sysl"}
FORBIDDEN_PREFIX = ("ld", "stlxr", "stxr", "cas", "swp")

# Mnemonic and operands are tab-separated; an instruction with no operands
# (`ret`) has only the first tab, so the operand group is optional.
INSN = re.compile(r"^\s*([0-9a-f]+):\s+([0-9a-f]{8})\s+\t(\S+)(?:\t(.*?))?\s*$")


def environment_problem(message):
    """Report an unusable environment as exit 3 and stop.

    `check.sh` and the smokes give an unusable toolchain this code, so a broken
    environment is never reported as a fragment that failed its contract.
    """
    print("capture_check: %s" % message, file=sys.stderr)
    raise SystemExit(3)


def require_tools(readobj, objdump, objcopy):
    """Refuse before any audit if a pinned tool is not runnable where it was found.

    `scripts/rust_tools.llvm_tool` returns the path it resolved without touching
    it, so a toolchain that lost its tools must be caught here rather than
    surfacing as a traceback in the middle of an audit.
    """
    for name, path in (("llvm-readobj", readobj), ("llvm-objdump", objdump),
                       ("llvm-objcopy", objcopy)):
        if not os.access(path, os.X_OK):
            environment_problem("cannot execute %s at %r" % (name, path))


def run(argv, cwd=None, env=None):
    try:
        return subprocess.run(argv, capture_output=True, text=True, cwd=cwd, env=env)
    except OSError as error:
        environment_problem("cannot run %s: %s" % (" ".join(argv), error))


def must_run(argv, cwd=None, env=None):
    proc = run(argv, cwd=cwd, env=env)
    if proc.returncode != 0:
        last = (proc.stderr or proc.stdout).strip().splitlines()[-1:]
        raise SystemExit("cannot run %s: exit %d: %s"
                         % (" ".join(argv), proc.returncode, last[0] if last else ""))
    return proc.stdout


def elf_facts(elf, readobj):
    """Read headers, sections, symbols and relocations as JSON."""
    text = must_run([readobj, "--elf-output-style=JSON", "--file-headers", "--sections",
                     "--symbols", "--relocations", elf])
    records = json.loads(text)
    if len(records) != 1:
        raise SystemExit("expected one ELF in %s, found %d" % (elf, len(records)))
    record = records[0]
    sections = [entry["Section"] for entry in record["Sections"]]
    groups = [{"section": sections[group["SectionIndex"]]["Name"]["Name"],
               "relocs": [reloc["Relocation"] for reloc in group["Relocs"]]}
              for group in record.get("Relocations", [])]
    return {
        "header": record["ElfHeader"],
        "sections": sections,
        "symbols": [entry["Symbol"] for entry in record["Symbols"]],
        "relocation_groups": groups,
    }


def instructions_of(elf, objdump):
    out = []
    for line in must_run([objdump, "-dr", elf]).splitlines():
        match = INSN.match(line)
        if match:
            out.append({"offset": int(match.group(1), 16), "word": match.group(2),
                        "mnemonic": match.group(3),
                        "operands": (match.group(4) or "").replace("\t", " ").strip()})
    return out


def symbol_at(symbols, index):
    """The symbol table entry at `index`, or None if the index is out of range."""
    return symbols[index] if isinstance(index, int) and 0 <= index < len(symbols) else None


def elf_sections(data):
    """Section headers of a 64-bit little-endian ELF file, headers included."""
    if data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
        raise SystemExit("capture_check: not a 64-bit little-endian ELF object")
    shoff = struct.unpack_from("<Q", data, 0x28)[0]
    shentsize = struct.unpack_from("<H", data, 0x3A)[0]
    shnum = struct.unpack_from("<H", data, 0x3C)[0]
    shstrndx = struct.unpack_from("<H", data, 0x3E)[0]
    sections = []
    for index in range(shnum):
        base = shoff + index * shentsize
        sections.append({
            "header": base,
            "name_offset": struct.unpack_from("<I", data, base)[0],
            "offset": struct.unpack_from("<Q", data, base + 0x18)[0],
            "size": struct.unpack_from("<Q", data, base + 0x20)[0],
            "link": struct.unpack_from("<I", data, base + 0x28)[0],
            "entsize": struct.unpack_from("<Q", data, base + 0x38)[0],
        })
    names = sections[shstrndx]["offset"]
    for section in sections:
        end = data.index(b"\0", names + section["name_offset"])
        section["name"] = data[names + section["name_offset"]:end].decode()
    return sections


def patched_object(source, target, edits, description):
    """Write `source` to `target` with `edits` applied, and prove only they moved.

    `edits` are `(offset, bytes, field)`. Every probe has to show its own patch
    landed: a patcher that silently writes nothing would otherwise report a
    working object as an unexplained pass.
    """
    original = open(source, "rb").read()
    patched = bytearray(original)
    allowed = set()
    for offset, payload, _ in edits:
        patched[offset:offset + len(payload)] = payload
        allowed.update(range(offset, offset + len(payload)))
    if bytes(patched) == original:
        raise SystemExit("capture_check: %s changed no byte" % description)
    with open(target, "wb") as handle:
        handle.write(bytes(patched))
    written = open(target, "rb").read()
    if written != bytes(patched):
        raise SystemExit("capture_check: %s did not write what it computed" % description)
    moved = [index for index in range(len(original)) if original[index] != written[index]]
    stray = [index for index in moved if index not in allowed]
    if stray:
        raise SystemExit("capture_check: %s changed bytes outside its fields: %r"
                         % (description, stray[:8]))
    for offset, payload, field in edits:
        if written[offset:offset + len(payload)] != payload:
            raise SystemExit("capture_check: %s did not land in %s" % (description, field))
    return moved


def object_probes(source, scratch, objcopy):
    """Copies of the built object that break a property no source can break."""
    data = open(source, "rb").read()
    layout = elf_sections(data)
    sections = {section["name"]: section for section in layout}
    wanted = ("", ".strtab", ".text", ".rela.text", ".comment", ".note.GNU-stack",
              ".symtab")
    if sorted(sections) != sorted(wanted):
        raise SystemExit("capture_check: the object has sections %r, not %r"
                         % (sorted(sections), sorted(wanted)))
    probes = []

    note = sections[".note.GNU-stack"]
    if note["size"] != 0:
        raise SystemExit("capture_check: the built .note.GNU-stack is %d bytes, not empty"
                         % note["size"])
    path = os.path.join(scratch, "probe-note-size.o")
    patched_object(source, path,
                   [(note["header"] + 0x20, struct.pack("<Q", 4), ".note.GNU-stack sh_size")],
                   "the empty note section probe")
    probes.append(("four bytes in the empty note section", path,
                   ".note.GNU-stack is 4 bytes, not 0"))

    symtab = sections[".symtab"]
    strings = layout[symtab["link"]]["offset"]
    continuation = None
    entries = symtab["size"] // symtab["entsize"]
    for index in range(entries):
        base = symtab["offset"] + index * symtab["entsize"]
        name_offset = struct.unpack_from("<I", data, base)[0]
        end = data.index(b"\0", strings + name_offset)
        name = data[strings + name_offset:end].decode()
        section = struct.unpack_from("<H", data, base + 6)[0]
        if name == CONTINUATION and section == 0:
            continuation = (base, index)
    if continuation is None:
        raise SystemExit("capture_check: %s is not undefined in the built object"
                         % CONTINUATION)
    where, index = continuation

    path = os.path.join(scratch, "probe-defined-continuation.o")
    text_index = [section["name"] for section in layout].index(".text")
    patched_object(source, path,
                   [(where + 6, struct.pack("<H", text_index), "st_shndx"),
                    (where + 8, struct.pack("<Q", 0x40), "st_value")],
                   "the defined continuation probe")
    probes.append(("the continuation defined inside .text", path,
                   "not the undefined %s" % CONTINUATION))

    path = os.path.join(scratch, "probe-local-continuation.o")
    patched_object(source, path,
                   [(where + 4, struct.pack("<B", 0), "st_info")],
                   "the local continuation probe")
    probes.append(("the continuation made a local symbol", path,
                   "resolves to a Local symbol"))

    # The one that needs the symbol index rather than the printed name: a second
    # symbol with the continuation's name, defined inside .text, with the branch
    # retargeted at it. The duplicate is local, so it adds no global symbol and
    # the undefined continuation is still there by name: with the index
    # resolution removed this object passes every other check.
    alias = os.path.join(scratch, "probe-alias.o")
    must_run([objcopy, "--add-symbol=%s=.text:0x40,local" % CONTINUATION, source, alias])
    aliased = open(alias, "rb").read()
    alias_layout = elf_sections(aliased)
    alias_symtab = {section["name"]: section for section in alias_layout}[".symtab"]
    alias_strings = alias_layout[alias_symtab["link"]]["offset"]
    text_index = [section["name"] for section in alias_layout].index(".text")
    alias_index = None
    for index in range(alias_symtab["size"] // alias_symtab["entsize"]):
        base = alias_symtab["offset"] + index * alias_symtab["entsize"]
        name_offset = struct.unpack_from("<I", aliased, base)[0]
        end = aliased.index(b"\0", alias_strings + name_offset)
        name = aliased[alias_strings + name_offset:end].decode()
        section = struct.unpack_from("<H", aliased, base + 6)[0]
        if name == CONTINUATION and section == text_index:
            alias_index = index
    if alias_index is None:
        raise SystemExit("capture_check: the alias probe did not gain a defined %s"
                         % CONTINUATION)
    rela = {section["name"]: section for section in alias_layout}[".rela.text"]
    edit = None
    for index in range(rela["size"] // 24):
        base = rela["offset"] + index * 24
        if struct.unpack_from("<Q", aliased, base)[0] == 0x7c:
            info = struct.unpack_from("<Q", aliased, base + 8)[0]
            edit = (base + 8, struct.pack("<Q", (alias_index << 32) | (info & 0xFFFFFFFF)),
                    "the JUMP26 r_info")
    if edit is None:
        raise SystemExit("capture_check: the alias probe has no relocation at 0x7c")
    path = os.path.join(scratch, "probe-retargeted.o")
    patched_object(alias, path, [edit], "the retargeted branch probe")
    probes.append(("the branch retargeted at a defined duplicate name", path,
                   "resolves to a Local symbol"))
    return probes


def registers(operands):
    return re.findall(r"\bx(\d+)\b", operands)


def frame_offset(operands):
    match = re.search(r"\[sp(?:, #(0x[0-9a-f]+|\d+))?\]", operands)
    if not match:
        return None
    return int(match.group(1), 0) if match.group(1) else 0


def expected_sequence():
    """The exact instruction sequence §2 of the document specifies.

    Each entry is `(mnemonic, operands, registers)`. `operands` is the text
    `llvm-objdump` must print, or `None` where the instruction carries a
    relocation and the pre-link rendering is a placeholder; `registers` is then
    the exact list of GPRs the operands must mention, so a relocation cannot
    pin an instruction that builds the park address somewhere else.
    """
    sequence = [("sub", "sp, sp, #0x120", None)]
    for pair in range(15):
        low = 2 * pair
        sequence.append(("stp", "x%d, x%d, [sp%s]"
                         % (low, low + 1, "" if low == 0 else ", #0x%x" % (8 * low)),
                         None))
    sequence.append(("str", "x30, [sp, #0xf0]", None))
    for sysreg, slot in SPECIALS:
        sequence.append(("mrs", "x0, %s" % sysreg, None))
        sequence.append(("str", "x0, [sp, #0x%x]" % slot, None))
    sequence.append(("mov", "x0, sp", None))
    sequence += [("adrp", None, ["1"]), ("add", None, ["1", "1"]),
                 ("mov", "x30, x1", None), ("b", None, None), ("b", None, None)]
    return sequence


def audit(elf, readobj, objdump):
    """Return a list of problems; empty means the object is the documented fragment."""
    problems = []
    facts = elf_facts(elf, readobj)
    header, sections, symbols = facts["header"], facts["sections"], facts["symbols"]
    groups = facts["relocation_groups"]
    relocations = [reloc for group in groups for reloc in group["relocs"]]
    instructions = instructions_of(elf, objdump)

    if header["Type"] != "Relocatable (0x1)":
        problems.append("the object is %s, not ET_REL" % header["Type"])
    if header["Machine"]["Name"] != "EM_AARCH64":
        problems.append("the object is %s, not EM_AARCH64" % header["Machine"]["Name"])
    if int(header["ProgramHeaderCount"]) != 0:
        problems.append("the object carries %s program headers, so it is a loadable file"
                        % header["ProgramHeaderCount"])
    if header["Entry"] != 0:
        problems.append("the object names entry 0x%x" % header["Entry"])

    expected = expected_sequence()
    table = [(section["Name"]["Name"], section["Type"]["Name"],
              tuple(flag["Name"] for flag in section["Flags"]["Flags"]))
             for section in sections if section["Type"]["Name"] != "SHT_NULL"]
    if table != EXPECTED_SECTIONS:
        problems.append("the section table is %r, not the documented six sections %r"
                        % (table, EXPECTED_SECTIONS))
    allocated = [name for name, _, flags in table if "SHF_ALLOC" in flags]
    if allocated != [".text"]:
        problems.append("allocated sections are %r, not exactly ['.text']" % (allocated,))
    sizes = {".text": 4 * len(expected),
             ".rela.text": 24 * len(EXPECTED_RELOCATIONS),
             ".note.GNU-stack": 0}
    for section in sections:
        name = section["Name"]["Name"]
        if name in sizes and section["Size"] != sizes[name]:
            problems.append("%s is %d bytes, not %d"
                            % (name, section["Size"], sizes[name]))

    defined = {s["Name"]["Name"]: s for s in symbols
               if s["Section"]["Name"] != "Undefined"}
    undefined = [s["Name"]["Name"] for s in symbols
                 if s["Section"]["Name"] == "Undefined" and s["Name"]["Name"]]
    if undefined != [CONTINUATION]:
        problems.append("undefined symbols are %r, not exactly ['%s']"
                        % (undefined, CONTINUATION))

    # Symbols are matched by name, so a duplicate name could shadow the entry or
    # the park with a later table entry; the assembler never emits one.
    names = [s["Name"]["Name"] for s in symbols
             if s["Name"]["Name"] and s["Section"]["Name"] != "Undefined"]
    duplicates = sorted({name for name in names if names.count(name) > 1})
    if duplicates:
        problems.append("defined symbol names are not unique: %r" % (duplicates,))

    entry = defined.get(ENTRY)
    if entry is None:
        problems.append("%s is not defined here" % ENTRY)
    else:
        if (entry["Binding"]["Name"], entry["Type"]["Name"]) != ("Global", "Function"):
            problems.append("%s is %s/%s, not a global function"
                            % (ENTRY, entry["Binding"]["Name"], entry["Type"]["Name"]))
        # The name has to point at the fragment's own bytes, not merely at a
        # value that happens to be 0 in some other section.
        if entry["Section"]["Name"] != ".text":
            problems.append("%s is defined in %s, not in .text"
                            % (ENTRY, entry["Section"]["Name"]))
        if entry["Value"] != 0:
            problems.append("%s starts at 0x%x, not at the start of .text"
                            % (ENTRY, entry["Value"]))
        if entry["Size"] != 4 * (len(expected) - 1):
            problems.append("%s is %d bytes, not %d"
                            % (ENTRY, entry["Size"], 4 * (len(expected) - 1)))
    park = defined.get(PARK)
    if park is None:
        problems.append("%s is not defined here" % PARK)
    else:
        if park["Binding"]["Name"] != "Local":
            problems.append("%s is %s, not local" % (PARK, park["Binding"]["Name"]))
        if park["Section"]["Name"] != ".text":
            problems.append("%s is defined in %s, not in .text"
                            % (PARK, park["Section"]["Name"]))
        if park["Value"] != 4 * (len(expected) - 1):
            problems.append("%s sits at 0x%x, not at the park word 0x%x"
                            % (PARK, park["Value"], 4 * (len(expected) - 1)))
        if park["Size"] != 4:
            problems.append("%s is %d bytes, not one instruction" % (PARK, park["Size"]))

    # Every relocation, bound to the instruction it patches and to what it
    # points at: the two park halves may not move off the `adrp`/`add` pair, and
    # the branch may not move off its own word.
    if [group["section"] for group in groups] != [".rela.text"]:
        problems.append("relocation sections are %r, not exactly ['.rela.text']"
                        % ([group["section"] for group in groups],))
    observed = sorted((r["Offset"], r["Type"]["Name"], r["Symbol"]["Name"])
                      for r in relocations)
    wanted = sorted((offset, kind, symbol)
                    for offset, _, kind, symbol in EXPECTED_RELOCATIONS)
    if observed != wanted:
        problems.append("relocations are %r, not exactly %r" % (observed, wanted))
    by_offset = {insn["offset"]: insn for insn in instructions}
    for offset, mnemonic, kind, symbol in EXPECTED_RELOCATIONS:
        here = [r for r in relocations if r["Offset"] == offset]
        if not here:
            problems.append("no relocation at 0x%x, where the %s belongs" % (offset, kind))
            continue
        insn = by_offset.get(offset)
        if insn is None:
            problems.append("no instruction at 0x%x, where a %s relocation points"
                            % (offset, kind))
        elif insn["mnemonic"] != mnemonic:
            problems.append("the %s relocation at 0x%x patches '%s', not '%s'"
                            % (kind, offset, insn["mnemonic"], mnemonic))
        if kind == "R_AARCH64_JUMP26":
            if here[0]["Addend"] != 0:
                problems.append("the %s relocation at 0x%x has addend 0x%x, not 0"
                                % (kind, offset, here[0]["Addend"]))
        elif park is not None and here[0]["Addend"] != park["Value"]:
            problems.append("the %s relocation at 0x%x points at 0x%x, not at the park's 0x%x"
                            % (kind, offset, here[0]["Addend"], park["Value"]))
        # The relocation prints its target's name and also indexes the symbol
        # table. The index is what a linker uses, so the entry it resolves to has
        # to be the one this check describes: matching names only would let a
        # hand-built object carry a defined local symbol with the continuation's
        # name and retarget the branch at it, so the branch would resolve inside
        # .text while every name still matched.
        target = symbol_at(symbols, here[0]["Symbol"]["Value"])
        if target is None:
            problems.append("the %s relocation at 0x%x names symbol index %s, which is not "
                            "in the table" % (kind, offset, here[0]["Symbol"]["Value"]))
        elif kind == "R_AARCH64_JUMP26" and target["Binding"]["Name"] != "Global":
            # An undefined symbol another object can satisfy has to be global; a
            # local one fails closed at link, but it fails, so it is not this
            # fragment either.
            problems.append("the %s relocation at 0x%x resolves to a %s symbol; the "
                            "continuation is global"
                            % (kind, offset, target["Binding"]["Name"]))
        elif kind == "R_AARCH64_JUMP26":
            if (target["Section"]["Name"], target["Name"]["Name"]) != ("Undefined", CONTINUATION):
                problems.append("the %s relocation at 0x%x resolves to index %s, %r in %s, "
                                "not the undefined %s"
                                % (kind, offset, here[0]["Symbol"]["Value"],
                                   target["Name"]["Name"], target["Section"]["Name"],
                                   CONTINUATION))
        # Defensive: no object the assembler or llvm-objcopy can produce
        # reaches this branch (a retyped section symbol prints as `<null>` and
        # is caught by the relocation triple; a second defined `.text` symbol
        # trips the unique-name check). Kept for hand-built objects.
        elif (target["Type"]["Name"], target["Name"]["Name"],
              target["Section"]["Name"]) != ("Section", ".text", ".text"):
            problems.append("the %s relocation at 0x%x resolves to index %s, %r/%s in %s, "
                            "not the .text section symbol"
                            % (kind, offset, here[0]["Symbol"]["Value"],
                               target["Name"]["Name"], target["Type"]["Name"],
                               target["Section"]["Name"]))
    branches = [r for r in relocations if r["Type"]["Name"] == "R_AARCH64_JUMP26"]
    # Exactly one exported symbol, and it is the entry: an alias defined at any
    # offset would otherwise let something else claim to be part of this
    # fragment without an instruction to match.
    extra_globals = [s["Name"]["Name"] for s in symbols
                     if s["Binding"]["Name"] == "Global" and s["Name"]["Name"]
                     and s["Section"]["Name"] != "Undefined"]
    if extra_globals != [ENTRY]:
        problems.append("defined global symbols are %r, not exactly ['%s']"
                        % (extra_globals, ENTRY))
    other_functions = [s["Name"]["Name"] for s in symbols
                       if s["Type"]["Name"] == "Function"
                       and s["Name"]["Name"] not in (ENTRY, PARK)]
    if other_functions:
        problems.append("function symbols other than the entry and the park: %r"
                        % (other_functions,))

    if len(instructions) != len(expected):
        problems.append("the fragment is %d instructions, not %d"
                        % (len(instructions), len(expected)))
    for index, (mnemonic, operands, pinned) in enumerate(expected):
        if index >= len(instructions):
            break
        actual = instructions[index]
        if actual["mnemonic"] != mnemonic:
            problems.append("instruction %d is '%s %s', expected '%s'"
                            % (index, actual["mnemonic"], actual["operands"], mnemonic))
            continue
        if operands is not None and actual["operands"] != operands:
            problems.append("instruction %d is '%s %s', expected '%s %s'"
                            % (index, mnemonic, actual["operands"], mnemonic, operands))
            continue
        if pinned is not None and registers(actual["operands"]) != pinned:
            problems.append("instruction %d is '%s %s', which uses registers %r, not %r"
                            % (index, mnemonic, actual["operands"],
                               registers(actual["operands"]), pinned))

    for index, insn in enumerate(instructions):
        mnemonic = insn["mnemonic"]
        if mnemonic in FORBIDDEN or mnemonic.startswith(FORBIDDEN_PREFIX):
            problems.append("instruction %d is '%s %s', which this fragment must not contain"
                            % (index, mnemonic, insn["operands"]))
        if re.search(r"(?:^|[\s,])([qvds][0-9]+)\b", insn["operands"]):
            problems.append("instruction %d touches a SIMD/FP register: '%s %s'"
                            % (index, mnemonic, insn["operands"]))

    sp_writes = [index for index, insn in enumerate(instructions)
                 if insn["mnemonic"] in ("sub", "add", "mov")
                 and insn["operands"].split(",")[0].strip() == "sp"]
    if sp_writes != [0]:
        problems.append("instructions writing sp are %r, not exactly [0]" % (sp_writes,))

    stored = {}
    for index, insn in enumerate(instructions):
        if insn["mnemonic"] not in ("stp", "str"):
            continue
        offset = frame_offset(insn["operands"])
        if offset is None:
            continue
        for position, reg in enumerate(registers(insn["operands"].split("[")[0])):
            stored.setdefault(offset + 8 * position, []).append((index, int(reg)))
    for offset, who in sorted(stored.items()):
        if len(who) != 1:
            problems.append("frame offset 0x%x is written %d times" % (offset, len(who)))
        elif offset in GPR_SLOTS and who[0][1] != GPR_SLOTS[offset]:
            problems.append("slot 0x%x holds x%d, not x%d"
                            % (offset, who[0][1], GPR_SLOTS[offset]))
    for reg in range(31):
        if 8 * reg not in stored:
            problems.append("x%d's slot 0x%x is never written" % (reg, 8 * reg))
    for sysreg, slot in SPECIALS:
        if slot not in stored:
            problems.append("%s's slot 0x%x is never written" % (sysreg, slot))
    for offset in stored:
        if offset not in GPR_SLOTS and offset not in {s for _, s in SPECIALS}:
            problems.append("a store writes frame offset 0x%x, outside the layout" % offset)

    # Capture before clobber: no register is written before its own slot.
    for index, insn in enumerate(instructions):
        if insn["mnemonic"] in ("stp", "str", "b", "adrp"):
            continue
        if insn["mnemonic"] == "add" and "[sp" in insn["operands"]:
            continue
        destination = registers(insn["operands"].split(",")[0])
        if not destination:
            continue
        reg = int(destination[0])
        who = stored.get(8 * reg)
        if who and index < who[0][0]:
            problems.append("x%d is written at instruction %d, before its slot 0x%x is stored "
                            "at %d" % (reg, index, 8 * reg, who[0][0]))

    # The live LR is replaced with the park before the tail branch.
    lr_writes = [index for index, insn in enumerate(instructions)
                 if insn["mnemonic"] not in ("stp", "str")
                 and registers(insn["operands"].split(",")[0] or "") == ["30"]]
    branch_positions = [index for index, insn in enumerate(instructions)
                        if insn["mnemonic"] == "b"]
    if not lr_writes:
        problems.append("x30 is never reassigned, so the interrupted LR is live at the branch")
    elif branch_positions and min(lr_writes) > min(branch_positions):
        problems.append("x30 is reassigned only after the tail branch")

    if branches:
        offset = branches[0]["Offset"]
        tail = [index for index, insn in enumerate(instructions)
                if insn["mnemonic"] == "b" and insn["offset"] == offset]
        if not tail:
            problems.append("no 'b' instruction at the R_AARCH64_JUMP26 offset 0x%x" % offset)
        elif tail[0] + 1 >= len(instructions):
            problems.append("the continuation branch is the last instruction: no park follows")
        else:
            following = instructions[tail[0] + 1]
            if following["mnemonic"] != "b":
                problems.append("the instruction after the continuation branch is '%s', not a park"
                                % following["mnemonic"])
            elif not re.search(r"<" + re.escape(PARK) + r">$", following["operands"]):
                problems.append("the park is '%s %s', not a branch to %s"
                                % (following["mnemonic"], following["operands"], PARK))
            elif tail[0] + 2 != len(instructions):
                problems.append("instructions follow the park")
    if len(branch_positions) != 2:
        problems.append("expected exactly two branches, found %d" % len(branch_positions))
    if park is not None:
        self_branch = [index for index, insn in enumerate(instructions)
                       if insn["mnemonic"] == "b"
                       and insn["operands"].startswith("0x%x" % park["Value"])]
        if len(self_branch) != 1:
            problems.append("the park is not exactly one self-branch")
    return problems


def build(crate, scratch, env):
    """Assemble the fragment from `crate` and return the single object it emits."""
    cargo_env = dict(env)
    cargo_env["CARGO_TARGET_DIR"] = os.path.join(scratch, "target")
    proc = run(["cargo", "rustc", "--release", "--target", TARGET, "--lib", "--",
                "--emit=obj"], cwd=crate, env=cargo_env)
    if proc.returncode != 0:
        last = (proc.stderr or proc.stdout).strip().splitlines()[-1:]
        raise SystemExit("cannot assemble the fragment: exit %d: %s"
                         % (proc.returncode, last[0] if last else ""))
    found = []
    for root, _, names in os.walk(os.path.join(scratch, "target")):
        found += [os.path.join(root, name) for name in names if name.endswith(".o")]
    if len(found) != 1:
        raise SystemExit("expected one object from the build, found %r" % (found,))
    return found[0]


# Broken sources the audit must reject. Each is one textual edit of the real
# fragment, and each names the phrase the audit must produce when it refuses
# that source, so the gate is shown to notice the failures the document calls
# unacceptable - and to notice them for the stated reason.
MUTATIONS = [
    ("frame offset changed to 0x110",
     ("sub sp, sp, #0x120", "sub sp, sp, #0x110"),
     "expected 'sub sp, sp, #0x120'"),
    ("x30's slot moved",
     ("    str x30, [sp, #0xf0]", "    str x30, [sp, #0xe8]"),
     "is written 2 times"),
    ("one register dropped",
     ("    stp x12, x13, [sp, #0x60]\n", ""),
     "0x60 is never written"),
    ("two slots swapped",
     ("stp x0, x1, [sp, #0x00]", "stp x0, x1, [sp, #0x10]"),
     "is written 2 times"),
    ("a register clobbered before capture",
     ("    sub sp, sp, #0x120\n", "    sub sp, sp, #0x120\n    mov x0, sp\n"),
     "before its slot"),
    ("a call before capture",
     ("    sub sp, sp, #0x120\n", "    sub sp, sp, #0x120\n    bl something\n"),
     "must not contain"),
    ("the live LR left in place",
     ("    mov x30, x1\n", ""),
     "x30 is never reassigned"),
    ("the park returns",
     ("    b KerubaEl0SyncCapturePark\n",
      "    b KerubaEl0SyncCapturePark\n    ret\n"),
     "must not contain"),
    ("a second external edge",
     ("    b KerubaEl0SyncContinuation\n",
      "    b KerubaEl0SyncContinuation\n    b KerubaEl0SyncElsewhere\n"),
     "undefined symbols are"),
    ("a late stack adjustment",
     ("    b KerubaEl0SyncContinuation\n",
      "    sub sp, sp, #0x10\n    b KerubaEl0SyncContinuation\n"),
     "not exactly [0]"),
    ("FAR_EL1 not captured",
     ("    mrs x0, far_el1\n    str x0, [sp, #0x118]\n", ""),
     "0x118 is never written"),
    # The park address is built by two relocated instructions whose registers a
    # relocation alone would not pin, so a fragment can keep both halves and
    # still hand the continuation something other than the park.
    ("the park address built in another register",
     ("    adrp x1, KerubaEl0SyncCapturePark",
      "    adrp x2, KerubaEl0SyncCapturePark"),
     "not ['1']"),
    ("the park add takes another base",
     ("    add x1, x1, :lo12:KerubaEl0SyncCapturePark",
      "    add x1, x2, :lo12:KerubaEl0SyncCapturePark"),
     "not ['1', '1']"),
    ("the park halves swapped places",
     ("    adrp x1, KerubaEl0SyncCapturePark\n"
      "    add x1, x1, :lo12:KerubaEl0SyncCapturePark",
      "    add x1, x1, :lo12:KerubaEl0SyncCapturePark\n"
      "    adrp x1, KerubaEl0SyncCapturePark"),
     "relocations are"),
    # A relocation on the first instruction would patch the frame setup or a
    # save, so it must be refused even though its type is one the fragment uses.
    ("a fourth relocation on the frame setup",
     ("    sub sp, sp, #0x120\n",
      "    sub sp, sp, #0x120\n"
      "    .reloc 0x00, R_AARCH64_ADR_PREL_PG_HI21, KerubaEl0SyncCapturePark\n"),
     "relocations are"),
    # Something else exported from this object would let a consumer link a symbol
    # whose bytes no instruction in this fragment was checked against.
    ("an exported alias of the entry",
     ("    .size KerubaEl0SyncCapture, .-KerubaEl0SyncCapture\n",
      "    .size KerubaEl0SyncCapture, .-KerubaEl0SyncCapture\n"
      "    .globl KerubaEl0SyncAlias\n"
      "    .set KerubaEl0SyncAlias, KerubaEl0SyncCapture\n"),
     "defined global symbols are"),
    # Bytes that are allocated are loadable, and bytes that are not allocated are
    # still a change to what this object is; the whole table is pinned.
    ("an extra section",
     ("    .size KerubaEl0SyncCapturePark, .-KerubaEl0SyncCapturePark\n",
      "    .size KerubaEl0SyncCapturePark, .-KerubaEl0SyncCapturePark\n"
      "    .section .extra, \"MS\", %progbits, 1\n"
      "    .byte 0x00\n"),
     "the section table is"),
    # The exported name has to be the fragment's own bytes: a symbol that keeps
    # the section table, the sequence and the relocations intact but points at
    # some other section would link to something this gate never audited.
    ("the entry exported from another section",
     [("    .globl KerubaEl0SyncCapture\n"
       "    .type KerubaEl0SyncCapture, %function\n"
       "KerubaEl0SyncCapture:",
       "    .globl KerubaEl0SyncCaptureFragment\n"
       "    .type KerubaEl0SyncCaptureFragment, %function\n"
       "KerubaEl0SyncCaptureFragment:"),
      ("    .size KerubaEl0SyncCapturePark, .-KerubaEl0SyncCapturePark\n",
       "    .size KerubaEl0SyncCapturePark, .-KerubaEl0SyncCapturePark\n"
       "    .pushsection .comment, \"MS\", %progbits, 1\n"
       "    .globl KerubaEl0SyncCapture\n"
       "    .type KerubaEl0SyncCapture, %function\n"
       "KerubaEl0SyncCapture:\n"
       "    .fill 128, 1, 0\n"
       "    .size KerubaEl0SyncCapture, 128\n"
       "    .popsection\n")],
     "is defined in .comment, not in .text"),
]


def main(argv):
    parser = argparse.ArgumentParser(description="static audit of the capture fragment")
    parser.add_argument("--object")
    parser.add_argument("--build", action="store_true")
    parser.add_argument("--mutations", action="store_true")
    parser.add_argument("--readobj", required=True)
    parser.add_argument("--objdump", required=True)
    parser.add_argument("--objcopy", required=True)
    parser.add_argument("--crate", default=os.path.dirname(os.path.abspath(__file__)))
    parser.add_argument("--keep-scratch", action="store_true")
    args = parser.parse_args(argv)
    require_tools(args.readobj, args.objdump, args.objcopy)

    scratch = tempfile.mkdtemp(prefix="el0-sync-capture.")
    try:
        env = dict(os.environ)
        if args.object:
            objects = [args.object]
        elif args.build or args.mutations:
            objects = [build(args.crate, os.path.join(scratch, "base"), env)]
        else:
            parser.error("give one of --object, --build or --mutations")
        for path in objects:
            problems = audit(path, args.readobj, args.objdump)
            if problems:
                for sentence in problems:
                    print("capture_check: %s" % sentence, file=sys.stderr)
                print("capture_check: FAIL: %s is not the documented fragment"
                      % os.path.basename(path))
                return 1
            print("capture_check: the object is exactly the documented fragment "
                  "(ET_REL, %d instructions of .text)" % len(expected_sequence()))

        if args.mutations:
            # The mutant crate lives outside the repository, where rustup cannot
            # find `rust-toolchain.toml`; carry the pin into it so a mutation is
            # assembled by the same compiler as the fragment under test.
            toolchain_pin = None
            probe = os.path.abspath(args.crate)
            while True:
                candidate = os.path.join(probe, "rust-toolchain.toml")
                if os.path.exists(candidate):
                    toolchain_pin = candidate
                    break
                parent = os.path.dirname(probe)
                if parent == probe:
                    break
                probe = parent
            source = open(os.path.join(args.crate, "src", "capture.S"),
                          encoding="utf-8").read()
            for index, (name, edits, expectation) in enumerate(MUTATIONS):
                # A mutation is either one `(old, new)` pair or a list of them
                # applied in order, for a break that needs two separate places
                # in the source changed together.
                if isinstance(edits, tuple):
                    edits = [edits]
                text = source
                for old, new in edits:
                    if source.count(old) != 1:
                        print("capture_check: mutation %r matches %d times in src/capture.S"
                              % (name, source.count(old)), file=sys.stderr)
                        return 1
                    text = text.replace(old, new)
                broken = os.path.join(scratch, "mut%d" % index, "crate")
                os.makedirs(os.path.join(broken, "src"))
                shutil.copy(os.path.join(args.crate, "Cargo.toml"), broken)
                shutil.copy(os.path.join(args.crate, "src", "lib.rs"),
                            os.path.join(broken, "src"))
                if toolchain_pin:
                    shutil.copy(toolchain_pin, os.path.join(broken, "rust-toolchain.toml"))
                with open(os.path.join(broken, "src", "capture.S"), "w",
                          encoding="utf-8") as handle:
                    handle.write(text)
                try:
                    path = build(broken, os.path.join(scratch, "mut%d" % index), env)
                except SystemExit as failure:
                    print("capture_check: mutation %r did not assemble: %s"
                          % (name, failure), file=sys.stderr)
                    return 1
                problems = audit(path, args.readobj, args.objdump)
                if not problems:
                    print("capture_check: mutation %r was ACCEPTED - the audit is not "
                          "load-bearing" % name, file=sys.stderr)
                    return 1
                if not any(expectation in sentence for sentence in problems):
                    print("capture_check: mutation %r was rejected, but not for the stated "
                          "reason (%r); first problem: %s"
                          % (name, expectation, problems[0]), file=sys.stderr)
                    return 1
                print("capture_check: rejected %s (%d problems)" % (name, len(problems)))
            print("capture_check: %d of %d mutations rejected for the stated reason"
                  % (len(MUTATIONS), len(MUTATIONS)))

            # These properties cannot be broken from the source at all: the
            # empty note section is created for the object by rustc, and the
            # symbol a relocation really points at is a fact of the table, not
            # of the assembly. The gate builds those broken objects itself, so
            # a check that stops noticing them turns it red rather than leaving
            # a paragraph in a document.
            probes = object_probes(objects[0], scratch, args.objcopy)
            for name, path, expectation in probes:
                problems = audit(path, args.readobj, args.objdump)
                if not problems:
                    print("capture_check: probe %r was ACCEPTED - the audit is not "
                          "load-bearing" % name, file=sys.stderr)
                    return 1
                if not any(expectation in sentence for sentence in problems):
                    print("capture_check: probe %r was rejected, but not for the stated "
                          "reason (%r); first problem: %s"
                          % (name, expectation, problems[0]), file=sys.stderr)
                    return 1
                print("capture_check: rejected %s (%d problems)" % (name, len(problems)))
            print("capture_check: %d of %d object probes rejected for the stated reason"
                  % (len(probes), len(probes)))
        print("capture_check: PASS")
        return 0
    finally:
        if args.keep_scratch:
            print("capture_check: scratch kept at %s" % scratch)
        else:
            shutil.rmtree(scratch, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
