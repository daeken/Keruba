#!/usr/bin/env python3
"""Static audit of the M2b frame-pool probe's vector table and sync handler.

`docs/m2b-frame-pool.md` is the normative text; this script is the gate.

    python3 handler_check.py --build
    python3 handler_check.py --object OBJ
    python3 handler_check.py --mutations

`--build` and `--mutations` assemble `kernel/m2b-frame-probe/src/vectors.s` with
the pinned toolchain in a scratch `no_std` crate; `--object` audits an object
that already exists. The audit reads the assembled sections, symbols,
relocations and instructions - not the source - so the fragment can only pass by
having the bytes the document describes, and `--mutations` rebuilds twelve
deliberately broken sources to show the audit refuses each of them for the
stated reason. Twelve edits cannot reach every branch: a check no listed
mutation exercises is defensive, not demonstrated.

What the audit fixes, and why
-----------------------------
The vector table is the architectural 2 KiB table: sixteen 0x80-byte entries.
Fifteen are two instructions - `mov x0, #kind; b m2bf_unexpected` - and the
current-EL SP_ELx synchronous entry at 0x200 is one branch to
`__m2bf_spx_sync_handler`, which lives in `.text`, outside the table, because
the capture and gate do not fit in 0x80 bytes. The handler saves the interrupted
GPRs in the exact 0x120-byte capture.S layout, records the five special
registers in the pinned `__m2bf_exception_record`, gates on exactly the one
deliberate syndrome, resumes at ELR_EL1 + 4, restores every GPR and `eret`s.
Anything else branches to `m2bf_unexpected` after the capture.

Nothing here runs the object: no image, linker script, vector table registration
or guest is involved. The linked image is booted separately by `frame_smoke.py`,
which pins the same handler's linked address, record stores and gate constants.
No proof is claimed and the inventory row stays `specified_unverified`.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

TARGET = "aarch64-unknown-none-softfloat"
VECTOR_SECTION = ".m2bf.vectors"
RECORD_SECTION = ".m2bf.record"
HANDLER = "__m2bf_spx_sync_handler"
PROBE = "__m2bf_probe_read"
RECORD = "__m2bf_exception_record"
VECTORS = "__m2bf_vectors"
ENABLE = "__m2bf_enable_mmu"
UNEXPECTED = "m2bf_unexpected"
MMU_ALREADY_ON = "m2bf_mmu_already_on"

# The architectural table: slot label, offset, and the exception kind the
# terminal entries pass to `m2bf_unexpected`.
SLOTS = [
    (0x000, "sp0_sync", 0), (0x080, "sp0_irq", 1),
    (0x100, "sp0_fiq", 2), (0x180, "sp0_serror", 3),
    (0x200, "spx_sync", None), (0x280, "spx_irq", 5),
    (0x300, "spx_fiq", 6), (0x380, "spx_serror", 7),
    (0x400, "lower_a64_sync", 8), (0x480, "lower_a64_irq", 9),
    (0x500, "lower_a64_fiq", 10), (0x580, "lower_a64_serror", 11),
    (0x600, "lower_a32_sync", 12), (0x680, "lower_a32_irq", 13),
    (0x700, "lower_a32_fiq", 14), (0x780, "lower_a32_serror", 15),
]
RECOVERABLE_SLOT = 0x200
VECTOR_TABLE_BYTES = 0x800
VECTOR_SECTION_BYTES = 0x788

# The pinned record is one 0x120-byte object with the capture.S layout: GPRs at
# 8*i, then SP_EL0, ELR_EL1, SPSR_EL1, ESR_EL1 and FAR_EL1.
FRAME_BYTES = 0x120
GPR_SLOTS = {8 * reg: reg for reg in range(31)}
SPECIALS = [("SP_EL0", 0xF8), ("ELR_EL1", 0x100), ("SPSR_EL1", 0x108),
            ("ESR_EL1", 0x110), ("FAR_EL1", 0x118)]
RECORD_SLOTS = [slot for _, slot in SPECIALS]

# Expected section table (SHT_NULL excluded), in order: name, type, flags. The
# sizes that carry the contract are checked separately; `.comment` holds the
# assembler's identity and is deliberately not pinned.
EXPECTED_SECTIONS = [
    (".strtab", "SHT_STRTAB", ()),
    (".text", "SHT_PROGBITS", ("SHF_ALLOC", "SHF_EXECINSTR")),
    (".rela.text", "SHT_RELA", ("SHF_INFO_LINK",)),
    (VECTOR_SECTION, "SHT_PROGBITS", ("SHF_ALLOC", "SHF_EXECINSTR")),
    (".rela.m2bf.vectors", "SHT_RELA", ("SHF_INFO_LINK",)),
    (RECORD_SECTION, "SHT_NOBITS", ("SHF_ALLOC", "SHF_WRITE")),
    (".comment", "SHT_PROGBITS", ("SHF_MERGE", "SHF_STRINGS")),
    (".note.GNU-stack", "SHT_PROGBITS", ()),
    (".symtab", "SHT_SYMTAB", ()),
]

# Every relocation in `.text`: the two halves that build the record address in
# x1, the two that build the pinned faulting instruction's address in x2, the
# handler's fail-stop branch, and the MMU-enable refusal. A relocation anywhere
# else, of another type, on another instruction, or with a non-zero addend is a
# fragment this gate does not describe.
EXPECTED_TEXT_RELOCATIONS = [
    (0x74, "R_AARCH64_ADR_PREL_PG_HI21", RECORD),
    (0x78, "R_AARCH64_ADD_ABS_LO12_NC", RECORD),
    (0xCC, "R_AARCH64_ADR_PREL_PG_HI21", PROBE),
    (0xD0, "R_AARCH64_ADD_ABS_LO12_NC", PROBE),
    (0x138, "R_AARCH64_JUMP26", UNEXPECTED),
    (0x1A4, "R_AARCH64_CALL26", MMU_ALREADY_ON),
]

FORBIDDEN = {"ret", "eretaa", "eretab", "bl", "blr", "br", "braa", "brab",
             "svc", "hvc", "smc", "brk", "sys", "sysl"}

INSN = re.compile(r"^\s*([0-9a-f]+):\s+([0-9a-f]{8})\s+\t(\S+)(?:\t(.*))?$")
LABEL = re.compile(r"^([0-9a-f]+) <(\S+)>:$")


class EnvironmentProblem(Exception):
    """An unusable toolchain: reported as exit 3, never as a failed audit."""


def run(argv, cwd=None, env=None):
    try:
        return subprocess.run(argv, capture_output=True, text=True, cwd=cwd, env=env)
    except OSError as error:
        raise EnvironmentProblem("cannot run %s: %s" % (" ".join(argv), error))


def must_run(argv, cwd=None, env=None):
    proc = run(argv, cwd=cwd, env=env)
    if proc.returncode != 0:
        last = (proc.stderr or proc.stdout).strip().splitlines()[-1:]
        raise EnvironmentProblem("cannot run %s: exit %d: %s"
                                 % (" ".join(argv), proc.returncode,
                                    last[0] if last else ""))
    return proc.stdout


def require_tools(readobj, objdump):
    for name, path in (("llvm-readobj", readobj), ("llvm-objdump", objdump)):
        if not os.access(path, os.X_OK):
            raise EnvironmentProblem("cannot execute %s at %r" % (name, path))


def elf_facts(elf, readobj):
    text = must_run([readobj, "--elf-output-style=JSON", "--file-headers",
                     "--sections", "--symbols", "--relocations", elf])
    records = json.loads(text)
    if len(records) != 1:
        raise ValueError("expected one ELF in %s, found %d" % (elf, len(records)))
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


def blocks_of(elf, objdump):
    blocks, current = {}, None
    for line in must_run([objdump, "-dr", elf]).splitlines():
        label = LABEL.match(line)
        if label:
            current = label.group(2)
            blocks.setdefault(current, [])
            continue
        insn = INSN.match(line)
        if insn and current is not None:
            operands = (insn.group(4) or "").split("//")[0].strip()
            blocks[current].append({"offset": int(insn.group(1), 16),
                                    "word": insn.group(2),
                                    "mnemonic": insn.group(3),
                                    "operands": re.sub(r"\s+", " ", operands)})
    return blocks


def registers(operands):
    return re.findall(r"\bx(\d+)\b", operands)


def frame_offset(operands):
    match = re.search(r"\[sp(?:, #(0x[0-9a-f]+|\d+))?\]", operands)
    if not match:
        return None
    return int(match.group(1), 0) if match.group(1) else 0


def expected_handler():
    """The exact 77-instruction handler, in order.

    Each entry is `(mnemonic, operands, registers)`. `operands` is the text
    `llvm-objdump` must print, or `None` where the instruction carries a
    relocation and the pre-link rendering is a placeholder; `registers` is then
    the exact list of GPRs those operands must mention.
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
    sequence += [("adrp", None, ["1"]), ("add", "x1, x1, #0x0", ["1", "1"])]
    for slot in RECORD_SLOTS:
        sequence.append(("ldr", "x0, [sp, #0x%x]" % slot, None))
        sequence.append(("str", "x0, [x1, #0x%x]" % slot, None))
    # Gate: ESR_EL1 = 0x9600_0007.
    sequence += [("mov", "x0, #0x7", None),
                 ("movk", "x0, #0x9600, lsl #16", None),
                 ("mrs", "x2, ESR_EL1", None), ("cmp", "x2, x0", None),
                 ("b.ne", None, None)]
    # Gate: FAR_EL1 = 0x5000_0000.
    sequence += [("mov", "x0, #0x0", None),
                 ("movk", "x0, #0x5000, lsl #16", None),
                 ("mrs", "x2, FAR_EL1", None), ("cmp", "x2, x0", None),
                 ("b.ne", None, None)]
    # Gate: ELR_EL1 = __m2bf_probe_read.
    sequence += [("adrp", None, ["2"]), ("add", "x2, x2, #0x0", ["2", "2"]),
                 ("mrs", "x0, ELR_EL1", None), ("cmp", "x0, x2", None),
                 ("b.ne", None, None)]
    # Resume one instruction past the pinned fault, then restore and return.
    sequence += [("mrs", "x0, ELR_EL1", None), ("add", "x0, x0, #0x4", None),
                 ("msr", "ELR_EL1, x0", None)]
    for pair in range(15):
        low = 2 * pair
        sequence.append(("ldp", "x%d, x%d, [sp%s]"
                         % (low, low + 1, "" if low == 0 else ", #0x%x" % (8 * low)),
                         None))
    sequence += [("ldr", "x30, [sp, #0xf0]", None),
                 ("add", "sp, sp, #0x120", None), ("eret", None, None),
                 ("mov", "x0, #0x10", None), ("b", None, None)]
    return sequence


def symbol_at(symbols, index):
    return symbols[index] if isinstance(index, int) and 0 <= index < len(symbols) else None


def audit(elf, readobj, objdump):
    """Return a list of problems; empty means the object is the documented fragment."""
    problems = []
    try:
        facts = elf_facts(elf, readobj)
        blocks = blocks_of(elf, objdump)
    except ValueError as error:
        return [str(error)]
    header, sections, symbols = facts["header"], facts["sections"], facts["symbols"]
    groups = facts["relocation_groups"]
    relocations = [reloc for group in groups for reloc in group["relocs"]]

    if header["Type"] != "Relocatable (0x1)":
        problems.append("the object is %s, not ET_REL" % header["Type"])
    if header["Machine"]["Name"] != "EM_AARCH64":
        problems.append("the object is %s, not EM_AARCH64" % header["Machine"]["Name"])
    if int(header["ProgramHeaderCount"]) != 0:
        problems.append("the object carries %s program headers, so it is a loadable file"
                        % header["ProgramHeaderCount"])
    if header["Entry"] != 0:
        problems.append("the object names entry 0x%x" % header["Entry"])

    table = [(section["Name"]["Name"], section["Type"]["Name"],
              tuple(flag["Name"] for flag in section["Flags"]["Flags"]))
             for section in sections if section["Type"]["Name"] != "SHT_NULL"]
    if table != EXPECTED_SECTIONS:
        problems.append("the section table is %r, not the documented one %r"
                        % (table, EXPECTED_SECTIONS))
    allocated = [name for name, _, flags in table if "SHF_ALLOC" in flags]
    if allocated != [".text", VECTOR_SECTION, RECORD_SECTION]:
        problems.append("allocated sections are %r, not exactly ['.text', %r, %r]"
                        % (allocated, VECTOR_SECTION, RECORD_SECTION))

    by_name = {section["Name"]["Name"]: section for section in sections}
    sizes = {".text": 4 * (2 + len(expected_handler()) + 28),
             ".rela.text": 24 * len(EXPECTED_TEXT_RELOCATIONS),
             VECTOR_SECTION: VECTOR_SECTION_BYTES,
             ".rela.m2bf.vectors": 24 * len(SLOTS),
             RECORD_SECTION: FRAME_BYTES,
             ".note.GNU-stack": 0}
    for name, size in sizes.items():
        section = by_name.get(name)
        if section is None:
            problems.append("no %s section" % name)
        elif section["Size"] != size:
            problems.append("%s is 0x%x bytes, not 0x%x" % (name, section["Size"], size))
    for name, alignment in ((VECTOR_SECTION, 2048), (RECORD_SECTION, 16)):
        section = by_name.get(name)
        if section is not None and section["AddressAlignment"] != alignment:
            problems.append("%s has alignment %d, not the architectural %d"
                            % (name, section["AddressAlignment"], alignment))

    defined = {s["Name"]["Name"]: s for s in symbols
               if s["Section"]["Name"] != "Undefined" and s["Name"]["Name"]}
    undefined = [s["Name"]["Name"] for s in symbols
                 if s["Section"]["Name"] == "Undefined" and s["Name"]["Name"]
                 and s["Binding"]["Name"] == "Global"]
    if undefined != [UNEXPECTED, MMU_ALREADY_ON]:
        problems.append("undefined global symbols are %r, not exactly [%r, %r]"
                        % (undefined, UNEXPECTED, MMU_ALREADY_ON))

    names = [s["Name"]["Name"] for s in symbols
             if s["Name"]["Name"] and s["Section"]["Name"] != "Undefined"
             and not s["Name"]["Name"].startswith("$")]
    duplicates = sorted({name for name in names if names.count(name) > 1})
    if duplicates:
        problems.append("defined symbol names are not unique: %r" % (duplicates,))

    def want_defined(name, binding, kind, section, value, size=None):
        entry = defined.get(name)
        if entry is None:
            problems.append("%s is not defined here" % name)
            return
        if (entry["Binding"]["Name"], entry["Type"]["Name"],
                entry["Section"]["Name"], entry["Value"]) != \
                (binding, kind, section, value):
            problems.append("%s is %s/%s in %s at 0x%x, not %s/%s in %s at 0x%x"
                            % (name, entry["Binding"]["Name"], entry["Type"]["Name"],
                               entry["Section"]["Name"], entry["Value"],
                               binding, kind, section, value))
        elif size is not None and entry["Size"] != size:
            problems.append("%s is %d bytes, not %d" % (name, entry["Size"], size))

    want_defined(VECTORS, "Global", "Object", VECTOR_SECTION, 0)
    for offset, slot, _kind in SLOTS:
        # The offset, not the label, is what the architecture selects: an extra
        # entry would move a label without renaming anything.
        label = "__m2bf_vector_" + slot
        entry = defined.get(label)
        if entry is None:
            problems.append("the %s slot label is missing" % slot)
        elif (entry["Binding"]["Name"], entry["Section"]["Name"], entry["Value"]) != \
                ("Global", VECTOR_SECTION, offset):
            problems.append("the %s slot label is at 0x%x in %s, not at the architectural "
                            "offset 0x%x in %s"
                            % (slot, entry["Value"], entry["Section"]["Name"], offset,
                               VECTOR_SECTION))
    want_defined(RECORD, "Global", "Object", RECORD_SECTION, 0, FRAME_BYTES)
    want_defined(PROBE, "Global", "Function", ".text", 0, 8)
    want_defined(HANDLER, "Global", "Function", ".text", 8, 4 * len(expected_handler()))
    want_defined(ENABLE, "Global", "Function", ".text",
                 8 + 4 * len(expected_handler()), 112)

    extra_globals = sorted(name for name, entry in defined.items()
                           if entry["Binding"]["Name"] == "Global"
                           and name not in {VECTORS, RECORD, PROBE, HANDLER, ENABLE}
                           and not name.startswith("__m2bf_vector_"))
    if extra_globals:
        problems.append("extra defined global symbols: %r" % (extra_globals,))
    other_functions = sorted(name for name, entry in defined.items()
                             if entry["Type"]["Name"] == "Function"
                             and name not in (PROBE, HANDLER, ENABLE))
    if other_functions:
        problems.append("function symbols other than the probe, handler and MMU "
                        "enabler: %r" % (other_functions,))

    # --- Relocations -------------------------------------------------------
    if [group["section"] for group in groups] != [".rela.text", ".rela.m2bf.vectors"]:
        problems.append("relocation sections are %r, not ['.rela.text', "
                        "'.rela.m2bf.vectors']" % ([group["section"] for group in groups],))
    text_relocations = [reloc for group in groups if group["section"] == ".rela.text"
                        for reloc in group["relocs"]]
    vector_relocations = [reloc for group in groups if group["section"] == ".rela.m2bf.vectors"
                          for reloc in group["relocs"]]

    # `.text`: exactly the six bound edges, with the symbol index resolved (a
    # name alone would let a duplicate symbol be retargeted at audit time).
    observed = sorted((r["Offset"], r["Type"]["Name"], r["Symbol"]["Name"],
                       r["Addend"]) for r in text_relocations)
    wanted = sorted((offset, kind, name, 0)
                    for offset, kind, name in EXPECTED_TEXT_RELOCATIONS)
    if observed != wanted:
        problems.append(".text relocations are %r, not exactly %r" % (observed, wanted))
    text_instruction = {}
    for name in (PROBE, HANDLER, ENABLE):
        for insn in blocks.get(name, []):
            text_instruction.setdefault(insn["offset"], (name, insn))
    for offset, kind, name in EXPECTED_TEXT_RELOCATIONS:
        here = [r for r in text_relocations if r["Offset"] == offset]
        if not here:
            continue
        target = symbol_at(symbols, here[0]["Symbol"]["Value"])
        if target is None or target["Name"]["Name"] != name:
            problems.append("the %s relocation at 0x%x resolves to %r, not %s"
                            % (kind, offset,
                               None if target is None else target["Name"]["Name"], name))
            continue
        if name == RECORD:
            if (target["Type"]["Name"], target["Section"]["Name"]) != ("Object", RECORD_SECTION):
                problems.append("the record relocation at 0x%x points at %s/%s, not "
                                "the pinned object in %s"
                                % (offset, target["Type"]["Name"],
                                   target["Section"]["Name"], RECORD_SECTION))
        elif name == PROBE:
            if (target["Type"]["Name"], target["Section"]["Name"]) != ("Function", ".text"):
                problems.append("the probe relocation at 0x%x points at %s/%s, not the "
                                "pinned function in .text"
                                % (offset, target["Type"]["Name"],
                                   target["Section"]["Name"]))
        elif target["Section"]["Name"] != "Undefined":
            problems.append("the %s relocation at 0x%x resolves inside this object, not "
                            "to the undefined %s" % (kind, offset, name))
        if kind == "R_AARCH64_CALL26":
            owner = text_instruction.get(offset)
            if owner is None or owner[1]["mnemonic"] != "bl":
                problems.append("the CALL26 relocation at 0x%x does not patch a 'bl'"
                                % offset)

    # The vector table: one branch per slot at slot+4, the recoverable slot to
    # the handler in .text and every other slot to the undefined fail-stop.
    wanted = []
    for offset, slot, kind in SLOTS:
        # The terminal entries are `mov; b`, so their branch is the second word;
        # the recoverable entry is the branch itself, at the slot offset.
        wanted.append((offset if kind is None else offset + 4, "R_AARCH64_JUMP26",
                       HANDLER if kind is None else UNEXPECTED))
    observed = sorted((r["Offset"], r["Type"]["Name"], r["Symbol"]["Name"])
                      for r in vector_relocations)
    if observed != sorted(wanted):
        problems.append("vector relocations are %r, not exactly one branch per slot %r"
                        % (observed, sorted(wanted)))
    for offset, slot, kind in SLOTS:
        branch_at = offset if kind is None else offset + 4
        here = [r for r in vector_relocations if r["Offset"] == branch_at]
        if not here:
            continue
        target = symbol_at(symbols, here[0]["Symbol"]["Value"])
        name = HANDLER if kind is None else UNEXPECTED
        if target is None or target["Name"]["Name"] != name:
            problems.append("the branch at slot 0x%x resolves to %r, not %s"
                            % (offset, None if target is None else target["Name"]["Name"], name))
        if kind is None:
            if (target is not None
                    and (target["Type"]["Name"], target["Section"]["Name"],
                         target["Value"], target["Size"])
                    != ("Function", ".text", 8, 4 * len(expected_handler()))):
                problems.append("%s is not the handler in .text at 0x8" % name)

    # --- Instructions ------------------------------------------------------
    # The architecture pins every slot's offset; a table with an extra or a
    # missing entry still has labels, so the offsets - not the labels - decide.
    for offset, slot, kind in SLOTS:
        block = blocks.get("__m2bf_vector_" + slot, [])
        # The last entry's block ends at the section end, which is one slot
        # short of the architectural 0x800 bytes; every other entry is padded
        # to its full 0x80 bytes.
        words = (min(VECTOR_SECTION_BYTES, offset + 0x80) - offset) // 4
        if len(block) != words:
            problems.append("slot 0x%x (%s) holds %d instructions, not the %d its "
                            "0x80-byte entry has" % (offset, slot, len(block), words))
        if not block:
            continue
        first = block[0]
        if kind is None:
            if first["mnemonic"] != "b":
                problems.append("the recoverable slot 0x200 starts with '%s %s', not a branch"
                                % (first["mnemonic"], first["operands"]))
        else:
            expected_mov = "x0, #0x%x" % kind
            if first["mnemonic"] != "mov" or first["operands"] != expected_mov:
                problems.append("slot 0x%x starts with '%s %s', not 'mov %s'"
                                % (offset, first["mnemonic"], first["operands"], expected_mov))
            if len(block) < 2 or block[1]["mnemonic"] != "b":
                problems.append("slot 0x%x does not branch to the fail-stop" % offset)
        used = 1 if kind is None else 2
        for index, insn in enumerate(block[used:], start=used):
            if insn["mnemonic"] != "nop":
                problems.append("slot 0x%x has '%s %s' at instruction %d, not nop padding"
                                % (offset, insn["mnemonic"], insn["operands"], index))
                break

    probe = blocks.get(PROBE, [])
    expected_probe = [("f9400000", "ldr", "x0, [x0]"), ("d65f03c0", "ret", "")]
    if [(insn["word"], insn["mnemonic"], insn["operands"]) for insn in probe] != expected_probe:
        problems.append("the pinned faulting instruction is %r, not exactly "
                        "[('f9400000', 'ldr', 'x0, [x0]'), ('d65f03c0', 'ret', '')]"
                        % ([(i["word"], i["mnemonic"], i["operands"]) for i in probe],))

    expected = expected_handler()
    handler = blocks.get(HANDLER, [])
    if len(handler) != len(expected):
        problems.append("the handler is %d instructions, not %d"
                        % (len(handler), len(expected)))
    for index, (mnemonic, operands, pinned) in enumerate(expected):
        if index >= len(handler):
            break
        actual = handler[index]
        if actual["mnemonic"] != mnemonic:
            problems.append("handler instruction %d is '%s %s', expected '%s%s'"
                            % (index, actual["mnemonic"], actual["operands"], mnemonic,
                               "" if operands is None else " " + operands))
            continue
        if operands is not None and actual["operands"] != operands:
            problems.append("handler instruction %d is '%s %s', expected '%s %s'"
                            % (index, actual["mnemonic"], actual["operands"],
                               mnemonic, operands))
            continue
        if pinned is not None and registers(actual["operands"]) != pinned:
            problems.append("handler instruction %d is '%s %s', which uses registers %r, "
                            "not %r" % (index, mnemonic, actual["operands"],
                                        registers(actual["operands"]), pinned))

    # The three fail-stop branches inside the gate all leave for the same block,
    # and that block is the last two instructions of the handler.
    handler_start = 8
    handler_end = handler_start + 4 * len(expected)
    unexpected_at = handler_end - 8
    for index, insn in enumerate(handler):
        if insn["mnemonic"] == "b.ne":
            target = re.match(r"^0x([0-9a-f]+) <", insn["operands"])
            if not target or int(target.group(1), 16) != unexpected_at:
                problems.append("handler instruction %d branches to '%s', not to the "
                                "fail-stop block at 0x%x"
                                % (index, insn["operands"], unexpected_at))

    # Every write to a GPR happens after that register's slot is stored, so the
    # captured frame is the interrupted context, not the handler's scratch.
    stored = {}
    for index, insn in enumerate(handler):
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
            problems.append("frame slot 0x%x holds x%d, not x%d"
                            % (offset, who[0][1], GPR_SLOTS[offset]))
    for reg in range(31):
        if 8 * reg not in stored:
            problems.append("x%d's slot 0x%x is never written" % (reg, 8 * reg))
    for _sysreg, slot in SPECIALS:
        if slot not in stored:
            problems.append("the special register slot 0x%x is never written" % slot)
    for offset in stored:
        if offset not in GPR_SLOTS and offset not in set(RECORD_SLOTS):
            problems.append("a store writes frame offset 0x%x, outside the layout" % offset)
    for index, insn in enumerate(handler):
        if insn["mnemonic"] in ("stp", "str", "b", "adrp", "ldp", "ldr", "eret"):
            continue
        if insn["mnemonic"] in ("add", "sub") and "[sp" in insn["operands"]:
            continue
        destination = registers(insn["operands"].split(",")[0])
        if not destination:
            continue
        who = stored.get(8 * int(destination[0]))
        if who and index < who[0][0]:
            problems.append("x%s is written at instruction %d, before its slot 0x%x is "
                            "stored at %d" % (destination[0], index, 8 * int(destination[0]),
                                              who[0][0]))

    sp_writes = [index for index, insn in enumerate(handler)
                 if insn["mnemonic"] in ("sub", "add")
                 and insn["operands"].split(",")[0].strip() == "sp"]
    if sp_writes != [0, len(handler) - 4]:
        problems.append("instructions writing sp are %r, not the frame's [0, %d]"
                        % (sp_writes, len(handler) - 4))

    # What the fragment must never contain: any return other than the one
    # `eret`, any call or software exception entry, any system-register write
    # other than the single ELR_EL1 fixup, SIMD/FP state, or atomics.
    for index, insn in enumerate(handler):
        if insn["mnemonic"] in FORBIDDEN:
            problems.append("handler instruction %d is '%s %s', which the fragment must "
                            "not contain" % (index, insn["mnemonic"], insn["operands"]))
        if re.search(r"(?:^|[\s,])([qvds][0-9]+)\b", insn["operands"]):
            problems.append("handler instruction %d touches a SIMD/FP register: '%s %s'"
                            % (index, insn["mnemonic"], insn["operands"]))
    erets = [index for index, insn in enumerate(handler) if insn["mnemonic"] == "eret"]
    if erets != [len(handler) - 3]:
        problems.append("the handler's 'eret' positions are %r, not exactly the one "
                        "before the fail-stop block" % (erets,))
    msr = [insn["operands"] for insn in handler if insn["mnemonic"] == "msr"]
    if msr != ["ELR_EL1, x0"]:
        problems.append("handler system-register writes are %r, not exactly ['ELR_EL1, x0']"
                        % (msr,))
    return problems


def crate_files():
    return {
        "Cargo.toml": (
            "[package]\n"
            "name = \"m2bf-vector-fragment\"\n"
            "version = \"0.1.0\"\n"
            "edition = \"2024\"\n"
            "publish = false\n"
            "\n"
            "[workspace]\n"
            "\n"
            "[lib]\n"
            "name = \"m2bf_vector_fragment\"\n"
            "path = \"src/lib.rs\"\n"
        ),
        "src/lib.rs": (
            "//! The M2b frame-pool probe's vector table, handler and MMU enabler.\n"
            "//! Assembled from the image's own `vectors.s`; see `handler_check.py`.\n"
            "#![no_std]\n"
            "\n"
            "core::arch::global_asm!(include_str!(\"vectors.s\"));\n"
        ),
    }


def toolchain_pin(start):
    probe = os.path.abspath(start)
    while True:
        candidate = os.path.join(probe, "rust-toolchain.toml")
        if os.path.exists(candidate):
            return candidate
        parent = os.path.dirname(probe)
        if parent == probe:
            return None
        probe = parent


def build(crate, fragment, scratch, env, pin):
    """Write a scratch crate around `fragment` and return its single object."""
    os.makedirs(os.path.join(crate, "src"))
    for name, text in crate_files().items():
        with open(os.path.join(crate, name), "w", encoding="utf-8") as handle:
            handle.write(text)
    shutil.copy(fragment, os.path.join(crate, "src", "vectors.s"))
    if pin:
        shutil.copy(pin, os.path.join(crate, "rust-toolchain.toml"))
    cargo_env = dict(env)
    cargo_env["CARGO_TARGET_DIR"] = os.path.join(scratch, "target")
    proc = run(["cargo", "rustc", "--release", "--target", TARGET, "--lib", "--",
                "--emit=obj"], cwd=crate, env=cargo_env)
    if proc.returncode != 0:
        last = (proc.stderr or proc.stdout).strip().splitlines()[-1:]
        raise EnvironmentProblem("cannot assemble the fragment: exit %d: %s"
                                 % (proc.returncode, last[0] if last else ""))
    found = []
    for root, _, names in os.walk(os.path.join(scratch, "target")):
        found += [os.path.join(root, name) for name in names if name.endswith(".o")]
    if len(found) != 1:
        raise EnvironmentProblem("expected one object from the build, found %r" % (found,))
    return found[0]


# Broken sources the audit must reject. Each is one textual edit of the real
# fragment, and each names the phrase the audit must produce when it refuses
# that source, so the gate is shown to notice the failures the document calls
# unacceptable - and to notice them for the stated reason.
MUTATIONS = [
    ("an extra slot shifts the recoverable entry",
     ("/* Current EL with SP_ELx. The synchronous slot is the one recoverable route",
      "    m2bf_ventry 16, bogus\n\n"
      "/* Current EL with SP_ELx. The synchronous slot is the one recoverable route"),
     "slot label is at"),
    ("an IRQ slot branches to the handler",
     ("    m2bf_ventry  5, spx_irq",
      "    .balign 0x80\n__m2bf_vector_spx_irq:\n    b __m2bf_spx_sync_handler"),
     "slot 0x280"),
    ("a register is clobbered before its slot is stored",
     ("    sub     sp, sp, #0x120\n", "    sub     sp, sp, #0x120\n    mov     x0, sp\n"),
     "before its slot"),
    ("the ELR fixup drops the +4",
     ("    add     x0, x0, #4\n", ""),
     "add x0, x0, #0x4"),
    ("two record slots hold the same special",
     ("    str     x0, [x1, #0x108]", "    str     x0, [x1, #0x110]"),
     "0x108"),
    ("the record shrinks below the capture frame",
     (".space  0x120", ".space  0x110"),
     "record is 0x110 bytes"),
    ("the ESR gate constant changes",
     ("movk    x0, #0x9600, lsl #16", "movk    x0, #0x9400, lsl #16"),
     "0x9400"),
    ("the FAR gate constant changes",
     ("movk    x0, #0x5000, lsl #16", "movk    x0, #0x4000, lsl #16"),
     "0x4000"),
    ("the pinned faulting instruction becomes a byte load",
     ("    ldr     x0, [x0]\n", "    ldrb    w0, [x0]\n"),
     "pinned faulting instruction"),
    ("the frame setup is the wrong size",
     ("    sub     sp, sp, #0x120\n", "    sub     sp, sp, #0x110\n"),
     "handler instruction 0"),
    ("the resume returns instead of ereting",
     ("    eret\n", "    ret\n"),
     "eret"),
    ("the record base moves to x2",
     ("    str     x0, [x1, #0xf8]", "    str     x0, [x2, #0xf8]"),
     "[x2, #0xf8]"),
]


def main(argv):
    parser = argparse.ArgumentParser(
        description="static audit of the M2b frame-pool vector table and handler")
    parser.add_argument("--object")
    parser.add_argument("--build", action="store_true")
    parser.add_argument("--mutations", action="store_true")
    parser.add_argument("--readobj", required=True)
    parser.add_argument("--objdump", required=True)
    parser.add_argument("--fragment",
                        default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                             "..", "..", "kernel", "m2b-frame-probe",
                                             "src", "vectors.s"))
    parser.add_argument("--keep-scratch", action="store_true")
    args = parser.parse_args(argv)
    fragment = os.path.abspath(args.fragment)
    if not os.path.isfile(fragment):
        print("handler_check: no fragment source at %r" % fragment, file=sys.stderr)
        return 3
    pin = toolchain_pin(os.path.dirname(fragment))

    scratch = tempfile.mkdtemp(prefix="m2bf-handler.")
    try:
        env = dict(os.environ)
        if args.object:
            objects = [args.object]
        elif args.build or args.mutations:
            objects = [build(os.path.join(scratch, "base", "crate"), fragment,
                             os.path.join(scratch, "base"), env, pin)]
        else:
            parser.error("give one of --object, --build or --mutations")
        for path in objects:
            problems = audit(path, args.readobj, args.objdump)
            if problems:
                for sentence in problems:
                    print("handler_check: %s" % sentence, file=sys.stderr)
                print("handler_check: FAIL: %s is not the documented fragment"
                      % os.path.basename(path))
                return 1
            print("handler_check: the object is exactly the documented fragment "
                  "(ET_REL, %d text instructions, 16 slots)" % (2 + len(expected_handler()) + 28))

        if args.mutations:
            source = open(fragment, encoding="utf-8").read()
            for index, (name, edits, expectation) in enumerate(MUTATIONS):
                text = source
                if text.count(edits[0]) != 1:
                    print("handler_check: mutation %r matches %d times in vectors.s"
                          % (name, text.count(edits[0])), file=sys.stderr)
                    return 1
                text = text.replace(edits[0], edits[1])
                broken = os.path.join(scratch, "mut%d" % index)
                with open(os.path.join(scratch, "mut%d-vectors.s" % index), "w",
                          encoding="utf-8") as handle:
                    handle.write(text)
                try:
                    path = build(os.path.join(broken, "crate"),
                                 os.path.join(scratch, "mut%d-vectors.s" % index),
                                 broken, env, pin)
                except EnvironmentProblem as failure:
                    print("handler_check: mutation %r did not assemble: %s"
                          % (name, failure), file=sys.stderr)
                    return 1
                problems = audit(path, args.readobj, args.objdump)
                if not problems:
                    print("handler_check: mutation %r was ACCEPTED - the audit does "
                          "not refuse this broken source" % name, file=sys.stderr)
                    return 1
                if not any(expectation in sentence for sentence in problems):
                    print("handler_check: mutation %r was rejected, but not for the stated "
                          "reason (%r); first problem: %s"
                          % (name, expectation, problems[0]), file=sys.stderr)
                    return 1
                print("handler_check: rejected %s (%d problems)" % (name, len(problems)))
            print("handler_check: %d of %d mutations rejected for the stated reason"
                  % (len(MUTATIONS), len(MUTATIONS)))
        print("handler_check: PASS")
        return 0
    except EnvironmentProblem as failure:
        print("handler_check: environment problem: %s" % failure, file=sys.stderr)
        return 3
    finally:
        if args.keep_scratch:
            print("handler_check: scratch kept at %s" % scratch)
        else:
            shutil.rmtree(scratch, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
