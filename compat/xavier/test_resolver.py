# SPDX-License-Identifier: MIT
"""Exercise the actual BusyBox init helper with temporary lease files."""

import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time
import unittest


class ResolverTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.link = root / 'resolv.conf'
        self.target = root / 'keruba-resolv.conf'
        self.source = root / 'pnp'
        self.source.write_text('#MANUAL\n')
        self.command = ['sh', Path(__file__).with_name('resolver.sh'),
                        self.link, self.target, self.source]

    def start(self):
        # Keep the test monitor in its own process group. The init helper
        # must return immediately, even before a lease has arrived.
        process = subprocess.Popen(self.command, start_new_session=True)
        self.addCleanup(self.stop, process)
        self.assertEqual(process.wait(timeout=5), 0)

    @staticmethod
    def stop(process):
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        process.wait(timeout=5)

    def update(self, config):
        temp = self.source.with_suffix('.new')
        temp.write_text(config)
        temp.replace(self.source)
        deadline = time.monotonic() + 7
        while self.link.read_text() != config and time.monotonic() < deadline:
            time.sleep(0.05)
        self.assertEqual(self.link.read_text(), config)
        self.assertEqual(self.link.stat().st_size, len(config))
        self.assertEqual(self.link.stat().st_mode & 0o777, 0o644)

    def test_new_changed_and_expired_lease(self):
        self.link.symlink_to(self.target)
        self.start()
        self.assertEqual(self.link.read_text(), '#MANUAL\n')
        self.update('#PROTO: DHCP\nnameserver 192.0.2.7\n')
        self.update('#PROTO: DHCP\nnameserver 192.0.2.9\nnameserver 192.0.2.8\n')
        self.update('#MANUAL\n')

    def test_local_configuration(self):
        self.link.write_text('nameserver 192.0.2.1\n')
        self.start()
        self.assertFalse(self.target.exists())
        self.assertEqual(self.link.read_text(), 'nameserver 192.0.2.1\n')

    def test_dangling_link(self):
        self.link.symlink_to(self.target.with_name('other'))
        self.start()
        self.assertFalse(self.target.exists())
        self.assertTrue(self.link.is_symlink())
        self.assertFalse(self.link.exists())

    def test_snapshot_must_not_be_a_second_link(self):
        self.link.symlink_to(self.target)
        self.target.symlink_to(self.source)
        self.assertEqual(subprocess.run(self.command, timeout=5).returncode, 1)
        self.assertTrue(self.target.is_symlink())
        self.assertEqual(self.source.read_text(), '#MANUAL\n')

    def test_monitor_relinquishes_replaced_link(self):
        self.link.symlink_to(self.target)
        self.start()
        self.link.unlink()
        self.link.write_text('local\n')
        self.source.write_text('#PROTO: DHCP\nnameserver 192.0.2.2\n')
        time.sleep(2.5)
        self.assertEqual(self.link.read_text(), 'local\n')
        self.assertEqual(self.target.read_text(), '#MANUAL\n')


if __name__ == '__main__':
    unittest.main()
