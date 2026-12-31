#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Open a loopback SSH terminal on a disposable x86-64 Alpine disk."""
from functools import partial
import hashlib
from pathlib import Path
import runpy
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
CONSOLE = runpy.run_path(str(HERE.parents[1] / 'alpine/console.py'))
BASE = runpy.run_path(str(HERE / 'base.py'))
SSH = CONSOLE['SSH']
EXT4 = BASE['MINI']['EXT4']
TEMPLATE_SHA = '0b56c1c177b28c152b8f521987fab5ced47fa57197977214fdcbf603e0b19c88'

_AUTHORIZE = r'''set -eu
cat >image
printf '%s\n' "$1" >authorized
cat >commands <<'COMMANDS'
rm /root/.ssh/authorized_keys
write authorized /root/.ssh/authorized_keys
set_inode_field /root/.ssh/authorized_keys mode 0100600
COMMANDS
debugfs -w -f commands image >&2
debugfs -R 'cat /root/.ssh/authorized_keys' image >installed
cmp authorized installed
e2fsck -fn image >&2
cat image
'''


def make_disk(directory, authorized, *, cache, dropbear, template=None):
    if template is not None:
        return authorize_template(directory, template.expanduser(), authorized)
    guest_files = partial(CONSOLE['additions'], dropbear=dropbear, pin_file=HERE.parent / 'artifacts.sha256')
    return CONSOLE['make_disk'](directory, authorized, stage=BASE['stage'], cache=cache,
                                format_archive=partial(BASE['format_archive'], normalize_dirs=True),
                                guest_files=guest_files)


def authorize_template(directory, template, authorized):
    image = directory / 'root.img'
    key = authorized.decode('ascii')
    if EXT4['use_native'](True):
        argv = EXT4['tools'](_AUTHORIZE, key, native=True)
    else:
        argv = BASE['tools'](_AUTHORIZE, key)
    with template.open('rb') as source:
        digest = hashlib.file_digest(source, 'sha256').hexdigest()
        CONSOLE['require'](digest == TEMPLATE_SHA, f'unexpected SSH template SHA-256: {digest}')
        source.seek(0)
        with image.open('xb') as target:
            result = subprocess.run(argv, stdin=source, stdout=target, stderr=subprocess.PIPE)
    if result.returncode:
        raise RuntimeError('could not authorize temporary client:\n' + result.stderr.decode(errors='replace'))
    return image


def create_template(output, *, cache, dropbear):
    if output.exists():
        raise FileExistsError(output)
    with SSH['private_directory'](prefix='keruba-alpine-template-') as directory:
        image = make_disk(directory, b'', cache=cache, dropbear=dropbear)
        digest = SSH['sha'](image)
        CONSOLE['require'](digest == TEMPLATE_SHA, f'unexpected SSH template SHA-256: {digest}')
        with image.open('rb') as source, output.open('xb') as target:
            shutil.copyfileobj(source, target)
    print(digest, output)


if __name__ == '__main__':
    sys.exit(CONSOLE['main'](x86=True, make_image=make_disk, cache=BASE['CACHE'],
                            create_template=create_template))
