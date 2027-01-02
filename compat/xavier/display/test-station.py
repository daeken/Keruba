#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Offline checks for serial state changes, input boundaries and the boot menu."""
import io
import os
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import Mock, call, patch

import station as s

with patch.object(sys, "path", [str(Path(__file__).resolve().parents[1]), *sys.path]):
    import ssh_peer as peer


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

    def test_network_lease_can_follow_early_prompt(self):
        ctrl = object.__new__(s.Controller)
        ctrl.pin = {k: k for k in ('keruba-desktop', 'dropbear', 'dropbearkey')}
        ctrl.board = '192.0.2.7'
        info = b'Linux 6-keruba AArch64\n' + b''.join(
            f'{k}  /usr/local/bin/{k}\n'.encode() for k in ctrl.pin)
        ok = b'prepare-exit=0\n'
        ctrl.serial = Mock()
        ctrl.stopping = Mock(return_value=False)
        with patch.object(s, 'status'), patch.object(s.time, 'sleep'):
            ctrl.serial.command.side_effect = [info, ok, b'', b'    inet 192.0.2.7/24\n']
            ctrl.prepare()
            self.assertEqual(ctrl.serial.command.call_args_list[-2:], [call('ip -4 addr')] * 2)
            ctrl.serial.command.side_effect = [info, ok] + [b'inet 192.0.2.70/24\n'] * 12
            with self.assertRaisesRegex(s.Failure, 'Ethernet'):
                ctrl.prepare()

    def test_cancel_before_reboot(self):
        ctrl = object.__new__(s.Controller)
        ctrl.board_action = Mock()
        ctrl.stopping = Mock(return_value=True)
        with patch.object(s, 'status'):
            ctrl.boot()
        ctrl.board_action.assert_called_once_with('check')

    def test_tide_files_verified_before_boot(self):
        config = dict(board="192.0.2.7", host="192.0.2.1", sha256={})
        with tempfile.TemporaryDirectory() as work, patch.object(s, "Serial"):
            def fixture(key):
                program = Path(work) / key
                program.write_bytes(key.encode())
                config[key] = str(program)
                config["sha256"][key] = s.sha256(program.read_bytes()).hexdigest()
            for name in ("preflight", "peer", "capture", "launcher"):
                fixture(name)
            self.assertEqual(s.Controller(config).tide, [])
            for name, _ in s.TIDE:
                fixture(name)
                with self.assertRaises(s.Failure):
                    s.Controller(config)
            fixture("pointer")
            self.assertEqual([p.name for p in s.Controller(config).tide], ["tide", "shader", "play"])
            Path(config["shader"]).write_bytes(b"other")
            with self.assertRaisesRegex(s.Failure, "missing or changed"):
                s.Controller(config)

    def test_optional_pointer_bundle(self):
        with self.assertRaises(ValueError):
            peer.bundle(b'launch', b'pub', pointer=b'mouse')
        with self.assertRaises(ValueError):
            peer.bundle(b'launch', b'pub', b'capture', tide=(b'c', b'p', b's'))
        with self.assertRaises(ValueError):
            peer.bundle(b'launch', b'pub', b'capture', b'mouse', (b'c', b'p'))
        members = {'authorized_keys': (0o600, b'pub'), 'ssh-once': (0o700, b'launch')}
        for display, pointer, tide in ((None, None, None), (b'capture', None, None),
                                       (b'capture', b'mouse', None),
                                       (b'capture', b'mouse', (b'client', b'shader', b'run'))):
            if display:
                members['display-capture'] = (0o700, display)
            if pointer:
                members['keruba-seat-pixel'] = (0o700, pointer)
            if tide:
                members.update({'tide-client': (0o700, b'client'), 'tide.ptx': (0o600, b'shader'),
                                'play-tide': (0o700, b'run')})
            files = peer.bundle(b'launch', b'pub', display, pointer, tide)
            with tarfile.open(fileobj=io.BytesIO(files)) as archive:
                self.assertEqual(archive.getnames(), list(members))
                for item in archive:
                    self.assertTrue(item.isfile())
                    self.assertEqual((item.mode, archive.extractfile(item).read()), members[item.name])

    def test_pointer_requires_session_acknowledgement(self):
        ack = b'Keruba virtual pointer ready 1920x1080\r\n'
        events = [b'\x1b[<0;1;', b'1M', b'\x1b[<0;1920;1080m', s.STOP, b'ignored']
        for enabled, tide, earlier, new, active in (
                (True, True, b'', ack, True), (True, False, b'', ack, True), (False, False, b'', ack, False),
                (True, True, ack, b'', False), (True, False, b'', b'echo ' + ack, False)):
            ctrl = object.__new__(s.Controller)
            ctrl.pointer = 'pixel' if enabled else None
            ctrl.tide = ['client', 'shader', 'play'] if tide else []
            ctrl.host, ctrl.board = '192.0.2.1', '192.0.2.7'
            ctrl.cancelled = False
            ctrl.stopping = Mock(return_value=False)
            ctrl.client = Mock()
            ctrl.client.poll.return_value = None
            ctrl.input = Mock(side_effect=events if active else [s.STOP])
            ctrl.serial = Mock()
            ctrl.serial.data = SESSION.replace(s.DESKTOP, s.DESKTOP + new)
            ctrl.serial.read.side_effect = [earlier] + [ctrl.serial.data] * len(events)
            ctrl.serial.command.return_value = b'pixel-args=6\nhost-sent\nviewer=12\n'
            with patch.object(s, 'report') as log, patch.object(s.time, 'sleep'):
                ctrl.console()
            control = [k for k in log.call_args_list if k in (call('POINTER'), call('TIDE'), call('READY'))]
            options = [call('POINTER')] + ([call('TIDE')] if tide else []) if active else []
            self.assertEqual(control, options + [call('READY')])
            self.assertEqual(ctrl.serial.send.call_args_list[1:],
                             [call(b, s.console_open) for b in events[:3]] if active else [])
            program = b'"$@"' if enabled else b'keruba-desktop console'
            self.assertIn(program, ctrl.serial.send.call_args_list[0].args[0])

    def test_no_bytes_after_stop(self):
        for events in ([b'a', s.STOP, b'echo'], [b'a', b'\x1d', b'xecho']):
            ctrl = object.__new__(s.Controller)
            ctrl.pointer = None
            ctrl.tide = []
            ctrl.host, ctrl.board = '192.0.2.1', '192.0.2.7'
            ctrl.cancelled = False
            ctrl.stopping = Mock(return_value=False)
            ctrl.client = Mock()
            ctrl.client.poll.return_value = None
            ctrl.input = Mock(side_effect=events)
            ctrl.serial = Mock()
            ctrl.serial.data = SESSION
            ctrl.serial.read.return_value = SESSION
            ctrl.serial.command.return_value = b'host-sent\nviewer=12\n'
            with patch.object(s, 'report'), patch.object(s.time, 'sleep'):
                ctrl.console()
            self.assertEqual(ctrl.serial.send.call_args_list[1:], [call(b'a', s.console_open)])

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
