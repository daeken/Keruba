#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Test overlapping authenticated PTY and non-PTY sessions on one local guest."""

import argparse
import json
import os
from pathlib import Path
import runpy
import selectors
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
REFERENCE = HERE / 'run-ssh-reference.py'
SERIES = runpy.run_path(str(HERE / 'run-ssh-series.py'))
DRIVER = SERIES['DRIVER']
RunError = DRIVER['RunError']
PROMPT = DRIVER['PTY_PROMPT']
COMMAND = ("/bin/busybox printf 'nonpty-out\\000\\377\\n'; /bin/busybox cat; "
           "/bin/busybox printf 'nonpty-err\\000\\376\\n' >&2; exit 37")
INPUT = b'concurrent-input\x00\xff\x80\n'
CASE = DRIVER['BatchCase']('concurrent', COMMAND, INPUT,
                           b'nonpty-out\x00\xff\n' + INPUT,
                           b'nonpty-err\x00\xfe\n', 37)


def pty_steps(cpus):
    if cpus > 1:
        yield b'/bin/busybox nproc\n', f'{cpus}\n'.encode()
        mask = 1 << (cpus - 1)
        yield f'/bin/busybox taskset {mask:x} /bin/busybox nproc\n'.encode(), b'1\n'
    yield b'/bin/busybox printf "PTY_STILL_ALIVE\\n"\n', b'PTY_STILL_ALIVE\n'


def expected_pty(cpus):
    lines = b''.join(PROMPT + command + answer for command, answer in pty_steps(cpus))
    return (lines + PROMPT + b'exit 23\n').replace(b'\n', b'\r\n')


def run(args, out, result):
    result['binaries'] = DRIVER['checked_artifacts'](args)
    (out / 'ssh-concurrent-stdin.bin').write_bytes(INPUT)
    root = None
    start = time.monotonic()
    try:
        with DRIVER['launch_guest'](args, out, result, cpus=args.cpus) as guest:
            root = guest.identity.parent
            deadline = time.monotonic() + DRIVER['EXTENDED_TIMEOUT']
            SERIES['wait_for_listener'](guest, out / 'serial.log', min(deadline, time.monotonic() + 14))
            transcript, errors = bytearray(), bytearray()
            proc = subprocess.Popen(
                guest.command("PS1='keruba-ssh$ ' TERM=dumb exec /bin/sh -i", pty=True),
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                env={**DRIVER['HOST_ENV'], 'TERM': 'dumb'},
            )
            result['ssh_attempts'] += 1
            try:
                with selectors.DefaultSelector() as sel:
                    sel.register(proc.stdout, selectors.EVENT_READ, transcript)
                    sel.register(proc.stderr, selectors.EVENT_READ, errors)

                    def await_prompt(count):
                        while transcript.count(PROMPT) < count:
                            remaining = deadline - time.monotonic()
                            if remaining <= 0:
                                raise RunError(f'PTY prompt {count} timed out')
                            events = sel.select(min(remaining, 1))
                            if not events and proc.poll() is not None:
                                raise RunError(f'PTY exited before prompt {count}: {proc.returncode}')
                            for key, _ in events:
                                data = os.read(key.fd, 4096)
                                if not data:
                                    sel.unregister(key.fileobj)
                                else:
                                    key.data.extend(data)
                                    if len(key.data) > 65536:
                                        raise RunError('PTY output exceeded limit')

                    await_prompt(1)
                    if proc.poll() is not None:
                        raise RunError('PTY ended before concurrent session')
                    DRIVER['exercise'](guest.process, guest.command(CASE.command), CASE, guest.archive,
                                       out, result, min(deadline, time.monotonic() + 15))
                    if proc.poll() is not None:
                        raise RunError('PTY ended during concurrent session')
                    for count, (command, _) in enumerate(pty_steps(args.cpus), 2):
                        proc.stdin.write(command)
                        proc.stdin.flush()
                        await_prompt(count)
                    proc.stdin.write(b'exit 23\n')
                    proc.stdin.flush()
                    while sel.get_map():
                        remaining = deadline - time.monotonic()
                        if remaining <= 0:
                            raise RunError('PTY exit timed out')
                        for key, _ in sel.select(min(remaining, 1)):
                            data = os.read(key.fd, 4096)
                            if not data:
                                sel.unregister(key.fileobj)
                            else:
                                key.data.extend(data)
                                if len(key.data) > 65536:
                                    raise RunError('PTY output exceeded limit')
                    status = proc.wait(timeout=max(0.1, deadline - time.monotonic()))
                    result['pty_status'] = status
                    if status != 23 or bytes(transcript) != expected_pty(args.cpus) or errors:
                        raise RunError('PTY transcript, stderr or exit status did not match')
            finally:
                if proc.poll() is None:
                    proc.kill()
                proc.wait(timeout=3)
                for stream in (proc.stdin, proc.stdout, proc.stderr):
                    stream.close()
                (out / 'ssh-pty-transcript.bin').write_bytes(transcript)
                (out / 'ssh-pty-stderr.bin').write_bytes(errors)
            DRIVER['request_poweroff'](guest.command(DRIVER['POWEROFF']), guest.process, out, result)
        if result['qemu_exit_before_cleanup'] != 0 or not result['poweroff']['graceful']:
            raise RunError('guest did not power down gracefully')
    finally:
        result['duration_seconds'] = round(time.monotonic() - start, 3)
        result['credential_scratch_removed'] = root is not None and not root.exists()
    if not result['credential_scratch_removed']:
        raise RunError('credential scratch directory remained')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--kernel', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True, help='new private evidence directory')
    DRIVER['add_tool_args'](parser)
    DRIVER['add_cpu_arg'](parser)
    parser.set_defaults(extended=False, pty=True, applets=())
    args = parser.parse_args()
    DRIVER["resolve_tools"](parser, args)
    for name in ('kernel', 'out', 'busybox', 'dropbear', 'dropbearkey'):
        setattr(args, name, getattr(args, name).resolve())
    if args.out.is_relative_to(HERE.parents[1]):
        parser.error('use a fresh directory outside the checkout')
    try:
        args.out.mkdir(mode=0o700)
    except OSError as error:
        print(error, file=sys.stderr)
        return 1
    result = {'schema': 'keruba-dropbear-concurrent/1', 'result': 'incomplete',
              'source_sha256': DRIVER['sha'](Path(__file__)),
              'driver_sha256': DRIVER['sha'](REFERENCE),
              'kernel': {'path': str(args.kernel)}, 'cpus': args.cpus, 'sessions': [], 'ssh_attempts': 0}
    try:
        with DRIVER['protected_session']():
            result['kernel']['sha256'] = DRIVER['sha'](args.kernel)
            run(args, args.out, result)
            if DRIVER['sha'](args.kernel) != result['kernel']['sha256']:
                raise RunError('kernel changed during concurrent sessions')
        result['result'] = 'pass'
        print('Concurrent PTY and binary non-PTY sessions passed; guest powered down.')
    except (RunError, OSError, subprocess.SubprocessError, KeyboardInterrupt) as error:
        result['result'] = 'failure'
        result['detail'] = str(error)
        print(error, file=sys.stderr)
    finally:
        result['evidence_sha256'] = {p.name: DRIVER['sha'](p) for p in sorted(args.out.iterdir()) if p.is_file()}
        (args.out / 'manifest.json').write_text(json.dumps(result, indent=2) + '\n', encoding='utf-8')
    print(args.out / 'manifest.json')
    return 0 if result['result'] == 'pass' else 1


if __name__ == '__main__':
    sys.exit(main())
