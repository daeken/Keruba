#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Retain or replay individual native pthread baselines."""
import argparse
from collections.abc import Mapping
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
import runpy
import subprocess
from types import MappingProxyType

HERE = Path(__file__).resolve().parent
BASE = runpy.run_path(str(HERE / 'base.py'))
RESULT = HERE.parent / 'results/threads-20261231'
LINUX = '6.12.121'
ARCHES = {'a': 'aarch64', 'x': 'x86_64'}
CPUS = (1, 4)
SYSTEMS = ('linux', 'keruba')
STAMP = rb'\[\s*[0-9]+\.[0-9]+\] '
BANNER = re.compile(rb'(?m)^(' + STAMP + rb'Linux version 6\.12\.121 \()([^()\r\n]+)(\))')
REDACTION = b'build identity redacted'


@dataclass(frozen=True)
class Suite:
    name: str
    result: Path
    revision: str
    cases: Mapping[str, str]
    inputs: Mapping[str, Mapping[str, str]]
    payload_sha: str
    capture_prefix: str
    capture_candidate: str
    disk: str
    binary: str
    kernel: str
    linux_x86: str | None = None
    init_may_run: bool = False

    def capture_name(self, key):
        system, profile = key.split('-', 1)
        if system == 'keruba':
            system = self.capture_candidate
        return f'{self.capture_prefix}-{system}-{profile}'


def case_map(*names):
    return MappingProxyType({f'{number:02d}': name for number, name in enumerate(names, 1)})


def input_map(inputs):
    return MappingProxyType({arch: MappingProxyType(pins.copy()) for arch, pins in inputs.items()})


INPUTS = input_map({
    'aarch64': {
        'machine': 'virt-10.0', 'accel': 'tcg', 'qemu_version': '11.1.4',
        'qemu_executable_sha256': 'bc1a2abefbf006430f8aac798aaaf66e64e1c4888e8778ccbcd817267a736522',
        'disk_sha256': '344f3562c55cc89aee202a2a083c79632ad6cdee17b053fd6d932ac71b5be08d',
        'pthread_sha256': '5b9974a21f85e4632486a8eb70eac5c751077115817e5b90ade8b3b2cc962fb1',
        'linux_sha256': '3f7de53d70a08dd6c0e82df9662562bb6165f6d6edb6612dbdbdba9f1ac48096',
        'keruba_sha256': '65fb20f4b06e24025afadfa5c55a01291ed073d85df5f827145d7cc83c79adca',
    },
    'x86_64': {
        'machine': 'pc-q35-9.2', 'accel': 'kvm', 'qemu_version': '9.2.1',
        'qemu_launcher_sha256': '88fb2f499f4851e7eb66fbac5f9e9e337202c3d108b482cae010c8d895f66b59',
        'disk_sha256': '177beff426cbf7676c6f9cc12ca336b94860c9b4812e8f9e1ae856f8cc418bef',
        'pthread_sha256': '1d26fda6fb721099c7c8e147284207b036d7a2e9b49e773f8406cf94a1b744a6',
        'linux_sha256': '8a666e952fbc3f0a646c3c080f4fa04efff23da1200c13f06b1ae4d8f398d32b',
        'keruba_sha256': '8bcbc799b7bf50c1555012900cda395f242380c26ce5cfebbc4e8070d7b04c58',
    },
})
CASES = case_map(
    'identity-tls', 'shared-fd', 'mutex', 'condition-wake', 'condition-timeout',
    'thread-signal', 'thread-exit', 'join-wake', 'repeat', 'worker-exec',
    'worker-exit-group', 'leader-exit', 'worker-fork',
)
NATIVE = Suite(
    name='native', result=RESULT, revision='cdfbd2d9c77478bf18b0474707b5db64d7fb0799',
    cases=CASES, inputs=INPUTS, payload_sha='3380f2f27f1d58e4b62c91505f5034dfab459f7b8b97b509bc42daf121ba64b2',
    capture_prefix='v2', capture_candidate='keruba', disk='base-v2-{deb}/root.img',
    binary='pthread-{deb}', kernel='boot0-server-{short}.kernel',
)
EXIT = Suite(
    name='exit', result=HERE.parent / 'results/thread-exit-20261231',
    revision='308d00b872aea5d88458a3298487112fabf6dfed',
    cases=case_map('cancel-read', 'cancel-condition', 'robust-recover', 'robust-unrecovered',
                   'robust-multiple', 'robust-blocked-waiter', 'robust-list', 'robust-owner-exit',
                   'robust-owner-exec'),
    inputs=input_map({
        'aarch64': {
            **INPUTS['aarch64'],
            'disk_sha256': '0c1377a8f2f2da9655eb8f999ad080c3069f33eb751ce930be4b85afa25f7c8f',
            'pthread_sha256': 'f23461913c47b9d499342867fdb572cbfb1a09dcc191691ba3bc53ff8ba66c2f',
            'keruba_sha256': '8d47e3480ae74ff9f60dce99157f33ecd45750c319e4c6a5866cada3ae7fb927',
        },
        'x86_64': {
            **INPUTS['x86_64'],
            'disk_sha256': 'b17c25f6e9497f8b1d2f462c1d87e1737e3bc5ef1e45acfb82cda0e9dc236991',
            'pthread_sha256': 'd84b99784962ff050b948b02c40cdaf001f7fbfb285f6746a70859db5a8aed14',
            'keruba_sha256': '96091580235e305516d876eeeff9353c4e661a11ad0f2140f1b74dab742d3600',
        },
    }),
    payload_sha='0d4a7c3a6be59f7437ea28f3d2b096979cec0e46e4124b0ce461adef1417a0a5',
    capture_prefix='ex0', capture_candidate='t4', disk='exit-agent/{deb}/root.img',
    binary='exit-agent/pthread-{deb}', kernel='t4-server-{short}.kernel', linux_x86='ex0-x86-linux.bzImage',
)
SYNC = Suite(
    name='sync', result=HERE.parent / 'results/thread-sync-20261231',
    revision='71023b057cf730b95dbeae0ecce7cdd1765669e9',
    cases=case_map('once-contention', 'barrier-generations', 'rwlock-transfer', 'semaphore-timed',
                   'condition-broadcast', 'sigwait-directed', 'process-shared'),
    inputs=input_map({
        'aarch64': {
            **INPUTS['aarch64'],
            'disk_sha256': '423e819f3a7c3d7292e7b74fb31086cfe820fbf76cb062413e7bcd5ebd334c14',
            'pthread_sha256': '9e3a81aec6c5d1c4792a15eed3f94415b734e72fc86addf3c3229dbf601e7155',
            'keruba_sha256': 'd8cc963f99fa36dd9ee73f89ca3b530c2086a528fb49b3aca708be510ca5cf5e',
        },
        'x86_64': {
            **INPUTS['x86_64'],
            'disk_sha256': 'e55b72222a7e83b2edcf02907d39caa976e058fd4420af4b231dc3abe1cf601f',
            'pthread_sha256': 'f92e8489f992026cb966e6ad791429e36f118230f2c5b210959201af1f624906',
            'keruba_sha256': '13c6305f07d26c1966e20d7400a71453452c820661489b1b542bbfcdf16252a1',
        },
    }),
    payload_sha='53219556f29f45ebb352c31b97a26aea3772dabaed789a60fa29c4b6e7bf12e1',
    capture_prefix='sync0', capture_candidate='gate3', disk='thread-sync-dev/fixtures/{deb}/root.img',
    binary='thread-sync-dev/fixtures/pthread-{deb}', kernel='gate3-server-{short}.kernel',
    linux_x86='ex0-x86-linux.bzImage',
)
PROCESS = Suite(
    name='process', result=HERE.parent / 'results/thread-process-20261231',
    revision=SYNC.revision,
    cases=case_map('fork-sibling-wait', 'exec-signal-state', 'signal-shared-pending',
                   'futex-eintr', 'proc-thread-slots'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'disk_sha256': '919c1a607a0e7b3fdff9cc4adaba9e75037e56b97ed097e5864a4aa64607c1aa',
            'pthread_sha256': 'cd545ec861cd75675644c9fe17d7804d035802fd7b3f5aa854b04f2c3ad65357',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': '80ca901ddcef901cda676d69969cea4335b6655bfbacc555294ec6ee4912de0a',
            'pthread_sha256': 'ec1261ed9c43ec6795cdada5f46c28960f56cdb7510cc31f1b0095270aae8bd7',
        },
    }),
    payload_sha='a9c598aad57a72f55ad39aac0b46ad0c002a7cd1331d9fa9fd025f2a3efaab4e',
    capture_prefix='proc0', capture_candidate='gate3', disk='thread-process-dev/fixtures/{deb}/root.img',
    binary='thread-process-dev/fixtures/pthread-{deb}', kernel=SYNC.kernel, linux_x86=SYNC.linux_x86,
)
REQUEUE = Suite(
    name='requeue', result=HERE.parent / 'results/thread-requeue-20261231',
    revision='2d9c8b9efe36d51dc8498b81f2b2fef60c4dfe19',
    cases=case_map('requeue-arguments', 'private-counts', 'timed-bitset',
                   'shared-aliases', 'shared-memfd'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'disk_sha256': 'be029e6cfb6906c782e80744608e9779d62f34b8d13ed576f190122b68725735',
            'pthread_sha256': 'eb64fec366dd134a92b6b2343c037f445f74bb5ddcaa65101380772958df2d51',
            'keruba_sha256': '14243daf94eef492a27afc4029209387bbc137720b97b317419dbbee7387a6e6',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': '8a5cb00b0d141971533ce9e1c762536c804c3015159b8b0f4bcfeff48b703616',
            'pthread_sha256': '9395d19cba74623f7038d5c96d53ad44b2ca5d7f5e5697eee1303a8283ad5076',
            'keruba_sha256': '39cce66d12fb687b7268c6de291e618f4df81281c371b35f768608320e3baca7',
        },
    }),
    payload_sha='42c3c9d1777d76f80e4e8579e91f3a95ceec640571ad1ef6ef4136a531f6c143',
    capture_prefix='rq5', capture_candidate='mem0', disk='requeue-five-dev/fixtures/{deb}/root.img',
    binary='requeue-five-dev/fixtures/pthread-{deb}', kernel='mem0-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
PROCFS = Suite(
    name='procfs', result=HERE.parent / 'results/thread-proc-20261231',
    revision='db45c7e924baae07bb48e01eccbb606a95460023',
    cases=case_map('proc-identity', 'proc-task-list', 'proc-comm',
                   'proc-detach', 'proc-descriptor'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'disk_sha256': 'b6fb32948c89a96334838547fae6f69cef026e0c5101196d6b52f885b2115e71',
            'pthread_sha256': 'b0566ebc0ae407f30f5c9d16335a4d067ddea71be8a2532374b44c5a95d750fd',
            'keruba_sha256': '17320aba723338f4b31835cbc602bf5dd7ef936dd88a6ef2d22ae75139a2b6d6',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': '6901af3757fb303a2da992a5931c4226d248f1fa2960a092c85fbbfa3b6cbb1a',
            'pthread_sha256': '555be7d0a31470a543de1218182705c0e8a9036a9ca0dcfae9bd524069a1e3c1',
            'keruba_sha256': 'abf434f154f02968dbfa15b8f390442ba5c35f75d86714a76b74fef31e3576ae',
        },
    }),
    payload_sha='627000a82d9c432c27ab6c7697c20407641bae846f5f90dc1fa8954105859ffc',
    capture_prefix='view4', capture_candidate='pview4', disk='thread-proc-dev/fixtures/{deb}/root.img',
    binary='thread-proc-dev/fixtures/pthread-{deb}', kernel='pview4-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
IOPRIO = Suite(
    name='ioprio', result=HERE.parent / 'results/thread-ioprio-20261231',
    revision='596c58ccd0cafc3eb06c82b3afce049dea91d16d',
    cases=case_map('ioprio-self', 'ioprio-threads', 'ioprio-group', 'ioprio-fork-exec'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'disk_sha256': 'c2bca81e5d0015cbcab98a878478f2834a368f29c4fe56cdcef062937151490d',
            'pthread_sha256': 'b3ada41961b2cf6fcf7aed9dd439bec05cbd5217ccee4a61baf1e4f87e6973c6',
            'keruba_sha256': '92d2d861563691cab2d0bb0cd790042125f6102f72f4942b76eb7db84bb596fe',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': 'fcbef9b00379b75f6c223d1df8b6231fa34c7967c6a267eb4b751489880f2e4a',
            'pthread_sha256': 'cdca6bfb57daf502af56de13c26dc508ab34f08cb0e7ebedb663acf66e1b69f5',
            'keruba_sha256': '7441f4198da8ee607f73005e3a7aa951d54eacd0934cfae47965ed4766e236b5',
        },
    }),
    payload_sha='8a1062a337530c4338faa47396f123d38c24b3d624804c20d06f1e12eb2bd53c',
    capture_prefix='iopr0', capture_candidate='iop0', disk='ioprio0/{deb}/root.img',
    binary='ioprio0/pthread-{deb}', kernel='iop0-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
CPU = Suite(
    name='cpu', result=HERE.parent / 'results/thread-cpu-20261231',
    revision='f0e96a6ec82fbdf5bc59aeddfe8fdc3ade7006f4',
    cases=case_map('clock-self', 'clock-preemption', 'clock-sibling', 'clock-child', 'clock-modes'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'disk_sha256': 'c7f2f00e1dc02b03a7a872985b9ae4cf23a9932340b64b31169ae0025aef92a5',
            'pthread_sha256': '91070d0daf7713c0341c5a684bcae75706abf9a16da4942b2785196dfbf96cbc',
            'keruba_sha256': '5dc7a4ac5b81a35007bf132cbd6659716f2b81f90a42f6a286715f128a6ed6ee',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': '205692407bbc0a02e8a1b4b23a44a426eea1e3f4a56e7286deba371d504c9d72',
            'pthread_sha256': 'b3c309faf795149fa829253871220fc1793bc46e559e3ff7e0ad55e43cb522d1',
            'keruba_sha256': '54ea4fab8114c762ef82b6bf8ec3515c8f1e610835233f6cd0136b25bd7bfb1e',
        },
    }),
    payload_sha='19102c0669c109e0eead74ad5d4a96810d4ee1468838dcb65b18fed96843b5a9',
    capture_prefix='cpu0', capture_candidate='current', disk='cpu0/{deb}/root.img',
    binary='cpu0/pthread-{deb}', kernel='cpu1-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
AFFINITY = Suite(
    name='affinity', result=HERE.parent / 'results/thread-affinity-20270101',
    revision='5e3a5b3a6b9539970876553de9c4530c0492e496',
    cases=case_map('affinity-self', 'affinity-create', 'affinity-cond',
                   'affinity-busy', 'affinity-signal', 'affinity-exec'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'disk_sha256': '52a2acbbba84144f0bd3c12ebedf69561b7ee2f2498df68e54631c1394838582',
            'pthread_sha256': 'fb6cab66a4a6b5c0e0c7a4ac2fa60bba2abf1bb2fcf3816f9f59fb1bfb5fdde1',
            'keruba_sha256': '2593bd33f772696ffe68ee986e321b257c013064808c8583ace50e465abbec0c',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': '0fac508fff28bdae96e84f59f2df04692eda05a1b9519d3cb2ff44067533e27a',
            'pthread_sha256': 'e1d0af42830e9b6169249c2119d5394169a3e794f3e84ecea4245c2fbc4bc090',
            'keruba_sha256': '74ad2c7ee0679301c6e022129b7e0fcf1cd4c2dacee8406ad0a508a5e994701b',
        },
    }),
    payload_sha='a56d522553a93bf29e679fc8784941cab3d9cbaa76841ed291753681fb93b6c3',
    capture_prefix='aff1', capture_candidate='schedPin', disk='aff0/{deb}/root.img',
    binary='aff0/pthread-{deb}', kernel='schedPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
LIMITS = Suite(
    name='limits', result=HERE.parent / 'results/thread-limits-20270101',
    revision='7ca4d76dadac9734c6ab06ac782bd5e96954d7f8',
    cases=case_map('limits-self', 'limits-siblings', 'limits-fork',
                   'limits-exec', 'limits-leader', 'limits-wait'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'disk_sha256': '49f7a9980355afcbe299e98faeffc2c404521e1bb6a58f07250c1baf94743db5',
            'pthread_sha256': '0e8855a3581b9f439b3cdc4e43e5b9cfcad5c3c5bed0f2068d2322d935f8214a',
            'keruba_sha256': 'b9884f74e0ba1c20f108ba1787db4ef7855d4968260db606cf778d7592905b1b',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': 'b4df420ee9871b97f04ad17e89f133cfb0d8c3a1616c50ba6f110f727991db23',
            'pthread_sha256': '852e517c8b45f9abc090bef0d85a7973293f711455510be9262df7182414a333',
            'keruba_sha256': '7053aa1e95f1a75e7e98679e80adf6695b8fb038b7bd9521708d7eec3af98886',
        },
    }),
    payload_sha='7a0921b2d88832ffd866ec775ddf325ea5a58d9d06f46ac1244cc8ff1078d14c',
    capture_prefix='li1', capture_candidate='nflPin', disk='lim0/{deb}/root.img',
    binary='lim0/pthread-{deb}', kernel='nflPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
RELEASE = Suite(
    name='release', result=HERE.parent / 'results/thread-release-20270101',
    revision='da5086cb52a80a57798cf4b4ddc0edc0e4522ca4',
    cases=case_map('leader-exit-pipe', 'worker-cloexec-pipe', 'worker-exit-group-pipe',
                   'worker-split-pipe'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'disk_sha256': 'b047d82657fcc4fc2ba3ea194a17853a8c98f1fda3bb14802f0b912b3b6eda91',
            'pthread_sha256': 'c51bdde65a3c4a8c9d7f555378a13f100a5ba7a87df7370abc256f271acdc254',
            'keruba_sha256': '215e02ca33f40fb8e9e74d9b0096edaf657098127c526fee12dd410ad48c928f',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': '609d822259fa0d3fb2edc0e9581800cc290d2bdfbe44b7d4cb7d7cc2b9b51168',
            'pthread_sha256': '04f91901522bb378381a083440fda4e4eb921d5523c0166289fb0b671c673b3d',
            'keruba_sha256': '9a816ced55d738f15c2491917bc7f9dd1f0a99452ba4824a6d03cd1c4848ca9f',
        },
    }),
    payload_sha='25ee3a15b6bd4b6506a5dd7895993c51a68e7185392aa813566f8a9964959b0c',
    capture_prefix='release0', capture_candidate='current', disk='release0/{deb}/root.img',
    binary='release0/pthread-{deb}', kernel='splitPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
FILES = Suite(
    name='files', result=HERE.parent / 'results/thread-files-20270101',
    revision='0fc340791928e34f7ef04017bbf2ca2f177bcff6',
    cases=case_map('files-zero', 'files-offset', 'files-pthread', 'files-fork', 'files-eof', 'files-clone'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'disk_sha256': 'e4119be86953d92abc4d96f99ea1063d7ee3f9f7b591f95a77d571a6b7c383fb',
            'pthread_sha256': '19cf9a7556c5a3d8ff20bf3728516d1bb002cbd261fad1b3524b5cf1aaac1e38',
            'keruba_sha256': 'f0e02241b6b3d29d05eb84e95a70cab4c9894349b23259ed7aba7c8843361bac',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': 'eff75be21215ada13538d4049092018288bb3a1157841f85fe7c5c516c398db1',
            'pthread_sha256': 'f7ed6516545a528d67ee87e4911b2074cf394af4fa7c49119c6bd3215fb2a666',
            'keruba_sha256': 'e867b93b4ad710bd5a1848fbd6eddc7f07088e7e51a6bb1afb16e660ce163ab1',
        },
    }),
    payload_sha='09b1f64dc96a97d005b6b7bb6fb6f8f2c87d1ee474235ea358f09c699dcd2a60',
    capture_prefix='files1', capture_candidate='keruba', disk='files1/{deb}/root.img',
    binary='files1/pthread-{deb}', kernel='filesPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
TID = Suite(
    name='tid', result=HERE.parent / 'results/thread-tid-20270101',
    revision='e740d5baa52eb04c7ddf8010f44be5d0ea05cccc',
    cases=case_map('tid-fork', 'tid-exec', 'tid-clone', 'tid-set', 'tid-readonly'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'disk_sha256': '6803d4bd4bb2e24f25630444a7c31022d9c7403ab561102d128669fbf9c65899',
            'pthread_sha256': '415a4848c98f47a3ef541b45042dc2c2d5f8381ff998e3350249937d3304647e',
            'keruba_sha256': 'b9f013e44ab7253b0a2c131c31868a88d4afb5b617e7a5594562140e0f5c121b',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': '2f9b13fb50b87613f601029f3b5c7b7c65a7a97a219d1a702eca4818d7f22005',
            'pthread_sha256': '348b6ca7c7f00eadfe7eb566c7e88600d89e06d9a78c9ac91ad23e0f6b828f30',
            'keruba_sha256': 'd5d47c21469c6fea18fdec39a3d48397bd4c0ce00973545bae017a64f87def03',
        },
    }),
    payload_sha='5a3465069e3c7606d4a2d5a25f4332d5a95546a821e943373673a8a76a59cf3f',
    capture_prefix='tid1', capture_candidate='keruba', disk='tid1/{deb}/root.img',
    binary='tid1/pthread-{deb}', kernel='tidPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
VM = Suite(
    name='vm', result=HERE.parent / 'results/thread-vm-20270101',
    revision='5858c7a2545a01a5eb9932ec45e2711ca4bb6462',
    cases=case_map('vm-identity', 'vm-files', 'vm-clear-tid', 'vm-private-futex',
                   'vm-exec', 'vm-altstack'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'qemu_executable_sha256': '69fbb908c063d8bf20f3f1ccaeca33f1f47c822630e8dba255873625382e9e37',
            'disk_sha256': 'da9ccd92bbb824e2e2a34b3977a611f7f4489ce26411e8b88922dcf9c8bc00d4',
            'pthread_sha256': '3e9735b2666a3842a95e88299eb1749d12f5edcd0d1806dd613e80a715e08c9e',
            'keruba_sha256': '2a2805996f9b27b198a6e4779dde91465799294b090986b689141ae7e4982628',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': '1b3dbe8862cf4106306900de185545bda26f44107946721f880727a902d289f6',
            'pthread_sha256': 'ec1a5ed52a81631bee9bbf64d18f23a0eaf55ec20642f9ba2eb10bd2f3284feb',
            'keruba_sha256': '5fcb0a84e7d59261f65b9b14ce42002b440fd21e1e38e53199f11a5e06773628',
        },
    }),
    payload_sha='97b232bef3d94e38e9e17b6bd46fc4163dc37339f691a46beeb7b73240aea17f',
    capture_prefix='vm2', capture_candidate='keruba', disk='vm2/{deb}/root.img',
    binary='vm2/pthread-{deb}', kernel='vmPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
ROBUST = Suite(
    name='robust', result=HERE.parent / 'results/thread-robust-20270101',
    revision='e02517254fb9c3016187d38ab5b93516000ffc58',
    cases=case_map('robust-positive', 'robust-negative', 'robust-owner-filter',
                   'robust-pending', 'robust-limit', 'robust-exec'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'qemu_executable_sha256': '69fbb908c063d8bf20f3f1ccaeca33f1f47c822630e8dba255873625382e9e37',
            'disk_sha256': 'ff80b02cbebaeb1cf02dc86cb7cecb2479dab0fd22805bc136809fa52aaaa83c',
            'pthread_sha256': 'f8b1ecc71a664d716ff9219386aaf4142e1ee4fc1850703414b3cda5fb854edf',
            'keruba_sha256': '81861cb457192ed2795b9d2253bb02e7009726b5a4052ccd9e2aae433383c4a7',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': 'c6ac520bdfd4820f4fbfdb2802ac117936a54deb9dce4289938c9a379e68f26e',
            'pthread_sha256': 'a3abae21730f60ed1cc79ab8300a33bebc2f03285fcba5183ed293ef56d7ba95',
            'keruba_sha256': '8a5909c2945615f3a71ad59a3a36d38a837e54738c5a2f77402f2e2e4cabe5d3',
        },
    }),
    payload_sha='f13275f7dbb301920b0133536741c9ccbeb33df9392c57b32394721670a2104c',
    capture_prefix='rob1', capture_candidate='keruba', disk='rob1/{deb}/root.img',
    binary='rob1/pthread-{deb}', kernel='splitPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
WAKE = Suite(
    name='wake', result=HERE.parent / 'results/thread-wake-20270101',
    revision='91cf06803725716a61e2082a81124627c53f808b',
    cases=case_map('private-wake-protected', 'private-wait-protected', 'shared-wake-protected',
                   'private-requeue-protected', 'private-bitset-protected', 'private-wake-restored'),
    inputs=input_map({
        'aarch64': {
            **SYNC.inputs['aarch64'],
            'qemu_executable_sha256': '69fbb908c063d8bf20f3f1ccaeca33f1f47c822630e8dba255873625382e9e37',
            'disk_sha256': '619d121e1c08037fd12c6869326f9f9b76243c2e8d2b4277d03a0421f0d5a83e',
            'pthread_sha256': 'ba6b92948647f47ae027fba4ea926bff32789826089c2eb4fbcce7acea8ff905',
            'keruba_sha256': 'aaa26f58f8391c7b45f4e0f9ed910058a71324c9ab2c2efe2ceeac8a4bd02f22',
        },
        'x86_64': {
            **SYNC.inputs['x86_64'],
            'disk_sha256': '6476d90502e37efc56f04124089f62e486be9068f3ef9ee991037a3133cde9b7',
            'pthread_sha256': '8eee9709d574d238e6ed0553834909bd161c0cfce1139545bc2bd9910638e603',
            'keruba_sha256': '3f2f127607673311508a8fae20cce68ba08976985937db5617d3c32b63c388b1',
        },
    }),
    payload_sha='7303a5b4f25c160298b1bb27e1811e237aa13627c822e247823c9f73be64b96b',
    capture_prefix='wkp1', capture_candidate='keruba', disk='wkp1/{deb}/root.img',
    binary='wkp1/pthread-{deb}', kernel='wakePin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
FAILED = Suite(
    name='failed', result=HERE.parent / 'results/thread-failed-20270101',
    revision='51754dc60e8e36f0e542c4be591cbb2b1af41aff',
    cases=case_map('worker-missing-exec', 'leader-missing-exec', 'malformed-exec', 'failed-exec-pipe',
                   'failed-then-successful-exec'),
    inputs=input_map({
        'aarch64': {
            **WAKE.inputs['aarch64'],
            'disk_sha256': 'accef83ecd21514c847e719f2274eb16c16a263cdfad8bcbc931187bdc17968a',
            'pthread_sha256': '8dd3b24f69bcd374e22944236fac089b4f4d0360d4a793afce1b47320ec85da6',
            'keruba_sha256': '9d9fd2ce9fa76521b6c2ddd87373d5ca9be711056dada4631cfdfb93c04a7d70',
        },
        'x86_64': {
            **WAKE.inputs['x86_64'],
            'disk_sha256': '639c6e77d51905ec60794bbfa89bb652b06fc9a50a07edf9b149022be10eca69',
            'pthread_sha256': 'ced65dca67e5a320aa0a9a21e3013cd2c44fc40fa89ca79dc332f74c239d3dce',
            'keruba_sha256': '670e3acc54fbdf0d150738c16e473dcedd165ab60e1841f57c5227a3c2f81e2f',
        },
    }),
    payload_sha='44959c935330cd24c431d5d8699e909e2b13798ad54244abb52aa40e16ad7e18',
    capture_prefix='execf1', capture_candidate='keruba', disk='execf1/{deb}/root.img',
    binary='execf1/pthread-{deb}', kernel='walkPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
INTERRUPT = Suite(
    name='interrupt', result=HERE.parent / 'results/thread-interrupt-20270101',
    revision='6760b70d9b2a201943d061f6450fa99e6fe91e63',
    cases=case_map('wait-interrupt', 'wait-recheck', 'wait-restart', 'bitset-restart',
                   'relative-interrupt', 'monotonic-interrupt', 'realtime-interrupt'),
    inputs=input_map({
        'aarch64': {
            **WAKE.inputs['aarch64'],
            'disk_sha256': 'f7b8d16a54b06f9c6934771fa3908155b710db24e7a8689ca39336cd687e0250',
            'pthread_sha256': 'b942486e14dbd7b5760e9696116dce219774abd91cac8802a432e8afe2699954',
            'keruba_sha256': 'f7192a6d987baa4c5eb1d611cc9eb05007b96c2da54f5a4fd37b602ce3317d9f',
        },
        'x86_64': {
            **WAKE.inputs['x86_64'],
            'disk_sha256': 'bec93c2a09780436498ae0e0a224ff18fd5468bb05b3b3f379d15ecdf358e93c',
            'pthread_sha256': 'b10d0b823180c879dbdf677f43a8496e2e391e6bd20289c57b0f4b29d28629d8',
            'keruba_sha256': '51dc8dc02cfa5c2e2262699ed42a2ac2f070fda2a890f3d3a0a21acaa1a22ab8',
        },
    }),
    payload_sha='eb8f8b3084028daa2fff208432b11bd7c08517fed160b58e7b2e93b83c8da92c',
    capture_prefix='irq1', capture_candidate='keruba', disk='irq1/{deb}/root.img',
    binary='irq1/pthread-{deb}', kernel='intrPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
ARGUMENTS = Suite(
    name='arguments', result=HERE.parent / 'results/thread-arguments-20270101',
    revision='9facf89725547312e1493fd75392fc7574bd6089',
    cases=case_map('mismatched-words', 'malformed-timeouts', 'inaccessible-timeout',
                   'mask-and-alignment', 'timeouts-expire', 'wake-ignores-timeout'),
    inputs=input_map({
        'aarch64': {
            **INTERRUPT.inputs['aarch64'],
            'disk_sha256': 'f71c5a9c72db6141f0dd21cef57283f3fc839ecfb9fd4643a2e26417c25f95dc',
            'pthread_sha256': 'ed76f0d0f5a2a6a6e29da6f13a9ddf7a940ff21cc014732c1308504fe5fcb8f3',
            'keruba_sha256': 'e9ba3b879a8be6f9eab2bc8fb6eb03528f99eae96372d0c5cf2cd19beedbc654',
        },
        'x86_64': {
            **INTERRUPT.inputs['x86_64'],
            'disk_sha256': 'b872c807bfad23241e4806685e1d53755e4f4424ccfe471d912a726eb36f1f94',
            'pthread_sha256': '732165bd72f964e5e75f3f425cea9d0b9eb8fe0d3230a25f3bf96a797c2af70a',
            'keruba_sha256': '93ef9803c148a85dcba587f8362a95439407601fb30ee18ab235f1ff17ebc65a',
        },
    }),
    payload_sha='624ff3d98206e203ec4b25bd7f1f1cc647f7dbbe704c6ffaa48ca9b8a49cffba',
    capture_prefix='arg1', capture_candidate='keruba', disk='arg1/{deb}/root.img',
    binary='arg1/pthread-{deb}', kernel='argPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86,
)
FDSHARE = Suite(
    name='fdshare', result=HERE.parent / 'results/thread-fdshare-20270101',
    revision='761deca296a148d2368499f97b9f030b97f9c5b9',
    cases=case_map('fdshare-table', 'fdshare-limits', 'fdshare-unshare',
                   'fdshare-exec', 'fdshare-exec-failure', 'fdshare-lifetime'),
    inputs=input_map({
        'aarch64': {
            **ARGUMENTS.inputs['aarch64'],
            'disk_sha256': 'd022a6f06bed85a905a957c650ac3e7caf63ace1c032e310c1a9cc310269f2fb',
            'pthread_sha256': '2bd829c9addea6d2db18488ebe498b7b6397984b2841014081c8d2e874e5d7f1',
            'keruba_sha256': 'b73c6bc02054804e63ef1e03e035cad9e01b1a8a5a5481f40b00e030407eb76f',
        },
        'x86_64': {
            **ARGUMENTS.inputs['x86_64'],
            'disk_sha256': '1ddb049b1f5e7e3104e089ded9c31441ca6f7e9d1f380c25e625f8ddd136cc8a',
            'pthread_sha256': '1715b2d5107fde7268350977aab928deb46236a178ff529aea17f100adccd0e9',
            'keruba_sha256': '854f2b9097d4b89ffbfd8991bdff4626155ec8c26f976e873e74c80b800fc176',
        },
    }),
    payload_sha='1681a953c7466b8a20a9b7db011e1d9acd55f2b6839e75d1658334322c5da0cb',
    capture_prefix='fg1', capture_candidate='keruba', disk='fg1/{deb}/root.img',
    binary='fg1/pthread-{deb}', kernel='fgPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

LOCKS = Suite(
    name='locks', result=HERE.parent / 'results/thread-locks-20270101',
    revision='761deca296a148d2368499f97b9f030b97f9c5b9',
    cases=case_map('locks-shared', 'locks-exit', 'locks-close',
                   'locks-unshare', 'locks-pthread', 'locks-ranges'),
    inputs=input_map({
        'aarch64': {
            **ARGUMENTS.inputs['aarch64'],
            'disk_sha256': '1eb4af565a480c7281d199e11fc214c7101fc232bc21391b9bdfe8604cb46555',
            'pthread_sha256': '79a7963317503f12781a39a03eea8dad703d704359a8b388e7a37f38f3f90c90',
            'keruba_sha256': 'b73c6bc02054804e63ef1e03e035cad9e01b1a8a5a5481f40b00e030407eb76f',
        },
        'x86_64': {
            **ARGUMENTS.inputs['x86_64'],
            'disk_sha256': 'c4d79ccc114134821c9be04a0b53c84b1b30ce2adffb68fcad74d5567b37fa3d',
            'pthread_sha256': '64edbf1f83955fc622b9e4cf320e2d69162104f6cf600d78c6c068ec413d549b',
            'keruba_sha256': '854f2b9097d4b89ffbfd8991bdff4626155ec8c26f976e873e74c80b800fc176',
        },
    }),
    payload_sha='e6b895752bffee140e38bf02d89ab503f3bf4b3a00b4a79f4eead64887261741',
    capture_prefix='fl3', capture_candidate='keruba', disk='fl3/{deb}/root.img',
    binary='fl3/pthread-{deb}', kernel='fgPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

CLONE3 = Suite(
    name='clone3', result=HERE.parent / 'results/thread-clone3-20270101',
    revision='e106a854282b0e958846475707193fb56320ed6c',
    cases=case_map('clone3-fork', 'clone3-pidfd', 'clone3-files', 'clone3-pthread',
                   'clone3-spawn', 'clone3-spawn-error', 'clone3-signals', 'clone3-tid'),
    inputs=input_map({
        'aarch64': {
            **LOCKS.inputs['aarch64'],
            'disk_sha256': 'fcfcc7ac6fb4c731a17d4df7d4bde7b722e4aab787e550842a0de1f03ed481d4',
            'pthread_sha256': '799f08f9a058b601c17b770fb207c3e8ba5eaaf31320410d2b4d7a5e0af67068',
            'keruba_sha256': '4d027f4475070a79c2fcac2391f69b451bd23bf7f5addb51f8244de40ace0322',
        },
        'x86_64': {
            **LOCKS.inputs['x86_64'],
            'disk_sha256': 'a349eb7dd85427900d4d10d8bb950f0cdcdddd79c8ba83cc74e8b8fbe0bdae5b',
            'pthread_sha256': '72aa2d228388c45db850eea65fdbcf75da684852202196b8b61a2dc388ee2233',
            'keruba_sha256': 'ae02b698d4bdf6a439afcb8ca5eb429e3c01fe66579e8a090eb143284058b1ba',
        },
    }),
    payload_sha='7dd8750aad2be0901cf133866f7f486ebd1d2b31f7e005970d2848406e0032b1',
    capture_prefix='c3t2', capture_candidate='keruba', disk='c3t2/{deb}/root.img',
    binary='c3t2/pthread-{deb}', kernel='childPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

ATFORK = Suite(
    name='atfork', result=HERE.parent / 'results/thread-atfork-20270101',
    revision='e106a854282b0e958846475707193fb56320ed6c',
    cases=case_map('atfork-order', 'atfork-mutex', 'atfork-snapshot',
                   'atfork-worker-exec', 'atfork-signals'),
    inputs=input_map({
        'aarch64': {
            **CLONE3.inputs['aarch64'],
            'disk_sha256': '53b0087cdd137007c7dd3bcb5ae08420dd8083ef25e1d4ec6f3eca52c129b388',
            'pthread_sha256': 'd967b69bc9238daf36c609b8b5862ba43df4fbb518ddd3848ade1d9c8380b34c',
            'keruba_sha256': '4d027f4475070a79c2fcac2391f69b451bd23bf7f5addb51f8244de40ace0322',
        },
        'x86_64': {
            **CLONE3.inputs['x86_64'],
            'disk_sha256': '6f43dcbedb2bb40328f567e9ce5ff47f879e556255522f008fba8a9da0d6e3ab',
            'pthread_sha256': '9af2be21acc365274b177c8052a60f975246e57ad464fe47b15d77e0c747f2ea',
            'keruba_sha256': 'ae02b698d4bdf6a439afcb8ca5eb429e3c01fe66579e8a090eb143284058b1ba',
        },
    }),
    payload_sha='1035de91f87e93bdd5ff9f9f12ca2ba7fab58628b8eadbf30e3f0e1311e6c8e0',
    capture_prefix='af2', capture_candidate='keruba', disk='af2/{deb}/root.img',
    binary='af2/pthread-{deb}', kernel='childPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

CAPACITY = Suite(
    name='capacity', result=HERE.parent / 'results/thread-capacity-20270101',
    revision='e849168f56ea87ebb4df5b3f03563fc35910c818',
    cases=case_map('fork-capacity-outputs', 'fork-capacity-pipe', 'fork-capacity-lock', 'fork-capacity-pthread'),
    inputs=input_map({
        'aarch64': {
            **ATFORK.inputs['aarch64'],
            'disk_sha256': 'fe15f0b7d427e64b863104f84aafc37f8ed4f5dcbf61440452fccc703d7dda44',
            'pthread_sha256': '44bc64df0f16b983760976a2e5c50c6582b890957fd5ff005b527792264e7ec7',
            'keruba_sha256': '234cb2ab979f99b5e973787040ac107134f2c819df329822482e2f1cb3dacb88',
        },
        'x86_64': {
            **ATFORK.inputs['x86_64'],
            'disk_sha256': '101be43ca8c5cd8c712a4fec2d2931267101d77d7298effd45f341be39ce738f',
            'pthread_sha256': 'abf7f9c14ed549047d4a14781a67f9cc1ee429a548dda8453b035c4e26427ecd',
            'keruba_sha256': 'c06d68dba310c35847b31b2790ab5402426ea2bbe62860f20a9c674f6be2f92e',
        },
    }),
    payload_sha='f173bcb7139f7360184d0917f8e249279e02d6d8ac54ac2df0dfb1bbaddcb4c2',
    capture_prefix='cap2', capture_candidate='keruba', disk='cap2/{deb}/root.img',
    binary='cap2/pthread-{deb}', kernel='rollPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

NICE = Suite(
    name='nice', result=HERE.parent / 'results/thread-nice-20270101',
    revision='e849168f56ea87ebb4df5b3f03563fc35910c818',
    cases=case_map('nice-threads'),
    inputs=input_map({
        'aarch64': {
            **CAPACITY.inputs['aarch64'],
            'disk_sha256': '19f52ed46c449ce3e750a80d2d9818e0ca13a7b11d7179df288ac80da38d895c',
            'pthread_sha256': '4fe8039d356087da58ca94ae2a4dd6983a936c64b91a7cb2d079ce96343debc0',
            'keruba_sha256': '234cb2ab979f99b5e973787040ac107134f2c819df329822482e2f1cb3dacb88',
        },
        'x86_64': {
            **CAPACITY.inputs['x86_64'],
            'disk_sha256': '6c7b7c7701e8ddbcb61192e79437d2c59408ab33683e3676f0113318753fa408',
            'pthread_sha256': 'd792240a32544b97131ed44f86e6c7b8c0ff980b4ceac9a8b7e4c3deef80a048',
            'keruba_sha256': 'c06d68dba310c35847b31b2790ab5402426ea2bbe62860f20a9c674f6be2f92e',
        },
    }),
    payload_sha='5dd64ce89756a83d9628e0f91e8b7e3fd49391f80994b0cf67b1b88881000e1a',
    capture_prefix='nice1', capture_candidate='before', disk='nice1/{deb}/root.img',
    binary='nice1/pthread-{deb}', kernel='rollPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

POLICY = Suite(
    name='policy', result=HERE.parent / 'results/thread-policy-20270101',
    revision='10aebf8692d440c9e692b5b1f1e2a59b0b092ac9',
    cases=case_map('policy-other', 'policy-arguments'),
    inputs=input_map({
        'aarch64': {
            **NICE.inputs['aarch64'],
            'disk_sha256': '7f41f5b565975c80129a311f8f528bd5493f8ae28519734eaa479310d01d630a',
            'pthread_sha256': '68e1133f1934d29d440eb34a5f5b40b8e491e6eaed4524aafd461a7c00016db3',
            'keruba_sha256': '08d47b0b620738fecec3c05b7d8af6d4c10b5925081b04acdb9e97227f1758e5',
        },
        'x86_64': {
            **NICE.inputs['x86_64'],
            'disk_sha256': '976dcb4c30f5818fc55f077f8344ac90d34acc23b0a8815eee914ee5f511c2e5',
            'pthread_sha256': '374a6e1ec2126b28ede8e558b6fb56479f08e0838f17ccbe37e91a827e0f3ee3',
            'keruba_sha256': 'd5ec52caec38967fcfbdd62813c51c805b4162dc7a9764e6e769a0d2ccd93276',
        },
    }),
    payload_sha='b0c5db9098bc069cf55d2d652679ba9da6c23030d7ec27044389ee3173d7793d',
    capture_prefix='policy2', capture_candidate='keruba', disk='policy2/{deb}/root.img',
    binary='policy2/pthread-{deb}', kernel='policyPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

ITIMER = Suite(
    name='itimer', result=HERE.parent / 'results/thread-itimer-20270101',
    revision='3f5626e2749dce42b5b809f371406fa620746836',
    cases=case_map('itimer-virtual', 'itimer-prof', 'itimer-fork'),
    inputs=input_map({
        'aarch64': {
            **POLICY.inputs['aarch64'],
            'disk_sha256': 'c2b1851f50d602b25837d1d91b677cf2bff0f3f426ae1bbd43465760c7155f7e',
            'pthread_sha256': 'bb472c5b003e31d0411737ec542506151ed6ac658e5be7c9596f6b5ff9904379',
            'keruba_sha256': '0dd7ab2b096adcb8c574614d2fedbd85793b60c3a3b5d45d88c65b7f21d2926e',
        },
        'x86_64': {
            **POLICY.inputs['x86_64'],
            'disk_sha256': '29dff1749acf178aa788c14a7ef4c0fac53b330f526b2c2e7743696f13e7ae6f',
            'pthread_sha256': '25468a56c27589a687655b54e1e0657db121cd4aa8b7450a9d44c746e8805551',
            'keruba_sha256': 'c3775369703c8ecc13a7b3926129fc7f06721fc03b614dbb536f8af5530ca01a',
        },
    }),
    payload_sha='0facb0e8c0460aa05f0bcbbc94153029da4f932d5eaef3c581c38eb9256e92a7',
    capture_prefix='it1', capture_candidate='keruba', disk='it1/{deb}/root.img',
    binary='it1/pthread-{deb}', kernel='timerPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

FAULT = Suite(
    name='fault', result=HERE.parent / 'results/thread-fault-20270101',
    revision='af60b419038e2d29429b8b52102c8168fd760747',
    cases=case_map('fault-readonly', 'fault-none'),
    inputs=input_map({
        'aarch64': {
            **ITIMER.inputs['aarch64'],
            'disk_sha256': '2bfabe8ff180f1366ef0063f75f968e05da94825ac0f265eb9e0116591313633',
            'pthread_sha256': '02565e86debb0caf9c64c544032ffab3e013960ce0118147dc89f64b0f466ec5',
            'keruba_sha256': '7035456bebaccd0d98fe479648269624dd655334584b6d6a1cdff66d7ca851dc',
        },
        'x86_64': {
            **ITIMER.inputs['x86_64'],
            'disk_sha256': 'c9fe515367e2512d0cd3f261946e2f1d9328cdd870ad11cacd0d5d0747c6554f',
            'pthread_sha256': '1ab7ea5991eaf1d742d872df9d3d2a47a07b5e7f56399853dcd7381eed5b9fcc',
            'keruba_sha256': '5e6bcbe5ec0bff86d34075b3009b55970fbf99dff9488c47efd1941e85ef418c',
        },
    }),
    payload_sha='50fe700c39e8f641812f988e0e7441542e534f30adf1e438e096494bab42aa2d',
    capture_prefix='fault1', capture_candidate='keruba', disk='fault1/{deb}/root.img',
    binary='fault1/pthread-{deb}', kernel='faultPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

# Built by native Linux rustc. This is separate from the pinned GCC matrix.
RUST = Suite(
    name='rust', result=HERE.parent / 'results/thread-rust-20270101',
    revision='4860947babcf47c978ee11b8b6990b7c6932802d',
    cases=case_map('rust-scoped'),
    inputs=input_map({
        'aarch64': {
            **FAULT.inputs['aarch64'],
            'disk_sha256': '07df66a44d5ab0a8102b432a2d9a114ed218ec5ac44e10fac62f9c7978103f6c',
            'pthread_sha256': '55a5f545248d267b18e9996b583fabbf6a19cac032b76a1ff14dc549a9d0f672',
            'keruba_sha256': '03328d03423277e0e5575aa46f692930c237e56517d41bcfcdd2763c8e46e8e5',
        },
        'x86_64': {
            **FAULT.inputs['x86_64'],
            'disk_sha256': '486fd4545671457cbd10d5dea3c6d746e39ea16c2a81d042625e259a05da146e',
            'pthread_sha256': 'a638f5c31ec3f929be785717078e4b4bd8c7bc045732f54ba75b6505e9adb486',
            'keruba_sha256': 'bdb245ceab37d9f117394e484dd1465f4ab3bbe0bd78ce29a8394e515abe5d9e',
        },
    }),
    payload_sha='d625cfad321ca8d21cbc042627392c7fad2d2d12810f3c100c8ae574adb3a115',
    capture_prefix='rust1', capture_candidate='keruba', disk='rust1/{deb}/root.img',
    binary='rust1/pthread-{deb}', kernel='trapPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

FENV = Suite(
    name='fenv', result=HERE.parent / 'results/thread-fenv-20270101',
    revision=RUST.revision, cases=case_map('fenv'),
    inputs=input_map({
        'aarch64': {
            **RUST.inputs['aarch64'],
            'disk_sha256': 'bc0c64527dd9949132d99eadc12e8dc261bda0039cf06f7972ccd8614f6aee8c',
            'pthread_sha256': '3ade2056d2f036b10fb294b811b1a9f4a1c15a95003078b6193144c7c970c5cf',
        },
        'x86_64': {
            **RUST.inputs['x86_64'],
            'disk_sha256': 'e6088197cdf21b33863c45000dd1bb9a10f78835c0f98d46e99953f4b42125e5',
            'pthread_sha256': '248571ab1db9d3f2f2507121feb2d39db82fdaecbe26f11ca521afa6b1ff0d6a',
        },
    }),
    payload_sha='0d835d7bc508f0252f1a78fa3ab98c91c987f31a38fc8b138d12ebac012c64e0',
    capture_prefix='env1', capture_candidate='keruba', disk='env1/{deb}/root.img',
    binary='env1/pthread-{deb}', kernel=RUST.kernel,
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

WAKE_OP = Suite(
    name='wake-op', result=HERE.parent / 'results/thread-wake-op-20270101',
    revision='46aa634ba54e7c51e8b62651421089618e52a316',
    cases=case_map('wake-op-arithmetic', 'wake-op-two-queues', 'wake-op-same-queue', 'wake-op-order'),
    inputs=input_map({
        'aarch64': {
            **RUST.inputs['aarch64'],
            'disk_sha256': 'f20608cc9f1ad280a9184c41843a8ff5b31e6c5e269ee3a78f58682b282d67ad',
            'pthread_sha256': '08eec7bd6671d6c6532672598949131e7aecbff69289ce8b3b3afb27e8b565b2',
            'keruba_sha256': 'f8c3bb2dc28abdee432813dcc1b4ad1f5f9eb942aa2a375f5e43188c970d96ab',
        },
        'x86_64': {
            **RUST.inputs['x86_64'],
            'disk_sha256': '8859dbecd7afb739dd176f5cca31a8518abc9afd4156b42ecbed0a09c7f3fdbd',
            'pthread_sha256': '1aafffe5b11911441310dff7046c9d62c4ba8a4bd79e087ea9b29cce48e7a8fe',
            'keruba_sha256': '0a884f09ddcdc740af4e34434e27ecfed9a155e7ee286002c57ee9f5d431c8b9',
        },
    }),
    payload_sha='b411ae29e37a167a5f712f766cce8e90b59172add92512093e8bd9eb498be1a0',
    capture_prefix='wop1', capture_candidate='keruba', disk='wop1/{deb}/root.img',
    binary='wop1/pthread-{deb}', kernel='wopPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

FUTEX2 = Suite(
    name='futex2', result=HERE.parent / 'results/thread-futex2-20270101',
    revision='c46d51a8407ad13e8dcf17011c4c30b1554ef459',
    cases=case_map('futex2-private', 'futex2-shared', 'futex2-requeue', 'futex2-deadlines',
                   'futex2-arguments', 'futex2-signals'),
    inputs=input_map({
        'aarch64': {
            **RUST.inputs['aarch64'],
            'disk_sha256': '8f34437147abe2dcfa729297d1e4546d8bb447c10ec7c67835ad1ced46b63e2e',
            'pthread_sha256': '5c058b21889080555f44b3374a8ba06cf504234b6b31742c5ed803fa8216e2b7',
            'keruba_sha256': '092f58bb6e3f2b1e387bab5c595f8231d4173849459240a9325c2fae323fc60b',
        },
        'x86_64': {
            **RUST.inputs['x86_64'],
            'disk_sha256': '60d718ac12d860de53fd48926e8904d93d6cb432a3f54c101b8534c34f2fe26a',
            'pthread_sha256': '3c2d92e6395615fdd22b28de6875dca3f4ae68541f6477a6c710a51387d6e495',
            'keruba_sha256': '51b54d44f8f06eca8847c1f5b7c10c01612cf081594e09a083f8cbbfbaf0c64d',
        },
    }),
    payload_sha='9450a3d32f9109819ae2f6190c252b77137f8a640aef3b8d58886899f587c0b2',
    capture_prefix='ftx3', capture_candidate='keruba', disk='ftx3/{deb}/root.img',
    binary='ftx3/pthread-{deb}', kernel='fxPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

PLAIN = Suite(
    name='interrupt-plain', result=INTERRUPT.result,
    revision='b216ca653d723b669ceb95b967569652843e1aa5',
    cases=case_map('relative-plain', 'monotonic-plain', 'realtime-plain'),
    inputs=input_map({
        'aarch64': {
            **INPUTS['aarch64'],
            'disk_sha256': '7d47cca0b8baf950da7f8d371daaffe6cb8ecbe3ad514f698ead57418b6409fd',
            'pthread_sha256': '81037fdbc0be99e449e69ae5948f20f05e47ee700acd46ad82bd7757baccc124',
            'keruba_sha256': '24f6f45b958cd912eb0a003d1a780b1e4e419de245ebca2a18c41ba341bac89b',
        },
        'x86_64': {
            **INTERRUPT.inputs['x86_64'],
            'disk_sha256': 'bb658537fc5e79f27c12b9df0e8dbc69d970b1fe02995793dc29922978b1f89c',
            'pthread_sha256': '685c3a26cd54803d5fe6a125daf1b26396c12b7cd0d465ee5f4645a0e1940c88',
            'keruba_sha256': '4d45f9226e6cebf7313470a3e91be6a9778262d67054e6c5f028eb1d259d8039',
        },
    }),
    payload_sha='e600d9ad4acb613b5f5ed36c12a41d2e13a1fc22d7ef57fde3e3ef699ff22f21',
    capture_prefix='plain', capture_candidate='keruba', disk='plain-deadlines/{deb}/root.img',
    binary='plain-deadlines/pthread-{deb}', kernel='rwFinal-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)

# Keep the original unbound suite independently replayable. The same six
# cases now check the actor masks around the two protected requeues.
PLACED_WAKE = Suite(
    name='wake-placed', result=HERE.parent / 'results/thread-wake-placement-20270101',
    revision=INTERRUPT.revision, cases=WAKE.cases,
    inputs=input_map({
        'aarch64': {
            **INTERRUPT.inputs['aarch64'],
            'disk_sha256': '75c4a9344f921d0c0587a2993afa9100548396352ce97fae57b52ba7a010d8c7',
            'pthread_sha256': 'f12064543a345fd900076fa61f36f8acc04aefe1b6a339a065669c235f5b4db9',
        },
        'x86_64': {
            **INTERRUPT.inputs['x86_64'],
            'disk_sha256': '4f0c1bf4cd7b8c54e56c97bd0558a51d97e13a14af879138cad388e54a1f3f78',
            'pthread_sha256': '1f9eab35b9f9f86251b646774fd0bdd86d591f922094a41891a61e79b4f89c30',
        },
    }),
    payload_sha=WAKE.payload_sha,
    capture_prefix='wkp2', capture_candidate='keruba', disk='wkp2/{deb}/root.img',
    binary='wkp2/pthread-{deb}', kernel='intrPin-server-{short}.kernel',
    linux_x86=SYNC.linux_x86, init_may_run=True,
)
SUITES = MappingProxyType({
    suite.name: suite for suite in (
        NATIVE, EXIT, SYNC, PROCESS, REQUEUE, PROCFS, IOPRIO, CPU, AFFINITY, LIMITS, RELEASE, FILES,
        TID, VM, ROBUST, WAKE, FAILED, INTERRUPT, ARGUMENTS, FDSHARE, LOCKS, CLONE3, ATFORK, CAPACITY, NICE, POLICY, ITIMER, FAULT,
    )
})


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def json_text(data):
    return json.dumps(data, indent=2, sort_keys=True) + '\n'


def profiles():
    for short, arch in ARCHES.items():
        for cpus in CPUS:
            for system in SYSTEMS:
                yield f'{system}-{short}{cpus}', arch, cpus, system


def portable_argv(argv):
    """Keep all arguments except the three host paths."""
    require(isinstance(argv, list) and argv and all(isinstance(arg, str) for arg in argv),
            'invalid QEMU command')
    argv = argv.copy()
    argv[0] = '$QEMU'
    argv[argv.index('-kernel') + 1] = '$KERNEL'
    index = argv.index('-blockdev') + 1
    disk = json.loads(argv[index])
    require(isinstance(disk['file']['filename'], str), 'invalid QEMU disk path')
    disk['file']['filename'] = '$ROOT'
    argv[index] = json.dumps(disk, separators=(',', ':'), sort_keys=True)
    return argv


def command(arch, cpus, *, suite=NATIVE):
    return portable_argv(BASE['command'](arch, '$QEMU', '$KERNEL', '/root.img', cpus, suite.cases,
                                         suite.inputs[arch]['accel']))


def check_launch(launch, arch, cpus, system, *, suite=NATIVE):
    inputs = suite.inputs[arch]
    qemu = 'qemu_executable_sha256' if arch == 'aarch64' else 'qemu_launcher_sha256'
    expected = {'arch': arch, 'cpus': cpus, 'system': system, 'cases': list(suite.cases),
                'disk_sha256': inputs['disk_sha256'], 'kernel_sha256': inputs[f'{system}_sha256'],
                'qemu_sha256': inputs[qemu], 'argv': command(arch, cpus, suite=suite)}
    actual = dict(launch, argv=portable_argv(launch['argv']))
    require(json_text(actual) == json_text(expected), f'launch changed for {arch}/{cpus}/{system}')
    return actual


def shareable_serial(raw, system):
    if system == 'keruba':
        return raw
    matches = list(BANNER.finditer(raw))
    require(len(matches) == 1 and re.fullmatch(rb'[^@\s]+@[^@\s]+', matches[0][2]),
            'expected one Linux build identity to redact')
    start, end = matches[0].span(2)
    return raw[:start] + REDACTION + raw[end:]


def check_boot(raw, stderr, status, arch, cpus, system, *, suite=NATIVE, init_may_run=False):
    require(type(status) is int and status == 0 and not stderr, 'QEMU exit or stderr failed')
    observed = BASE['observe'](raw, system, arch, suite.cases)
    require(observed == [(case, 0, True) for case in suite.cases], 'pthread case failed')
    lines = raw.splitlines()
    markers = [line for line in lines if line.startswith(b'KERUBA-PTHREAD ') and b' STEP ' not in line]
    expected = [f'KERUBA-PTHREAD {case} {event} {name}'.encode()
                for case, name in suite.cases.items() for event in ('BEGIN', 'PASS')]
    require(markers == expected, 'wrong pthread case numbers or names')
    if suite.name == 'fenv':
        online = [line for line in lines if line.startswith(b'K-FENV ')]
        require(online == [f'K-FENV online={cpus}'.encode()], 'unexpected floating-point CPU count')
        require(lines.index(markers[0]) < lines.index(online[0]) < lines.index(markers[1]),
                'CPU count outside the floating-point case')
    if suite.name == 'wake-placed':
        masks = [line for line in lines if line.startswith(b'K-WAKE ')]
        require(masks == [b'K-WAKE 04 caller=0 waiter=0', b'K-WAKE 05 caller=0 waiter=0'],
                'missing or incorrect requeue CPU masks')
        for case, line in zip((b'04', b'05'), masks, strict=True):
            i = lines.index(line)
            start = b'KERUBA-PTHREAD ' + case + b' STEP '
            require(0 < i < len(lines) - 1 and lines[i - 1].startswith(start) and lines[i + 1].startswith(start),
                    'requeue CPU check outside its case')
    if suite.name == 'affinity':
        seen = [line for line in lines if line.startswith(b'K-AFFINITY ')]
        require(seen == [f'K-AFFINITY {case} online={cpus}'.encode() for case in suite.cases],
                'wrong initial affinity mask size')
        for i, line in enumerate(seen):
            require(lines.index(markers[2 * i]) < lines.index(line) < lines.index(markers[2 * i + 1]),
                    'affinity observation outside its case')

    payload = b'\n'.join(line for line in lines if line.startswith(
        (b'KERUBA-PTHREAD ', b'K-THREADS start ', b'K-THREADS end ')))
    require(sha(payload) == suite.payload_sha, 'pthread comparison payload changed')
    ready = f'K-THREADS ready {arch} {",".join(suite.cases)}'.encode()
    boot = lines[:lines.index(ready)]
    shutdown = lines[lines.index(b'K-THREADS done') + 1:]
    if system == 'keruba':
        level = b'EL0' if arch == 'aarch64' else b'CPL3'
        machine = b'Keruba arm64 / FDT ' if arch == 'aarch64' else b'Keruba x86_64 / PVH '
        require(boot[0].startswith(machine) and any(line.startswith(b'Keruba ' + level + b' /sbin/init entry=')
                                                   for line in boot), 'wrong Keruba boot identity')
        online = [line for line in boot if line.startswith(b'Keruba SMP online=')]
        require(online == ([f'Keruba SMP online={cpus}'.encode()] if cpus > 1 else []), 'wrong Keruba CPU count')
        require(shutdown[-1:] == [b'Keruba power down'], 'incomplete Keruba shutdown')
        ref = BASE['ARM']['REF']
        try:
            return ref.check_keruba_shutdown(shutdown[:-1], cpus, init_may_run=init_may_run)
        except ref.ObservationError as exc:
            raise ValueError(str(exc)) from exc
    banner = [match[2] for line in boot if (match := BANNER.match(line))]
    require(banner == [REDACTION], 'wrong retained Linux build banner')
    count = f'smp: Brought up 1 node, {cpus} CPU'.encode() + (b's' if cpus > 1 else b'')
    require(sum(line.endswith(count) for line in boot) == 1
            and any(line.endswith(b'Run /sbin/init as init process') for line in boot),
            'wrong Linux init or CPU count')
    require(shutdown and shutdown[-1].endswith(b'reboot: Power down')
            and any(b'EXT4-fs (vda): re-mounted ' in line and line.endswith(b' ro.') for line in shutdown),
            'incomplete Linux root remount or shutdown')
    return None


def observation(raw, stderr, original, launch, status, *, suite=NATIVE):
    arch, cpus, system = (launch[key] for key in ('arch', 'cpus', 'system'))
    # Use the gate's explicit PID 1 receipt rule for new records. The
    # original captures still require zero workers in flight at stop.
    counters = check_boot(raw, stderr, status, arch, cpus, system, suite=suite,
                          init_may_run=suite.init_may_run)
    parked = counters['parked'] if counters is not None else None
    retained = sha(raw)
    require(re.fullmatch('[0-9a-f]{64}', original) and ((retained == original) == (system == 'keruba')),
            'wrong original serial digest or redaction status')
    return {**({'smp': counters} if suite.init_may_run and cpus == 4 and counters else {}),
            'qemu_status': status, 'kernel_sha256': launch['kernel_sha256'],
            'disk_sha256': launch['disk_sha256'], 'qemu_sha256': launch['qemu_sha256'],
            'serial_original_sha256': original, 'serial_retained_sha256': retained,
            'stderr_sha256': sha(stderr), 'parked_workers': parked}


def packed(boots, *, suite=NATIVE):
    return {'schema': f'keruba-pthread-{suite.name}/1', 'keruba_revision': suite.revision, 'linux_release': LINUX,
            'ubuntu_base': '26.04.1', 'cases': dict(suite.cases), 'case_payload_sha256': suite.payload_sha,
            'profiles': {arch: dict(pins) for arch, pins in suite.inputs.items()},
            'commands': {f'{short}{cpus}': command(arch, cpus, suite=suite)
                         for short, arch in ARCHES.items() for cpus in CPUS},
            'serial_redaction': 'Linux build banner user@host field only', 'boots': boots}


def artifact(path, expected):
    with path.open('rb') as stream:
        require(hashlib.file_digest(stream, 'sha256').hexdigest() == expected, f'changed input {path.name}')


def check_files(source, linux_x86, *, suite=NATIVE):
    """Check the preserved input bytes and the actual executable in each ext4 disk."""
    for short, arch in ARCHES.items():
        deb = BASE['ARCHES'][arch][0]
        pins = suite.inputs[arch]
        disk = source / suite.disk.format(deb=deb)
        artifact(disk, pins['disk_sha256'])
        artifact(source / suite.binary.format(deb=deb), pins['pthread_sha256'])
        artifact(source / suite.kernel.format(short=short), pins['keruba_sha256'])
        cloud = BASE['CLOUD']
        bind = cloud['_bind'](disk, '/disk')
        argv = cloud['_container'](bind, "debugfs -R 'cat /opt/keruba/pthread' /disk")
        embedded = subprocess.run(argv, capture_output=True, check=True).stdout
        require(sha(embedded) == pins['pthread_sha256'], f'wrong {deb} pthread executable in root disk')
    artifact(BASE['LINUX']['aarch64'], suite.inputs['aarch64']['linux_sha256'])
    if linux_x86 is not None:
        artifact(linux_x86.expanduser(), suite.inputs['x86_64']['linux_sha256'])
    elif suite.linux_x86 is not None:
        artifact(source / suite.linux_x86, suite.inputs['x86_64']['linux_sha256'])
    elif BASE['LINUX']['x86_64'].is_file():
        artifact(BASE['LINUX']['x86_64'], suite.inputs['x86_64']['linux_sha256'])


def capture(source, out, linux_x86, *, suite=NATIVE):
    index = out / f'{suite.name}.json'
    require(not index.exists(), f'{suite.name} baseline already exists')
    check_files(source, linux_x86, suite=suite)
    boots, captures = {}, {}
    for key, arch, cpus, system in profiles():
        folder = source / suite.capture_name(key)
        try:
            launch = check_launch(json.loads((folder / 'launch.json').read_text()), arch, cpus, system, suite=suite)
            status = json.loads((folder / 'status.json').read_text())
            original = (folder / 'serial.bin').read_bytes()
            raw = shareable_serial(original, system)
            stderr = (folder / 'stderr.bin').read_bytes()
            boots[key] = observation(raw, stderr, sha(original), launch, status, suite=suite)
        except (OSError, ValueError, RuntimeError, KeyError, IndexError, TypeError) as exc:
            raise ValueError(f'{key}: {exc}') from exc
        captures[f'{key}.serial.bin'] = raw
        captures[f'{key}.stderr.bin'] = stderr
    raw_dir = out / suite.name
    raw_dir.mkdir(parents=True)
    for name, data in captures.items():
        (raw_dir / name).write_bytes(data)
    with index.open('x') as stream:
        stream.write(json_text(packed(boots, suite=suite)))


def review(out, *, suite=NATIVE):
    original = (out / f'{suite.name}.json').read_text()
    report = json.loads(original)
    raw_dir = out / suite.name
    expected_files = {f'{key}.{stream}.bin' for key, *_ in profiles() for stream in ('serial', 'stderr')}
    require({path.name for path in raw_dir.iterdir()} == expected_files, f'wrong {suite.name} capture file set')
    boots = {}
    for key, arch, cpus, system in profiles():
        try:
            row = report['boots'][key]
            launch = check_launch({'arch': arch, 'cpus': cpus, 'system': system, 'cases': list(suite.cases),
                                   'argv': report['commands'][key.rsplit('-', 1)[1]],
                                   **{field: row[field] for field in ('kernel_sha256', 'disk_sha256', 'qemu_sha256')}},
                                  arch, cpus, system, suite=suite)
            raw = (raw_dir / f'{key}.serial.bin').read_bytes()
            stderr = (raw_dir / f'{key}.stderr.bin').read_bytes()
            boots[key] = observation(raw, stderr, row['serial_original_sha256'], launch, row['qemu_status'],
                                     suite=suite)
        except (OSError, ValueError, RuntimeError, KeyError, IndexError, TypeError) as exc:
            raise ValueError(f'{key}: {exc}') from exc
    require(original == json_text(packed(boots, suite=suite)), f'{suite.name} record differs from replay')
    return len(boots)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    sub = cli.add_subparsers(dest='action', required=True)
    check = sub.add_parser('review', help='revalidate the retained bytes offline')
    check.add_argument('out', type=Path, nargs='?', help='defaults to the selected suite’s result directory')
    make = sub.add_parser('capture', help='retain eight captures from the local integration directory')
    make.add_argument('source', type=Path)
    make.add_argument('out', type=Path)
    make.add_argument('--x86-linux', type=Path, help='path to the pinned x86 Linux bzImage')
    archives = {**SUITES, PLACED_WAKE.name: PLACED_WAKE, RUST.name: RUST, FENV.name: FENV,
                WAKE_OP.name: WAKE_OP, FUTEX2.name: FUTEX2, PLAIN.name: PLAIN}
    for parser in (check, make):
        parser.add_argument('--suite', choices=archives, default=NATIVE.name, help='baseline suite (default: native)')
    args = cli.parse_args(argv)
    suite = archives[args.suite]
    out = args.out or suite.result
    try:
        if args.action == 'capture':
            capture(args.source.expanduser().resolve(), out, args.x86_linux, suite=suite)
        total = review(out, suite=suite)
    except (OSError, ValueError, RuntimeError, KeyError, IndexError, TypeError, subprocess.SubprocessError) as exc:
        cli.exit(1, f'{suite.name} pthread baseline: {exc}\n')
    unit = 'case' if len(suite.cases) == 1 else 'cases'
    print(f'Verified {total} boots of the {suite.name!r} suite, {len(suite.cases)} {unit} per boot')


if __name__ == '__main__':
    main()
