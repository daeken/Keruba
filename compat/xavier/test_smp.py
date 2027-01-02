# SPDX-License-Identifier: MIT
"""The disk probes and initramfs must come from the same fresh build."""

import io
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'scripts'))
from xavier_linux import linux_smp, smp_archives


class ProbeArchives(unittest.TestCase):
    def test_ignores_loose_files_and_keeps_all_six_programs(self):
        current = {name: b'new-build-' + name.encode() + b'!\0' for name in linux_smp.PROBES}
        self.assertEqual(len(current), 6)

        def compile_in(folder, clang, linker):
            for name, program in current.items():
                (folder / (name + '.elf')).write_bytes(program)

        with tempfile.TemporaryDirectory() as out:
            for name in current:
                (Path(out) / (name + '.elf')).write_bytes(b'stale-program')
            with (patch.object(linux_smp, 'build_probes', compile_in),
                  patch.object(linux_smp.smoke, 'executable', str),
                  patch.object(linux_smp.smoke, 'linker_for', str)):
                result = smp_archives(b'busybox', out)
                self.assertEqual(result, smp_archives(b'busybox', out))
        self.assertNotIn(b'stale-program', result['smp.cpio'])
        with tarfile.open(fileobj=io.BytesIO(result['smp.tar'])) as tar:
            self.assertEqual(tar.getnames(), list(current))
            for entry in tar:
                self.assertTrue(entry.isfile())
                self.assertEqual(entry.mode, 0o755)
                data = tar.extractfile(entry).read()
                self.assertEqual(data, current[entry.name])
                self.assertEqual(result['smp.cpio'].count(data), 1)


if __name__ == '__main__':
    unittest.main()
