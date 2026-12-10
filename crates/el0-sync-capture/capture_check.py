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


def run(argv, cwd=None, env=None):
    return subprocess.run(argv, capture_output=True, text=True, cwd=cwd, env=env)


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
    return {
        "header": record["ElfHeader"],
        "sections": [entry["Section"] for entry in record["Sections"]],
        "symbols": [entry["Symbol"] for entry in record["Symbols"]],
        "relocations": [reloc["Relocation"]
                        for group in record.get("Relocations", [])
                        for reloc in group["Relocs"]],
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


def registers(operands):
    return re.findall(r"\bx(\d+)\b", operands)


def frame_offset(operands):
    match = re.search(r"\[sp(?:, #(0x[0-9a-f]+|\d+))?\]", operands)
    if not match:
        return None
    return int(match.group(1), 0) if match.group(1) else 0


def expected_sequence():
    """The exact instruction sequence §2 of the document specifies.

    Relocation-bearing instructions are checked against their relocations, so
    their operands are `None` here.
    """
    sequence = [("sub", "sp, sp, #0x120")]
    for pair in range(15):
        low = 2 * pair
        sequence.append(("stp", "x%d, x%d, [sp%s]"
                         % (low, low + 1, "" if low == 0 else ", #0x%x" % (8 * low))))
    sequence.append(("str", "x30, [sp, #0xf0]"))
    for sysreg, slot in SPECIALS:
        sequence.append(("mrs", "x0, %s" % sysreg))
        sequence.append(("str", "x0, [sp, #0x%x]" % slot))
    sequence.append(("mov", "x0, sp"))
    sequence += [("adrp", None), ("add", None), ("mov", "x30, x1"), ("b", None), ("b", None)]
    return sequence


def audit(elf, readobj, objdump):
    """Return a list of problems; empty means the object is the documented fragment."""
    problems = []
    facts = elf_facts(elf, readobj)
    header, sections, symbols, relocations = (facts["header"], facts["sections"],
                                              facts["symbols"], facts["relocations"])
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

    allocated = [s["Name"]["Name"] for s in sections
                 if any(f["Name"] == "SHF_ALLOC" for f in s["Flags"]["Flags"])]
    if allocated != [".text"]:
        problems.append("allocated sections are %r, not exactly ['.text']" % (allocated,))
    expected = expected_sequence()
    text = [s for s in sections if s["Name"]["Name"] == ".text"]
    if text and text[0]["Size"] != 4 * len(expected):
        problems.append(".text is %d bytes, not %d (one word per instruction)"
                        % (text[0]["Size"], 4 * len(expected)))

    defined = {s["Name"]["Name"]: s for s in symbols
               if s["Section"]["Name"] != "Undefined"}
    undefined = [s["Name"]["Name"] for s in symbols
                 if s["Section"]["Name"] == "Undefined" and s["Name"]["Name"]]
    if undefined != [CONTINUATION]:
        problems.append("undefined symbols are %r, not exactly ['%s']"
                        % (undefined, CONTINUATION))

    entry = defined.get(ENTRY)
    if entry is None:
        problems.append("%s is not defined here" % ENTRY)
    else:
        if (entry["Binding"]["Name"], entry["Type"]["Name"]) != ("Global", "Function"):
            problems.append("%s is %s/%s, not a global function"
                            % (ENTRY, entry["Binding"]["Name"], entry["Type"]["Name"]))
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
        if park["Size"] != 4:
            problems.append("%s is %d bytes, not one instruction" % (PARK, park["Size"]))

    if len(relocations) != 3:
        problems.append("expected exactly 3 relocations, found %d" % len(relocations))
    branches = [r for r in relocations if r["Type"]["Name"] == "R_AARCH64_JUMP26"]
    if len(branches) != 1:
        problems.append("expected exactly one R_AARCH64_JUMP26, found %d" % len(branches))
    elif branches[0]["Symbol"]["Name"] != CONTINUATION:
        problems.append("the branch relocates to %r, not to %s"
                        % (branches[0]["Symbol"]["Name"], CONTINUATION))
    halves = [r for r in relocations if r["Type"]["Name"] in
              ("R_AARCH64_ADR_PREL_PG_HI21", "R_AARCH64_ADD_ABS_LO12_NC")]
    if len(halves) != 2:
        problems.append("expected the two park-address halves, found %d" % len(halves))
    elif park is not None and any(r["Addend"] != park["Value"] for r in halves):
        problems.append("the park-address halves do not both point at 0x%x" % park["Value"])
    stray = [r for r in relocations if r["Symbol"]["Name"] not in (".text", CONTINUATION)]
    if stray:
        problems.append("relocations against something other than .text or the continuation: %r"
                        % [(r["Type"]["Name"], r["Symbol"]["Name"]) for r in stray])

    if len(instructions) != len(expected):
        problems.append("the fragment is %d instructions, not %d"
                        % (len(instructions), len(expected)))
    for index, (mnemonic, operands) in enumerate(expected):
        if index >= len(instructions):
            break
        actual = instructions[index]
        if actual["mnemonic"] != mnemonic:
            problems.append("instruction %d is '%s %s', expected '%s'"
                            % (index, actual["mnemonic"], actual["operands"], mnemonic))
        elif operands is not None and actual["operands"] != operands:
            problems.append("instruction %d is '%s %s', expected '%s %s'"
                            % (index, mnemonic, actual["operands"], mnemonic, operands))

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
]


def main(argv):
    parser = argparse.ArgumentParser(description="static audit of the capture fragment")
    parser.add_argument("--object")
    parser.add_argument("--build", action="store_true")
    parser.add_argument("--mutations", action="store_true")
    parser.add_argument("--readobj", required=True)
    parser.add_argument("--objdump", required=True)
    parser.add_argument("--crate", default=os.path.dirname(os.path.abspath(__file__)))
    parser.add_argument("--keep-scratch", action="store_true")
    args = parser.parse_args(argv)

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
            for index, (name, (old, new), expectation) in enumerate(MUTATIONS):
                if source.count(old) != 1:
                    print("capture_check: mutation %r matches %d times in src/capture.S"
                          % (name, source.count(old)), file=sys.stderr)
                    return 1
                broken = os.path.join(scratch, "mut%d" % index, "crate")
                os.makedirs(os.path.join(broken, "src"))
                shutil.copy(os.path.join(args.crate, "Cargo.toml"), broken)
                shutil.copy(os.path.join(args.crate, "src", "lib.rs"),
                            os.path.join(broken, "src"))
                if toolchain_pin:
                    shutil.copy(toolchain_pin, os.path.join(broken, "rust-toolchain.toml"))
                with open(os.path.join(broken, "src", "capture.S"), "w",
                          encoding="utf-8") as handle:
                    handle.write(source.replace(old, new))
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
        print("capture_check: PASS")
        return 0
    finally:
        if args.keep_scratch:
            print("capture_check: scratch kept at %s" % scratch)
        else:
            shutil.rmtree(scratch, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
