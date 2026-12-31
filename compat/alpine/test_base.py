# SPDX-License-Identifier: MIT
import hashlib
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

BASE = runpy.run_path(str(Path(__file__).with_name('base.py')))
WORK = Path(__file__).resolve().parents[2] / 'target/alpine-fixtures'


class AlpineBase(unittest.TestCase):
    def test_inputs_are_unique_and_keep_guest_packages_separate(self):
        inputs = list(BASE['inputs'](BASE['CACHE']))
        self.assertEqual(len(inputs), 18)
        self.assertEqual(len({p for p, *_ in inputs}), 18)
        self.assertEqual(len({dest for *_, dest in inputs}), 18)
        extras = {Path(name).name.rsplit('-', 2)[0] for *_, name in inputs if name.startswith('extras/')}
        self.assertEqual(extras, {'ed', 'jq', 'tree', 'oniguruma'})
        self.assertTrue(all('v3.25/' in url and len(digest) == 64 for _, url, digest, _ in inputs))

    def test_existing_data_is_never_replaced(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            output = root / 'root.img'
            output.write_bytes(b'existing')
            with self.assertRaises(FileExistsError):
                BASE['create'](output, root)
            self.assertEqual(output.read_bytes(), b'existing')
            archive = root / BASE['MINI']['ARCHIVE'].name
            archive.write_bytes(b'unexpected')
            with patch('urllib.request.urlopen') as url, patch('subprocess.run') as run:
                with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                    BASE['fetch'](root)
                with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                    BASE['stage'](root)
                url.assert_not_called()
                run.assert_not_called()
            self.assertEqual(archive.read_bytes(), b'unexpected')

    def test_base_creation_is_offline_and_repeatable(self):
        if not all(path.exists() for path, *_ in BASE['inputs'](BASE['CACHE'])):
            self.skipTest('run compat/alpine/base.py fetch first')
        WORK.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=WORK) as folder, patch('urllib.request.urlopen') as url:
            a, b = (Path(folder) / x for x in ('a.img', 'b.img'))
            digest = BASE['create'](a)
            self.assertEqual(digest, BASE['create'](b))
            self.assertEqual(a.stat().st_size, 64 << 20)
            for img in (a, b):
                with img.open('rb') as raw:
                    self.assertEqual(hashlib.file_digest(raw, 'sha256').hexdigest(), digest)
            url.assert_not_called()


if __name__ == '__main__':
    unittest.main()
