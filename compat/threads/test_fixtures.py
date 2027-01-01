# SPDX-License-Identifier: MIT
from contextlib import redirect_stderr, redirect_stdout
import hashlib
import io
from pathlib import Path
from stat import S_IMODE
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from compat.threads import fixtures


class FixtureTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.stdout = self.enterContext(redirect_stdout(io.StringIO()))
        self.stderr = self.enterContext(redirect_stderr(io.StringIO()))

    def test_builds_matching_architecture_in_order_and_publishes_final_images(self):
        names = ('native', 'exit', 'sync', 'process', 'requeue', 'procfs', 'ioprio', 'cpu', 'affinity', 'limits', 'release', 'files', 'musl')
        builders = ('thread-exit', 'thread-sync', 'thread-process', 'thread-requeue', 'thread-proc')
        for arch, deb in (('aarch64', 'arm64'), ('x86_64', 'amd64')):
            with self.subTest(arch=arch):
                output = self.root / f'{arch} fixtures'
                toolchains = self.root / 'cached toolchains'
                archive = self.root / 'alpine.tar.gz'
                headers = self.root / 'musl-dev.apk'
                clang = '/some/compiler path/clang'
                extra = ['--toolchains', str(toolchains), '--archive', str(archive),
                         '--headers', str(headers), '--clang', clang] if arch == 'x86_64' else []
                deb_options = extra[:2]
                musl_options = extra[2:]
                commands = []

                def run(command, *, check):
                    self.assertTrue(check)
                    self.assertEqual(command[:2], [sys.executable, '-B'])
                    script = command[2].relative_to(fixtures.COMPAT).as_posix()
                    args = command[3:]
                    commands.append((script, args))
                    if script == 'threads/build.py':
                        folder = Path(args[2])
                        folder.mkdir()
                        (folder / f'pthread-{deb}').write_bytes(b'native probe')
                        return
                    if script == 'threads/base.py':
                        folder = Path(args[2])
                        self.assertEqual(Path(args[4]).read_bytes(), b'native probe')
                    elif script == 'alpine/threads/build.py':
                        folder = Path(args[1])
                    else:
                        folder = Path(args[2]) / deb
                    folder.mkdir(parents=True)
                    suite = folder.parent.name if folder.name == deb else folder.name
                    (folder / 'root.img').write_text(suite)
                    self.assertEqual(list(output.glob('*.img')), [])

                with patch.object(fixtures.subprocess, 'run', side_effect=run):
                    fixtures.main([arch, str(output), *extra])

                staging = Path(commands[0][1][2]).parent
                self.assertEqual(staging.parent, output)
                native, native_root = str(staging / 'native'), str(staging / 'native' / deb)
                self.assertEqual(commands, [
                    ('threads/build.py', [deb, '--out', native, *deb_options]),
                    ('threads/base.py', ['create', arch, native_root, '--binary', f'{native}/pthread-{deb}']),
                    *((f'{builder}/build.py', [deb, '--out', str(staging / name), '--fixtures', *deb_options])
                      for name, builder in zip(names[1:1 + len(builders)], builders, strict=True)),
                    ('threads/build.py', [deb, '--out', str(staging / 'ioprio'), '--probe', 'ioprio', *deb_options]),
                    ('threads/base.py', ['create', arch, str(staging / 'ioprio' / deb),
                                         '--binary', str(staging / 'ioprio' / f'pthread-{deb}')]),
                    ('threads/build.py', [deb, '--out', str(staging / 'cpu'), '--probe', 'cpu', *deb_options]),
                    ('threads/base.py', ['create', arch, str(staging / 'cpu' / deb),
                                         '--binary', str(staging / 'cpu' / f'pthread-{deb}')]),
                    ('threads/build.py', [deb, '--out', str(staging / 'affinity'), '--probe', 'affinity', *deb_options]),
                    ('threads/base.py', ['create', arch, str(staging / 'affinity' / deb),
                                         '--binary', str(staging / 'affinity' / f'pthread-{deb}')]),
                    ('threads/build.py', [deb, '--out', str(staging / 'limits'), '--probe', 'limits', *deb_options]),
                    ('threads/base.py', ['create', arch, str(staging / 'limits' / deb),
                                         '--binary', str(staging / 'limits' / f'pthread-{deb}')]),
                    ('threads/build.py', [deb, '--out', str(staging / 'release'), '--probe', 'release', *deb_options]),
                    ('threads/base.py', ['create', arch, str(staging / 'release' / deb),
                                         '--binary', str(staging / 'release' / f'pthread-{deb}')]),
                    ('threads/build.py', [deb, '--out', str(staging / 'files'), '--probe', 'files', *deb_options]),
                    ('threads/base.py', ['create', arch, str(staging / 'files' / deb),
                                         '--binary', str(staging / 'files' / f'pthread-{deb}')]),
                    ('alpine/threads/build.py', [arch, str(staging / 'musl'), *musl_options]),
                ])
                self.assertEqual(sorted(path.name for path in output.iterdir()),
                                 sorted(f'{name}.img' for name in names))
                for name in names:
                    image = output / f'{name}.img'
                    self.assertEqual(image.read_text(), name)
                    self.assertEqual(S_IMODE(image.stat().st_mode), 0o444)
                    digest = hashlib.sha256(name.encode()).hexdigest()
                    self.assertIn(f'{digest}  {image.name}\n', self.stdout.getvalue())

    def test_does_not_build_into_existing_output_or_follow_dangling_symlink(self):
        output = self.root / 'existing'
        output.mkdir()
        sentinel = output / 'native.img'
        sentinel.write_bytes(b'keep')
        dangling = self.root / 'dangling'
        dangling.symlink_to(self.root / 'absent')
        with patch.object(fixtures, 'run') as run:
            for destination in (output, dangling):
                with self.subTest(destination=destination), self.assertRaises(SystemExit) as error:
                    fixtures.main(['aarch64', str(destination)])
                self.assertEqual(error.exception.code, 1)
            run.assert_not_called()
        self.assertEqual(sentinel.read_bytes(), b'keep')
        self.assertTrue(dangling.is_symlink())
        self.assertFalse(dangling.exists())

    def test_builder_failure_stops_before_publishing_any_images(self):
        output = self.root / 'failed'

        def build(args, staging, suite):
            if suite == 'exit':
                raise subprocess.CalledProcessError(7, ['exit-builder'])
            image = staging / 'root.img'
            image.write_bytes(b'partially prepared set')
            return image

        with patch.object(fixtures, 'build', side_effect=build) as worker:
            with self.assertRaises(SystemExit) as error:
                fixtures.main(['aarch64', str(output)])
        self.assertEqual(error.exception.code, 1)
        self.assertEqual([args[2] for args, kwargs in worker.call_args_list], ['native', 'exit'])
        self.assertIn('exit fixture failed', self.stderr.getvalue())
        self.assertIn('exit status 7', self.stderr.getvalue())
        self.assertEqual(list(output.iterdir()), [])

    def test_reports_missing_builder_image(self):
        output = self.root / 'missing'
        with patch.object(fixtures, 'build', return_value=output / 'absent.img'):
            with self.assertRaises(SystemExit) as error:
                fixtures.main(['x86_64', str(output)])
        self.assertEqual(error.exception.code, 1)
        self.assertIn('native fixture failed: builder did not produce', self.stderr.getvalue())
        self.assertEqual(list(output.iterdir()), [])
