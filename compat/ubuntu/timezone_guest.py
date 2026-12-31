# SPDX-License-Identifier: MIT
"""Change the timezone twice and restore the manager's logging settings."""
import os
import subprocess
import time

LOCALTIME = '/etc/localtime'
UTC = '/usr/share/zoneinfo/Etc/UTC'
CHICAGO = '/usr/share/zoneinfo/America/Chicago'


def systemctl(*args):
    return subprocess.run(('/usr/bin/systemctl', *args), check=True,
                          capture_output=True, text=True).stdout.strip()


def record(message):
    print(f'KERUBA-TIMEZONE {message}', flush=True)


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def replace(target):
    temporary = f'{LOCALTIME}.keruba-{os.getpid()}'
    os.symlink(target, temporary)
    try:
        os.replace(temporary, LOCALTIME)
    except BaseException:
        os.unlink(temporary)
        raise


def switch(zone, target):
    previous_mtime = os.lstat(LOCALTIME).st_mtime_ns
    record(f'switch={zone}')
    replace(target)
    check(os.readlink(LOCALTIME) == target, 'unexpected localtime target')
    check(os.lstat(LOCALTIME).st_mtime_ns != previous_mtime, 'localtime mtime did not change')
    # The second replacement must be distinguishable even at one-second resolution.
    time.sleep(1.5)
    check(os.readlink(LOCALTIME) == target, 'localtime changed while awaiting the manager')
    record(f'link={zone}')


def main():
    original = os.readlink(LOCALTIME)
    check(original == UTC, 'unexpected initial localtime target')
    check(os.path.isfile(original) and os.path.isfile(CHICAGO), 'missing timezone data')
    level = systemctl('log-level')
    target = systemctl('log-target')
    check(bool(level and target), 'missing manager logging settings')
    try:
        systemctl('log-target', 'console')
        systemctl('log-level', 'debug')
        check(systemctl('log-target') == 'console' and systemctl('log-level') == 'debug',
              'manager logging settings did not take effect')
        record('begin=UTC')
        switch('Chicago', CHICAGO)
    finally:
        try:
            if os.readlink(LOCALTIME) != original:
                switch('UTC', original)
        finally:
            try:
                systemctl('log-level', level)
            finally:
                systemctl('log-target', target)
    check(os.readlink(LOCALTIME) == original, 'localtime restoration failed')
    check(systemctl('log-level') == level and systemctl('log-target') == target,
          'manager logging restoration failed')
    record('logging=restored')


if __name__ == '__main__':
    main()
