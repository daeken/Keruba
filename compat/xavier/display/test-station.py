#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Offline checks for serial state changes, input boundaries and the boot menu."""
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import station as s


BOOT = b'new boot\r\n[1]: "primary kernel"\r\n[8]: "Keruba desktop"\r\nEnter choice: '
ALPINE = BOOT + b'8\r\nSelected option: 8\r\n' + s.PROMPT + b'\x1b[6n'
SESSION = ALPINE + b'console;echo seat-exit=$?\r\n' + s.DESKTOP + s.READY.replace(b'\n', b'\r\n')


class StateTest(unittest.TestCase):
    def test_complete_menu(self):
        self.assertTrue(s.matching_menu(BOOT))
        for invalid in (BOOT[:-1], BOOT + b'1', BOOT + BOOT, BOOT.replace(b'8', b'7'),
                        BOOT.replace(b'primary', b'other'), BOOT[20:]):
            self.assertFalse(s.matching_menu(invalid))

    def test_shell(self):
        for suffix in (b'', b'Keruba GPU example\r\n'):
            self.assertTrue(s.prompt(ALPINE + suffix))
        self.assertTrue(s.prompt(ALPINE[:-4]))
        for noise in (b'echo ', b'\r\n', b'login: ', b'Keruba fatal\r\n' + s.PROMPT):
            self.assertFalse(s.prompt(ALPINE + noise))
        self.assertFalse(s.prompt(s.PROMPT))
        self.assertFalse(s.prompt(BOOT + ALPINE))
        self.assertFalse(s.prompt(SESSION))

    def test_input_requires_current_desktop(self):
        self.assertTrue(s.console_open(SESSION))
        self.assertTrue(s.console_open(SESSION + b'Keruba GPU example\r\n'))
        self.assertFalse(s.console_open(BOOT + s.READY))
        for invalid in (SESSION[:-1], SESSION + BOOT, ALPINE, s.DESKTOP + s.READY,
                        SESSION + s.READY, SESSION + s.PROMPT, SESSION + s.END):
            self.assertFalse(s.console_open(invalid))
        for marker in s.CLOSED:
            self.assertFalse(s.console_open(SESSION + marker))

    def test_new_bytes_and_recheck_at_write(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            log = path / 'rx'
            log.write_bytes(SESSION)
            (path / 'pid').write_text(str(os.getpid()))
            os.mkfifo(path / 'tx')
            controller = s.Serial(dict(recording=log, control=path, monitor_pid=os.getpid()))
            fd = os.open(path / 'tx', os.O_NONBLOCK | os.O_RDONLY)
            try:
                self.assertEqual(controller.read(), b'')
                with log.open('ab') as out:
                    out.write(SESSION)
                    out.flush()
                    controller.send(b'ab\r', s.console_open)
                    self.assertEqual(os.read(fd, 80), b'tx 61620d\n')
                    out.write(b'seat-exit=0\r\n' + s.PROMPT)
                    out.flush()
                    with self.assertRaises(s.Failure):
                        controller.send(b'ab\r', s.console_open)
                    self.assertEqual(os.read(fd, 80), b'')
                log.write_bytes(b'')
                with self.assertRaises(s.Failure):
                    controller.read()
            finally:
                os.close(fd)

    def test_exclusive_lease(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            fixture = path / 'fixture'
            fixture.write_text('{}')
            with (path / 'display.lock').open('a') as lease:
                s.fcntl.flock(lease, s.fcntl.LOCK_EX | s.fcntl.LOCK_NB)
                where = os.getcwd()
                try:
                    with patch('sys.argv', ['station', str(fixture), '--check']):
                        with self.assertRaisesRegex(s.Failure, 'already has a display session'):
                            s.main()
                finally:
                    os.chdir(where)


if __name__ == '__main__':
    unittest.main()
