#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the published comparison records without requiring VM artifacts.

Raw transcript, command, tool and disk checks belong to the capture reviewers.
These tests check the links from the matrix, common observations and the
specific architecture-dependent differences in the December 2026 records.
"""
from hashlib import sha256
import json
from pathlib import Path
import unittest

HERE = Path(__file__).resolve().parent
ARM = "aarch64-lp64"
X86 = "x86_64-lp64"


def read(path):
    return json.loads(path.read_text())


def result(name):
    return read(HERE / "results" / (name + ".json"))


MATRIX = read(HERE / "linux-matrix.json")
ROWS = {row["id"]: row for row in MATRIX["surfaces"]}


def observation(case, arch):
    path, pointer = ROWS[case]["evidence"][arch].split("#")
    allowed = Path(path).parent == Path("compat/results") or path == "compat/results/ltp-20260930/history.json"
    if not allowed or not pointer.startswith("/"):
        raise ValueError(f"invalid observation path for {case} on {arch}")
    doc = read(HERE.parent / path)
    for key in pointer.split("/")[1:]:
        doc = doc[key.replace("~1", "/").replace("~0", "~")]
    return doc


def effects(suites):
    # Disk contents include native programs and fresh filesystem identities.
    return {key: {name: value for name, value in entry.items()
                  if name not in ("readonly_sha256", "interrupted_sha256")}
            for key, entry in suites.items()}


class MatrixTests(unittest.TestCase):
    def test_all_measurements_have_resolvable_evidence(self):
        self.assertEqual(len(ROWS), len(MATRIX["surfaces"]))
        for case, row in ROWS.items():
            self.assertEqual(row["status"].keys(), MATRIX["reference"]["profiles"].keys())
            for arch, status in row["status"].items():
                with self.subTest(case=case, arch=arch):
                    self.assertIn(status, MATRIX["status_definitions"])
                    if status in ("match", "mismatch", "unsupported"):
                        self.assertTrue(observation(case, arch))
        for name, gate in MATRIX["gates"].items():
            for case in gate["linux_cases"]:
                self.assertEqual(ROWS[case]["status"][gate["profile"]], "match", name)

    def test_ltp_profile_matches_per_command_on_both_runs(self):
        history = result("ltp-20260930/history")
        self.assertEqual(history["commands"], 82)
        directory = HERE / "results/ltp-20260930"
        self.assertEqual(history["history_sha256"], sha256((directory / "history.csv").read_bytes()).hexdigest())
        for arch, eligible, skips, lines in ((ARM, 81, ["futimesat01"], 290), (X86, 82, [], 295)):
            name = arch.removesuffix("-lp64")
            gate = MATRIX["gates"]["ltp-" + name]
            self.assertEqual(gate["profile"], arch)
            self.assertEqual(gate["linux_cases"], ["ltp-20260930"])
            report = observation("ltp-20260930", arch)
            self.assertEqual(report["reference_passed"], eligible)
            self.assertEqual(report["reference_skipped"], skips)
            self.assertEqual(report["reference_tpass_lines"], lines)
            for stage in ("after", "repeat"):
                observed = report["keruba"][stage]
                self.assertEqual(observed["match"], eligible)
                self.assertEqual(observed["different"], [])
                self.assertEqual(observed["skips_differ"], [])
                self.assertEqual(observed["tpass_lines"], lines)

    def test_same_workloads_and_outcomes(self):
        gate = MATRIX["gates"]["x86_64"]
        self.assertEqual(gate["profile"], X86)
        self.assertEqual(len(set(gate["linux_cases"])), 19)
        for case in gate["linux_cases"]:
            self.assertEqual(ROWS[case]["status"], {ARM: "match", X86: "match"})
        corpus = observation("m4-busybox-corpus", X86)
        self.assertEqual(len(corpus), 21)
        self.assertEqual(corpus, observation("m4-busybox-corpus", ARM))
        for case in (key for key in ROWS if key.startswith("m3-")):
            for arch in (ARM, X86):
                self.assertEqual(observation(case, arch), corpus[case])
        self.assertEqual(observation("m4-serial", ARM), observation("m4-serial", X86))
        ssh = observation("dropbear-ssh", ARM)
        other = observation("dropbear-ssh", X86)
        for key in ("boots_per_kernel", "statuses", "matched_streams", "pty_transcript"):
            self.assertEqual(ssh[key], other[key], key)
        self.assertEqual(other["consecutive_logins"], 25)

    def test_thread_build_preserves_both_userland_comparisons(self):
        for revision in ("f0e96a6", "e82dbfe"):
            with self.subTest(revision=revision):
                prefix = f"thread-regression-{revision}/"
                arm = result(prefix + "arm64")
                x86 = result(prefix + "x86_64")
                self._check_thread_userland_comparisons(arm, x86)
                for arch, current in (("arm64", arm), ("x86_64", x86)):
                    original = result(arch + "-2026-12-31")
                    self.assertEqual(current["corpus"]["interactive"], original["corpus"]["interactive"], arch)
                self.assertEqual(x86["checks"], 34)
                self.assertEqual(x86["immediate_interrupts_per_kernel"], 500)

    def test_thread_builds_with_a_synchronized_interrupt_prompt(self):
        for revision in ("5858c7a", "4860947"):
            with self.subTest(revision=revision):
                self._check_synchronized_prompt(f"thread-regression-{revision}/")

    def _check_synchronized_prompt(self, prefix):
        arm = result(prefix + "arm64")
        x86 = result(prefix + "x86_64")
        self._check_thread_userland_comparisons(arm, x86)
        transcript = (
            b"keruba$ trap 'read reply; trap - INT; kill -INT $$' INT; printf 'HELLO\\n'\r\n"
            b"HELLO\r\n"
            b"keruba$ printf 'READY\\n'; while :; do :; done\r\n"
            b"READY\r\n^Cseen\r\n\r\n"
            b"keruba$ printf 'ALIVE %s %s\\n' \"$reply\" \"$?\"; /bin/busybox false; echo $?\r\n"
            b"ALIVE seen 130\r\n1\r\n"
            b"keruba$ exit 7\r\n\r\n"
        )
        self.assertEqual(len(transcript), 258)
        for arch, current in (("arm64", arm), ("x86_64", x86)):
            with self.subTest(arch=arch):
                interactive = current["corpus"]["interactive"]
                self.assertEqual(bytes.fromhex(interactive["transcript_hex"]), transcript)
                self.assertEqual(interactive["status"], ["exit", 7])
        self.assertIsNone(arm["additional_checks"]["immediate_interrupts_per_kernel"])
        self.assertIsNone(arm["additional_checks"]["immediate_interrupt_cpus"])
        self.assertEqual(x86["accel"], "kvm")
        self.assertEqual(x86["checks"], 32)
        self.assertIsNone(x86["immediate_interrupts_per_kernel"])

    def test_waitable_vm_separate_immediate_interrupt_images(self):
        x86 = result("thread-regression-5858c7a/x86_64")
        stress = result("x86_64-immediate-ec9a39f")
        self.assertEqual(stress["runs"]["keruba"]["kernel_sha256"], x86["kernels"]["image.Image"])
        self.assertEqual(stress["runs"]["linux"]["kernel_sha256"], x86["corpus"]["linux"]["sha256"])

    def _check_thread_userland_comparisons(self, arm, x86):
        for arch, current in (("arm64", arm), ("x86_64", x86)):
            original = result(arch + "-2026-12-31")
            self.assertEqual(current["corpus"]["matched_cases"], original["corpus"]["matched_cases"], arch)
            for key in ("boots_per_kernel", "matched_streams", "statuses", "pty_transcript"):
                self.assertEqual(current["ssh"][key], original["ssh"][key], (arch, key))
        self.assertEqual(arm["corpus"]["cpu_counts"], [1, 2, 3, 4])
        self.assertEqual(arm["corpus"]["boots_per_kernel"], 2)
        self.assertEqual(len(arm["corpus"]["matched_cases"]), 21)
        self.assertEqual(arm["smp"]["boots"].keys(), {
            f"{system}{profile}-{cpus}" for cpus in range(2, 5)
            for profile in ("", "-network") for system in ("linux", "keruba")
        })
        self.assertEqual(x86["profiles"].keys(), {"serial", "network"})
        for profile in x86["profiles"].values():
            self.assertEqual(profile.keys(), set("1234"))
            for n, run in profile.items():
                self.assertEqual(run["paired_boots_per_kernel"], 2)
                if n != "1":
                    self.assertEqual(run["smp"]["online"], int(n))
                    self.assertEqual(run["smp"]["parked"], int(n) - 1)
                    self.assertGreater(run["smp"]["overlap_ns"], 0)

    def test_thread_build_context_and_storage_match_the_same_x86_image(self):
        for revision in ("f0e96a6", "e82dbfe", "5858c7a", "4860947"):
            with self.subTest(revision=revision):
                self._thread_build_context_and_storage_match_the_same_x86_image(f"thread-regression-{revision}/")

    def _thread_build_context_and_storage_match_the_same_x86_image(self, prefix):
        context = result(prefix + "x86_64-context")
        comparison = HERE / "results" / prefix / "x86_64.json"
        self.assertEqual(context["comparison_sha256"], sha256(comparison.read_bytes()).hexdigest())
        self.assertEqual(context["boots"].keys(), {
            f"{profile}-{n}-{system}-{rep}" for profile in ("serial", "network")
            for n in range(1, 5) for system in ("linux", "keruba") for rep in (1, 2)
        })
        self.assertEqual(context["expected_hex"], result("x86_64-context-2026-12-31")["expected_hex"])
        userspace = read(comparison)
        storage = result(prefix + "x86_64-ext4")
        original = result("x86_64-ext4-2026-12-31")
        self.assertEqual(storage["kernel_sha256"], userspace["kernels"]["disk.Image"])
        self.assertEqual(storage["guestbin"]["bzImage"], userspace["corpus"]["linux"]["sha256"])
        self.assertEqual(storage["guestbin"]["busybox"], userspace["corpus"]["busybox_sha256"])
        self.assertEqual(storage["accel"], userspace["accel"])
        self.assertEqual(storage["profiles"].keys(), set("1234"))
        self.assertEqual(storage["totals"], {"clean": 760, "recovery_required": 16,
                                             "keruba": 400, "linux": 376})
        for n, profile in storage["profiles"].items():
            before = original["profiles"][n]
            self.assertEqual(profile["boots"], before["boots"])
            self.assertEqual(len(profile["suites"]), 39)
            self.assertEqual(effects(profile["suites"]), effects(before["suites"]), n)

    def test_thread_x86_disk_checks_use_the_reviewed_images(self):
        for revision in ("5858c7a", "4860947"):
            with self.subTest(revision=revision):
                self._check_thread_x86_disk_images(result(f"thread-regression-{revision}/x86_64"))

    def _check_thread_x86_disk_images(self, comparison):
        ssh = comparison["ssh_disk"]
        self.assertEqual(comparison["install"].keys(), {"1", "4"})
        for cpus, install in comparison["install"].items():
            self.assertEqual(install["cpus"], int(cpus))
            self.assertEqual(len(install["boots"]), 7)
            self.assertEqual(install["kernel_sha256"], comparison["kernels"]["disk.Image"])
        self.assertEqual(ssh["kernel_sha256"], comparison["kernels"]["network-disk.Image"])
        for disk in (ssh, *comparison["install"].values()):
            self.assertEqual(disk["linux_sha256"], comparison["corpus"]["linux"]["sha256"])
            self.assertEqual(disk["busybox_sha256"], comparison["corpus"]["busybox_sha256"])
        boots = ssh["boots"]
        self.assertEqual(boots.keys(), {"keruba-create", "linux-append", "keruba-inspect", "linux-inspect"})
        self.assertEqual(boots["keruba-create"]["after"], boots["linux-append"]["before"])
        for guest in ("keruba", "linux"):
            read_only = boots[guest + "-inspect"]
            self.assertTrue(read_only["read_only"])
            self.assertEqual(read_only["before"], boots["linux-append"]["after"])
            self.assertEqual(read_only["after"], read_only["before"])
        self.assertEqual(boots["keruba-inspect"]["output_sha256"], boots["linux-inspect"]["output_sha256"])

    def test_additional_arm_smp_run_uses_reviewed_images(self):
        for revision in ("e82dbfe", "5858c7a", "4860947"):
            with self.subTest(revision=revision):
                self._check_additional_arm_smp(f"thread-regression-{revision}/")

    def _check_additional_arm_smp(self, prefix):
        base = result(prefix + "arm64")
        replay = result(prefix + "arm64-smp")
        self.assertEqual(replay["network_manifest_sha256"], base["manifests_sha256"]["manifest.json"])
        for field in ("inputs_sha256", "kernels"):
            self.assertEqual(replay[field], base[field])
        for field in ("linux", "qemu"):
            self.assertEqual(replay[field], base["corpus"][field])
        self.assertEqual(replay["boots"].keys(), base["smp"]["boots"].keys())
        self.assertEqual(replay["probes"].keys(), base["smp"]["probes"].keys())
        self.assertEqual(len(replay["probes"]), 6)
        for name, boot in replay["boots"].items():
            n = int(name[-1])
            self.assertEqual(boot["online"], n)
            if name.startswith("keruba"):
                self.assertEqual(boot["parked"], n - 1)
                self.assertEqual(boot["outstanding_at_stop"], n - 1)
                self.assertTrue(all(cpu["runs"] for cpu in boot["per_cpu"]))
                self.assertGreater(boot["overlap_ns"], 0)
                self.assertGreater(boot["fresh_lease"], boot["old_lease"])

    def test_alpine_disk_and_programs(self):
        root = result('arm64-alpine-2026-12-31')
        apps = result('arm64-alpine-programs-2026-12-31')
        self.assertEqual(root['cpus'], [1, 4])
        self.assertEqual(root['kernel_sha256']['keruba'], apps['probe']['kernel_sha256'])
        self.assertEqual(root['kernel_sha256']['linux'], apps['linux_sha256'])
        self.assertEqual(root['kernel_sha256']['linux'], result('arm64-2026-12-31')['corpus']['linux']['image_sha256'])
        self.assertEqual(root['session_sha256'], sha256((HERE / 'alpine/session.sh').read_bytes()).hexdigest())
        self.assertEqual(root['qemu_sha256'], apps['qemu']['sha256'])
        self.assertEqual(root['qemu_version'], MATRIX['reference']['profiles'][ARM]['qemu_version'])
        self.assertEqual(root['qemu_version'], apps['qemu']['version'])
        self.assertEqual(MATRIX['gates']['alpine']['profile'], ARM)
        for case in ('alpine-musl', 'private-file-mapping'):
            program = observation(case, ARM)
            self.assertEqual(program['serial_sha256'].keys(), {'1', '4'})
            for pair in program['serial_sha256'].values():
                self.assertEqual(pair.keys(), {'linux', 'keruba'})
                for value in pair.values():
                    self.assertRegex(value, r'^[a-f0-9]{64}$')
        self.assertEqual(apps['probe']['output'][-1], 'PROBE-STATUS=73')
        self.assertEqual(apps['mapper']['output'], ['file-mmap-ok'])
        self.assertEqual(apps['mapper']['status'], 0)
        boots = observation('alpine-boot', ARM)
        self.assertEqual(len(boots), 12)
        sequence = ['keruba-install', 'keruba-verify', 'linux-remove',
                    'linux-install', 'keruba-remove', 'linux-clean']
        for group, n in enumerate(root['cpus']):
            previous = root['base_sha256']
            for i, action in enumerate(sequence):
                record = boots[group * 6 + i]
                self.assertEqual(record['boot'], f'{n}cpu-{i+1:02}-{action}')
                self.assertEqual(record['disk_before'], previous)
                self.assertNotEqual(record['disk_after'], previous)
                self.assertRegex(record['e2fsck'], r'/4096 files .+ \d+/16384 blocks$')
                self.assertEqual(record['sha256']['status.json'], sha256(b'0\n').hexdigest())
                self.assertEqual(record['sha256']['qemu-stderr.bin'], sha256(b'').hexdigest())
                previous = record['disk_after']

    def test_x86_alpine_programs_on_both_kernels_and_cpu_counts(self):
        record = result('x86_64-alpine-programs-2026-12-31')
        profile = record['profile']
        ref = MATRIX['reference']['profiles'][X86]
        for key in ('machine', 'cpu', 'accel', 'qemu_version'):
            self.assertEqual(profile[key], ref[key])
        self.assertEqual(profile['arch'], X86)
        self.assertEqual(profile['ram_mib'], 512)
        self.assertEqual((profile['cpus'], profile['network'], profile['serial']), ([1, 4], 'none', 'ttyS0'))
        self.assertEqual(record['schema'], 'keruba-x86-alpine-program-evidence/1')
        self.assertEqual(record['capture_schema'], 'keruba-x86-alpine-programs/1')
        self.assertEqual(record['independent_review'], 'pass')
        self.assertRegex(record['capture_sha256'], r'^[0-9a-f]{64}$')
        self.assertRegex(record['keruba_commit'], r'^2ada175[0-9a-f]{33}$')
        self.assertEqual(record['linux_commit'], MATRIX['reference']['commit'])
        alpine = result('x86_64-alpine-2026-12-31')
        self.assertEqual(record['linux_sha256'], alpine['kernel_sha256']['linux'])
        self.assertEqual(record['qemu_sha256'], alpine['qemu_sha256'])
        self.assertEqual(record['alpine_archive_sha256'], alpine['inputs']['archive']['sha256'])
        self.assertEqual(record['probe']['programs']['musl.so'], alpine['base_file_sha256']['/lib/ld-musl-x86_64.so.1'])
        self.assertEqual(record['probe']['disk_mode'], 'read-only')
        self.assertEqual(record['probe']['build_options'], ['--x86_64', '--disk'])
        self.assertEqual(record['mapper']['build_options'], ['--x86_64'])
        self.assertNotEqual(record['probe']['kernel_sha256'], record['mapper']['kernel_sha256'])
        for case, section, status in (('alpine-musl', 'probe', 73), ('private-file-mapping', 'mapper', 0)):
            self.assertEqual(ROWS[case]['status'], {ARM: 'match', X86: 'match'})
            program = observation(case, X86)
            self.assertEqual(program, record[section])
            self.assertEqual(program['status'], status)
            self.assertEqual(program['output'], observation(case, ARM)['output'])
            self.assertEqual(program['boots'].keys(), {'1', '4'})
            for count, pair in program['boots'].items():
                self.assertEqual(pair.keys(), {'linux', 'keruba'})
                for system, boot in pair.items():
                    with self.subTest(case=case, count=count, system=system):
                        self.assertEqual(boot['qemu_status'], 0)
                        self.assertRegex(boot['serial_sha256'], r'^[0-9a-f]{64}$')

    def test_x86_alpine_openrc_and_package_exchange(self):
        record = result('x86_64-alpine-2026-12-31')
        self.assertEqual(record['profile']['machine'], MATRIX['reference']['profiles'][X86]['machine'])
        self.assertEqual(record['profile']['network'], 'none')
        self.assertEqual(record['cpus'], [1, 4])
        session = (HERE / 'alpine/session.sh').read_bytes().replace(b'ld-musl-aarch64', b'ld-musl-x86_64')
        self.assertEqual(record['session_sha256'], sha256(session).hexdigest())
        boots = observation('alpine-boot', X86)
        self.assertEqual(boots, record['boots'])
        self.assertEqual(len(boots), 12)
        inventory = [(26, 30), (30, 30), (30, 26), (26, 30), (30, 26), (26, 26)]
        for cpus in record['cpus']:
            previous = record['base_sha256']
            history = []
            cases = [boot for boot in boots if boot['cpus'] == cpus]
            self.assertEqual([boot['system'] for boot in cases],
                             ['keruba', 'keruba', 'linux', 'linux', 'keruba', 'linux'])
            self.assertEqual([boot['action'] for boot in cases],
                             ['install', 'verify', 'remove', 'install', 'remove', 'clean'])
            for boot, counts in zip(cases, inventory, strict=True):
                history.append(boot['boot'])
                with self.subTest(case=boot['boot']):
                    self.assertEqual(boot['disk_before'], previous)
                    self.assertNotEqual(boot['disk_after'], previous)
                    self.assertEqual(boot['qemu_status'], 0)
                    self.assertRegex(boot['e2fsck'], r'/4096 files .+ \d+/16384 blocks$')
                    observed = boot['observations']
                    self.assertEqual(observed['boot_history'], history)
                    self.assertEqual((observed['packages_before'], observed['packages_after']), counts)
                    output = [] if boot['action'] == 'clean' else ['10', 'tree v2.3.2', 'GNU ed 1.22.6']
                    self.assertEqual(observed['program_output'], output)
                previous = boot['disk_after']

    def test_x86_ubuntu_roots_and_package_exchange(self):
        record = result('x86_64-ubuntu-server-2026-12-31')
        self.assertEqual(record['linux_commit'], MATRIX['reference']['commit'])
        self.assertEqual(record['profile']['machine'], MATRIX['reference']['profiles'][X86]['machine'])
        self.assertEqual(record['profile']['cpus'], [1, 4])
        for case, key in (('ubuntu-server-console', 'console'),
                          ('ubuntu-systemd-console', 'small_console'),
                          ('ubuntu-systemd-service', 'service')):
            section = record[key]
            boots = observation(case, X86)
            self.assertEqual(boots, section['boots'])
            self.assertEqual({(boot['system'], boot['cpus']) for boot in boots},
                             {(system, cpu) for system in ('linux', 'keruba') for cpu in (1, 4)})
            self.assertEqual(len(boots), 4)
            for boot in boots:
                with self.subTest(case=case, boot=boot['case']):
                    self.assertEqual(boot['before'], section['disk_sha256'])
                    self.assertNotEqual(boot['after'], boot['before'])
                    self.assertEqual(boot['qemu_status'], 0)
                    self.assertRegex(boot['serial_sha256'], r'^[a-f0-9]{64}$')
                    if key == 'service':
                        self.assertIn('x86_64 | glibc 2.43', boot['observations']['probe'])
                        self.assertEqual(boot['observations']['probe_service'], 'finished')
                    else:
                        self.assertIn('pid1=systemd', boot['observations'])
                        self.assertIn('job-control=ok', boot['observations'])
                    if key == 'console':
                        self.assertIn('packages=623', boot['observations'])
                        self.assertIn('shared=33117904 7f454c46 True', boot['observations'])

        boots = observation('ubuntu-base-packages', X86)
        self.assertEqual(boots, record['base']['boots'])
        self.assertEqual(len(boots), 12)
        for cpus in (1, 4):
            for origin, peer in (('linux', 'keruba'), ('keruba', 'linux')):
                chain = [b for b in boots if (b['cpus'], b['origin']) == (cpus, origin)]
                self.assertEqual([(b['phase'], b['system']) for b in chain],
                                 [('install', origin), ('purge', peer), ('verify', origin)])
                self.assertEqual([b['before'] for b in chain],
                                 [record['base']['disk_sha256'], chain[0]['after'], chain[1]['after']])
                for boot in chain:
                    self.assertEqual(boot['qemu_status'], 0)
                    self.assertIn('dpkg-arch=amd64', boot['observations'])
                    self.assertEqual(boot['observations'][-1], 'audit=clean')
                self.assertIn('payload=installed on Ubuntu', chain[1]['observations'])
                self.assertIn('package=absent', chain[2]['observations'])

    def test_x86_ubuntu_handoff_and_read_only_journal_hashes(self):
        record = result('x86_64-ubuntu-server-2026-12-31')
        initial = {(boot['system'], boot['cpus']): boot for boot in record['console']['boots']}
        boots = observation('ubuntu-server-handoff', X86)
        self.assertEqual(boots, record['handoff']['boots'])
        self.assertEqual(len(boots), 4)
        for boot in boots:
            sys, cpus = boot['system'], boot['cpus']
            self.assertEqual({boot['from'], sys}, {'linux', 'keruba'})
            self.assertEqual(boot['before'], initial[boot['from'], cpus]['after'])
            self.assertEqual(boot['observations'], initial[sys, cpus]['observations'])
            self.assertIn('package-arch=amd64', boot['handoff'])
            self.assertIn('platform=linux-x86_64 x86_64-linux-gnu .cpython-314-x86_64-linux-gnu.so',
                          boot['handoff'])

        for section, check in (('console', 'journal'), ('handoff', 'handoff_journal'),
                               ('service', 'service_journal')):
            boots = {boot['case']: boot for boot in record[section]['boots']}
            verifier = record[check]
            self.assertEqual(verifier['linux_sha256'], record[section]['kernels']['linux'])
            self.assertEqual(verifier['journalctl_verify'], 'PASS')
            self.assertIs(verifier['mounted_read_only'], True)
            self.assertEqual({boot['case'] for boot in verifier['boots']}, boots.keys())
            self.assertEqual(len(verifier['boots']), len(boots))
            for boot in verifier['boots']:
                source = boots[boot['case']]
                self.assertEqual(boot['verified_journal'], 'system.journal')
                self.assertEqual(boot['qemu_status'], 0)
                for key in ('before_sha256', 'source_after_sha256', 'verifier_after_sha256'):
                    self.assertEqual(boot[key], source['after'], key)
                if section == 'handoff':
                    for key in ('previous_boot', 'current_boot'):
                        self.assertEqual(boot[key], source[key])
                    self.assertIn('python=' + boot['python'], source['handoff'])
                    self.assertEqual(boot['verified_rotated_files'], 0)

    def test_ubuntu_server_console_covers_both_kernels_and_cpu_counts(self):
        case = "ubuntu-server-console"
        evidence = result("arm64-ubuntu-server-2026-12-31")
        self.assertEqual(evidence["schema"], "keruba-ubuntu-server-evidence/2")
        self.assertEqual(ROWS[case]["status"], {ARM: "match", X86: "match"})

        profile = evidence["profile"]
        arm = MATRIX["reference"]["profiles"][ARM]
        self.assertEqual(profile["arch"], ARM)
        self.assertEqual(profile["machine"].split(",")[0], arm["machine"])
        self.assertEqual(profile["qemu_version"], arm["qemu_version"])
        self.assertFalse(profile["initramfs"])
        self.assertEqual(profile["disk_bytes"], 2 ** 31)
        self.assertIn("restrict=on", profile["network"].split(","))
        self.assertIn("systemd.unit=keruba-console.target", profile["kernel_args"])
        self.assertEqual(evidence["linux_commit"], MATRIX["reference"]["commit"])
        self.assertRegex(evidence["keruba_commit"], r"^16a3ae6[0-9a-f]{33}$")

        console = evidence["console"]
        canonical = (json.dumps(console, sort_keys=True, indent=2) + "\n").encode()
        self.assertEqual(sha256(canonical).hexdigest(), evidence["console_result_sha256"])
        self.assertEqual(console["schema"], "keruba-ubuntu-cloud/2")
        self.assertIs(console["partial"], False)
        self.assertIs(console["python"], True)
        self.assertEqual(console["cpus"], [1, 4])
        self.assertEqual(console["systems"], ["linux", "keruba"])
        self.assertEqual(console["kernels"]["linux"], result("arm64-alpine-programs-2026-12-31")["linux_sha256"])

        boots = observation(case, ARM)
        self.assertEqual(boots, console["boots"])
        self.assertEqual({(boot["system"], boot["cpus"]) for boot in boots}, {
            (system, cpus) for system in console["systems"] for cpus in console["cpus"]
        })
        self.assertEqual(len(boots), 4)
        for boot in boots:
            system, cpus = boot["system"], boot["cpus"]
            with self.subTest(system=system, cpus=cpus):
                self.assertEqual(boot["case"], f"{cpus}cpu-{system}")
                self.assertEqual(boot["before"], console["disk_sha256"])
                self.assertNotEqual(boot["after"], boot["before"])
                self.assertRegex(boot["after"], r"^[0-9a-f]{64}$")
                self.assertRegex(boot["serial_sha256"], r"^[0-9a-f]{64}$")
                self.assertRegex(boot["e2fsck"], r"^cloudimg-rootfs: \d+/65536 files .+ \d+/524288 blocks$")
                release = "6.12.121-keruba" if system == "keruba" else "6.12.121"
                self.assertEqual(boot["observations"], [
                    "BEGIN", "shell=interactive-tty-root", "release=Ubuntu 26.04.1 LTS", "pid1=systemd",
                    f"uname=Linux {release} aarch64", "journal=active", "ssh=masked-inactive", "cloud-init=disabled",
                    "packages=614", "package=python3 installed 3.14.3-0ubuntu2",
                    "package=systemd installed 259.9-0ubuntu0.1", "job-control=ok", "system=running",
                    "journal=synced", "linker-cache=icu,python", "python=42", f"runtime=3.14.4 Linux {release} [255]",
                    "shared=33163072 7f454c46 True", "END",
                ])

    def test_ubuntu_server_journal_verification_matches_each_stopped_disk(self):
        evidence = result("arm64-ubuntu-server-2026-12-31")
        self.check_journals(evidence["console"], evidence["journal"])
        self.assertEqual(evidence["journal"]["entries_in_order"],
                         ["Keruba Ubuntu Server journal check", "Journal stopped"])

    def check_journals(self, console, journal):
        self.assertEqual(journal["capture_schema"], "keruba-ubuntu-journal/1")
        self.assertEqual(journal["linux_sha256"], console["kernels"]["linux"])
        self.assertEqual(journal["qemu_sha256"], console["qemu_sha256"])
        self.assertEqual(journal["journal_file"], "system.journal")
        self.assertIs(journal["mounted_read_only"], True)
        self.assertEqual(journal["journalctl_verify"], "PASS")
        self.assertEqual(journal["qemu_status"], 0)
        self.assertNotIn("cloud_run", journal)
        self.assertNotIn("server_run", journal)
        self.assertNotIn("handoff_run", journal)
        disks = {boot["case"]: boot["after"] for boot in console["boots"]}
        self.assertEqual(len(journal["boots"]), len(disks))
        self.assertEqual({boot["case"] for boot in journal["boots"]}, disks.keys())
        for boot in journal["boots"]:
            with self.subTest(case=boot["case"]):
                self.assertNotIn("source", boot)
                self.assertNotIn("journal", boot)
                for field in ("before_sha256", "source_after_sha256", "verifier_after_sha256"):
                    self.assertEqual(boot[field], disks[boot["case"]], field)
                self.assertRegex(boot["serial_sha256"], r"^[0-9a-f]{64}$")

    def test_ubuntu_server_reboots_the_other_kernels_disk_and_logs_its_own_identity(self):
        case = "ubuntu-server-handoff"
        evidence = result("arm64-ubuntu-server-2026-12-31")
        console, handoff, journal = (evidence[k] for k in ("console", "handoff", "handoff_journal"))
        self.assertEqual(ROWS[case]["status"], {ARM: "match", X86: "match"})
        self.assertEqual(handoff["schema"], "keruba-ubuntu-cloud-handoff/2")
        self.assertEqual(handoff["cloud_result_sha256"], evidence["console_result_sha256"])
        canonical = (json.dumps(handoff, sort_keys=True, indent=2) + "\n").encode()
        self.assertEqual(sha256(canonical).hexdigest(), evidence["handoff_result_sha256"])
        for key in ("qemu_sha256", "kernels"):
            self.assertEqual(console[key], handoff[key])
        self.check_journals(handoff, journal)
        self.assertIs(journal["by_boot_id"], True)
        self.assertEqual(journal["service"], "keruba-example.service")
        first = {(b["system"], b["cpus"]): b for b in console["boots"]}
        checked = {b["case"]: b for b in journal["boots"]}
        boots = observation(case, ARM)
        self.assertEqual(boots, handoff["boots"])
        self.assertEqual(len(boots), 4)
        self.assertEqual({(b["from"], b["cpus"]) for b in boots}, first.keys())
        for boot in boots:
            source, target, cpus = (boot[k] for k in ("from", "system", "cpus"))
            with self.subTest(source=source, target=target, cpus=cpus):
                self.assertEqual({source, target}, {"linux", "keruba"})
                self.assertEqual(boot["case"], f"{cpus}cpu-{source}-to-{target}")
                self.assertEqual(boot["before"], first[source, cpus]["after"])
                self.assertNotEqual(boot["before"], boot["after"])
                self.assertRegex(boot["after"], r"^[0-9a-f]{64}$")
                self.assertRegex(boot["serial_sha256"], r"^[0-9a-f]{64}$")
                self.assertRegex(boot["e2fsck"], r"^cloudimg-rootfs: \d+/65536 files .+ \d+/524288 blocks$")
                self.assertEqual(boot["observations"], first[target, cpus]["observations"])
                identity = "Linux 6.12.121-keruba" if target == "keruba" else "Linux 6.12.121"
                self.assertEqual(boot["handoff"], [
                    "previous=Keruba Ubuntu Server journal check", "package-arch=arm64",
                    "platform=linux-aarch64 aarch64-linux-gnu .cpython-314-aarch64-linux-gnu.so",
                    "unit=installed", "unit=started", f"python={identity}", "system=running",
                ])
                for warning in boot["warnings"]:
                    self.assertNotRegex(warning, r"/system-generators/\S+ (?:failed|was killed)\b")
                final = checked[boot["case"]]
                self.assertNotEqual(boot["previous_boot"], boot["current_boot"])
                for key in ("previous_boot", "current_boot"):
                    self.assertRegex(boot[key], r"^[0-9a-f]{32}$")
                    self.assertEqual(boot[key], final[key])
                self.assertEqual(final["python"], identity)
                self.assertGreaterEqual(final["rotated_journals"], 0)

    def test_q35_coverage(self):
        data = result("x86_64-2026-12-31")
        self.assertEqual(data["corpus"]["linux"]["commit"], MATRIX["reference"]["commit"])
        self.assertEqual(data["accel"], MATRIX["reference"]["profiles"][X86]["accel"])
        self.assertEqual(data["profiles"].keys(), {"serial", "network"})
        self.assertEqual(data["checks"], 34)
        self.assertEqual(data["immediate_interrupts_per_kernel"], 500)
        self.assertEqual(data["profiles"], observation("smp-context", X86))
        self.assertIn(b"smp-context-status=0\r\n", bytes.fromhex(data["smp_payload_hex"]))
        for profiles in data["profiles"].values():
            self.assertEqual(profiles.keys(), {"1", "2", "3", "4"})
            for n, run in profiles.items():
                self.assertEqual(run["paired_boots_per_kernel"], 2)
                self.assertEqual(run["smoke_boots"]["cases"], 29 if n == "1" else 31)
                if n != "1":
                    self.assertEqual(run["smp"]["online"], int(n))
                    self.assertEqual(run["smp"]["parked"], int(n) - 1)
                    self.assertGreater(run["smp"]["overlap_ns"], 0)
                    self.assertTrue(all(cpu["timer"] for cpu in run["smp"]["per_cpu"]))
        self.assertEqual(len(data["ssh_disk"]["boots"]), 4)
        self.assertEqual({k: len(v["boots"]) for k, v in data["install"].items()}, {"1": 7, "4": 7})

    def test_context_pairs_use_the_recorded_image_set(self):
        context = result("x86_64-context-2026-12-31")
        parent = HERE / "results/x86_64-2026-12-31.json"
        self.assertEqual(context["comparison_sha256"], sha256(parent.read_bytes()).hexdigest())
        self.assertEqual(context["boots"].keys(), {
            f"{device}-{cpus}-{guest}-{i}" for device in ("serial", "network")
            for cpus in range(1, 5) for guest in ("linux", "keruba") for i in (1, 2)
        })
        self.assertEqual(bytes.fromhex(context["expected_hex"]).splitlines(), [
            b"CONTEXT_BEGIN", b"signal-ok", b"signal=0", b"signal-context-ok",
            b"signal-context=0", b"preempt-ok", b"preempt=0", b"CONTEXT_END",
        ])

    def test_all_39_ext4_workloads(self):
        disk = result("x86_64-ext4-2026-12-31")
        x86 = result("x86_64-2026-12-31")
        self.assertEqual(disk["kernel_sha256"], x86["kernels"]["disk.Image"])
        self.assertEqual(disk["guestbin"]["bzImage"], x86["corpus"]["linux"]["sha256"])
        self.assertEqual(disk["guestbin"]["busybox"], x86["corpus"]["busybox_sha256"])
        self.assertEqual(disk["totals"], {"clean": 760, "recovery_required": 16, "keruba": 400, "linux": 376})
        profiles = observation("ext4-rw", X86)
        self.assertEqual(profiles.keys(), {"1", "2", "3", "4"})
        common = effects(profiles["4"]["suites"])
        self.assertEqual(len(common), 39)
        for profile in profiles.values():
            self.assertEqual(profile["boots"], {key: value // 4 for key, value in disk["totals"].items()})
            self.assertEqual(len(profile["fixture_passes"]), 15)
            self.assertTrue(all(n > 0 for n in profile["fixture_passes"].values()))
            self.assertEqual(effects(profile["suites"]), common)
        runs = observation("ext4-rw", ARM)
        arm = effects({k: r["effects"] for k, r in runs.items() if k.startswith(("classic-", "modern-", "journal-"))})
        self.assertEqual(common.keys(), arm.keys())
        # Native BusyBox sizes differ. The cache workload adjusts the copy
        # count to exceed 20 MiB and stay below 6 MiB per file on either ISA.
        for facts, size, copies in ((arm, 1312536, 4), (common, 1242944, 5)):
            initial = facts["journal-cache"].pop("initial_bytes_per_file")
            self.assertEqual(initial, size * copies)
            self.assertTrue(4 * initial > (20 << 20) and initial + 2 <= (6 << 20))
            for name in ("modern-groups", "journal-groups"):
                used = facts[name].pop("blocks_used_by_group")
                length = facts[name].pop("file_bytes")
                self.assertEqual(length, 5 * size)
                self.assertGreaterEqual(sum(n > 0 for n in used), 2)
                self.assertEqual(sum(used), (length + 4095) // 4096 + 3)
        self.assertEqual(arm, common)

    def test_cross_architecture_disk_chain(self):
        trip = result("cross-ext4-2026-12-31")
        stages = trip["stages"]
        self.assertEqual(stages["arm"]["keruba"], stages["return"]["keruba"])
        self.assertEqual(stages["x86"]["keruba"], result("x86_64-ext4-2026-12-31")["kernel_sha256"])
        previous = stages["arm"]["boots"][0]["before"]
        changes = []
        for stage in ("arm", "x86", "return"):
            for boot in stages[stage]["boots"]:
                self.assertEqual(boot["before"], previous)
                changes.append((boot["name"], boot["after"] != previous))
                previous = boot["after"]
        self.assertEqual(changes, [("0-keruba", True), ("1-linux", False),
                                   ("0-keruba", True), ("1-linux", True), ("2-keruba", False),
                                   ("0-linux", True), ("1-keruba", False)])
        self.assertEqual(previous, trip["final_sha256"])


if __name__ == "__main__":
    unittest.main()
