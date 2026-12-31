# SPDX-License-Identifier: MIT
"""Check the diagnostic fixture's offline payload and sector validation."""

import unittest

import build


class SharedPageTests(unittest.TestCase):
    def test_reports_one_clean_page_and_its_sector_range(self):
        self.assertEqual(build.inspect(b"36 \n" + b"A" * 4096), {
            "path": "/diagnostic-shared", "size_bytes": 4096, "block": 36,
            "first_sector_512": 288, "sector_count_512": 8,
        })

    def test_rejects_missing_ambiguous_and_out_of_bounds_blocks(self):
        for header in (b"", b"36 37\n", b"-1\n", b"0\n", b"4096\n", b"36 "):
            with self.subTest(header=header), self.assertRaises(ValueError):
                build.inspect(header + build.INITIAL_PAGE)

    def test_rejects_altered_short_or_extra_file_data(self):
        for data in (b"A" * 4095, b"A" * 4097, b"B" + b"A" * 4094 + b"C"):
            with self.subTest(length=len(data)), self.assertRaises(ValueError):
                build.inspect(b"36\n" + data)


if __name__ == "__main__":
    unittest.main()
