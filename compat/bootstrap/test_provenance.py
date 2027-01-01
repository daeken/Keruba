# SPDX-License-Identifier: MIT
"""Check the optional Git comparison without needing a particular clone."""

import hashlib
import json
from pathlib import Path
import re
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import provenance
from edit import DECL, FILE, change


def sha(data):
    return hashlib.sha256(data).hexdigest()


class SourceTests(unittest.TestCase):
    def setUp(self):
        self.commit = 'c' * 40
        self.tree = 'a' * 40
        self.pin = json.dumps({'verus': {'assets_sha256': {'arm64-linux': 'v'}}}).encode()
        self.before = ('// First line\n' + DECL + '\n').encode()
        self.blobs = {'kernel/linux-net/Cargo.lock': b'cargo', 'verification/toolchain.lock.json': self.pin,
                      'compat/bootstrap/build.sh': b'build', 'compat/bootstrap/console.sh': b'console',
                      FILE: self.before}
        self.source = dict(commit=self.commit, tree=self.tree, arch='aarch64')
        self.tools = dict(lock=sha(b'cargo'), verus_lock=sha(self.pin), verus='v',
                          scripts={'build.sh': sha(b'build'), 'console.sh': sha(b'console')})
        self.token = '0123456789abcdef'
        after = change(self.before.decode(), self.token).encode()
        self.record = dict(commit=self.commit, token=self.token,
                           original_file=sha(self.before), marked_file=sha(after))
        self.serial = 'index 1234567..abcdef0 100644\n@@ -2 +2 @@\n'

        def repo(cmd, kind, spec=None, *, data=None):
            if (cmd, kind) == ('hash-object', '--stdin'):
                return {self.before: b'1234567', after: b'abcdef0'}[data]
            self.assertEqual(cmd, 'cat-file')
            if kind == 'commit':
                self.assertEqual(spec, self.commit)
                return f'tree {self.tree}\n'.encode()
            self.assertEqual(kind, 'blob')
            revision, name = spec.split(':')
            self.assertEqual(revision, self.commit)
            return self.blobs[name]

        mock = patch.object(provenance, 'git', repo)
        mock.start()
        self.addCleanup(mock.stop)

    def test_tree_and_each_external_input(self):
        provenance.check_source(self.source, self.tools)
        with self.assertRaisesRegex(ValueError, 'root tree'):
            provenance.check_source(dict(self.source, tree='b' * 40), self.tools)
        for key in ('lock', 'verus_lock', 'verus'):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'differs from Git'):
                provenance.check_source(self.source, dict(self.tools, **{key: 'other'}))
        for name in self.tools['scripts']:
            modified = dict(self.tools['scripts'], **{name: 'other'})
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, re.escape(name)):
                provenance.check_source(self.source, dict(self.tools, scripts=modified))

    def test_reconstruct_each_file_and_diff(self):
        provenance.check_edit(self.record, self.serial)
        for key in ('original_file', 'marked_file', 'token'):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'differs from Git'):
                provenance.check_edit(dict(self.record, **{key: 'f' * 16}), self.serial)
        for text in ('1234567', 'abcdef0', '-2 +2'):
            with self.subTest(text=text), self.assertRaisesRegex(ValueError, 'object IDs|source line'):
                provenance.check_edit(self.record, self.serial.replace(text, '9876543'))
