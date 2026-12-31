# SPDX-License-Identifier: MIT
"""Start the installed Ubuntu cleanup unit twice on a private test disk."""
from pathlib import Path
import subprocess


UNIT = 'systemd-tmpfiles-clean.service'


def run(*args):
    return subprocess.run(['systemctl', *args, UNIT], check=True, stdout=subprocess.PIPE,
                          text=True, timeout=120).stdout


def main():
    unit = Path('/usr/lib/systemd/system') / UNIT
    if 'IOSchedulingClass=idle' not in unit.read_text().splitlines():
        raise RuntimeError('expected the installed idle I/O class')
    print('KERUBA-CLEANUP class=idle', flush=True)
    previous = 0
    for number in (1, 2):
        run('start')
        fields = dict(line.split('=', 1) for line in run(
            'show', '-p', 'ExecMainStartTimestampMonotonic', '-p', 'ExecMainStatus',
            '-p', 'ExecMainCode', '-p', 'Result').splitlines())
        now = int(fields.pop('ExecMainStartTimestampMonotonic'))
        if now <= previous or fields != {'Result': 'success', 'ExecMainCode': '1', 'ExecMainStatus': '0'}:
            raise RuntimeError(f'unexpected cleanup result {now} {fields!r}')
        previous = now
        print(f'KERUBA-CLEANUP start={number} exited=0 result=success', flush=True)


if __name__ == '__main__':
    main()
