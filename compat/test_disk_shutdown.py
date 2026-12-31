# SPDX-License-Identifier: MIT
"""Exercise the disk shutdown check with synthetic serial captures."""
from pathlib import Path
import runpy
import unittest

HERE = Path(__file__).resolve().parent
ERRORS = (
    b'Keruba disk shutdown errno 5',
    b'Keruba disk shutdown errno 28, offline check required',
    b'Keruba disk shutdown errno 5, shared writeback failed, offline check required',
)


class DiskShutdownTests(unittest.TestCase):
    def test_diagnostic_is_recognized_as_it_appears_in_serial(self):
        check = runpy.run_path(str(HERE / 'disk_shutdown.py'))['disk_shutdown_error']
        for line in ERRORS:
            for ending in (b'\n', b'\r\n'):
                with self.subTest(line=line, ending=ending):
                    serial = b'workload passed' + ending + line + ending + b'Keruba power down\n'
                    self.assertEqual(check(serial), line.decode())
        self.assertIsNone(check(b"$ printf '%s' 'Keruba disk shutdown errno 5'\r\nKeruba power down\n"))
        self.assertIsNone(check(b'Keruba power down\n'))

    def test_alpine_ssh_stops_reporting_a_clean_shutdown(self):
        console = runpy.run_path(str(HERE / 'alpine/console.py'))
        check = console['check_shutdown']
        stop = b'Alpine console stopped\r\n'
        power = b'Keruba power down\n'
        for cpus in (1, 4):
            counters = (b'Keruba SMP outstanding_at_stop=0\nKeruba SMP parked=3 migrations=1\n'
                        if cpus > 1 else b'')
            check(stop + counters + power, 'Keruba', cpus, 0, 0)
            with self.subTest(cpus=cpus), self.assertRaisesRegex(console['ERROR'], 'disk shutdown errno'):
                check(stop + counters + ERRORS[2] + b'\n' + power, 'Keruba', cpus, 0, 0)

    def test_dropbear_disk_rejects_a_previously_accepted_poweroff_record(self):
        dropbear = runpy.run_path(str(HERE / 'dropbear/run-ssh-disk.py'))
        record = {'qemu_exit_before_cleanup': 0, 'poweroff': {'graceful': True, 'qemu_status': 0}}
        request = b'KERUBA-SSH v1 poweroff requested\n'
        end = b'Keruba power down\n'
        dropbear['check_poweroff'](record, request + end)
        with self.assertRaisesRegex(dropbear['RunError'], 'disk shutdown errno'):
            dropbear['check_poweroff'](record, request + ERRORS[1] + b'\n' + end)
        self.assertIs(record['poweroff']['graceful'], False)
        self.assertEqual(record['poweroff']['detail'], ERRORS[1].decode())
        self.assertEqual(record['poweroff']['qemu_status'], 0)

    def test_shared_disk_rejects_error_even_before_the_workload_markers(self):
        shared = runpy.run_path(str(HERE / 'ubuntu/shared_disk.py'))
        marker = shared['PREFIX']
        result = b''.join(marker + b'STAGE ' + stage + b'\n' for stage in shared['STAGES']['read'])
        result += marker + b'READ-PASS\nKeruba power down\n'
        shared['check_serial'](result, 'keruba', 1, 'read')
        with self.assertRaisesRegex(RuntimeError, 'disk shutdown errno'):
            shared['check_serial'](ERRORS[0] + b'\n' + result, 'keruba', 1, 'read')


if __name__ == '__main__':
    unittest.main()
