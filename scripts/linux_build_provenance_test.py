# SPDX-License-Identifier: MIT
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from scripts import linux_build_provenance as build


TOOLS = {
    'cargo': '1.100.1',
    'rustc': '1.100.1',
    'rustc_commit': 'a' * 40,
    'host': 'aarch64-apple-darwin',
    'llvm': '23.1.5',
    'rust_lld_sha256': 'b' * 64,
}


class BuildProvenanceTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        # TMPDIR can be inside this project, which has its own Cargo
        # config. Keep that unrelated parent out of the fixture.
        self.root = Path(temp.name).resolve() / 'checkout'
        self.root.mkdir()
        parents = [self.root.parent / '.cargo']
        self.assertIn(parents[0], build.parent_configs(self.root))
        self.enterContext(patch.object(build, 'parent_configs', return_value=parents))
        self.enterContext(patch.object(build, 'ROOT', self.root))
        self.enterContext(patch.dict(os.environ, {'CARGO_HOME': str(self.root / 'cargo')}, clear=True))

    def test_checkout_needs_all_tracked_files_and_no_changes(self):
        root = os.fsencode(self.root) + b'\n'
        commit, tree = '1' * 40, '2' * 40
        clean = [root, b'H src.rs\0', commit.encode() + b'\n', tree.encode() + b'\n', b'', b'']
        with patch.object(build, 'git', side_effect=clean):
            self.assertEqual(build.source(), {'git_commit': commit, 'git_tree': tree})
        with patch.object(build, 'git', side_effect=[*clean[:-2], b' M src.rs']), \
                self.assertRaisesRegex(ValueError, 'clean Git checkout'):
            build.source()
        with patch.object(build, 'git', side_effect=[*clean[:-1], b'kernel/untracked.rs']), \
                self.assertRaisesRegex(ValueError, 'untracked build inputs'):
            build.source()
        for hidden in (b'h src.rs\0', b'S src.rs\0'):
            with self.subTest(hidden=hidden), patch.object(build, 'git', side_effect=[root, hidden]), \
                    self.assertRaisesRegex(ValueError, 'tracked files'):
                build.source()

    def test_overrides_are_rejected_without_echoing_their_values(self):
        for name in ('GIT_INDEX_FILE', 'RUSTFLAGS', 'CARGO_BUILD_RUSTC', 'CARGO_TARGET_X_RUSTFLAGS',
                     'CARGO_PROFILE_RELEASE_LTO'):
            with self.subTest(name=name), patch.dict(os.environ, {name: 'sensitive override'}), \
                    self.assertRaisesRegex(ValueError, f'^build provenance cannot use the {name} override$'):
                build.check_configuration()
        with patch.dict(os.environ, {'CARGO_BUILD_JOBS': '4', 'CARGO_INCREMENTAL': '0'}):
            build.check_configuration()
        cargo_home = Path(os.environ['CARGO_HOME'])
        cargo_home.mkdir()
        (cargo_home / 'config.toml').touch()
        with self.assertRaisesRegex(ValueError, 'repository Cargo config'):
            build.check_configuration()

    def test_parent_configuration_would_change_the_build(self):
        parent = self.root.parent / '.cargo'
        parent.mkdir()
        (parent / 'config').touch()
        with self.assertRaisesRegex(ValueError, 'repository Cargo config'):
            build.check_configuration()

    def test_build_record_requires_the_same_inputs_and_a_fresh_output(self):
        path = self.root / 'kernel.json'
        image = self.root / 'kernel'
        image.write_bytes(b'final kernel bytes')
        args = ['x86_64', str(path)]
        git_source = {'git_commit': '1' * 40, 'git_tree': '2' * 40}
        with patch.object(build, 'source', return_value=git_source) as source, \
                patch.object(build, 'toolchain', return_value=TOOLS):
            snapshot = StringIO()
            with redirect_stdout(snapshot):
                build.main(args)
            snapshot = snapshot.getvalue()
            self.assertNotIn(str(self.root), snapshot)
            self.assertFalse(path.exists())

            source.return_value = dict(git_source, git_tree='3' * 40)
            error = StringIO()
            with patch('sys.stdin', StringIO(snapshot)), redirect_stderr(error), self.assertRaises(SystemExit):
                build.main([*args, '--kernel', str(image)])
            self.assertIn('source or toolchain changed', error.getvalue())
            self.assertFalse(path.exists())

            source.return_value = git_source
            with patch('sys.stdin', StringIO(snapshot)):
                build.main([*args, '--kernel', str(image)])
            record = json.loads(path.read_bytes())
            self.assertEqual(record, dict(json.loads(snapshot), kernel_sha256=build.digest(image)))
            build.validate(record, 'x86_64', build.digest(image))

            error = StringIO()
            with redirect_stderr(error), self.assertRaises(SystemExit):
                build.main(args)
            self.assertIn('fresh output path', error.getvalue())
            self.assertEqual(json.loads(path.read_bytes()), record)


if __name__ == '__main__':
    unittest.main()
