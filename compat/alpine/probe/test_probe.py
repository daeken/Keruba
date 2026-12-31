# SPDX-License-Identifier: MIT
"""Host-only checks for the serial oracle and exclusive output paths."""
from pathlib import Path
import runpy
import tempfile
import unittest

RUN = runpy.run_path(str(Path(__file__).with_name('run.py')))


class ProbeTests(unittest.TestCase):
    def test_serial_oracle(self):
        payload = b'\r\n'.join(RUN['EXPECTED']) + b'\r\n'
        self.assertTrue(RUN['check_output'](b'guest prompt\r\n' + payload))
        self.assertFalse(RUN['check_output'](b'echo ' + payload.replace(b'\r\n', b' ')))
        self.assertFalse(RUN['check_output'](payload.replace(b'PROBE-STATUS=73', b'PROBE-STATUS=1')))
        self.assertFalse(RUN['check_output'](payload + payload))
        self.assertFalse(RUN['check_output'](payload + b'FAIL broken\r\n'))

    def test_reject_unbounded_timeout(self):
        for timeout in (0, -1, float('nan'), float('inf'), 301):
            with self.subTest(timeout=timeout), self.assertRaises(ValueError):
                RUN['run']('unused', 'unused', 'unused', 'unused', timeout=timeout)

    def test_existing_output_is_not_modified(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / 'existing'
            out.mkdir()
            marker = out / 'marker'
            marker.write_bytes(b'unchanged')
            with self.assertRaises(FileExistsError):
                RUN['image'](out, RUN['FIXTURE']['ARCHIVE'])
            with self.assertRaises(FileExistsError):
                RUN['BUILD']['build'](out, RUN['FIXTURE']['ARCHIVE'])
            self.assertEqual(marker.read_bytes(), b'unchanged')
            self.assertEqual(list(out.iterdir()), [marker])


if __name__ == '__main__':
    unittest.main()
