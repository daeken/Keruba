#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Record and check the inputs to an opt-in standard Linux Server build."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
SCHEMA = 'keruba-linux-build/1'
TARGETS = {'aarch64': 'aarch64-unknown-none-softfloat', 'x86_64': 'x86_64-unknown-none'}
FEATURES = ['disk', 'large-root', 'server-root']
SHA256 = r'[0-9a-f]{64}'
GIT_ID = r'(?:[0-9a-f]{40}|[0-9a-f]{64})'
VERSION = r'[0-9]+\.[0-9]+\.[0-9]+(?:-[a-z0-9.]+)?'
TOOLCHAIN_FIELDS = ('cargo', 'rustc', 'rustc_commit', 'host', 'llvm', 'rust_lld_sha256')


def require(ok, message):
    if not ok:
        raise ValueError(message)


def matches(value, pattern):
    return isinstance(value, str) and re.fullmatch(pattern, value)


def fields(row, names, label):
    require(isinstance(row, dict) and row.keys() == set(names), f'wrong build provenance {label} fields')


def validate(row, arch, kernel_sha256):
    """Check the fixed build recipe, tool IDs and binding to the selected image."""
    fields(row, ('schema', 'git_commit', 'git_tree', 'target', 'workspace', 'profile', 'features',
                 'toolchain', 'kernel_sha256'), 'record')
    require(row['schema'] == SCHEMA, 'unsupported build provenance schema')
    commit, tree = row['git_commit'], row['git_tree']
    require(matches(commit, GIT_ID) and matches(tree, GIT_ID) and len(commit) == len(tree),
            'invalid build provenance Git commit or tree')
    require(arch in TARGETS and row['target'] == TARGETS[arch], 'wrong build provenance target')
    require(row['workspace'] == 'kernel/linux-net' and row['profile'] == 'release'
            and row['features'] == FEATURES, 'wrong build provenance Server profile')
    check_tools(row['toolchain'], arch)
    require(matches(row['kernel_sha256'], SHA256) and row['kernel_sha256'] == kernel_sha256,
            'build provenance does not match the selected Keruba kernel SHA-256')


def check_tools(tools, arch):
    names = (*TOOLCHAIN_FIELDS, 'llvm_objcopy_sha256') if arch == 'aarch64' else TOOLCHAIN_FIELDS
    fields(tools, names, 'toolchain')
    for name, pattern in (('cargo', VERSION), ('rustc', VERSION), ('llvm', VERSION),
                          ('rustc_commit', r'[0-9a-f]{40}'), ('host', r'[a-z0-9_]+(?:-[a-z0-9_]+){1,4}')):
        require(matches(tools[name], pattern), f'invalid build provenance {name} identity')
    for name in ('rust_lld_sha256', 'llvm_objcopy_sha256'):
        if name in tools:
            require(matches(tools[name], SHA256), f'invalid build provenance {name} digest')


def output(*command):
    result = subprocess.run(command, cwd=ROOT, capture_output=True, check=False)
    require(result.returncode == 0, f'{command[0]} could not identify the build inputs')
    return result.stdout


def git(*args):
    return output('git', '--no-replace-objects', '-c', 'core.fsmonitor=false', *args)


def source():
    worktree = Path(os.fsdecode(git('rev-parse', '--show-toplevel').rstrip(b'\n'))).resolve()
    require(worktree == ROOT, 'build provenance requires a Git checkout of Keruba')
    entries = git('ls-files', '-v', '-z').split(b'\0')
    require(not any(row.startswith(b'S ') or row[:1].islower() for row in entries),
            'build provenance requires all tracked files to be visible to Git')
    revision = git('rev-parse', '--verify', 'HEAD^{commit}').decode().strip()
    tree = git('rev-parse', '--verify', f'{revision}^{{tree}}').decode().strip()
    require(not git('status', '--porcelain=v1', '--untracked-files=no', '--ignore-submodules=none'),
            'build provenance requires a clean Git checkout')
    # Allow local notes and saved test material outside the build inputs.
    require(not git('ls-files', '--others', '--exclude-standard', '-z', '--',
                    '.cargo', 'crates', 'kernel', 'scripts', '*.toml', '*.rs', 'Cargo.lock'),
            'build provenance found untracked build inputs')
    return {'git_commit': revision, 'git_tree': tree}


def parent_configs(root):
    return [parent / '.cargo' for parent in root.parents]


def check_configuration():
    # The tracked Cargo configuration and the build script supply the recipe.
    # External build settings could silently replace its compiler, flags or profile.
    selectors = {'RUSTC', 'RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER', 'RUSTFLAGS',
                 'RUSTC_BOOTSTRAP', 'RUST_TARGET_PATH', 'CARGO_ENCODED_RUSTFLAGS',
                 'GIT_DIR', 'GIT_WORK_TREE', 'GIT_INDEX_FILE'}
    cargo_prefixes = ('CARGO_BUILD_', 'CARGO_TARGET_', 'CARGO_PROFILE_RELEASE_', 'CARGO_SOURCE_')
    harmless = {'CARGO_BUILD_JOBS', 'CARGO_TARGET_DIR'}
    for name, value in os.environ.items():
        if value and name not in harmless and (name in selectors or name.startswith(cargo_prefixes)):
            raise ValueError(f'build provenance cannot use the {name} override')
    home = Path(os.environ.get('CARGO_HOME') or Path.home() / '.cargo')
    directories = [ROOT / home, *parent_configs(ROOT)]
    other_configs = [ROOT / '.cargo/config', *(folder / name for folder in directories
                                              for name in ('config', 'config.toml'))]
    require(not any(path.exists() for path in other_configs),
            'build provenance requires the repository Cargo config alone')


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def toolchain(objcopy):
    cargo = output('cargo', '--version').decode().split()
    rust = dict(line.split(': ', 1) for line in output('rustc', '-vV').decode().splitlines() if ': ' in line)
    require(len(cargo) >= 2 and cargo[0] == 'cargo'
            and all(key in rust for key in ('release', 'commit-hash', 'host', 'LLVM version')),
            'could not identify Cargo and rustc versions')
    libdir = Path(os.fsdecode(output('rustc', '--print', 'target-libdir').strip()))
    tools = {'cargo': cargo[1], 'rustc': rust['release'], 'rustc_commit': rust['commit-hash'],
             'host': rust['host'], 'llvm': rust['LLVM version'],
             'rust_lld_sha256': digest(libdir.parent / 'bin/rust-lld')}
    if objcopy:
        tools['llvm_objcopy_sha256'] = digest(objcopy)
    return tools


def context(arch, objcopy):
    check_configuration()
    git_source = source()
    tools = toolchain(objcopy)
    check_tools(tools, arch)
    return {'schema': SCHEMA, **git_source, 'target': TARGETS[arch], 'workspace': 'kernel/linux-net',
            'profile': 'release', 'features': FEATURES, 'toolchain': tools}


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('arch', choices=TARGETS)
    cli.add_argument('record', type=Path)
    cli.add_argument('--objcopy', type=Path)
    cli.add_argument('--kernel', type=Path, help='finish the record using the pre-build context on stdin')
    args = cli.parse_args(argv)
    try:
        require(not os.path.lexists(args.record), 'build provenance needs a fresh output path')
        require(args.record.parent.is_dir(), 'build provenance output directory does not exist')
        build = context(args.arch, args.objcopy)
        if args.kernel is None:
            print(json.dumps(build))
        else:
            require(json.load(sys.stdin) == build, 'source or toolchain changed during the build')
            sha256 = digest(args.kernel)
            record = dict(build, kernel_sha256=sha256)
            validate(record, args.arch, sha256)
            with args.record.open('x', encoding='utf-8') as stream:
                stream.write(json.dumps(record, indent=2, sort_keys=True) + '\n')
    except (OSError, ValueError) as exc:
        cli.exit(1, f'Linux build provenance: {exc}\n')


if __name__ == '__main__':
    main()
