# SPDX-License-Identifier: MIT
"""Synthetic records for the opt-in observer; no guest or QEMU needed."""
from pathlib import Path
import json
import runpy
import struct
import tempfile
import unittest

TEST = runpy.run_path(str(Path(__file__).with_name('check.py')))
DIAG = TEST['DIAG']
RING, ACTIVE = DIAG['RING'], DIAG['ACTIVE']
WIDTH = DIAG['WIDTH']


def record():
    words = [0] * (DIAG['LENGTH'] // 8)
    words[:4] = [int.from_bytes(DIAG['MAGIC'], 'little'), 1, 4, 16]
    return words


def raw(words):
    return struct.pack(f'<{len(words)}Q', *words)


def event(seq, kind):
    return [seq, 2, kind, 0, 1, 4, 3, 0, 63, 1, 0, 2, 107, 101, 4, 1]


def blocked():
    words = record()
    words[4] = 2
    words[64 + 5*3] = 1
    words[64 + 7*3] = 1
    words[RING:RING+WIDTH] = event(1, 1)
    words[RING+WIDTH:RING+2*WIDTH] = event(2, 2)
    words[ACTIVE:ACTIVE+WIDTH] = event(2, 2)
    return words


class Diagnostics(unittest.TestCase):
    def test_pool_lifetime_extension_and_legacy_record(self):
        words = blocked()
        old = DIAG['decode'](raw(words))
        self.assertNotIn('pool_stage', old)
        self.assertEqual(tuple(old['pools']), DIAG['POOLS'])
        self.assertNotIn('initial', old['pools']['tasks'])
        for i, index in enumerate((60, 61, 62, 94, 95)):
            words[index] = (65536 + i * 2) | ((65537 + i * 2) << 32)
        words[88:94] = [1, 2, 16, 0, 1, 512]
        for stage, name in enumerate(('initial', 'before-drain', 'drained'), start=1):
            words[39] = stage
            report = DIAG['decode'](raw(words))
            self.assertEqual(report['pool_stage'], name)
            pools = report['pools']
            self.assertEqual([p['initial'] for p in pools.values()], list(range(65536, 65546)))
            self.assertEqual(pools['processes']['peak'], 2)
            self.assertEqual(pools['shared_pages']['capacity'], 512)
        words[39] = 4
        with self.assertRaisesRegex(ValueError, 'invalid pool stage'):
            DIAG['decode'](raw(words))

    def test_decode_and_identify_pending_read_without_serial(self):
        report = DIAG['decode'](raw(blocked()))
        report['arch'] = 'x86_64'
        self.assertEqual(TEST['classify'](report), 'blocked-read')
        TEST['validate'](report, 'blocked-read', 4)
        self.assertEqual(report['active'][0]['elapsed_ns'], 6)
        report['active'][0]['call'] = 3
        with self.assertRaisesRegex(ValueError, 'call identity'):
            TEST['validate'](report, 'blocked-read', 4)

    def test_stopped_during_retry_and_panic_hook(self):
        words = blocked()
        words[ACTIVE + 2] = 8
        self.assertEqual(TEST['classify'](DIAG['decode'](raw(words))), 'blocked-read')
        words[63] = 1
        self.assertEqual(TEST['classify'](DIAG['decode'](raw(words))), 'panic')

    def test_ticket_retained_for_an_unreturned_worker(self):
        words = blocked()
        base = DIAG['TICKETS'] + 8
        words[base:base+8] = [8, 1, 7, 3, 99, 0, 0, 1]
        report = DIAG['decode'](raw(words))
        self.assertEqual(report['tickets'][0]['epoch'], 8)
        self.assertEqual(report['tickets'][0]['space_generation'], 3)
        with self.assertRaisesRegex(ValueError, 'ticket'):
            TEST['validate'](report, 'blocked-read', 4)

    def test_xavier_64_tasks_append_after_the_eighth_cpu_ticket(self):
        words = blocked()
        words.extend([0] * (4 * 8 + 32 * WIDTH))
        words[2:4] = [8, 64]
        end = DIAG['EXTRA_ACTIVE']
        words[end-8:end] = [123, 63, 7, 3, 99, 0, 0, 1]
        for slot in (31, 32, 63):
            start = ACTIVE + slot * WIDTH if slot < 32 else end + (slot - 32) * WIDTH
            words[start:start+WIDTH] = event(2, 2)
            words[start+3] = slot
        words[RING+3] = 63
        report = DIAG['decode'](raw(words))
        self.assertEqual([e['slot'] for e in report['active']], [0, 31, 32, 63])
        self.assertEqual(report['history'][0]['slot'], 63)
        self.assertEqual(report['tickets'][0]['epoch'], 123)
        with self.assertRaisesRegex(ValueError, 'invalid diagnostic header'):
            DIAG['decode'](raw(words[:end]))
        words[RING+3] = 64
        with self.assertRaisesRegex(ValueError, 'invalid event'):
            DIAG['decode'](raw(words))

    def test_xavier_extra_tickets_preserve_active_calls_and_history(self):
        words = blocked()
        legacy_words = len(words)
        words.extend([0] * (4 * 8))
        words[2] = 8
        for cpu in range(1, 8):
            base = 96 + cpu * 8 if cpu < 4 else legacy_words + (cpu - 4) * 8
            words[base:base+8] = [cpu + 10, 1, 7, 3, 99, 0, 0, 1]
        words[ACTIVE + 6] = 7
        words[RING + WIDTH + 6] = 7

        report = DIAG['decode'](raw(words))
        self.assertEqual(report['cpus'], 8)
        self.assertEqual([(row['cpu'], row['epoch']) for row in report['tickets']],
                         [(cpu, cpu + 10) for cpu in range(1, 8)])
        self.assertEqual([row['cpu'] for row in report['history']], [3, 7])
        self.assertEqual(report['active'][0]['cpu'], 7)

        with self.assertRaisesRegex(ValueError, 'invalid diagnostic header'):
            DIAG['decode'](raw(words[:legacy_words]))
        words[ACTIVE + 6] = 8
        with self.assertRaisesRegex(ValueError, 'invalid event'):
            DIAG['decode'](raw(words))

    def test_missing_and_torn_records(self):
        data = raw(blocked())
        for invalid in (data[:-1], b'\0'*len(data)):
            with self.assertRaises(ValueError):
                DIAG['decode'](invalid)
        for changed in (0, 9, 2):
            words = blocked()
            words[RING] = changed
            with self.assertRaises(ValueError):
                DIAG['decode'](raw(words))
        words = record()
        count = DIAG['CAPACITY']
        words[4] = count
        for i in range(1, count):
            start = RING + WIDTH*i
            words[start:start+WIDTH] = event(i+1, 1)
        result = DIAG['decode'](raw(words))
        self.assertEqual(result['incomplete'], [1])
        self.assertEqual(len(result['history']), count-1)

    def test_first_error_independent_of_latest_errno_and_poweroff(self):
        words = record()
        words[1] = 4
        words[56:58] = [1, 5]
        self.assertEqual(TEST['classify'](DIAG['decode'](raw(words))), 'shutdown-failure')
        words[32] = 5
        self.assertEqual(TEST['classify'](DIAG['decode'](raw(words))), 'deferred-failure')
        words[1] = 3
        with self.assertRaises(ValueError):
            TEST['classify'](DIAG['decode'](raw(words)))

    def test_block_timeout_rejects_even_an_otherwise_clean_run(self):
        with self.assertRaisesRegex(ValueError, 'block timeout'):
            TEST['check_terminal']([b'Keruba block timeout op=write', b'Keruba power down'], 'fd-limit')

    def test_failures_end_with_exact_error_and_never_publish_clean_poweroff(self):
        check = TEST['check_terminal']
        clean = b'Keruba power down'
        for case, stage in (('deferred-failure', b'shared writeback failed, '),
                            ('shutdown-failure', b'')):
            error = b'Keruba disk shutdown errno 5, ' + stage + b'offline check required'
            self.assertEqual(check([b'Keruba init wait status 0', error], case), error.decode())
            for wrong in ([error, clean], [clean, error], [error, error], [error, b'more'],
                          [clean], [error.replace(b'5,', b'9,')], [b'Keruba panic', error]):
                with self.subTest(case=case, wrong=wrong), self.assertRaises(ValueError):
                    check(wrong, case)
            other = 'shutdown-failure' if stage else 'deferred-failure'
            with self.assertRaisesRegex(ValueError, 'wrong forced'):
                check([error], other)
            with self.assertRaisesRegex(ValueError, 'unexpected shutdown'):
                check([error, clean], 'shared-write')

    def test_normal_poweroff_and_a_live_timeout_have_different_terminal_states(self):
        check = TEST['check_terminal']
        clean = b'Keruba power down'
        self.assertIsNone(check([b'DIAG blocked-read ready'], 'blocked-read'))
        with self.assertRaisesRegex(ValueError, 'blocked reader'):
            check([clean], 'blocked-read')
        for case in ('fd-limit', 'shared-write'):
            self.assertEqual(check([clean], case), clean.decode())
            for wrong in ([], [clean, clean], [clean, b'late']):
                with self.subTest(case=case, wrong=wrong), self.assertRaisesRegex(ValueError, 'poweroff'):
                    check(wrong, case)

    def test_forced_failure_changes_only_the_private_disk_backend(self):
        disk = {'driver':'raw', 'read-only':False, 'file':{'driver':'file', 'filename':'private.img'}}
        command = ['qemu', '-blockdev', json.dumps(disk)]
        changed = TEST['fail_flush'](command, 3)
        self.assertEqual(json.loads(command[2]), disk)
        layer = json.loads(changed[2])['file']
        self.assertEqual(layer['image'], disk['file'])
        self.assertEqual(layer['inject-error'][0]['state'], 3)
        self.assertTrue(layer['inject-error'][0]['once'])
        with self.assertRaises(ValueError):
            TEST['fail_flush'](command, 1)

    def test_private_ram_is_removed_on_success_and_failure(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root)
            kernel = path / 'kernel'
            kernel.write_bytes(b'fixture')
            sidecar = DIAG['sidecar'](kernel)
            spec = dict(schema='keruba-diagnostics-layout/1', offset=4096, size=DIAG['LENGTH'],
                        arch='x86_64', kernel_sha256=DIAG['digest'](kernel))
            sidecar.write_text(json.dumps(spec))
            argv = ['qemu','-kernel',str(kernel),'-m','512M','-machine','q35']
            with DIAG['recording'](argv, path) as changed:
                obj = json.loads(changed[2])
                ram = Path(obj['mem-path'])
                self.assertEqual(obj['size'], 512 << 20)
                self.assertEqual(ram.stat().st_mode & 0o777, 0o600)
                with ram.open('r+b') as data:
                    data.write(b'outside the record')
                    data.seek(spec['offset'])
                    data.write(raw(blocked()))
            self.assertFalse(ram.exists())
            report = path / 'diagnostics.json'
            self.assertNotIn('outside the record', report.read_text())
            self.assertEqual(TEST['classify'](json.loads(report.read_bytes())), 'blocked-read')
            report.unlink()
            with self.assertRaisesRegex(RuntimeError, 'stop'):
                with DIAG['recording'](argv, path) as changed:
                    ram = Path(json.loads(changed[2])['mem-path'])
                    raise RuntimeError('stop')
            self.assertFalse(ram.exists())
            kernel.write_bytes(b'another image')
            with self.assertRaisesRegex(ValueError, 'wrong diagnostic kernel'):
                DIAG['load_layout'](kernel)


if __name__ == '__main__':
    unittest.main()
