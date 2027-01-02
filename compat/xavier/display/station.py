#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run one explicitly requested Keruba display session on a dedicated Xavier.

Run on the trusted serial host. Paths and addresses come from a private,
operator-provisioned fixture directory. stdout carries only compressed video.
"""
import argparse
import contextlib
import fcntl
from hashlib import sha256
from ipaddress import IPv4Address
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import sys
import tempfile
import time

MENU = b'Enter choice: '
PROMPT = b'keruba-alpine$ '
READY = b'\nKeruba console ready\n'
END = b'Keruba power down'
DESKTOP = b'Sway desktop ready on wayland-1 with Zink on NVK GV11B\n'
STOP = b'\x1dx'
FATAL = (b'Keruba panic', b'Keruba fatal', b'Keruba boot refused')
CLOSED = (PROMPT, END, b'Keruba console keys=', b'seat-exit=', b'jetson login: ', *FATAL)
SHELL = re.compile(re.escape(PROMPT) + rb'(?:\x1b\[6n)?'
                   rb'(?:Keruba (?:render|DRM|GPU|GR|HDMI|PRIME|GEM) [^\r\n]*\r\n)*\Z')
TIDE = (('tide', 'tide-client'), ('shader', 'tide.ptx'), ('play', 'play-tide'))
HARDWARE = (b'Keruba / Jetson AGX Xavier / Tegra194', b'Keruba RNG1 hardware random bytes ready',
            b'Keruba HDMI saved /dev/hdmi-boot.y4m live /dev/video0', b'Keruba SMP online=8\n',
            b'xavier-ext4: marker persisted\n', b'xavier-ext4: ready\n')


class Failure(Exception):
    pass


def require(ok, message):
    if not ok:
        raise Failure(message)


def report(message):
    # The serial host still needs to leave the board in Ubuntu after a disconnect.
    with contextlib.suppress(OSError):
        os.write(2, (message + '\n').encode())


def status(message):
    report('STATUS ' + message)


def console_open(data):
    data = data.replace(b'\r', b'')
    before, ready, tail = data.partition(READY)
    return (data.count(MENU) == 1 and ready == READY and DESKTOP in before
            and READY not in tail and not any(word in tail for word in CLOSED))


def prompt(data):
    return data.count(MENU) == 1 and SHELL.search(data) is not None and not any(
        mark in data for mark in (*FATAL, END))


def matching_menu(data):
    first, desktop = b'[1]: "primary kernel"', b'[8]: "Keruba desktop"'
    part = data[-650:]
    return (data.count(MENU) == 1 and data.endswith(MENU) and part.count(first) == 1
            and part.count(desktop) == 1 and part.index(first) < part.index(desktop))


def verified(name, digest):
    path = Path(name)
    require(path.is_file() and not path.is_symlink() and sha256(path.read_bytes()).hexdigest() == digest,
            'Fixture file missing or changed. Check the serial host.')
    return path.resolve()


class Serial:
    """Observe only bytes appended after this invocation. Never own the system tty."""

    def __init__(self, config):
        self.tx = Path(config['control']) / 'tx'
        self.pid = int(config['monitor_pid'])
        self.log = Path(config['recording'])
        self.offset = self.log.stat().st_size
        self.inode = self.log.stat().st_ino
        self.data = b''
        self.check()

    def check(self):
        require(self.tx.is_fifo() and int((self.tx.parent / 'pid').read_text()) == self.pid,
                'The serial monitor has changed.')
        os.kill(self.pid, 0)
        stat = self.log.stat()
        require(stat.st_ino == self.inode and self.offset + len(self.data) <= stat.st_size,
                'The serial recording changed.')

    def read(self):
        self.check()
        with self.log.open('rb') as stream:
            stream.seek(self.offset + len(self.data))
            self.data += stream.read(2**20)
        require(len(self.data) < 8 * 2**20, 'Unexpected volume of console output.')
        return self.data

    def send(self, data, gate):
        require(0 < len(data) <= 376, 'Invalid serial message length.')
        command = b'tx ' + data.hex().encode() + b'\n'
        fd = os.open(self.tx, os.O_WRONLY | os.O_NONBLOCK)
        try:
            require(len(command) <= os.fpathconf(fd, 'PC_PIPE_BUF'), 'Serial record too large.')
            require(gate(self.read()), 'Serial state changed. Input stopped.')
            require(os.write(fd, command) == len(command), 'Could not send serial input.')
        finally:
            os.close(fd)

    def wait(self, start, test, seconds, label):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            data = self.read()[start:]
            require(not any(k in data for k in FATAL), 'Keruba reported a boot failure.')
            if test(data):
                return data
            time.sleep(.03)
        raise Failure('Timed out waiting for ' + label + '.')

    def menu(self, start, choice):
        require(choice in (1, 8), 'Unexpected boot entry.')
        self.wait(start, lambda b: MENU in b, 105, 'the boot menu')
        digit = str(choice).encode()
        self.send(digit, lambda b: matching_menu(b[start:]))
        self.wait(start, lambda b: b'Selected option: ' + digit + b'\r\n' in b, 5, 'boot selection')

    def command(self, command, timeout=25):
        require('\n' not in command and '\r' not in command, 'Expected one command.')
        start = len(self.read())
        self.send(command.encode('ascii') + b'\r', prompt)
        result = self.wait(start, lambda b: SHELL.search(b), timeout, 'the Alpine prompt')
        return result.replace(b'\r', b'')


class Controller:
    def __init__(self, config, *, half=False):
        self.half = half
        self.board = str(IPv4Address(config['board']))
        self.host = str(IPv4Address(config['host']))
        require(self.host != self.board, 'Expected distinct lab addresses.')
        self.pin = config['sha256']
        self.check = verified(config['preflight'], self.pin['preflight'])
        self.peer = verified(config['peer'], self.pin['peer'])
        self.capture = verified(config['capture'], self.pin['capture'])
        self.launcher = verified(config['launcher'], self.pin['launcher'])
        self.pointer = verified(config['pointer'], self.pin['pointer']) if 'pointer' in config else None
        self.tide = []
        if any(key in config for key, _ in TIDE):
            require(self.pointer and all(key in config and key in self.pin for key, _ in TIDE),
                    'Interactive Tide needs a pointer, client, shader and launcher with digests.')
            self.tide = [verified(config[key], self.pin[key]) for key, _ in TIDE]
        self.serial = Serial(config)
        self.cancelled = False
        self.started = False
        self.client = None
        self.session_start = None

    def signal_stop(self, *_):
        self.cancelled = True

    def input(self, delay=0):
        if not self.cancelled and select.select([0], [], [], delay)[0]:
            data = os.read(0, 64)
            if not data:
                self.cancelled = True
            return data
        return b''

    def stopping(self):
        # Discard input when the keyboard has not been armed.
        if self.input():
            self.cancelled = True
        return self.cancelled

    def board_action(self, operation):
        try:
            result = subprocess.run([self.check, operation], timeout=60, stdin=subprocess.DEVNULL,
                                    stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=True)
        except (OSError, subprocess.SubprocessError) as error:
            raise Failure('Xavier ' + operation + ' failed. Check Ubuntu and the desktop image.') from error
        require(result.stdout.rstrip().endswith(b'OK ' + operation.encode()), 'Missing board confirmation.')

    def boot(self):
        status('Checking the Xavier, boot menu and NVMe desktop…')
        self.board_action('check')
        if self.stopping():
            return
        status('Restarting the Xavier into Keruba…')
        start = len(self.serial.read())
        self.board_action('reboot')
        self.serial.menu(start, 8)
        status('Booting Alpine on eight cores…')
        data = self.serial.wait(start, prompt, 90, 'Alpine').replace(b'\r', b'')
        self.started = True
        require(all(mark in data for mark in HARDWARE), 'The expected desktop hardware was not ready.')

    def prepare(self):
        status('Checking the desktop and SSH tools…')
        info = self.serial.command('uname -a;sha256sum /usr/local/bin/keruba-desktop /usr/local/bin/dropbear*')
        require(b'-keruba ' in info, 'Unexpected Xavier kernel.')
        for name in ('keruba-desktop', 'dropbear', 'dropbearkey'):
            expected = f"{self.pin[name]}  /usr/local/bin/{name}".encode()
            require(expected in info.splitlines(), 'Unexpected version of ' + name + '.')
        status('Unpacking Mesa, Sway and CUDA into RAM…')
        ready = self.serial.command('keruba-desktop prepare;echo prepare-exit=$?', 150)
        require(b'prepare-exit=0' in ready.splitlines(), 'Desktop preparation failed.')
        # The Alpine prompt can arrive before the first DHCP reply. Run
        # the expensive offline preparation first and allow a bounded wait.
        status('Waiting for the Xavier Ethernet lease…')
        for _ in range(12):
            if self.stopping():
                return
            lease = self.serial.command('ip -4 addr')
            if b'inet ' + self.board.encode() + b'/' in lease:
                return
            time.sleep(1)
        raise Failure('Expected Xavier Ethernet address unavailable.')

    def connect(self, diagnostics):
        status('Connecting the HDMI feed…')
        ready = self.serial.command(
            'umask 077;ulimit -c 0;test "$(stat -f -c %t /run)" = 1021994 && '
            'mkdir -m 700 /run/board && cd /run/board && '
            '/usr/local/bin/dropbearkey -t ed25519 -f host >/dev/null && echo display-host-ready')
        require(b'display-host-ready' in ready.splitlines(), 'Could not prepare the one-time host.')
        response = self.serial.command(
            'cd /run/board && /usr/local/bin/dropbearkey -y -f host |'
            'awk \'$1=="ssh-ed25519"{print $1,$2}\' >host.pub && sha256sum host.pub')
        pin = re.findall(rb'^([0-9a-f]{64})  host\.pub$', response, re.M)
        require(len(pin) == 1, 'Missing serial confirmation of the host public key.')
        # The child inherits only the video pipe. Keep its log private.
        self.client = subprocess.Popen(
            [sys.executable, '-Bu', self.peer, self.host, self.board, pin[0].decode(), self.launcher,
             '--display', self.capture] + (['--half'] if self.half else [])
            + (['--pointer', self.pointer] if self.pointer else [])
            + (['--tide', *self.tide] if self.tide else []),
            stdin=subprocess.DEVNULL, stderr=diagnostics)
        # pread leaves the diagnostic writer's offset unchanged.
        deadline = time.monotonic() + 8
        while True:
            record = os.pread(diagnostics.fileno(), 1024, 0)
            found = re.search(rb'^Bundle ready bytes=\d+ sha256=([0-9a-f]{64})$', record, re.M)
            if found:
                break
            require(self.client.poll() is None and time.monotonic() < deadline, 'Display peer unavailable.')
            time.sleep(.05)
        digest = found.group(1).decode()
        receipt = self.serial.command(
            'cd /run/board && test "$(stat -f -c %t .)" = 1021994 && '
            f'wget -q -O once.tar http://{self.host}:18458/once && '
            f'echo "{digest}  once.tar" |sha256sum -c - && tar xf once.tar && echo display-unpacked')
        require(b'display-unpacked' in receipt.splitlines(), 'Display transfer did not verify.')
        files = [('capture', 'display-capture'), ('launcher', 'ssh-once')]
        if self.pointer:
            files.extend([('pointer', 'keruba-seat-pixel'),
                          ('coldplug', '/usr/local/share/keruba-desktop/coldplug.sh')])
        if self.tide:
            files.extend(TIDE)
        names = ' '.join(filename for _, filename in files)
        receipt = self.serial.command('cd /run/board && sha256sum ' + names)
        for pin_name, filename in files:
            line = f'{self.pin[pin_name]}  {filename}'.encode()
            require(line in receipt.splitlines(), 'Unexpected Xavier display executable.')

    def console(self):
        serial = self.serial
        status('Starting the GPU and Wayland keyboard…')
        launch = b'keruba-desktop console'
        if self.pointer:
            # The persistent desktop remains usable without the optional
            # controller. This copy and its arguments last for one boot.
            response = serial.command(
                'lib=/opt/zink/lib;set -- "$lib/ld-linux-aarch64.so.1" --inhibit-cache '
                '--library-path "$lib" /run/board/keruba-seat-pixel '
                '/usr/local/share/keruba-desktop/coldplug.sh;echo pixel-args=$#')
            require(b'pixel-args=6' in response.splitlines(), 'Pixel mouse setup failed.')
            launch = b'"$@"'
        response = serial.command(
            f'cd /run/board && nc -n -w 5 {self.host} 18458 <host.pub && echo host-sent;'
            f'./ssh-once {self.board} {self.host} --display >/opt/owner.log 2>&1 </dev/null & '
            'sp=$!;echo viewer=$sp')
        require(b'host-sent' in response.splitlines() and re.search(rb'^viewer=\d+$', response, re.M),
                'Could not start the single-session viewer.')
        self.session_start = len(serial.read())
        serial.send(b'cd /opt;export TMPDIR=/opt;stty -g >beforetty.log;date -u;' + launch + b';'
                    b'echo seat-exit=$?;stty -g >aftertty.log;wait $sp;echo viewer-exit=$?;date -u\r', prompt)
        serial.wait(self.session_start, lambda b: READY in b.replace(b'\r', b'') or PROMPT in b,
                    95, 'Sway')
        require(console_open(serial.data), 'Sway did not start.')
        if self.stopping():
            return
        status('Connected to Keruba')
        if self.pointer and b'Keruba virtual pointer ready 1920x1080' in serial.data[self.session_start:].splitlines():
            report('POINTER')
            if self.tide:
                report('TIDE')
        report('READY')
        # End before the server's hard limit. Never forward anything beyond
        # the exit chord, even when it and another key arrive in one read.
        deadline = time.monotonic() + 1800
        pending = b''
        while not self.cancelled and time.monotonic() < deadline:
            if not console_open(serial.read()) or self.client.poll() is not None:
                break
            keys = pending + self.input(.08)
            if STOP in keys:
                break
            pending = b'\x1d' if keys.endswith(b'\x1d') else b''
            if pending:
                keys = keys[:-1]
            if keys:
                require(keys.isascii(), 'Expected serial keyboard input.')
                serial.send(keys, console_open)
                time.sleep(.018)

    def finish(self):
        if not self.started:
            return
        serial = self.serial
        status('Closing Wayland and restoring HDMI…')
        if console_open(serial.read()):
            serial.send(STOP, console_open)
        serial.wait(0, prompt, 78, 'the end of the desktop session')
        clean = True
        if self.session_start is not None:
            lines = serial.data[self.session_start:].splitlines()
            clean = all(marker in lines for marker in (b'seat-exit=0', b'viewer-exit=0'))
            receipt = serial.command('cd /opt;cmp beforetty.log aftertty.log && '
                                     'test ! -e /run/keruba-console.lock && echo console-restored')
            clean = clean and b'console-restored' in receipt.splitlines()
        status('Returning the Xavier to Ubuntu…')
        start = len(serial.read())
        serial.send(b'exit\r', prompt)
        serial.wait(start, lambda b: END in b, 54, 'Keruba shutdown')
        serial.menu(start, 1)
        serial.wait(start, lambda b: b'jetson login: ' in b, 95, 'Ubuntu')
        status('Ubuntu is back online')
        require(clean, 'Ubuntu is back. The desktop did not close cleanly.')

    def run(self):
        for signum in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT):
            signal.signal(signum, self.signal_stop)
        with tempfile.TemporaryFile() as log:
            try:
                try:
                    self.boot()
                    if not self.started or self.stopping():
                        return
                    self.prepare()
                    if self.stopping():
                        return
                    self.connect(log)
                    if self.stopping():
                        return
                    self.console()
                finally:
                    self.finish()
                require(self.client.wait(timeout=12) == 0, 'HDMI transfer incomplete.')
            finally:
                if self.client is not None and self.client.poll() is None:
                    self.client.terminate()
                    self.client.wait(timeout=8)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('fixture', type=Path, help='trusted local configuration')
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument('--check', action='store_true', help='check the fixture without rebooting')
    action.add_argument('--boot', action='store_true', help='reboot the dedicated board for one session')
    parser.add_argument('--half', action='store_true', help='downsample HDMI to 960x540 on the board')
    args = parser.parse_args()
    os.umask(0o077)
    fixture = args.fixture.resolve(strict=True)
    os.chdir(fixture.parent)
    with open('display.lock', 'a') as lease:
        try:
            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise Failure('The Xavier already has a display session.') from None
        controller = Controller(json.loads(fixture.read_bytes()), half=args.half)
        if args.check:
            controller.board_action('check')
            status('Xavier preflight passed')
            return
        require(not sys.stdout.isatty() and not sys.stdin.isatty(), 'Use the display relay.')
        controller.run()


if __name__ == '__main__':
    try:
        main()
    except Failure as error:
        report('ERROR ' + str(error))
        sys.exit(1)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        report(f'ERROR Check the serial host and Xavier fixture ({type(error).__name__}).')
        sys.exit(1)
