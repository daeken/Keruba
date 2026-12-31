# SPDX-License-Identifier: MIT
"""Exercise latency evidence, persistence and launch checks without booting QEMU."""

import hashlib
import io
import json
from pathlib import Path
import subprocess
import tarfile
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import check


def stamped(*values):
    return check.PREFIX + b" ".join(str(value).encode("ascii") for value in values)


def transcript(guest="keruba", *, concurrent=True):
    lines = [b"boot", stamped("BEGIN")]
    cursor = 1000
    for phase, (count, written) in check.WORK.items():
        ready = cursor + 1 if phase != "baseline" else 0
        lines.append(stamped("PHASE", phase, ready))
        for epoch in range(check.EPOCHS):
            prepared = cursor + 5 if ready else 0
            released = cursor + 10
            cursor = released
            samples = []
            for n in range(check.SAMPLES):
                sent = cursor + 10
                echoed = sent + n + 1
                armed = echoed + 5
                due = armed + check.TIMER_NS
                woke = due + n * 3
                samples.append(stamped("SAMPLE", epoch * check.SAMPLES + n, sent, echoed, armed, due, woke))
                cursor = woke
            if ready:
                entered, finished = ((released + 10, released + 50) if concurrent else (cursor + 1, cursor + 2))
            else:
                entered = finished = 0
            cursor += 4
            lines.append(stamped("EPOCH", epoch, prepared, released, entered, finished, cursor, count, written))
            lines.extend(samples)
        lines.append(stamped("DONE", phase, check.EPOCHS * check.SAMPLES))
    lines.append(stamped("END", len(check.WORK) * check.EPOCHS * check.SAMPLES))
    shutdown = b"[    6.543210] reboot: Power down" if guest == "linux" else b"Keruba power down"
    return b"\r\n".join([*lines, shutdown, b""])


def independent_transcript():
    def v3(*values):
        return stamped(*values).replace(check.PREFIX, check.INDEPENDENT_PREFIX, 1)

    lines = [b"boot", v3("BEGIN")]
    cursor = 1000
    for phase, (operations, written) in check.WORK.items():
        active = phase != "baseline"
        lines.append(v3("PHASE", phase, cursor + 1 if active else 0))
        for epoch in range(check.EPOCHS):
            prepared = cursor + 3 if active else 0
            timer_cursor = cursor + 4
            released = cursor + 16
            entered, finished = (released + 10, released + 4_000_000) if active else (0, 0)
            pipe_cursor = released
            requests, timers = [], []
            for n in range(check.SAMPLES):
                sample = epoch * check.SAMPLES + n
                sent = pipe_cursor + 5
                echoed = sent + (3_000_000 if active and n == 0 else 8)
                requests.append(v3("PIPE", sample, sent, echoed))
                pipe_cursor = echoed
                scheduled, armed = timer_cursor + 2, timer_cursor + 4
                due = scheduled + check.TIMER_NS
                woke = due + (900_000 if active and n == 0 else 7)
                timers.append(v3("TIMER", sample, scheduled, armed, due, woke, 1))
                timer_cursor = woke
            cursor = max(pipe_cursor, timer_cursor, finished) + 1
            lines.append(v3("EPOCH", epoch, prepared, released, entered, finished, cursor, operations, written))
            lines.extend(requests + timers)
        lines.append(v3("DONE", phase, check.EPOCHS * check.SAMPLES))
    total = len(check.WORK) * check.EPOCHS * check.SAMPLES
    return b"\n".join([*lines, v3("END", total, total), b"Keruba power down", b""])


def mutate_record(raw, label, offset, replacement):
    lines = raw.split(b"\r\n")
    for i, line in enumerate(lines):
        if line.startswith(check.PREFIX + label + b" "):
            words = line.split(b" ")
            words[offset] = replacement
            lines[i] = b" ".join(words)
            return b"\r\n".join(lines)
    raise AssertionError(label)


def file_bytes(tag, epochs, pages):
    contents = bytearray()
    for epoch in range(epochs):
        for page in range(pages):
            contents.extend((page & 255, page >> 8, epoch, tag))
            contents.extend((tag + 17 * epoch + 7 * page + 13 * i) % 256 for i in range(4, 4096))
    return bytes(contents)


def contents_tar(payloads):
    archive = io.BytesIO()
    with tarfile.open(fileobj=archive, mode="w:") as packed:
        for name, data in payloads.items():
            entry = tarfile.TarInfo(name)
            entry.size = len(data)
            packed.addfile(entry, io.BytesIO(data))
    archive.seek(0)
    return archive


class Measurements(unittest.TestCase):
    def test_nearest_rank_uses_integer_nanoseconds(self):
        self.assertEqual(check.summary([8, 3]), {"count": 2, "p50_ns": 3, "p99_ns": 8, "max_ns": 8})
        self.assertEqual(check.summary(range(100, 0, -1))["p99_ns"], 99)
        self.assertEqual(check.summary(range(1, 129))["p99_ns"], 127)
        for bad in ([], [0, -1]):
            with self.assertRaises(check.ObservationError):
                check.summary(bad)

    def test_four_phases_have_exact_counts_and_overlaps(self):
        for guest in ("keruba", "linux"):
            with self.subTest(guest=guest):
                phases = check.parse_serial(transcript(guest), guest)
                self.assertEqual(tuple(phases), tuple(check.WORK))
                for phase, result in phases.items():
                    self.assertEqual(result["pipe_roundtrip"], {"count": 128, "p50_ns": 8, "p99_ns": 16, "max_ns": 16})
                    self.assertEqual(result["timer_lateness"], {"count": 128, "p50_ns": 21, "p99_ns": 45, "max_ns": 45})
                    self.assertEqual(result["operations"], 8 * check.WORK[phase][0])
                    self.assertEqual(result["bytes"], 8 * check.WORK[phase][1])
                    self.assertEqual(result["overlap"]["epochs"], 0 if phase == "baseline" else 8)
                    self.assertEqual(result["overlap"]["pipe_intervals"], 0 if phase == "baseline" else 8)
                    if phase == "baseline":
                        self.assertIsNone(result["overlap"]["timer_lateness"])
                    else:
                        self.assertEqual(result["overlap"]["timer_intervals"], 8)
                        self.assertEqual(result["overlap"]["timer_lateness"]["max_ns"], 0)

    def test_rejects_missing_work_overlap_even_with_correct_completion_counts(self):
        with self.assertRaisesRegex(check.ObservationError, "no measured overlap for fsync"):
            check.parse_serial(transcript(concurrent=False), "keruba")

    def test_independent_timer_can_expire_during_an_outstanding_pipe_request(self):
        report = check.parse_serial(independent_transcript(), "keruba")
        fsync = report["fsync"]
        self.assertEqual(fsync["timer_mode"], "independent-timerfd")
        sample = fsync["epochs"][0]["samples"][0]
        self.assertLess(sample["timer_armed_ns"], sample["sent_ns"])
        self.assertLess(sample["timer_woke_ns"], sample["echoed_ns"])
        self.assertEqual(fsync["timer_lateness"]["p99_ns"], 900_000)
        self.assertEqual(fsync["pipe_roundtrip"]["p99_ns"], 3_000_000)
        self.assertGreater(fsync["overlap"]["armed_timer_intervals"], 0)

    def test_independent_report_requires_arm_receipt_and_exact_expiration_counts(self):
        raw = independent_transcript()
        frames = raw.split(b"\n")
        first = next(n for n, line in enumerate(frames) if line.startswith(check.INDEPENDENT_PREFIX + b"TIMER 0 "))
        timer = frames[first].split(b" ")
        for field, replacement in ((5, b"1020"), (8, b"2")):
            bad = frames.copy()
            changed = timer.copy()
            changed[field] = replacement
            bad[first] = b" ".join(changed)
            with self.subTest(field=field), self.assertRaises(check.ObservationError):
                check.parse_serial(b"\n".join(bad), "keruba")
        for bad in (raw.replace(b"END 512 512", b"END 512 511"),
                    raw.replace(check.INDEPENDENT_PREFIX + b"TIMER 0 ", check.PREFIX + b"TIMER 0 ", 1)):
            with self.assertRaises(check.ObservationError):
                check.parse_serial(bad, "keruba")

    def test_rejects_malformed_evidence_and_unclean_shutdown(self):
        serial = transcript()
        mutations = (
            serial[:-2],
            serial.replace(stamped("BEGIN"), stamped("FAIL", "baseline", 77)),
            serial.replace(stamped("PHASE", "baseline", 0), stamped("PHASE", "bogus", 0)),
            serial.replace(stamped("DONE", "baseline", 128), stamped("DONE", "baseline", 127)),
            serial.replace(stamped("END", 512), stamped("END", 511)),
            serial.replace(stamped("END", 512), stamped("END", 512) + b"\r\n" + stamped("BEGIN")),
            mutate_record(serial, b"SAMPLE", 3, b"1"),
            mutate_record(serial, b"SAMPLE", 4, b"-1"),
            mutate_record(serial, b"SAMPLE", 4, b"18446744073709551616"),
            mutate_record(serial, b"SAMPLE", 7, b"000000"),
            mutate_record(serial, b"SAMPLE", 8, b"5"),
            mutate_record(serial, b"EPOCH", 9, b"1"),
            serial.replace(b"Keruba power down", b"Keruba disk shutdown errno 5\r\nKeruba power down"),
            serial.replace(b"Keruba power down", b"Keruba init wait status 3\r\nKeruba power down"),
            serial.replace(b"Keruba power down", b"Keruba power down\r\nextra"),
        )
        for index, altered in enumerate(mutations):
            with self.subTest(index=index), self.assertRaises(check.ObservationError):
                check.parse_serial(altered, "keruba")


class DiskAndLaunch(unittest.TestCase):
    def test_offline_verifier_checks_the_whole_data_stream(self):
        epochs = 2
        configuration = {"fsync.bin": (17, 2 * check.PAGE), "shared.bin": (29, check.PAGE)}
        payloads = {"fsync.bin": file_bytes(17, epochs, 2), "shared.bin": file_bytes(29, epochs, 1)}
        with patch.multiple(check, EPOCHS=epochs, DATA_FILES=configuration):
            checked = check.verify_data(contents_tar(payloads))
            for name, contents in payloads.items():
                self.assertEqual(checked[name], {"bytes": len(contents), "sha256": hashlib.sha256(contents).hexdigest()})
            first = payloads["fsync.bin"]
            for mutation in (first[:check.PAGE], first[:-1] + bytes([first[-1] ^ 1]), first[check.PAGE:] + first[:check.PAGE]):
                with self.assertRaises(check.ObservationError):
                    check.verify_data(contents_tar({**payloads, "fsync.bin": mutation}))
            with self.assertRaises(check.ObservationError):
                check.verify_data(contents_tar({"fsync.bin": first}))

    def test_server_launch_is_private_writable_root_in_both_architectures(self):
        for arch in ("aarch64", "x86_64"):
            command = check.command("qemu", Path("/kernel"), Path("/capture/root.img"), arch, 4, None)
            root = json.loads(command[command.index("-blockdev") + 1])
            self.assertFalse(root["read-only"])
            self.assertFalse(root["file"]["read-only"])
            self.assertEqual(root["file"]["filename"], "/capture/root.img")
            self.assertIn("rootfstype=ext4 rw init=/sbin/init", command[command.index("-append") + 1])
            self.assertEqual(command[command.index("-smp") + 1], "4")
            self.assertNotIn("-initrd", command)
            self.assertIn("restrict=on", command[command.index("-netdev") + 1])

    def test_offline_check_only_follows_valid_clean_capture(self):
        full = transcript()
        for failure in (None, "no end", "timeout", "stderr", "qemu status"):
            with TemporaryDirectory() as temp, self.subTest(failure=failure):
                directory = Path(temp)
                disk = directory / "root.img"
                disk.write_bytes(b"disk")

                def process(argv, *, stdout, stderr, **_):
                    stdout.write(full if failure != "no end" else full[:-30])
                    if failure == "timeout":
                        raise subprocess.TimeoutExpired(argv, 9)
                    if failure == "stderr":
                        stderr.write(b"QEMU error\n")
                    return subprocess.CompletedProcess(argv, int(failure == "qemu status"))

                with patch.object(check.subprocess, "run", side_effect=process), patch.object(check, "disk_check", return_value={}) as offline:
                    captured = check.capture(directory, ["qemu"], "keruba", disk, 9, False)
                self.assertEqual("error" in captured, failure is not None)
                self.assertEqual(offline.call_count, int(failure is None))
                self.assertIn("serial.log", captured["logs"])


if __name__ == "__main__":
    unittest.main()
