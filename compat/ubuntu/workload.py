# SPDX-License-Identifier: MIT
"""Run additional console workloads against fresh copies of a retained Server root."""
import json
from pathlib import Path
import runpy
import shlex
import shutil

HERE = Path(__file__).resolve().parent
ABI = runpy.run_path(str(HERE / 'abi_check.py'))
AMD, CHECK, HANDOFF, require, sha = (ABI[key] for key in ('AMD', 'CHECK', 'HANDOFF', 'require', 'sha'))
PROMPT = CHECK['CONSOLE']['PROMPT']


FIRMWARE_TIMER = 'fwupd-refresh.timer'


def timer_option(parser):
    parser.add_argument('--mask-fwupd-timer', action='store_true',
                        help='disable the offline guest firmware refresh timer for this workload')


def timer_request(command):
    # Mask only the network maintenance timer. Keep the unit installed
    # and keep all failed services visible to the usual reviewers.
    pos = command.index('-append') + 1
    option = f'systemd.mask={FIRMWARE_TIMER}'
    require(option not in command[pos].split(), 'duplicate firmware timer option')
    command[pos] += ' ' + option
    return console(["printf 'THREAD-FIXTURE %s %s\\n' "
                    f'"$(systemctl show -p LoadState --value {FIRMWARE_TIMER})" '
                    f'"$(systemctl show -p ActiveState --value {FIRMWARE_TIMER})"'])


def timer_observation(lines):
    require(active_output(lines, 'THREAD-FIXTURE ') == ['masked inactive'],
            'expected one masked and inactive firmware timer')
    return FIRMWARE_TIMER


def console(commands):
    steps = [(PROMPT, command.encode() + b'\n') for command in commands]
    require(all(len(data) < 512 and data.count(b'\n') == 1 for _, data in steps),
            'invalid or oversized console command')
    return steps


def send_text(text, target):
    """Send literal source over the serial console without a guest network."""
    require(bool(text) and text.endswith('\n') and not any(c in text for c in ('\0', '\r', '\t')),
            'expected LF-terminated text without control characters')
    lines = text.split('\n')[:-1]
    commands = []
    for index in range(0, len(lines), 3):
        args = shlex.join(lines[index:index + 3])
        commands.append(f"printf '%s\\n' {args} {'>>' if index else '>'} {shlex.quote(target)}")
    return console(commands)


def active_output(lines, prefix):
    begin = CHECK['one_line'](lines, r'CLOUD-CHECK shared=.+', 'missing or repeated mapping check')
    end = CHECK['one_line'](lines, r'CLOUD-CHECK END', 'missing or repeated end of console')
    output = []
    for index, line in enumerate(lines):
        if line.startswith(prefix):
            require(begin < index < end, 'workload observation outside the active console')
            output.append(line.removeprefix(prefix))
        require('Traceback (most recent call last)' not in line, 'guest traceback')
    return output


def handoffs(vm, drive, *, recorder=None):
    """Start each kernel from pristine, then boot each result under its peer."""
    primary = {}
    for label, system, source in [('linux', 'linux', None), ('keruba', 'keruba', None),
                                  ('linux-to-keruba', 'keruba', 'linux'),
                                  ('keruba-to-linux', 'linux', 'keruba')]:
        prior = primary[source] if source else None
        options = dict(source=vm.out / source / 'root.img', before=prior['after']) if prior else {}
        if recorder is not None:
            options['recorder'] = recorder
        record, lines = vm.boot(label, system, drive(source is not None), **options)
        if source is None:
            primary[system] = record
        yield record, lines, prior


class Server:
    def __init__(self, source, out, kernel, cpus, review, timeout, *, mask_fwupd_timer=False):
        self.mask_fwupd_timer = mask_fwupd_timer
        machine, platform, names, kernels, digest, self.check_disk = ABI['inputs'](source, cpus)
        self.source, self.out = source, out
        self.reference = json.loads((source / 'result.json').read_bytes())
        self.pristine = source / 'pristine.img'
        self.before = digest
        self.platform = platform
        self.cpus, self.timeout, self.review = cpus, timeout, review
        self.x86 = machine['schema'] == AMD['SCHEMA']
        self.qemu = machine['qemu']
        self.names = names
        if not review:
            out.mkdir(parents=True, mode=0o700)
            shutil.copyfile(kernel or source / names['keruba'], out / names['keruba'])
        candidate = out / names['keruba']
        kernels['keruba'] = sha(candidate)
        if kernel:
            require(kernels['keruba'] == sha(kernel), 'candidate changed')
        self.kernels = {'linux': source / names['linux'], 'keruba': candidate}
        self.report = {'arch': platform.machine, 'cpus': cpus, 'qemu_sha256': machine['qemu_sha256'],
                       'disk_sha256': digest, 'kernels': kernels, 'boots': []}

    def boot(self, label, system, extra, *, source=None, before=None, kernel_key=None, recorder=None):
        kernel_key = kernel_key or system
        kernel = self.kernels[kernel_key]
        case = self.out / label
        disk = case / 'root.img'
        original = source or self.pristine
        digest = before or self.before
        require(sha(kernel) == self.report['kernels'][kernel_key], 'changed boot kernel')
        require(sha(Path(self.qemu)) == self.report['qemu_sha256'], 'changed QEMU')
        print(f"Checking {self.platform.machine} {self.cpus} CPU {label}", flush=True)
        if self.x86:
            command = AMD['BOOT']['command']('cloud', self.qemu, kernel, disk, self.cpus)
        else:
            command = CHECK['SYSTEMD_CONSOLE']['command'](self.qemu, kernel, disk, self.cpus, cloud=True)
        standard = CHECK['drive'](True, platform=self.platform)
        prelude = timer_request(command) if self.mask_fwupd_timer else []
        requests = standard[:-2] + prelude + extra + standard[-2:]
        if not self.review:
            options = {'launch': recorder.launch} if recorder else {}
            HANDOFF['boot_case'](case, original, digest, command, self.timeout, requests, **options)
        if recorder:
            command = recorder.replay(case, command)
        record = CHECK['inspect_case'](case, command, digest, system, self.cpus, True, requests,
                                       platform=self.platform, check_disk=self.check_disk)
        require(not disk.samefile(original) and record['after'] != digest, 'expected a private written disk')
        require(sha(kernel) == self.report['kernels'][kernel_key], 'boot kernel changed')
        require(sha(original) == digest, 'source disk changed')
        self.report['boots'].append(record)
        self.requests = requests
        self.serial = (case / 'serial.bin').read_bytes()
        lines = CHECK['serial_lines'](self.serial)
        if self.mask_fwupd_timer:
            record['masked_timer'] = timer_observation(lines)
        return record, lines

    def finish(self, workload, source):
        path = self.out / 'result.json'
        self.report.update(workload=workload, guest_sha256=sha(source))
        if self.review:
            require(json.loads(path.read_bytes()) == self.report, 'changed observations')
        else:
            CHECK['write_json'](path, self.report)
        print(f'PASS {self.platform.machine} Ubuntu {workload} ({path})')
