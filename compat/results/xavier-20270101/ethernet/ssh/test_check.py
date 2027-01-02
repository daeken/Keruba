# SPDX-License-Identifier: MIT
"""Negative tests for the sanitized SSH boot projection."""

import hashlib
import json
from pathlib import Path
import tempfile
import unittest

import check


class ProjectionTests(unittest.TestCase):
    def setUp(self):
        self.record = json.loads((check.HERE / "record.json").read_bytes())
        self.transcript = (check.HERE / "transcript.txt").read_text()

    def test_public_round_trip(self):
        check.check_public(self.record, self.transcript)

    def test_rejects_broken_ext4_chain(self):
        self.record["runs"][2]["ext4"]["before"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "ext4 image chain"):
            check.check_public(self.record, self.transcript)

    def test_rejects_modified_terminal_transcript(self):
        changed = self.transcript.replace("32 96", "32 95")
        with self.assertRaisesRegex(ValueError, "public transcript"):
            check.check_public(self.record, changed)

    def test_rejects_foreground_group_claim_in_regression(self):
        self.record["runs"][1]["console"]["post_ssh_serial"]["foreground_group"] = True
        with self.assertRaisesRegex(ValueError, "regression"):
            check.check_public(self.record, self.transcript)

    def test_rejects_mutated_and_escaping_archives(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch).resolve()
            recorded = b"recorded input"
            digest = hashlib.sha256(recorded).hexdigest()
            source = root / "input"
            source.write_bytes(recorded)
            sums = root / "SHA256SUMS"
            sums.write_text(f"{digest}  input\n")
            self.assertEqual(check.manifest(root, 1)[0], {"input": digest})
            source.write_bytes(b"mutated")
            with self.assertRaisesRegex(ValueError, "checksum differs"):
                check.manifest(root, 1)
            sums.write_text(f"{digest}  ../input\n")
            with self.assertRaisesRegex(ValueError, "invalid archive file entry"):
                check.manifest(root, 1)


if __name__ == "__main__":
    unittest.main()
