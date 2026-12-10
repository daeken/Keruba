#!/usr/bin/env python3
"""Synthetic loader-view regression for the M2b static check's section binding.

The linked image is one example of a section/PT_LOAD view; it does not exercise
the rejection arms. These cases build views by hand -- no image, no toolchain,
no disassembler -- and pin what `bind_sections` must accept and reject:

* one LOAD may back several contiguous sections, each through the offset
  relation sh_offset == p_offset + (sh_addr - p_vaddr);
* a section split across two LOADs, an ambiguous overlap, a broken offset
  relation, a missing file extent, NOBITS inside file-backed bytes, and NOBITS
  beyond p_memsz are each rejected;
* a NOBITS section inside the memory range and outside the file bytes is
  accepted, while the same view with a file-backed section there is not.

It also pins the compiler-override refusal: each of the five variables cargo
honours is refused with its name and value, a blank value counts as unset, and
`main` reports the refusal as an environment problem before it looks at the
image path, so a caller-chosen compiler cannot reach the version check or the
disassembler this audit pins.

Run with `python3 scripts/m2b_activation_static_test.py`; exit 0 means every
case behaved as reviewed. The build script runs it before the image check.
"""

import contextlib
import io
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import m2b_activation_static as check  # noqa: E402

BASE = 0x0000_0000_4000_0000


def section(name, sh_type, address, offset, size, flags=check.SHF_ALLOC):
    return (name, sh_type, flags, address, offset, size)


class SectionBinding(unittest.TestCase):
    def test_one_load_backs_contiguous_sections(self):
        loads = [(5, 0x1000, BASE, 0x2000, 0x2000)]
        sections = [section(".a", check.SHT_PROGBITS, BASE, 0x1000, 0x1000),
                    section(".b", check.SHT_PROGBITS, BASE + 0x1000, 0x2000, 0x1000)]
        self.assertEqual(check.bind_sections(loads, sections, 0x3000),
                         {".a": 0, ".b": 0})

    def test_section_split_across_two_loads_is_rejected(self):
        loads = [(5, 0x1000, BASE, 0x1000, 0x1000),
                 (6, 0x2000, BASE + 0x1000, 0x1000, 0x1000)]
        sections = [section(".split", check.SHT_PROGBITS, BASE + 0x800, 0x1800, 0x1000)]
        with self.assertRaises(check.CheckFailure):
            check.bind_sections(loads, sections, 0x3000)

    def test_offset_relation_is_required(self):
        loads = [(5, 0x1000, BASE, 0x2000, 0x2000)]
        sections = [section(".shifted", check.SHT_PROGBITS, BASE + 0x100, 0x1108, 0x100)]
        with self.assertRaises(check.CheckFailure):
            check.bind_sections(loads, sections, 0x3000)

    def test_ambiguous_overlap_is_rejected(self):
        loads = [(5, 0x1000, BASE, 0x1000, 0x1000),
                 (5, 0x1000, BASE, 0x1000, 0x1000)]
        sections = [section(".double", check.SHT_PROGBITS, BASE, 0x1000, 0x100)]
        with self.assertRaises(check.CheckFailure):
            check.bind_sections(loads, sections, 0x3000)

    def test_missing_file_extent_is_rejected(self):
        loads = [(5, 0x1000, BASE, 0x2000, 0x2000)]
        sections = [section(".truncated", check.SHT_PROGBITS, BASE + 0x1800, 0x2800, 0x800)]
        with self.assertRaises(check.CheckFailure):
            check.bind_sections(loads, sections, 0x2000)

    def test_nobits_inside_file_bytes_is_rejected(self):
        loads = [(6, 0x1000, BASE, 0x1000, 0x3000)]
        sections = [section(".bss", check.SHT_NOBITS, BASE + 0x800, 0, 0x100)]
        with self.assertRaises(check.CheckFailure):
            check.bind_sections(loads, sections, 0x2000)

    def test_nobits_beyond_memsz_is_rejected(self):
        loads = [(6, 0x1000, BASE, 0x1000, 0x1000)]
        sections = [section(".stack", check.SHT_NOBITS, BASE + 0xF00, 0, 0x200)]
        with self.assertRaises(check.CheckFailure):
            check.bind_sections(loads, sections, 0x2000)

    def test_nobits_outside_file_bytes_is_accepted(self):
        loads = [(6, 0x1000, BASE, 0x8, 0x3000)]
        sections = [section(".data", check.SHT_PROGBITS, BASE, 0x1000, 0x8),
                    section(".bss", check.SHT_NOBITS, BASE + 0x8, 0x1008, 0x100)]
        self.assertEqual(check.bind_sections(loads, sections, 0x2000),
                         {".data": 0, ".bss": 0})
        displaced = [section(".bss", check.SHT_PROGBITS, BASE + 0x8, 0x1008, 0x100)]
        with self.assertRaises(check.CheckFailure):
            check.bind_sections(loads, displaced, 0x2000)

    def test_unallocated_sections_are_ignored(self):
        loads = [(5, 0x1000, BASE, 0x1000, 0x1000)]
        sections = [section(".symtab", check.SHT_SYMTAB, 0, 0x2000, 0x18, 0)]
        self.assertEqual(check.bind_sections(loads, sections, 0x3000), {})


class CompilerOverride(unittest.TestCase):
    """The audit pins the compiler `PATH` resolves and refuses an override."""

    VARIABLES = (*check.COMPILER_SELECTOR_VARIABLES,
                 *check.COMPILER_WRAPPER_VARIABLES)

    def test_nothing_set_is_no_problem(self):
        self.assertIsNone(check.compiler_override_problem({}))

    def test_each_variable_is_refused(self):
        for name in self.VARIABLES:
            with self.subTest(variable=name):
                problem = check.compiler_override_problem({name: "/opt/other/rustc"})
                self.assertIn(name, problem)
                self.assertIn("/opt/other/rustc", problem)
                self.assertIn("unset", problem)
                self.assertIn("PATH", problem)

    def test_blank_value_counts_as_unset(self):
        self.assertIsNone(check.compiler_override_problem(
            {name: "  \t " for name in self.VARIABLES}))

    def test_main_refuses_before_it_reads_the_image(self):
        saved = {name: os.environ.get(name) for name in self.VARIABLES}
        for name in self.VARIABLES:
            os.environ.pop(name, None)
        os.environ["RUSTC"] = "/opt/other/rustc"
        complaint = io.StringIO()
        try:
            with contextlib.redirect_stderr(complaint):
                status = check.main(["m2b_activation_static.py",
                                     "/nonexistent/image"])
        finally:
            for name, value in saved.items():
                if value is None:
                    os.environ.pop(name, None)
                else:
                    os.environ[name] = value
        self.assertEqual(status, check.EXIT_ENV)
        message = complaint.getvalue()
        self.assertIn("environment problem", message)
        self.assertIn("`RUSTC` is set to '/opt/other/rustc'", message)
        self.assertNotIn("no such file", message)


if __name__ == "__main__":
    unittest.main(verbosity=1)
