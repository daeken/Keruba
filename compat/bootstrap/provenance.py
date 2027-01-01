# SPDX-License-Identifier: MIT
"""Optional cross-checks against a full local Git clone. Never fetch or write objects."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

import edit
from review import COMMIT, require

ROOT = Path(__file__).resolve().parents[2]


def git(*args, data=None):
    env = dict(os.environ, GIT_NO_LAZY_FETCH='1', GIT_NO_REPLACE_OBJECTS='1',
               GIT_ALLOW_PROTOCOL='', GIT_OPTIONAL_LOCKS='0')
    return subprocess.check_output(['git', *args], cwd=ROOT, env=env, input=data)


def fsck():
    git('fsck', '--full', '--no-dangling', '--no-progress')


def check_revision(revision, tree, *, count=None):
    require(COMMIT.fullmatch(revision), 'expected full commit ID')
    first = git('cat-file', 'commit', revision).splitlines()[0]
    require(first == b'tree ' + tree.encode(), 'wrong Git root tree')
    if count is not None:
        require(int(git('rev-list', '--count', revision)) == count, 'different Git history length')


def check_source(source, tools, *, builder=None):
    """Match the commit, its root tree and the inputs outside the checkout."""
    revision = source['commit']
    check_revision(revision, source['tree'])

    def blob(name, commit=revision):
        return git('cat-file', 'blob', f'{commit}:{name}')

    cargo = blob('kernel/linux-net/Cargo.lock')
    require(hashlib.sha256(cargo).hexdigest() == tools['lock'], 'Cargo.lock differs from Git')
    pin = blob('verification/toolchain.lock.json')
    if 'verus_lock' in tools:
        require(hashlib.sha256(pin).hexdigest() == tools['verus_lock'], 'verifier lock differs from Git')
    asset = 'arm64-linux' if source['arch'] == 'aarch64' else 'x86-linux'
    require(json.loads(pin)['verus']['assets_sha256'][asset] == tools['verus'],
            'Verus asset differs from Git')
    for name in ('build.sh', 'console.sh'):
        script = blob('compat/bootstrap/' + name, builder or revision)
        expected = (tools['scripts'][name] if 'scripts' in tools else tools['files']['opt/' + name])
        require(hashlib.sha256(script).hexdigest() == expected, f'{name} differs from Git')


def check_edit(record, serial):
    """Reproduce both file digests and the Git diff from the recorded one-line edit."""
    revision = record['commit']
    require(COMMIT.fullmatch(revision), 'expected full commit ID')
    before = git('cat-file', 'blob', f'{revision}:{edit.FILE}')
    after = edit.change(before.decode(), record['token']).encode()
    for data, key in ((before, 'original_file'), (after, 'marked_file')):
        require(hashlib.sha256(data).hexdigest() == record[key], f'{key} differs from Git')
    diff = re.findall(r'^index ([0-9a-f]{4,40})\.\.([0-9a-f]{4,40}) 100644$', serial, re.M)
    require(len(diff) == 1 and all(git('hash-object', '--stdin', data=data).decode().startswith(prefix)
                                   for data, prefix in zip((before, after), diff[0])),
            'incorrect Git diff object IDs')
    line = before.splitlines().index(edit.DECL.encode()) + 1
    require(f'\n@@ -{line} +{line} @@' in serial, 'incorrect source line')
