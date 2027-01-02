#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Read Keruba's fixed diagnostic record from a disposable, stopped QEMU test VM."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

MAGIC = b'KRBDIAG1'
OFFSET = 0x40000000  # Arm RAM base, or PVH virtual minus physical address.
RAM = 512 << 20
TICKETS, TICKET_WIDTH, LEGACY_CPUS, XAVIER_CPUS = 96, 8, 4, 8
WIDTH, CAPACITY = 16, 1024
ACTIVE = TICKETS + LEGACY_CPUS * TICKET_WIDTH
RING = ACTIVE + 32 * WIDTH
LEGACY_WORDS = RING + WIDTH * CAPACITY
LENGTH = LEGACY_WORDS * 8
EXTRA_ACTIVE = LEGACY_WORDS + (XAVIER_CPUS - LEGACY_CPUS) * TICKET_WIDTH
XAVIER_LENGTH = EXTRA_ACTIVE * 8
XAVIER64_LENGTH = (EXTRA_ACTIVE + 32 * WIDTH) * 8
MASK = (1 << 64) - 1
PHASES = {1: 'running', 2: 'stopping', 3: 'powered-off', 4: 'shutdown-error'}
EVENTS = ('', 'dispatch', 'wait', 'return', 'resume', 'interrupted', 'restart', 'cancel', 'retry')
CATEGORIES = ('other', 'pipe-read', 'pipe-write', 'socket', 'tty', 'event', 'file', 'futex',
              'child', 'poll', 'timer', 'signal', 'file-lock')
SPECIAL = {MASK: 'native', MASK - 1: 'poll', MASK - 2: 'select', MASK - 3: 'pause'}
DEVICES = ('read', 'write', 'flush')
POOLS = ('tasks', 'spaces', 'fd_tables', 'current_fds', 'open_files', 'pipes',
         'private_frames', 'waiting')
LIFETIME_POOLS = POOLS + ('processes', 'shared_pages')
INITIAL_PAIRS = (60, 61, 62, 94, 95)
POOL_STAGES = {1: 'initial', 2: 'before-drain', 3: 'drained'}
COUNTERS = {
    4: 'events', 5: 'overwritten', 6: 'calls', 7: 'returned', 8: 'blocked', 9: 'retries',
    10: 'interrupted', 11: 'canceled', 12: 'service_ns', 13: 'max_attempt_ns',
    14: 'slowest_call', 15: 'slowest_operation', 16: 'serving', 17: 'last_event_ns',
    18: 'outstanding', 19: 'max_outstanding', 20: 'issued', 21: 'collected',
    22: 'worker_roundtrip_ns', 23: 'max_worker_roundtrip_ns', 24: 'serial_waits',
    25: 'serial_wait_ns', 26: 'max_serial_wait_ns',
    27: 'worker_idle_wait_ns', 28: 'fd_limit_errors', 29: 'limit_errors', 30: 'first_limit_errno', 31: 'first_limit_call',
    32: 'first_writeback_errno', 33: 'first_writeback_call', 34: 'first_writeback_ns',
    35: 'writeback_errors', 36: 'device_timeouts',
    58: 'collection_lag_ns', 59: 'max_collection_lag_ns',
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open('rb') as file:
        return hashlib.file_digest(file, 'sha256').hexdigest()


def sidecar(image):
    return Path(str(image) + '.diagnostics.json')


def layout(elf, image):
    """The two link scripts use the same displacement from guest RAM."""
    from rust_tools import llvm_tool
    nm, error = llvm_tool('llvm-nm')
    if error:
        raise ValueError(error)
    listing = subprocess.check_output([nm, '--defined-only', '--print-size', elf], text=True)
    entries = [line.split() for line in listing.splitlines() if line.endswith(' KERUBA_DIAGNOSTICS')]
    require(len(entries) == 1 and entries[0][2] == 'B', 'missing or misplaced diagnostic record')
    address, size = [int(value, 16) for value in entries[0][:2]]
    require(size == LENGTH and 0 < address - OFFSET <= RAM - size, 'unexpected record bounds')
    with elf.open('rb') as f:
        header = f.read(20)
    require(header[:6] == b'\x7fELF\x02\x01', 'expected a 64-bit little-endian kernel')
    arch = {183: 'aarch64', 62: 'x86_64'}.get(int.from_bytes(header[18:20], 'little'))
    require(arch and (arch == 'x86_64') == image.samefile(elf), 'image format mismatch')
    data = dict(schema='keruba-diagnostics-layout/1', arch=arch, offset=address - OFFSET,
                size=size, kernel_sha256=digest(image))
    sidecar(image).write_text(json.dumps(data, indent=2) + '\n')


def load_layout(image):
    data = json.loads(sidecar(image).read_bytes())
    require(data['schema'] == 'keruba-diagnostics-layout/1'
            and data['arch'] in ('aarch64', 'x86_64') and data['size'] == LENGTH
            and type(data['offset']) is int and 0 < data['offset'] <= RAM - LENGTH
            and data['offset'] % 8 == 0, 'invalid diagnostic layout')
    require(digest(image) == data['kernel_sha256'], 'wrong diagnostic kernel')
    return data


def unpack_event(row, max_cpus, slots):
    (seq, call, kind, slot, tid, principal, cpu, native, op, category, errno, retries,
     last, start, service, attempt) = row
    require(0 < kind < len(EVENTS) and category < len(CATEGORIES)
            and cpu < max_cpus and slot < slots and seq > 0 and call > 0, 'invalid event')
    return dict(sequence=seq, call=call, phase=EVENTS[kind], slot=slot, tid=tid,
                principal=principal, cpu=cpu, native=native, operation=SPECIAL.get(op, op),
                category=CATEGORIES[category], errno=errno, retries=retries,
                start_ns=start, observed_ns=last, elapsed_ns=max(0, last-start),
                service_ns=service, **({'attempt_started_ns': attempt} if kind in (1, 8)
                                       else {'attempt_ns': attempt}))


def decode(raw):
    size = len(raw)
    require(size in (LENGTH, XAVIER_LENGTH, XAVIER64_LENGTH) and raw[:8] == MAGIC, 'missing diagnostic record')
    max_cpus = LEGACY_CPUS if size == LENGTH else XAVIER_CPUS
    capacities = (64,) if size == XAVIER64_LENGTH else (16, 32)
    words = struct.unpack(f'<{size // 8}Q', raw)
    state, cpus, slots, seq = words[1:5]
    require(state in PHASES and 1 <= cpus <= max_cpus and slots in capacities,
            'invalid diagnostic header')
    report = dict(schema='keruba-diagnostics/1', state='panic' if words[63] else PHASES[state],
                  cpus=cpus, slots=slots, counters={v: words[k] for k, v in COUNTERS.items()},
                  pools={}, tickets=[], devices={}, active=[], history=[], incomplete=[])
    # Word 39 stayed zero in older records. Never interpret padding in a
    # legacy or not-yet-started VM as evidence of an empty resource pool.
    stage = words[39]
    require(not stage or stage in POOL_STAGES, 'invalid pool stage')
    if stage:
        report['pool_stage'] = POOL_STAGES[stage]
    for n, name in enumerate(LIFETIME_POOLS if stage else POOLS):
        base = 64 + n * 3
        report['pools'][name] = dict(zip(('last', 'peak', 'capacity'), words[base:base+3]))
        if stage:
            saved = words[INITIAL_PAIRS[n // 2]]
            report['pools'][name]['initial'] = (saved >> (32 * (n % 2))) & 0xffffffff
    for cpu in range(1, cpus):
        if cpu < LEGACY_CPUS:
            base = TICKETS + cpu * TICKET_WIDTH
        else:
            base = LEGACY_WORDS + (cpu - LEGACY_CPUS) * TICKET_WIDTH
        if words[base]:
            fields = ('epoch', 'slot', 'principal', 'space_generation', 'sent_ns',
                      'released_ns', 'collected_ns', 'outstanding')
            report['tickets'].append(
                dict(cpu=cpu, **dict(zip(fields, words[base:base+TICKET_WIDTH]))))
    for n, op in enumerate(DEVICES):
        base = 40 + 6*n
        fields = ('requests', 'total_ns', 'max_ns', 'bytes', 'errors', 'last_errno')
        report['devices'][op] = dict(zip(fields, words[base:base+6]))
        if words[37] == n+1:
            report['devices'][op]['active_since_ns'] = words[38]
    for slot in range(slots):
        base = ACTIVE + slot * WIDTH if slot < 32 else EXTRA_ACTIVE + (slot - 32) * WIDTH
        if words[base]:
            event = unpack_event(words[base:base+WIDTH], max_cpus, slots)
            require(event['slot'] == slot, 'misplaced active call')
            report['active'].append(event)
    for expected in range(max(1, seq-CAPACITY+1), seq+1):
        base = RING + ((expected-1) % CAPACITY) * WIDTH
        if words[base] != expected:
            # A forced stop can fall during publication of a new row.
            require(expected == seq-CAPACITY+1 and words[base] in (0, seq+1),
                    'missing or disordered diagnostic event')
            report['incomplete'].append(expected)
            continue
        report['history'].append(unpack_event(words[base:base+WIDTH], max_cpus, slots))
    return report


def annotate(argv, memory):
    args = list(argv)
    require(args.count('-machine') == args.count('-m') == args.count('-kernel') == 1,
            'need one kernel, machine and RAM size')
    index = args.index('-machine') + 1
    require(args[args.index('-m')+1] in ('512', '512M', '512m') and 'memory-backend=' not in args[index],
            'need the standard 512 MiB test machine')
    args[index] += ',memory-backend=keruba-ram'
    # JSON keeps commas in parent directory names literal.
    backing = {'qom-type': 'memory-backend-file', 'id': 'keruba-ram', 'size': RAM,
               'mem-path': str(memory), 'share': True}
    return args[:1] + ['-object', json.dumps(backing)] + args[1:]


@contextmanager
def recording(argv, directory):
    """Use only around a foreground invocation that reaps its QEMU child."""
    directory = directory.resolve()
    image = Path(argv[argv.index('-kernel')+1]).resolve(strict=True)
    info = load_layout(image)
    path = directory / 'diagnostics.json'
    require(not path.exists(), 'diagnostic output exists')
    with tempfile.TemporaryDirectory(dir=directory, prefix='private-ram-') as folder:
        ram = Path(folder) / 'memory'
        with ram.open('x+b') as data:
            os.fchmod(data.fileno(), 0o600)
            data.truncate(RAM)
            try:
                yield annotate(argv, ram)
            finally:
                # No RAM copy or search. The raw file is unlinked on every
                # exit. Only the declared record is decoded and retained.
                raw = os.pread(data.fileno(), LENGTH, info['offset'])
                if raw[:8] == MAGIC:
                    report = decode(raw)
                    report.update(arch=info['arch'], kernel_sha256=info['kernel_sha256'])
                    with path.open('x') as out:
                        json.dump(report, out, indent=2)
                        out.write('\n')
        require(path.is_file(), 'diagnostic kernel did not publish a record')


def run(argv, directory, timeout):
    directory.mkdir(parents=True, mode=0o700)
    with recording(argv, directory) as cmd:
        with (directory/'serial.log').open('xb') as out, (directory/'qemu-stderr.log').open('xb') as err:
            return subprocess.run(cmd, stdin=subprocess.DEVNULL, stdout=out, stderr=err,
                                  timeout=timeout, check=False).returncode


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    sub = cli.add_subparsers(dest='action', required=True)
    build = sub.add_parser('layout')
    build.add_argument('elf', type=Path)
    build.add_argument('image', type=Path)
    boot = sub.add_parser('run', help='run a noninteractive diagnostic machine and retain counters')
    boot.add_argument('directory', type=Path)
    boot.add_argument('--timeout', type=float, default=180)
    boot.add_argument('qemu', nargs=argparse.REMAINDER)
    args = cli.parse_args(argv)
    try:
        if args.action == 'layout':
            layout(args.elf, args.image)
            return 0
        command = args.qemu[1:] if args.qemu[:1] == ['--'] else args.qemu
        require(bool(command) and 0 < args.timeout <= 3600, 'expected QEMU arguments and bounded timeout')
        return run(command, args.directory, args.timeout)
    except (ValueError, KeyError, IndexError, OSError, subprocess.SubprocessError) as error:
        cli.exit(1, f'diagnostic capture failed: {error}\n')


if __name__ == '__main__':
    sys.exit(main())
