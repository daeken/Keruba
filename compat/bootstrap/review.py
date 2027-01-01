# SPDX-License-Identifier: MIT
"""Review a compact Keruba bootstrap record without starting any VMs."""

import argparse
import json
from pathlib import Path
import re

from arm_image import RUST_COMPONENTS
from fixture import HERE, INDEX, PIN, digest, registry_sources
from image import TARGET
from prove import RESULT, cases
from run import ACCELS, check_exit, clean_fs, dialogue, machine, outputs

COMMIT = re.compile(r'[0-9a-f]{40}')
HASH = re.compile(r'[0-9a-f]{64}')
REMOTE = 'https://github.com/daeken/Keruba.git'
BUILD = '/work/Keruba/target/linux/network,disk,large-root,server-root,bootstrap/'
TARGETS = {'x86_64': BUILD + f'x86_64/{TARGET}/release/keruba-linux',
           'aarch64': BUILD + 'Image'}
STAGES = ('linux', 'first', 'second', 'boot')
LOCK = HERE.parents[1] / 'kernel/linux-net/Cargo.lock'
# The original public records predate --cold. Never use the earlier
# builder to validate a network dependency fetch.
ORIGINAL_BUILDER = 'cd0e076a4e5fb665e38a5f487a58c64b760bf698e68fcb940e998dfc38b36b39'
CACHE = f'/opt/cargo/registry/cache/{INDEX}/'
EMPTY = '== guest DNS and empty Cargo registry =='
FETCH = '== fetching locked crates =='
OFFLINE = '== back offline =='
SAMPLE = """echo 'fn main(){println!("Hello from Rust on {}!", std::env::consts::ARCH)}' >/work/hello.rs"""
GUEST_RELEASE = 'Linux keruba 6.12.121-keruba Keruba Linux personality {} GNU/Linux'


def require(value, message):
    if not value:
        raise ValueError(message)


def commands(stage, revision, proofs, *, cold=False):
    if stage != 'boot':
        suffix = ' --cold ' + digest(LOCK) if cold else ''
        return ['bash /opt/build.sh ' + revision + suffix]
    steps = ['uname -a', 'cat /proc/version', 'git --version', 'rustc -V', SAMPLE,
             'rustc /work/hello.rs -o /work/hello && /work/hello',
             "cd /work/Keruba && git fsck --no-progress --full && git rev-parse HEAD 'HEAD^{tree}'"]
    if proofs != 'none':
        steps.append('python3 -B compat/bootstrap/prove.py' + (' --full' if proofs == 'all' else ''))
    steps.append('changes=$(git status --porcelain) && test -z "$changes"')
    return steps


def normalize(launch, arch):
    """Replace only the three host filenames, retaining all QEMU settings."""
    argv = launch['argv'].copy()
    argv[0] = f'qemu-system-{arch}'
    argv[argv.index('-kernel') + 1] = '/boot/kernel'
    disk = argv.index('-blockdev') + 1
    spec = json.loads(argv[disk])
    spec['file']['filename'] = '/root.img'
    argv[disk] = json.dumps(spec)
    return {'argv': argv, 'lines': launch['lines']}


def proof_results(serial, mode, revision=None):
    """Require one ordered result per case, including repeated configurations."""
    require(mode in ('none', 'memory', 'all'), 'unknown proof mode')
    expected = [] if mode == 'none' else list(cases(mode == 'all', revision=revision))
    evidence = [s for s in serial.splitlines() if s.startswith(
        ('Verus ', 'Z3 version', 'verification results::'))]
    if not expected:
        require(not evidence, 'unexpected proof output')
        return {}
    require(len(evidence) == 3 + 3 * len(expected), 'incorrect number of verifier messages')
    verus = json.loads(PIN.read_text())['verus']
    require(evidence[0] == f"Verus {verus['release']} {verus['commit']}", 'unexpected verifier')
    require(evidence[1] == 'Z3 version 4.16.0 - 64 bit', 'unexpected solver')
    require(evidence[-1] == f'Verus complete {len(expected)} checks', 'incomplete proof run')
    rows = {}
    for index, name in enumerate(expected):
        at = 2 + 3 * index
        check, result, passed = evidence[at:at + 3]
        require(check == f'Verus check {index + 1}/{len(expected)} {name}', 'proof list mismatch')
        match = RESULT.fullmatch(result)
        require(match and int(match[1]) > 0 and match[2] == '0', f'failed verification of {name}')
        require(re.fullmatch(r'Verus passed ' + re.escape(name) + r' [0-9]+\.[0-9]+s', passed),
                f'missing completion of {name}')
        rows[name] = int(match[1])
    return rows


def archives():
    return {f'{name}-{version}.crate': sha for name, version, sha in registry_sources(LOCK)}


def check_downloads(lines, *, checksums=None):
    """Check the registry paths, every digest and Cargo's own download list."""
    packages = list(registry_sources(LOCK))
    downloaded = [line.strip() for line in lines if line.strip().startswith('Downloaded ')]
    expected = [f'Downloaded {name} v{version}' for name, version, _ in packages]
    require(packages and sorted(downloaded) == sorted(expected), 'wrong Cargo downloads')
    # The original builder combined the two commands in one output block.
    if checksums is None:
        checksums = [line for line in lines if '.crate' in line and '  /' in line]
    require(sorted(checksums) == sorted(f'{sha}  {CACHE}{name}' for name, sha in archives().items()),
            'wrong crate checksums')


def compiled_packages(output, arch):
    """Check the complete package list and final release message."""
    expected = [f'Compiling {name} v{version}' for name, version, _ in registry_sources(LOCK)]
    package = '/work/Keruba/kernel/linux-net'
    expected.append(f'Compiling keruba-network v0.1.0 ({package})')
    if arch == 'aarch64':
        expected.append(f'Compiling arch-aarch64 v0.1.0 ({package}/arch-aarch64)')
    observed = [line.strip() for line in output if line.lstrip().startswith(('Compiling ', 'Finished '))]
    require(observed and re.fullmatch(r'Finished `release` profile \[optimized\] target\(s\) in .+', observed[-1]),
            'no finished release build')
    require(sorted(observed[:-1]) == sorted(expected), 'different packages compiled')
    return observed


def check_compilation(output, arch, kernel):
    observed = compiled_packages(output, arch)
    begin = output.index('== building Keruba ==')
    end = output.index(kernel + '  /work/kernel')
    build = output[begin + 1:end]
    require([line.strip() for line in build
             if line.lstrip().startswith(('Compiling ', 'Finished '))] == observed,
            'compiler output outside the build')


def check_serial(text, stage, commit, tree, kernel, proofs, arch, *, cold=False):
    linux = stage == 'linux'
    steps = commands(stage, commit, proofs, cold=cold)
    check_exit(text, steps, linux, arch)
    lines = text.splitlines()
    blocks = outputs(text, steps)
    if linux:
        require(any(re.fullmatch(rf'Linux \S+ 6\.12\.121 .* {arch} GNU/Linux', s)
                    for s in lines), 'unexpected Linux control')
    else:
        require(GUEST_RELEASE.format(arch) in lines and
                'Keruba root /dev/vda ext4 read_only=false, 507904 frames' in lines,
                'wrong developer kernel')
    require(text.count('\n' + commit + '\n' + tree + '\n') == 1, 'checkout differs')
    require(any(line.startswith('git version ') for line in lines), 'missing Git')
    require(any(line.startswith('rustc 1.100.1 ') for line in lines), 'wrong compiler')
    if stage == 'boot':
        require(blocks[0] == GUEST_RELEASE.format(arch), 'unexpected uname')
        require(blocks[1] == 'Linux version 6.12.121-keruba Keruba Linux personality',
                'unexpected /proc/version')
        require(re.fullmatch(r'git version [^\n]+', blocks[2]) and
                re.fullmatch(r'rustc 1\.100\.1 [^\n]+', blocks[3]), 'unexpected Git or Rust version')
        require(not blocks[4], 'unexpected sample source output')
        require(blocks[5] == f'Hello from Rust on {arch}!', 'compiled program did not run')
        require(blocks[6].splitlines() == [commit, tree], 'unexpected Git output')
        require(not blocks[-1], 'unexpected output from clean-tree check')
        results = proof_results(text, proofs, commit)
        if proofs != 'none':
            require(proof_results(blocks[7], proofs, commit) == results, 'proof output outside verifier')
        return results
    require(any(line.startswith('cargo 1.100.1 ') for line in lines), 'wrong Cargo')
    require(f'host: {arch}-unknown-linux-gnu' in lines, 'wrong target host')
    marks = [
        '== fresh checkout ==', REMOTE, commit, tree, '== building Keruba ==',
        '   Compiling keruba-network v0.1.0 (/work/Keruba/kernel/linux-net)',
        kernel + '  /work/kernel', '== clean build complete ==',
    ]
    if cold:
        locked = digest(LOCK) + '  kernel/linux-net/Cargo.lock'
        marks = [EMPTY, *marks[:4], FETCH, locked, OFFLINE, *marks[4:]]
        output = blocks[0].splitlines()
        require(locked in output and OFFLINE in output, 'missing cold build evidence')
        check_downloads(output[output.index(locked) + 1:output.index(OFFLINE)])
    else:
        require(not set((EMPTY, FETCH, OFFLINE)).intersection(lines), 'unexpected cold build')
    require([line for line in blocks[0].splitlines() if line in marks] == marks,
            'missing or reordered build evidence')
    check_compilation(blocks[0].splitlines(), arch, kernel)
    return {}


def check_tools(tools, arch, proofs):
    require(HASH.fullmatch(tools['image']), 'missing base disk hash')
    cold = tools.get('cold', False)
    require(type(cold) is bool and cold == (tools['github'] is None), 'inconsistent DNS mode')
    require(digest(LOCK) == tools['lock'],
            'different Cargo lock')
    asset = 'arm64-linux' if arch == 'aarch64' else 'x86-linux'
    verus = json.loads(PIN.read_text())['verus']['assets_sha256'][asset]
    require(proofs == 'none' or tools.get('verus') == verus, 'missing verifier pin')
    if arch == 'aarch64':
        require(tools['rust'] == RUST_COMPONENTS, 'unexpected Arm toolchain')
        require(proofs == 'none' or tools.get('verus_lock') == digest(PIN), 'unexpected verifier lock')
        require(all(p['architecture'] in ('all', 'arm64') for p in tools['packages']),
                'unexpected Ubuntu architecture')
        scripts = tools['scripts']
    else:
        require(not any(p.startswith('work/') for p in (*tools['files'], *tools['symlinks'])),
                'base disk lists files under /work')
        if cold:
            require(not any(p.startswith('opt/cargo/') for p in (*tools['files'], *tools['symlinks'])),
                    'preloaded Cargo home')
        scripts = {k[4:]: v for k, v in tools['files'].items() if k.startswith('opt/')}
    for name in ('build.sh', 'console.sh'):
        if name == 'build.sh' and 'cold' not in tools and scripts.get(name) == ORIGINAL_BUILDER:
            continue
        require(digest(HERE / name) == scripts.get(name), f'base image uses a different {name}')


def review(directory, commit, tree, expected_hash=None, *, expected_arch=None, expected_proofs=None,
           expected_cold=None):
    record = json.loads((directory / 'record.json').read_text())
    require(COMMIT.fullmatch(commit) and COMMIT.fullmatch(tree) and
            (commit, tree) == (record['commit'], record['tree']), 'wrong source revision')
    kernel = record['kernel']
    require(HASH.fullmatch(kernel) and (expected_hash is None or kernel == expected_hash),
            'kernel does not match the supplied reference')
    require(type(record['bytes']) is int and record['bytes'] > 0, 'empty output')
    require(set(record['runs']) == set(STAGES) and record['schema'] == 1, 'incomplete record')
    proofs = record['proofs']
    require(proofs in ('none', 'memory', 'all'), 'unknown proof mode')
    require(digest(directory / 'tools.json') == record['manifest'], 'tools manifest changed')
    tools = json.loads((directory / 'tools.json').read_text())
    arch, accel = record.get('arch', 'x86_64'), record.get('accel', 'kvm')
    require(arch in ACCELS and accel in ACCELS[arch], 'unexpected machine')
    require(expected_arch is None or expected_arch == arch, 'wrong architecture')
    require(expected_proofs is None or expected_proofs == proofs, 'wrong proof mode')
    check_tools(tools, arch, proofs)
    cold = tools.get('cold', False)
    require(expected_cold is None or cold == expected_cold, 'wrong dependency mode')
    for stage in STAGES:
        row = record['runs'][stage]
        require(HASH.fullmatch(row['input']), 'invalid boot input')
        if stage == 'linux':
            require(row['input'] != kernel, 'Linux control must be independent')
        else:
            require(row['input'] == kernel, f'{stage} booted a different kernel')
        root = tools['image'] if stage != 'boot' else record['runs']['second']['disk_after']
        require(row['disk_before'] == root and HASH.fullmatch(row['disk_after']),
                f'wrong initial media for {stage}')
        require(row['disk_after'] != root, f'unchanged disk after {stage}')
        if stage != 'boot':
            if cold:
                require(row.get('crates') == archives(), f'{stage} persisted different crates')
            require(row['output'] == row['target'] == kernel and row['bytes'] == record['bytes'],
                    'different compiler output')
        expected = dict(argv=machine(f'qemu-system-{arch}', '/boot/kernel', Path('/root.img'),
                                     stage != 'boot', arch, accel),
                        lines=dialogue(commands(stage, commit, proofs, cold=cold)))
        require(row['launch'] == expected, f'unexpected {stage} machine or commands')
        for name in ('serial', 'e2fsck'):
            require(digest(directory / f'{stage}.{name}.txt') == row[name], f'{stage} {name} changed')
        require(clean_fs((directory / f'{stage}.e2fsck.txt').read_text()), f'{stage} ext4 errors')
        results = check_serial((directory / f'{stage}.serial.txt').read_text(), stage, commit, tree,
                               kernel, proofs, arch, cold=cold)
        require(row['verified'] == results, 'solver counts changed')
    return record


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('commit')
    parser.add_argument('tree')
    parser.add_argument('--sha256')
    parser.add_argument('--arch', choices=ACCELS)
    parser.add_argument('--proofs', choices=('none', 'memory', 'all'))
    parser.add_argument('--cold', action='store_true', default=None, help='require guest DNS and an empty Cargo home')
    args = parser.parse_args()
    result = review(args.directory, args.commit, args.tree, args.sha256,
                    expected_arch=args.arch, expected_proofs=args.proofs, expected_cold=args.cold)
    print('Reviewed', result['commit'], result['kernel'], result['bytes'], 'bytes,',
          len(result['runs']['boot']['verified']), 'proof runs')
