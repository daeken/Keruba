# SPDX-License-Identifier: MIT
"""Replay Ubuntu Base captures with or without paired-entry measurements."""

from dataclasses import dataclass, replace
import json
from pathlib import Path
import re
import runpy

REC = runpy.run_path(str(Path(__file__).with_name('record.py')))
require, sha = REC['require'], REC['sha']


@dataclass(frozen=True)
class Archive:
    name: str
    revisions: dict
    cases: dict
    inputs: dict
    source: str
    payload: str

    def profiles(self):
        for short, arch in REC['ARCHES'].items():
            for cpus in range(1, 5):
                for mode in ('linux', *self.revisions):
                    yield f'{mode}-{short}{cpus}', arch, cpus, mode

    def observation(self, arch, cpus, mode, launch, raw, status, stderr, original, check):
        system = 'linux' if mode == 'linux' else 'keruba'
        pins = self.inputs[arch].copy()
        if mode not in ('linux', 'serial'):
            pins['keruba_sha256'] = pins[f'{mode}_sha256']
        suite = replace(REC['CAPACITY'], name=self.name, cases=self.cases, inputs={arch: pins},
                        payload_sha=self.payload)
        portable = REC['check_launch'](launch, arch, cpus, system, suite=suite)
        require(re.fullmatch('[a-f0-9]{64}', original) and ((original == sha(raw)) == (mode != 'linux')),
                'unexpected serial digest or redaction')
        measured = mode == 'paired'
        details = check(raw, system, arch, cpus, measured)
        body = raw
        if measured:
            # The workload checker has already validated the complete
            # measurement block. Recheck everything else with the original
            # boot, payload, worker return and shutdown rules.
            body = b''.join(line for line in raw.splitlines(keepends=True)
                            if not line.startswith(b'Keruba pair'))
        else:
            require(b'Keruba pair' not in raw, 'unexpected paired trace in control')
        smp = REC['check_boot'](body, stderr, status, arch, cpus, system, suite=suite, init_may_run=True)
        return {'launch': portable, 'qemu_status': status, 'stderr_sha256': sha(stderr),
                'serial_original_sha256': original, 'serial_retained_sha256': sha(raw), 'smp': smp, **details}

    def report(self, boots):
        return {'schema': f'keruba-pthread-{self.name}/1', 'keruba_revisions': self.revisions,
                'inputs': self.inputs, 'source_sha256': self.source, 'linux_release': REC['LINUX'],
                'payload_sha256': self.payload, 'serial_redaction': 'Linux build banner user@host field only',
                'boots': boots}

    def review(self, out, check):
        data = json.loads((out / 'report.json').read_bytes())
        boots = {}
        for key, arch, cpus, mode in self.profiles():
            old = data['boots'][key]
            raw = (out / f'{key}.serial.bin').read_bytes()
            boots[key] = self.observation(arch, cpus, mode, old['launch'], raw, old['qemu_status'], b'',
                                          old['serial_original_sha256'], check)
        expected = {'.gitattributes', 'report.json', *(f'{k}.serial.bin' for k in boots)}
        require({p.name for p in out.iterdir()} == expected, 'unexpected archive contents')
        require(REC['json_text'](data) == REC['json_text'](self.report(boots)), 'report differs from replay')
        return boots
