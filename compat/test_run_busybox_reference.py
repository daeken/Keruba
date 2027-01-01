# SPDX-License-Identifier: MIT
"""Host-side M4 archive, observation and comparator regression checks."""

from copy import deepcopy
from pathlib import Path
import runpy
from subprocess import CompletedProcess
import unittest

RUNNER = runpy.run_path(str(Path(__file__).with_name("run-busybox-reference.py")))
METADATA = runpy.run_path(str(Path(__file__).parent / "shell/test_metadata.py"))
CPIO = runpy.run_path(str(Path(__file__).parent / "shell/test_cpio.py"))
SHELL = runpy.run_path(str(Path(__file__).parent / "shell/test_shell.py"))
ENTRY = RUNNER["Entry"]
PACK = RUNNER["pack_newc"]
PARSE = RUNNER["parse_serial"]
COMPARE = RUNNER["compare"]
EXPECTED = RUNNER["expected_observation"]()
RUN_ERROR = RUNNER["RunError"]
OBS_ERROR = RUNNER["ObservationError"]
PREFIX = RUNNER["PREFIX"]


def frames_for_observation(observation):
    def frame(text):
        return PREFIX + text.encode("ascii") + b"\r\n"

    result = bytearray(frame("begin"))
    for name, case in observation["cases"].items():
        result.extend(frame(f"case {name}"))
        for stream in ("stderr", "stdout"):
            hex_data = case[f"{stream}_hex"]
            # Split streams into one-byte frames to exercise reassembly.
            for index in range(0, len(hex_data), 2):
                result.extend(frame(f"data {stream} {hex_data[index:index + 2]}"))
            result.extend(frame(f"eof {stream} {len(hex_data) // 2}"))
        result.extend(frame("wait " + " ".join(map(str, case["status"]))))
        for path, effect in case["effects"].items():
            value = "missing" if effect is None else f"{effect['mode']} {effect['data_hex'] or '-'}"
            result.extend(frame(f"effect {path} {value}"))
        result.extend(frame("case-end"))
    result.extend(frame("interactive"))
    result.extend(bytes.fromhex(observation["interactive"]["transcript_hex"]))
    result.extend(frame("interactive-end"))
    result.extend(frame("wait " + " ".join(map(str, observation["interactive"]["status"]))))
    result.extend(frame("end"))
    return bytes(result)


class MetadataTests(unittest.TestCase):
    def test_burst_checks_order_unique_lines_and_child_status(self):
        commands, expected = SHELL["bulk_case"]()
        old_burst = b"".join(line + b"\n" for line, _ in SHELL["tool_steps"]())
        self.assertEqual(len(old_burst), 1287)
        self.assertIn(old_burst, commands)
        self.assertNotIn(b"BULK_BEGIN", commands)
        self.assertNotIn(b"BULK_EXIT=", commands)
        self.assertEqual(expected, b"\r\nBULK_BEGIN\r\nCP_OK\r\nTAR_OK\r\nZERO_OK\r\nFULL_OK\r\n"
                         b"PIPE_OK\r\nGZIP_OK\r\nDIFF_EQUAL_OK\r\nTRUNCATE_OK\r\n"
                         b"DIFF_CHANGE_OK\r\nBULK_EXIT=0\r\nkeruba$ ")
        down = b"Keruba power down\n"
        good = expected + b"exit\r\n" + down
        check = SHELL["check_bulk"]
        check(CompletedProcess([], 0, good, b""), expected, down)
        for old, new in ((b"CP_OK", b"/dCP_OK"), (b"CP_OK", b"CP_FAIL"),
                         (b"CP_OK\r\nTAR_OK", b"TAR_OK\r\nCP_OK"),
                         (b"TRUNCATE_OK\r\n", b""), (b"BULK_EXIT=0", b"BULK_EXIT=1"),
                         (b"exit\r\n", b"exit\r\nCP_OK\r\n"), (down, b"")):
            with self.assertRaises(AssertionError):
                check(CompletedProcess([], 0, good.replace(old, new), b""), expected, down)

    def test_task_probe_requires_outputs_both_statuses_and_shutdown(self):
        check = CPIO["check_names"]
        output = CPIO["NAME_EXPECTED"]
        startup = b"[    0.9] Run /init as init process\r\n"
        poweroff = b"[    1.0] reboot: Power down\r\n"
        check("linux", startup + output + poweroff)
        for old, new in ((b"name=0", b"name=1"), (b"exec=0", b"exec=1"),
                         (b"task-name-ok\r\n", b""), (b"execat-groups-ok\r\n", b""),
                         (b"TASK_END", b"TASK_END\r\nTASK_END"), (poweroff, b"")):
            with self.assertRaises(ValueError):
                check("linux", (startup + output + poweroff).replace(old, new))

    def test_pasted_commands_cannot_echo_an_output_marker(self):
        for marker in (b"META_BEGIN", b"META_END", b"META_EXIT="):
            self.assertNotIn(marker, METADATA["COMMANDS"])

    def test_busybox_init_reports_the_resolved_executable(self):
        shown = b"keruba$ " + CPIO["INIT_COMMAND"][:-1] + CPIO["INIT_EXPECTED"]
        raw = shown + b"Keruba power down\n"
        self.assertIn(b"\r\n/bin/busybox\r\n", raw)
        CPIO["check_init"]("keruba", raw)
        for wrong in (b"/init", b"/bin/sh", b""):
            with self.subTest(wrong=wrong), self.assertRaises(ValueError):
                CPIO["check_init"]("keruba", raw.replace(b"/bin/busybox", wrong))

    def test_linux_notice_after_metadata_is_labeled_and_still_rejected(self):
        body = b"\r\n" + METADATA["EXPECTED"]
        notice = b"[    5.092122] hrtimer: interrupt took 17864000 ns\r\n"
        raw = body + notice + METADATA["FINISH"] + b"Keruba power down\n"
        for guest, outcome in (("linux", "reference-error"), ("keruba", "mismatch")):
            record = {"name": f"{guest}-2"}
            with self.subTest(guest=guest), self.assertRaisesRegex(ValueError, f"{guest}-2 {outcome}"):
                CPIO["check_guest_output"](record, guest, METADATA["check"], raw)
            self.assertEqual(record["result"], outcome)
            self.assertIn(f"serial byte {len(body)}", record["detail"])
            self.assertIn("hrtimer: interrupt took 17864000 ns", record["detail"])

    def test_metadata_still_requires_unique_markers_and_final_status(self):
        transcript = METADATA["EXPECTED"]
        status = METADATA["FINISH"]
        poweroff = b"Keruba power down\n"
        check = METADATA["check"]
        check("keruba", b"\r\n" + transcript + status + poweroff)
        # check-20261230-09 echoed a suffix beginning exactly at META_END.
        for invalid in (transcript.replace(b" (deleted)", b"") + status,
                        transcript.replace(b"old-dir/readlink", b"/bin/busybox") + status,
                        transcript.replace(b"moved-sh (deleted)", b"moved-sh") + status,
                        b"META_END\r\n" + transcript + status, status + transcript,
                        transcript + b"keruba$ META_EXIT=1\r\n" + status, transcript + status + status,
                        transcript + b"unexpected\r\n" + status, transcript + status + b"unexpected\r\n",
                        transcript + status.replace(b"META_EXIT=0", b"META_EXIT=1")):
            with self.assertRaises(ValueError):
                check("keruba", b"\r\n" + invalid + poweroff)


class ObservationTests(unittest.TestCase):
    def test_parse_independent_streams_file_effects_and_signal(self):
        self.assertEqual(PARSE(frames_for_observation(EXPECTED)), EXPECTED)

    def test_wrong_stdout_byte_is_a_mismatch(self):
        observed = deepcopy(EXPECTED)
        observed["cases"]["m3-write-exit"]["stdout_hex"] = b"KERUBa M3\0\n".hex()
        with self.assertRaisesRegex(RUN_ERROR, "m3-write-exit: stdout_hex"):
            COMPARE(EXPECTED, PARSE(frames_for_observation(observed)))

    def test_wrong_status_is_a_mismatch(self):
        observed = deepcopy(EXPECTED)
        observed["cases"]["busybox-false"]["status"] = ["exit", 0]
        with self.assertRaisesRegex(RUN_ERROR, "busybox-false: status"):
            COMPARE(EXPECTED, PARSE(frames_for_observation(observed)))

    def test_missing_stderr_eof_is_a_harness_error(self):
        raw = frames_for_observation(EXPECTED)
        raw = raw.replace(PREFIX + b"eof stderr 0\r\n", b"", 1)
        with self.assertRaisesRegex(OBS_ERROR, "busybox-true"):
            PARSE(raw)

    def test_after_eof_data_is_rejected(self):
        raw = frames_for_observation(EXPECTED)
        eof = PREFIX + b"eof stderr 0\r\n"
        raw = raw.replace(eof, eof + PREFIX + b"data stderr 00\r\n", 1)
        with self.assertRaisesRegex(OBS_ERROR, "after stderr EOF"):
            PARSE(raw)

    def test_wrong_symlink_target_is_a_mismatch(self):
        observed = deepcopy(EXPECTED)
        observed["cases"]["busybox-files"]["effects"]["/tmp/m4/link"]["data_hex"] = b"other".hex()
        with self.assertRaisesRegex(RUN_ERROR, "busybox-files: effects"):
            COMPARE(EXPECTED, PARSE(frames_for_observation(observed)))

    def test_truncated_interactive_end_is_a_harness_error(self):
        raw = frames_for_observation(EXPECTED)
        with self.assertRaisesRegex(OBS_ERROR, "truncated"):
            PARSE(raw[:-1])

    def test_interactive_command_must_execute(self):
        raw = frames_for_observation(EXPECTED)
        raw = raw.replace(b"\r\nALIVE seen 130\r\n", b"\r\n", 1)
        with self.assertRaisesRegex(RUN_ERROR, "interactive: transcript_hex"):
            COMPARE(EXPECTED, PARSE(raw))

    def test_only_exact_deferred_exit_can_be_a_policy_rejection(self):
        observed = deepcopy(EXPECTED)
        deferred = observed["cases"]["m3-deferred-call"]
        deferred["status"] = ["exit", 77]
        with self.assertRaisesRegex(RUN_ERROR, "m3-deferred-call: status"):
            COMPARE(EXPECTED, observed)
        self.assertEqual(COMPARE(EXPECTED, observed, True), ["m3-deferred-call"])
        deferred["stdout_hex"] = "00"
        with self.assertRaisesRegex(RUN_ERROR, "m3-deferred-call: stdout_hex, status"):
            COMPARE(EXPECTED, observed, True)

    def test_deferred_policy_requires_linux_success_and_keruba_rejection(self):
        with self.assertRaisesRegex(RUN_ERROR, "m3-deferred-call"):
            COMPARE(EXPECTED, deepcopy(EXPECTED), True)
        linux_wrong = deepcopy(EXPECTED)
        linux_wrong["cases"]["m3-deferred-call"]["status"] = ["exit", 77]
        with self.assertRaisesRegex(RUN_ERROR, "m3-deferred-call"):
            COMPARE(linux_wrong, deepcopy(EXPECTED), True)

    def test_extra_fields_never_disappear(self):
        observed = deepcopy(EXPECTED)
        observed["cases"]["busybox-true"]["unexpected"] = 1
        with self.assertRaisesRegex(RUN_ERROR, "busybox-true"):
            COMPARE(EXPECTED, observed)

    def test_unframed_batch_bytes_are_rejected(self):
        raw = frames_for_observation(EXPECTED)
        raw = raw.replace(PREFIX + b"case busybox-true\r\n", b"unexpected\r\n" + PREFIX + b"case busybox-true\r\n", 1)
        with self.assertRaises(OBS_ERROR):
            PARSE(raw)

    def test_one_linux_timer_notice_between_frames_is_retained(self):
        raw = frames_for_observation(EXPECTED)
        notice = b"[    3.871646] hrtimer: interrupt took 11330000 ns\r\n"
        frame = PREFIX + b"case busybox-true\r\n"
        changed = raw.replace(frame, frame + notice, 1)
        with self.assertRaises(OBS_ERROR):
            PARSE(changed)
        notices = []
        self.assertEqual(PARSE(changed, linux_notices=notices), EXPECTED)
        self.assertEqual(notices, [{"line": changed.splitlines().index(notice[:-2]) + 1,
                                    "text": notice[:-2].decode("ascii")}])
        for extra in (notice * 2, notice[16:], notice.replace(b"11330000", b"0"),
                      notice.replace(b" ns", b" ns extra"), notice.replace(b"\r\n", b"\n"),
                      notice.replace(b"hrtimer", b"other")):
            with self.subTest(extra=extra), self.assertRaises(OBS_ERROR):
                PARSE(raw.replace(frame, frame + extra, 1), linux_notices=[])
        with self.assertRaises(OBS_ERROR):
            PARSE(raw.replace(frame, frame[:-3] + notice + frame[-3:], 1), linux_notices=[])
        interactive = raw.replace(b"^Cseen\r\n", b"^Cseen\r\n" + notice, 1)
        with self.assertRaises(RUN_ERROR):
            COMPARE(EXPECTED, PARSE(interactive, linux_notices=[]))

    def test_duplicate_ready_or_extra_prompt_is_not_normalized_away(self):
        raw = frames_for_observation(EXPECTED)
        for duplicate in (b"READY\r\n", b"READY", b"keruba$ "):
            mutated = raw.replace(b"^Cseen\r\n", b"^Cseen\r\n" + duplicate, 1)
            with self.assertRaises(RUN_ERROR):
                COMPARE(EXPECTED, PARSE(mutated))

    def test_reordered_interrupt_echo_is_a_mismatch(self):
        # The second Linux boot of check-20261230-08 printed the newline
        # before the echo even with the full delay and the right exit code.
        expected = b"READY\r\n^C\r\nkeruba$ "
        reordered = b"READY\r\n\r\n^Ckeruba$ "
        loop = RUNNER["expected_observation"](original_loop=True)
        raw = frames_for_observation(loop)
        self.assertEqual(raw.count(expected), 1)
        observed = PARSE(raw.replace(expected, reordered))
        self.assertEqual(observed["interactive"]["status"], ["exit", 7])
        with self.assertRaisesRegex(RUN_ERROR, "interactive: transcript_hex"):
            COMPARE(loop, observed)

    def test_terminal_echo_releases_only_the_pending_sigint_trap(self):
        drive = RUNNER["DRIVE"]
        self.assertEqual(drive[1:3], RUNNER["LOOP_DRIVE"][1:3])
        self.assertEqual(drive[2], (b"\r\nREADY\r\n", b"\x03"))
        self.assertEqual(drive[3], (b"^C", b"seen\n"))
        raw = frames_for_observation(EXPECTED)
        for old, new in ((b"^Cseen", b"seen"), (b"^Cseen", b"seen^C"),
                         (b"^Cseen", b"^C^Cseen"), (b"ALIVE seen 130", b"ALIVE seen 0"),
                         (b"ALIVE seen 130", b"ALIVE  130")):
            with self.subTest(new=new):
                self.assertEqual(raw.count(old), 1)
                with self.assertRaisesRegex(RUN_ERROR, "interactive: transcript_hex"):
                    COMPARE(EXPECTED, PARSE(raw.replace(old, new)))

    def test_reference_transcript_error_has_a_byte_offset_and_remains_a_failure(self):
        original = RUNNER["INTERACTIVE_EXPECTED"]
        offset = original.index(b"^Cseen\r\n")
        changed = original.replace(b"^Cseen\r\n", b"seen\r\n^C", 1)
        actual = deepcopy(EXPECTED)
        actual["interactive"]["transcript_hex"] = changed.hex()
        with self.assertRaises(RUN_ERROR) as caught:
            COMPARE(EXPECTED, actual)
        for reference, state in ((True, "reference-error"), (False, "mismatch")):
            record = {}
            RUNNER["record_failure"](record, caught.exception, reference=reference)
            self.assertEqual(record["result"], state)
            self.assertIn(f"byte {offset}, expected {original[offset:offset + 24]!r}", record["detail"])
            self.assertIn(f"observed {changed[offset:offset + 24]!r}", record["detail"])
            for name, result in (("ObservationTimeout", "timeout"), ("ObservationError", "harness-error")):
                RUNNER["record_failure"](record, RUNNER[name]("stopped"), reference=reference)
                self.assertEqual(record["result"], result)

    def test_truncated_and_malformed_transcript_diagnostics(self):
        difference = RUNNER["transcript_difference"]
        self.assertIn("byte 1, expected b'B', observed b''", difference("4142", "41"))
        self.assertIn("byte 1, expected b'', observed b'B'", difference("41", "4142"))
        self.assertIn("invalid", difference("41", None))
        self.assertIn("invalid", difference("41", "01zz"))

    def test_interactive_line_endings_are_not_normalized(self):
        raw = frames_for_observation(EXPECTED).replace(b"HELLO\r\n", b"HELLO\n", 1)
        with self.assertRaises(RUN_ERROR):
            COMPARE(EXPECTED, PARSE(raw))

    def test_matching_omission_is_still_rejected(self):
        incomplete = deepcopy(EXPECTED)
        del incomplete["cases"]["m3-deferred-call"]
        with self.assertRaisesRegex(RUN_ERROR, "omits"):
            COMPARE(incomplete, deepcopy(incomplete))

    def test_duplicate_collection_boundary_is_rejected(self):
        raw = frames_for_observation(EXPECTED)
        for marker in (PREFIX + b"begin\r\n", PREFIX + b"interactive\r\n",
                       PREFIX + b"interactive-end\r\n", PREFIX + b"end\r\n"):
            with self.subTest(marker=marker):
                mutated = raw.replace(marker, marker + marker, 1)
                with self.assertRaises(OBS_ERROR):
                    PARSE(mutated)

    def test_protocol_requires_crlf_and_exact_interactive_bytes(self):
        raw = frames_for_observation(EXPECTED)
        raw = raw.replace(PREFIX + b"case busybox-true\r\n", PREFIX + b"case busybox-true\n", 1)
        with self.assertRaises(OBS_ERROR):
            PARSE(raw)

    def test_timing_record_must_show_full_pause(self):
        validate = RUNNER["validate_timings"]
        pause = RUNNER["INTERRUPT_PAUSE_NS"]
        timings = [{"phase": i, "marker_ns": i * (pause + 1),
                    "sent_ns": i * (pause + 1) + (pause if i == 2 else 0)} for i in range(len(RUNNER["DRIVE"]))]
        validate(timings)
        validate(timings[:-1], drive=RUNNER["LOOP_DRIVE"])
        with self.assertRaisesRegex(RUN_ERROR, "incomplete"):
            validate(timings, drive=RUNNER["LOOP_DRIVE"])
        for phase, field, value in ((3, "phase", 2), (3, "marker_ns", timings[2]["sent_ns"] - 1),
                                    (0, "phase", False), (0, "marker_ns", -1)):
            with self.subTest(phase=phase, field=field):
                broken = deepcopy(timings)
                broken[phase][field] = value
                with self.assertRaisesRegex(RUN_ERROR, "not monotonic"):
                    validate(broken)
        early = deepcopy(timings)
        early[2]["sent_ns"] -= 1
        with self.assertRaisesRegex(RUN_ERROR, "required pause"):
            validate(early)
        with self.assertRaisesRegex(RUN_ERROR, "incomplete"):
            validate(timings[:-1])
        extra = deepcopy(timings)
        extra[1]["ignored"] = True
        with self.assertRaisesRegex(RUN_ERROR, "fields"):
            validate(extra)

    def test_keruba_powerdown_and_fault_are_transport_checks(self):
        raw = (
            b"Keruba arm64 / FDT 0x1234\nKeruba initrd 0x12..0x34, 512 frames\n"
            b"Keruba EL0 /init entry=0x10 sp=0x20\n" + frames_for_observation(EXPECTED)
        )
        check = RUNNER["check_keruba_transport"]
        check(raw + b"Keruba power down\n", 0)
        with self.assertRaisesRegex(OBS_ERROR, "power down"):
            check(raw, 0)
        with self.assertRaisesRegex(OBS_ERROR, "Keruba error"):
            check(raw + b"Keruba fault ESR 0x123\nKeruba power down\n", 0)

    def test_linux_cpu_count_must_match_the_command_exactly_once(self):
        check = RUNNER["check_linux_transport"]
        cpu = b"[    0.2] SMP: Total of 2 processors activated.\r\n"
        raw = (
            b"[    0.0] Linux version " + RUNNER["LINUX_VERSION"].encode() + b" (test)\r\n"
            + cpu + frames_for_observation(EXPECTED) + b"[    1.0] reboot: Power down\r\n"
        )
        check(raw, 0, cpus=2)
        for count in (1, 3, 4):
            with self.assertRaisesRegex(OBS_ERROR, "CPU count"):
                check(raw, 0, cpus=count)
        for invalid in (b"", cpu * 2, cpu.split(b"] ")[1]):
            with self.assertRaisesRegex(OBS_ERROR, "CPU count"):
                check(raw.replace(cpu, invalid), 0, cpus=2)

    def test_drained_ids_cover_the_stop_sample_once_per_secondary(self):
        counters = [
            b"Keruba SMP outstanding_at_stop=2",
            b"Keruba SMP cpu=0 runs=10 timer=1",
            b"Keruba SMP cpu=1 runs=2 timer=0 drained_tid=4",
            b"Keruba SMP cpu=2 runs=1 timer=0 drained_tid=5",
            b"Keruba SMP parked=2 migrations=4 overlap_ns=42",
        ]
        parse = RUNNER["parse_keruba_shutdown"]
        self.assertEqual(parse(counters, 3)["per_cpu"][2]["drained_tid"], 5)
        with self.assertRaises(OBS_ERROR):
            RUNNER["check_keruba_shutdown"](counters, 3, init_may_run=True)
        for index, old, new in ((0, b"=2", b"=1"), (3, b" drained_tid=5", b""),
                                (3, b"=5", b"=4"), (3, b"=5", b"=05"),
                                (1, b"timer=1", b"timer=1 drained_tid=1")):
            changed = counters.copy()
            changed[index] = changed[index].replace(old, new)
            with self.subTest(changed=changed), self.assertRaises(OBS_ERROR):
                parse(changed, 3)

    def test_smp_requires_exact_cpu_diagnostics_outside_the_frozen_corpus(self):
        raw = (
            b"Keruba arm64 / FDT 0x1234\nKeruba initrd 0x12..0x34, 512 frames\n"
            b"Keruba EL0 /init entry=0x10 sp=0x20\nKeruba SMP online=2\n"
            + frames_for_observation(EXPECTED) +
            b"Keruba SMP outstanding_at_stop=0\n"
            b"Keruba SMP cpu=0 runs=10 timer=1\nKeruba SMP cpu=1 runs=2 timer=0\n"
            b"Keruba SMP parked=1 migrations=4 overlap_ns=42\nKeruba power down\n"
        )
        check = RUNNER["check_keruba_transport"]
        check(raw, 0, cpus=2)
        self.assertEqual(RUNNER["parse_serial"](raw), EXPECTED)
        for count in (1, 3, 4):
            with self.assertRaises(OBS_ERROR):
                check(raw, 0, cpus=count)
        for old, new in ((b"online=2", b"online=1"), (b"parked=1", b"parked=0"),
                         (b"runs=10 timer=1", b"runs=0 timer=0"),
                         (b"cpu=1", b"cpu=0"), (b"timer=0", b"timer=3"),
                         (b"at_stop=0", b"at_stop=1"), (b"cpu=1", b"extra\ncpu=1")):
            with self.subTest(field=old), self.assertRaises(OBS_ERROR):
                check(raw.replace(old, new), 0, cpus=2)


class ArchiveTests(unittest.TestCase):
    def test_archive_expectation_metadata_has_explicit_exact_formats(self):
        classify = RUNNER["archive_expectation_format"]
        current = deepcopy(EXPECTED)
        drive = RUNNER["archive_drive"]
        self.assertEqual(classify({"expected_observation": current}, False), RUNNER["ACK_FORMAT"])
        self.assertEqual(drive(RUNNER["ACK_FORMAT"]), RUNNER["DRIVE"])
        loop = RUNNER["expected_observation"](original_loop=True)
        self.assertEqual(classify({"expected_observation": loop}, False), "raw-crlf")
        for label in ("raw-crlf", "legacy-lf-metadata-only", "frozen-initial-no-embedded-expectation"):
            self.assertEqual(drive(label), RUNNER["LOOP_DRIVE"])
        self.assertEqual(RUNNER["expected_observation"](True)["interactive"], loop["interactive"])
        for old, new in ((current, loop), (loop, current)):
            with self.assertRaisesRegex(RUN_ERROR, "interactive: transcript_hex"):
                COMPARE(old, new)
        with self.assertRaisesRegex(RUN_ERROR, "unknown interactive protocol"):
            drive("unexpected")
        legacy = deepcopy(current)
        legacy["interactive"]["transcript_hex"] = RUNNER["LEGACY_INTERACTIVE_EXPECTED"].hex()
        self.assertEqual(classify({"expected_observation": legacy}, False), "legacy-lf-metadata-only")
        legacy["cases"]["busybox-false"]["status"] = ["exit", 0]
        with self.assertRaisesRegex(RUN_ERROR, "corpus differs"):
            classify({"expected_observation": legacy}, False)
        self.assertEqual(classify({}, True), "frozen-initial-no-embedded-expectation")
        with self.assertRaisesRegex(RUN_ERROR, "unexpected expectations"):
            classify({"expected_observation": current}, True)

    def test_newc_keeps_file_ownership_separate_from_device_numbers(self):
        archive = PACK([ENTRY("owned", 0o100640, uid=19, gid=42)])
        self.assertEqual(archive[22:38], b"000000130000002a")
        self.assertEqual(archive[78:94], b"0" * 16)

    def test_newc_is_deterministic_with_aligned_trailer(self):
        entries = [ENTRY("bin", 0o40755), ENTRY("bin/sh", 0o120777, b"busybox")]
        archive = PACK(entries)
        self.assertEqual(archive, PACK(entries))
        self.assertEqual(len(archive) % 512, 0)
        self.assertEqual(archive[:6], b"070701")
        trailer = archive.index(b"TRAILER!!!\0")
        self.assertEqual((trailer - 110) % 4, 0)
        self.assertFalse(any(archive[trailer + len(b"TRAILER!!!\0"):]))


if __name__ == "__main__":
    unittest.main()
