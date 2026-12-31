#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run the offline disk evidence gate with immutable-input checks and logs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import tomllib
import traceback

ROOT = Path(__file__).resolve().parents[1]
ORACLE = Path.home() / 'keruba-oracle'
PROFILES = ('classic', 'modern', 'journal')
BOOT_TESTS = ('root', 'interop', 'mount', 'remount', 'fileio', 'range', 'fallocate', 'publish', 'capacity', 'indexed', 'xattr', 'groups')
MODERN_FEATURES = {'indexed': 'directory indexes', 'xattr': 'extended attributes',
                   'groups': 'multi-group allocation'}


def sha(path):
    digest = hashlib.sha256()
    with Path(path).open('rb') as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def fingerprint(patterns):
    found = {}
    for pattern in patterns:
        for path in ROOT.glob(pattern):
            if path.is_file() and path.suffix not in ('.pyc', '.md') and '__pycache__' not in path.parts:
                found[path.relative_to(ROOT).as_posix()] = sha(path)
    if not found:
        raise RuntimeError('no source inputs found')
    return dict(sorted(found.items()))


def source_inputs():
    return fingerprint(['Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', '.cargo/**/*',
                        'kernel/**/Cargo.toml', 'crates/**/Cargo.toml',
                        'kernel/linux/**/*', 'crates/arch-aarch64/**/*'])


def harness_inputs():
    return fingerprint(['scripts/linux_disk_check.py', 'scripts/linux_disk.py',
                        'scripts/linux_shell.py', 'scripts/linux_x86.py', 'scripts/linux_smoke.py', 'scripts/smoke.py',
                        'scripts/rust_tools.py', 'scripts/linux_build.sh',
                        'compat/run-busybox-reference.py', 'compat/ext4/**/*',
                        'compat/shell/**/*', 'compat/smoke/**/*'])


def mapping_hash(mapping):
    return hashlib.sha256(json.dumps(mapping, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


def artifact_hash(directory):
    """Commit to the entire set of outputs, including all raw guest logs."""
    files = {p.relative_to(directory).as_posix(): sha(p)
             for p in directory.rglob('*') if p.is_file()}
    if not files:
        raise RuntimeError(f'missing step artifacts in {directory.name}')
    return mapping_hash(files)


def step(name, argv=None, skip=None):
    record = {'name': name, 'status': 'skipped' if skip else 'planned'}
    if argv is not None:
        record['command'] = argv
        record['log'] = f'logs/{name}.log'
    if skip:
        record['reason'] = skip
    return record


def plan(profiles, cpus, timeout=None, build=False):
    checks = [step('preflight')]
    if build:
        checks.append(step('build-kernel', ['bash', 'scripts/linux_build.sh', '--disk']))
    checks += [step('native-tests', ['$CARGO', 'test', '--locked', '--offline', '-p', 'keruba-linux',
                                    '--features', 'disk,image', '--lib', '--bins', '--target', '$HOST']),
               step('fixture-tests', ['$PYTHON', '-B', '-m', 'unittest', 'discover',
                                     '-s', 'compat/ext4', '-p', 'test_fixture.py', '-v']),
               step('host', ['$PYTHON', '-B', 'compat/ext4/test_host.py',
                             '--out', '$OUT/host', '--busybox', '$BUSYBOX'])]
    for profile in profiles:
        mode = [] if profile == 'classic' else [f'--{profile}', '--inodes', '4096']
        for name in BOOT_TESTS:
            if profile == 'classic' and name in MODERN_FEATURES:
                reason = f'classic disks have no {MODERN_FEATURES[name]}'
                checks.append(step(f'{profile}-{name}', skip=reason))
                continue
            suite = 'root' if name == 'groups' else name
            argv = ['$PYTHON', '-B', f'compat/ext4/test_{suite}.py', '--kernel', '$KERNEL',
                    '--linux-image', '$LINUX_IMAGE', '--qemu', '$QEMU', '--cpus', str(cpus),
                    '--out', f'$OUT/{profile}-{name}', *mode]
            if name == 'groups':
                argv.append('--cross-groups')
            if name in ('remount', 'xattr', 'fileio', 'range', 'fallocate', 'publish', 'capacity'):
                argv += ['--clang', '$CLANG']
            if timeout is not None:
                argv += ['--timeout', str(timeout)]
            checks.append(step(f'{profile}-{name}', argv))
        if profile == 'journal':
            for label, suite, geometry in (
                    ('journal-applets', 'applets', []),
                    ('journal-cache', 'cache', []),
                    ('journal-held', 'held', []),
                    ('journal-orphan', 'orphan', []),
                    ('journal-recovery', 'recovery', []),
                    ('journal-group-recovery', 'recovery', ['--blocks-per-group', '1024'])):
                argv = ['$PYTHON', '-B', f'compat/ext4/test_{suite}.py', '--kernel', '$KERNEL',
                        '--linux-image', '$LINUX_IMAGE', '--qemu', '$QEMU', '--cpus', str(cpus),
                        '--inodes', '4096', '--out', f'$OUT/{label}', *geometry]
                if timeout is not None:
                    argv += ['--timeout', str(timeout)]
                checks.append(step(label, argv))
        else:
            checks.append(step(f'{profile}-recovery', skip='recovery coverage requires a journal'))
    return checks


def summary(checks):
    counts = {key: sum(item['status'] == key for item in checks)
              for key in ('pass', 'failed', 'skipped', 'planned', 'running')}
    if counts['failed']:
        result = 'failed'
    elif counts['planned'] or counts['running']:
        result = 'incomplete'
    else:
        result = 'pass'
    return result, counts


def save(out, manifest):
    manifest['result'], manifest['summary'] = summary(manifest['checks'])
    temp = out / 'manifest.json.tmp'
    temp.write_text(json.dumps(manifest, indent=2, sort_keys=True) + '\n')
    temp.replace(out / 'manifest.json')


def selftest():
    for profile in PROFILES:
        checks = plan((profile,), 3, 37)
        assert checks[0]['name'] == 'preflight'
        expected = {'preflight', 'native-tests', 'fixture-tests', 'host',
                    *(f'{profile}-{name}' for name in (*BOOT_TESTS, 'recovery'))}
        if profile == 'journal':
            expected.update(('journal-group-recovery', 'journal-orphan', 'journal-cache',
                             'journal-held', 'journal-applets'))
            assert 'compat/ext4/test_applets.py' in checks[-6]['command']
            assert 'compat/ext4/test_cache.py' in checks[-5]['command']
            assert 'compat/ext4/test_held.py' in checks[-4]['command']
            assert 'compat/ext4/test_orphan.py' in checks[-3]['command']
            assert '--blocks-per-group' in checks[-1]['command']
            assert '--blocks-per-group' not in checks[-2]['command']
        assert len(checks) == len(expected) and {x['name'] for x in checks} == expected
        for entry in checks:
            if entry['name'] in {f'classic-{feature}' for feature in MODERN_FEATURES}:
                assert entry['status'] == 'skipped'
            elif entry['name'] in {f'{profile}-{name}' for name in BOOT_TESTS}:
                assert entry['status'] == 'planned'
                command = entry['command']
                assert command[command.index('--cpus') + 1] == '3'
                assert command[command.index('--timeout') + 1] == '37'
                assert ('--journal' in command) == (profile == 'journal')
                assert ('--modern' in command) == (profile == 'modern')
                assert ('4096' in command) == (profile != 'classic')
                assert ('--cross-groups' in command) == entry['name'].endswith('-groups')
                assert ('--clang' in command) == entry['name'].endswith(('-remount', '-xattr', '-fileio', '-range', '-fallocate', '-publish', '-capacity'))
        assert checks[-1]['status'] == ('planned' if profile == 'journal' else 'skipped')
        assert all(not arg.startswith('/') for item in checks for arg in item.get('command', []))
    all_checks = plan(PROFILES, 4, build=True)
    assert all_checks[2]['name'] == 'native-tests'
    assert all_checks[2]['command'][-1] == '$HOST'
    assert sum(x['name'] == 'fixture-tests' for x in all_checks) == 1
    assert sum(x['name'] == 'host' for x in all_checks) == 1
    assert all_checks[1]['name'] == 'build-kernel'
    assert all('--timeout' not in item.get('command', []) for item in all_checks)
    assert expand(['$OUT/a', '$KERNEL', 'plain'], {'$OUT': '/tmp/o', '$KERNEL': '/tmp/k'}) == ['/tmp/o/a', '/tmp/k', 'plain']
    assert summary(all_checks)[0] == 'incomplete'
    for item in all_checks:
        if item['status'] == 'planned':
            item['status'] = 'pass'
    assert summary(all_checks)[0] == 'pass'
    all_checks[0]['status'] = 'failed'
    assert summary(all_checks)[0] == 'failed'
    with tempfile.TemporaryDirectory(prefix='disk-check-selftest-') as name:
        path = Path(name)
        data = {'checks': all_checks}
        save(path, data)
        assert json.loads((path / 'manifest.json').read_text())['summary']['failed'] == 1
        # Exercise the execution and failure bookkeeping without invoking any
        # real tool, build, container, or guest.
        import contextlib
        import io
        from types import SimpleNamespace
        from unittest import mock
        kernel = path / 'input-kernel'
        kernel.write_bytes(b'kernel')
        args = SimpleNamespace(all=False, profile='journal', cpus=1, timeout=None, kernel=kernel)
        def fake_inputs(_args, _out, manifest, _env):
            manifest['provenance'] = {'kernel_origin': 'supplied'}
            return {'qemu': Path('/placeholder/qemu'), 'clang': Path('/placeholder/clang'),
                    'cargo': Path('/placeholder/cargo'), 'host': 'test-host', 'guards': {}}
        for name, integrity in (('ok', None), ('child-fail', None), ('preflight-fail', None),
                                ('changed', [None, None, RuntimeError('changed')])):
            evidence = path / name
            evidence.mkdir()
            calls = []
            def fake_run(command, **kwargs):
                calls.append(command)
                if command[0] == '/placeholder/cargo':
                    assert command[-1] == 'test-host' and 'RUST_MIN_STACK' not in kwargs['env']
                if '--out' in command:
                    step_out = Path(command[command.index('--out') + 1])
                    step_out.mkdir()
                    (step_out / 'test.log').write_text('simulated artifact')
                kwargs['stdout'].write(b'simulated step\n')
                return SimpleNamespace(returncode=1 if name == 'child-fail' and len(calls) == 1 else 0)
            preflight = ValueError(f'failed at {path}') if name == 'preflight-fail' else fake_inputs
            with mock.patch(__name__ + '.inspect_inputs', side_effect=preflight), \
                 mock.patch(__name__ + '.verify_integrity', side_effect=integrity), \
                 mock.patch.object(subprocess, 'run', side_effect=fake_run), \
                 contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                status = execute(args, evidence)
            report = json.loads((evidence / 'manifest.json').read_text())
            assert status == (0 if name == 'ok' else 1)
            assert report['result'] == ('pass' if name == 'ok' else 'failed')
            assert str(path) not in json.dumps(report) and str(Path.home()) not in json.dumps(report)
            if name == 'ok':
                host = next(entry for entry in report['checks'] if entry['name'] == 'host')
                assert host['artifacts_sha256'] == artifact_hash(evidence / 'host')
                (evidence / 'host/test.log').write_text('changed')
                assert host['artifacts_sha256'] != artifact_hash(evidence / 'host')
            if name in ('changed', 'preflight-fail'):
                assert report['summary']['skipped'] > 0
            if name == 'child-fail':
                assert report['summary']['failed'] == 1 and report['summary']['pass'] > 1
    print('disk evidence plan and summary selftest passed')


def require_tool(name, env=None):
    path = shutil.which(name, path=env.get('PATH') if env is not None else None)
    if not path:
        raise RuntimeError(f'required tool not found: {Path(name).name}')
    return Path(path).resolve(strict=True)


def output(command, env, timeout=30):
    return subprocess.check_output(command, cwd=ROOT, env=env, stderr=subprocess.STDOUT,
                                   timeout=timeout, text=True).strip()


def snapshot(src, dst, expected=None):
    before = sha(src)
    if expected is not None and before != expected:
        raise RuntimeError(f'pinned input digest mismatch: {dst.name}')
    with src.open('rb') as source, dst.open('xb') as dest:
        shutil.copyfileobj(source, dest)
    if sha(dst) != before or sha(src) != before:
        raise RuntimeError(f'input changed during snapshot: {dst.name}')
    return before


def installed_toolchain(env):
    with (ROOT / 'rust-toolchain.toml').open('rb') as source:
        channel = tomllib.load(source)['toolchain']['channel']
    rustup_root = Path(env.get('RUSTUP_HOME', str(Path.home() / '.rustup'))).expanduser()
    if not rustup_root.is_absolute():
        rustup_root = ROOT / rustup_root
    candidates = [p for p in (rustup_root / 'toolchains').glob(channel + '-*') if (p / 'bin/rustc').is_file()]
    machine = {'arm64': 'aarch64', 'amd64': 'x86_64'}.get(platform.machine().lower(), platform.machine().lower())
    candidates = [p for p in candidates if p.name.startswith(channel + '-' + machine + '-')]
    system = platform.system()
    if system == 'Darwin':
        candidates = [p for p in candidates if p.name.endswith('-apple-darwin')]
    elif system == 'Linux':
        candidates = [p for p in candidates if '-linux-' in p.name]
    if len(candidates) != 1:
        raise RuntimeError('pinned host Rust toolchain is not uniquely installed locally')
    toolchain = candidates[0].resolve(strict=True)
    env['RUSTUP_TOOLCHAIN'] = toolchain.name
    env['CARGO_NET_OFFLINE'] = 'true'
    env['PATH'] = str(Path.home() / '.cargo/bin') + os.pathsep + str(toolchain / 'bin') + os.pathsep + env.get('PATH', '')
    details = output([str(toolchain / 'bin/rustc'), '-vV'], env)
    fields = dict(line.split(': ', 1) for line in details.splitlines() if ': ' in line)
    if fields.get('release') != channel or not fields.get('host'):
        raise RuntimeError('installed Rust compiler does not match pinned toolchain')
    return toolchain, fields['release'], fields['host']


def inspect_inputs(args, out, manifest, env):
    for key in ('RUSTC', 'CARGO_BUILD_RUSTC', 'RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER',
                'CARGO_BUILD_RUSTC_WRAPPER', 'RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'CARGO_BUILD_RUSTFLAGS'):
        if env.get(key):
            raise RuntimeError(f'untracked toolchain override is set: {key}')
    env['LC_ALL'], env['TZ'], env['PYTHONDONTWRITEBYTECODE'] = 'C', 'UTC', '1'
    for key, value in env.items():
        if value and (key.startswith('CARGO_PROFILE_') or key == 'RUSTC_BOOTSTRAP'
                      or (key.startswith('CARGO_TARGET_') and key.endswith(('_LINKER', '_RUSTFLAGS', '_RUNNER')))):
            raise RuntimeError(f'untracked toolchain override is set: {key}')
    env['RUST_MIN_STACK'] = str(16 * 1024 * 1024)
    env['CARGO_BUILD_TARGET'] = 'aarch64-unknown-none-softfloat'
    env['CARGO_TARGET_DIR'] = str(out / 'cargo-target')
    toolchain, rust_version, host = installed_toolchain(env)
    reference = runpy.run_path(str(ROOT / 'compat/run-busybox-reference.py'))
    fixture = runpy.run_path(str(ROOT / 'compat/ext4/fixture.py'))
    qemu, docker, clang = require_tool(args.qemu, env), require_tool('docker', env), require_tool(args.clang, env)
    version_lines = output([str(qemu), '--version'], env).splitlines()
    if not version_lines:
        raise RuntimeError('QEMU did not report a version')
    qemu_version = version_lines[0]
    expected_qemu = 'QEMU emulator version ' + reference['QEMU_VERSION']
    if qemu_version != expected_qemu and not qemu_version.startswith(expected_qemu + ' '):
        raise RuntimeError('QEMU does not match the pinned version')
    output([str(docker), 'image', 'inspect', fixture['CONTAINER']], env, timeout=30)
    linux = ORACLE / '6.12.121/out/Image'
    config = ORACLE / '6.12.121/out/config'
    busybox = Path(fixture['BUSYBOX'])
    refs = {'linux_image': (linux, reference['LINUX_IMAGE_SHA'], out / 'linux.Image'),
            'linux_config': (config, reference['LINUX_CONFIG_SHA'], out / 'linux.config'),
            'busybox': (busybox, reference['BUSYBOX_SHA'], out / 'busybox')}
    ref_hashes = {name: snapshot(src, dest, expected) for name, (src, expected, dest) in refs.items()}
    rustc = toolchain / 'bin/rustc'
    cargo = toolchain / 'bin/cargo'
    lld = toolchain / 'lib/rustlib' / host / 'bin/rust-lld'
    objcopy = toolchain / 'lib/rustlib' / host / 'bin/llvm-objcopy'
    git = require_tool('git', env)
    tools = {'qemu': qemu, 'docker': docker, 'clang': clang, 'rustc': rustc,
             'cargo': cargo, 'rust_lld': lld, 'llvm_objcopy': objcopy,
             'python': Path(sys.executable).resolve(strict=True), 'git': git}
    rustup = Path.home() / '.cargo/bin/rustup'
    if rustup.is_file():
        tools['rustup'] = rustup.resolve(strict=True)
    hashes = {name: sha(path) for name, path in tools.items()}
    cargo_home = Path(env.get('CARGO_HOME', str(Path.home() / '.cargo'))).expanduser()
    if not cargo_home.is_absolute():
        cargo_home = ROOT / cargo_home
    config_files = {name: cargo_home / name for name in ('config', 'config.toml')}
    config_hashes = {name: sha(path) if path.is_file() else None for name, path in config_files.items()}
    for name, path in config_files.items():
        if path.is_file():
            with path.open('rb') as source:
                config = tomllib.load(source)
            build_config = config.get('build', {})
            if any(build_config.get(key) for key in ('rustc', 'rustc-wrapper', 'rustc-workspace-wrapper')):
                raise RuntimeError(f'Cargo {name} selects an untracked compiler or wrapper')
    git_commit = output([str(git), 'rev-parse', 'HEAD'], env)
    if not re.fullmatch(r'[0-9a-f]{40,64}', git_commit):
        raise RuntimeError('git did not return a commit identifier')
    dirty = bool(output([str(git), 'status', '--porcelain', '--untracked-files=normal'], env))
    sources, harness = source_inputs(), harness_inputs()
    manifest['provenance'] = {'git_commit': git_commit, 'worktree_dirty': dirty,
        'sources': sources, 'sources_sha256': mapping_hash(sources),
        'harness': harness, 'harness_sha256': mapping_hash(harness),
        'references_sha256': ref_hashes, 'tools_sha256': hashes,
        'cargo_config_sha256': config_hashes,
        'rust_release': rust_version, 'rust_host': host, 'qemu_version': expected_qemu,
        'qemu_version_output_sha256': hashlib.sha256(qemu_version.encode()).hexdigest(),
        'container': fixture['CONTAINER'], 'kernel_origin': 'supplied' if args.kernel else 'built'}
    # fixture.py currently reads its pinned BusyBox from this original path.
    # Both the original and evidence snapshots are checked around every step.
    guards = {**{f'ref_source_{name}': (src, ref_hashes[name]) for name, (src, _, _) in refs.items()},
              **{f'ref_snapshot_{name}': (dest, ref_hashes[name]) for name, (_, _, dest) in refs.items()},
              **{f'tool_{name}': (path, hashes[name]) for name, path in tools.items()}}
    return {'qemu': qemu, 'clang': clang, 'git': git, 'commit': git_commit,
            'cargo': cargo, 'host': host,
            'sources': sources, 'harness': harness, 'guards': guards,
            'cargo_configs': {name: (path, config_hashes[name]) for name, path in config_files.items()}}


def verify_integrity(context, env):
    if output([str(context['git']), 'rev-parse', 'HEAD'], env) != context['commit']:
        raise RuntimeError('git commit changed during the run')
    if source_inputs() != context['sources'] or harness_inputs() != context['harness']:
        raise RuntimeError('source or harness inputs changed during the run')
    for name, (path, expected) in context['guards'].items():
        if sha(path) != expected:
            raise RuntimeError(f'input changed during the run: {name}')
    for name, (path, expected) in context['cargo_configs'].items():
        actual = sha(path) if path.is_file() else None
        if actual != expected:
            raise RuntimeError(f'Cargo config changed during the run: {name}')


def expand(command, paths):
    expanded = []
    for arg in command:
        for token, value in paths.items():
            if arg == token or arg.startswith(token + '/'):
                arg = str(value) + arg[len(token):]
                break
        expanded.append(arg)
    return expanded


def mark_remaining(checks, reason):
    for item in checks:
        if item['status'] == 'planned':
            item.update(status='skipped', reason=reason)


def execute(args, out):
    profiles = PROFILES if args.all else (args.profile or 'journal',)
    checks = plan(profiles, args.cpus, args.timeout, build=args.kernel is None)
    checks[0]['log'] = 'logs/preflight.log'
    manifest = {'schema': 'keruba-disk-check/1', 'profiles': list(profiles),
                'cpus': args.cpus, 'guest_timeout_seconds': args.timeout,
                'checks': checks, 'provenance': {}}
    (out / 'logs').mkdir()
    save(out, manifest)
    env = os.environ.copy()
    context = None
    active = checks[0]
    active['status'] = 'running'
    save(out, manifest)
    try:
        with (out / active['log']).open('xb') as log:
            try:
                context = inspect_inputs(args, out, manifest, env)
                if args.kernel:
                    kernel_original = args.kernel.expanduser().resolve(strict=True)
                    kernel_hash = snapshot(kernel_original, out / 'kernel.Image')
                    context['guards']['kernel_original'] = (kernel_original, kernel_hash)
                    context['guards']['kernel_snapshot'] = (out / 'kernel.Image', kernel_hash)
                    manifest['provenance']['kernel_sha256'] = kernel_hash
                verify_integrity(context, env)
                log.write(b'Pinned local inputs and source fingerprints verified.\n')
            except Exception as error:
                log.write((str(error) + '\n').encode(errors='replace'))
                raise
        active.update(status='pass', log_sha256=sha(out / active['log']))
        save(out, manifest)
        paths = {'$PYTHON': Path(sys.executable), '$OUT': out, '$KERNEL': out / 'kernel.Image',
                 '$LINUX_IMAGE': out / 'linux.Image', '$BUSYBOX': out / 'busybox',
                 '$QEMU': context['qemu'], '$CLANG': context['clang'],
                 '$CARGO': context['cargo'], '$HOST': context['host']}
        for active in checks[1:]:
            if active['status'] == 'skipped':
                continue
            verify_integrity(context, env)
            active['status'] = 'running'
            save(out, manifest)
            print('Checking', active['name'], flush=True)
            log_path = out / active['log']
            with log_path.open('xb') as log:
                try:
                    step_env = env.copy()
                    if active['name'] == 'native-tests':
                        # Only fixture-backed tests require a larger thread stack.
                        step_env.pop('RUST_MIN_STACK', None)
                    result = subprocess.run(expand(active['command'], paths), cwd=ROOT, env=step_env,
                                            stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
                    code = result.returncode
                except OSError as error:
                    log.write((str(error) + '\n').encode(errors='replace'))
                    code = 127
            active.update(status='pass' if code == 0 else 'failed', exit_code=code,
                          log_sha256=sha(log_path))
            if code == 0 and '--out' in active['command']:
                active['artifacts_sha256'] = artifact_hash(out / active['name'])
            if active['name'] == 'build-kernel' and code == 0:
                original = ROOT / 'target/linux/image,disk/Image'
                kernel_hash = snapshot(original, out / 'kernel.Image')
                context['guards']['kernel_original'] = (original, kernel_hash)
                context['guards']['kernel_snapshot'] = (out / 'kernel.Image', kernel_hash)
                manifest['provenance']['kernel_sha256'] = kernel_hash
            verify_integrity(context, env)
            save(out, manifest)
            if active['name'] == 'build-kernel' and code:
                mark_remaining(checks, 'kernel build failed')
                break
        verify_integrity(context, env)
    except (Exception, KeyboardInterrupt) as error:
        if active['status'] in ('planned', 'running', 'pass'):
            active['status'] = 'failed'
        else:
            checks.append({'name': 'integrity', 'status': 'failed',
                           'reason': 'execution or input-integrity check failed'})
        if not active.get('log'):
            active = {'name': 'integrity-log', 'status': 'failed', 'log': 'logs/integrity.log'}
            checks.append(active)
        with (out / active['log']).open('ab') as log:
            log.write(('\n' + traceback.format_exc() + '\n').encode(errors='replace'))
        active['log_sha256'] = sha(out / active['log'])
        manifest['failure'] = 'execution or input-integrity check failed; inspect logs'
        mark_remaining(checks, 'execution or input-integrity check failed')
        print(f'Disk check stopped: {error}', file=sys.stderr)
    finally:
        save(out, manifest)
    if manifest['result'] != 'pass':
        print(f'Disk check failed; see {out / "manifest.json"}', file=sys.stderr)
        return 1
    print(f'Disk check passed; see {out / "manifest.json"}')
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument('--profile', choices=PROFILES, help='filesystem profile (default: journal)')
    selection.add_argument('--all', action='store_true', help='run all three filesystem profiles')
    parser.add_argument('--kernel', type=Path, help='prebuilt disk-enabled Keruba Image')
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    parser.add_argument('--timeout', type=int, help='per-guest timeout forwarded to guest runners')
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--clang', default='clang')
    parser.add_argument('--out', type=Path, help='new evidence directory')
    parser.add_argument('--selftest', action='store_true', help='validate planning and summaries without running guests')
    args = parser.parse_args()
    if args.selftest:
        selftest()
        return 0
    if args.out is None:
        parser.error('--out is required except with --selftest')
    if args.timeout is not None and args.timeout <= 0:
        parser.error('--timeout must be positive')
    requested_out = args.out.expanduser()
    if requested_out.is_symlink():
        parser.error('--out must not be an existing symlink')
    out = requested_out.resolve()
    if out.is_relative_to(ROOT) and not out.is_relative_to(ROOT / 'target/integration'):
        parser.error('an output inside the checkout must be below target/integration')
    try:
        out.mkdir(parents=True, exist_ok=False, mode=0o700)
        return execute(args, out)
    except Exception as error:
        print(f'Disk check could not start: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
