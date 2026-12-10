#!/usr/bin/env python3
"""Fixture-only tests for scripts/m2b_direct_parent.c.

Every build and every fixture here is created fresh inside one uniquely named
scratch directory per test (mkdtemp: created and named in one step, so nothing
pre-existing is ever adopted), and cleanup is registered at creation so a
failure removes only what this process just made. The parent binary is always
compiled from the unchanged repository source with compile-time literals; the
child is one small benign stand-in built with the local toolchain, never the
actual verifier, a policy helper, the collector or QEMU. Nothing here starts a
capture session, opens a console, reads a record, uses a clock source beyond
the parent's own monotonic budget, or needs an operator.

    python3 -B scripts/m2b_direct_parent_test.py

The tests cover the disarm refusal, the exact success contract (raw clean
status, exactly `pass\\n`, stdout EOF, empty stderr EOF), the closed refusal
set for status/bytes/stderr/exec, the finite budget with owned termination and
reap, direct ownership and the exact child standard descriptors, two offline
source mutations that must change the observed outcome (proving the EOF and
status checks are live), and a structural check that the single owned reap
sits in the shared teardown every post-fork refusal jumps to, with no return
between the fork and that label. A fault between the fork and the drain loop
(setup, exec, deadline, io) cannot be forced deterministically from a benign
stand-in, so that routing is pinned structurally rather than by behaviour.
They also lint the source and the built binary for extra spawn, socket,
privilege and time primitives.

NON-CLAIMS: this is a fixture cut only. It has no console, tty, termios,
STOP/ACCEPT parser or registration, operator, record, custody, UTC or clock
source, release table, actual verifier, policy helper, collector, QEMU or
capture authority, and no second child. `verified` is one process-local
observation line, not a grant or transferable eligibility token, and a
refusal is not a claim about the child's own cleanup beyond this process's
direct child. The stand-ins are not the verifier and are not approved input.
"""

import os
import subprocess
import sys
import tempfile
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SOURCE = os.path.join(HERE, "m2b_direct_parent.c")
CLANG = "/usr/bin/clang"
NM = "/usr/bin/nm"
SCRATCH = "/private/tmp"
FLAGS = ("-arch", "arm64", "-std=c11", "-Os", "-Wall", "-Wextra",
         "-Werror")

# One benign stand-in program, one behaviour per compiled mode. It never
# touches a repository path, a policy helper or any other command.
STANDIN_SOURCE = '''
#define _DARWIN_C_SOURCE 1
#include <fcntl.h>
#include <stdio.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#ifndef STANDIN_MODE
#error "STANDIN_MODE must be defined"
#endif

#if STANDIN_MODE != 9
static void put1(const char *s, size_t n)
{
    while (n != 0u) {
        ssize_t w = write(1, s, n);
        if (w <= 0)
            _exit(90);
        s += (size_t)w;
        n -= (size_t)w;
    }
}
#endif

#if STANDIN_MODE == 8 || STANDIN_MODE == 9
static char kind(mode_t m)
{
    if (S_ISCHR(m))
        return 'c';
    if (S_ISFIFO(m))
        return 'p';
    if (S_ISREG(m))
        return 'r';
    return '?';
}

static void record(const char *path)
{
    struct stat s0, s1, s2;
    char text[192];
    int fd, n;
    if (fstat(0, &s0) != 0 || fstat(1, &s1) != 0 || fstat(2, &s2) != 0)
        _exit(91);
    n = snprintf(text, sizeof text,
                 "pid=%ld ppid=%ld fd0=%c:%llu fd1=%c:%llu fd2=%c:%llu\\n",
                 (long)getpid(), (long)getppid(), kind(s0.st_mode),
                 (unsigned long long)s0.st_ino, kind(s1.st_mode),
                 (unsigned long long)s1.st_ino, kind(s2.st_mode),
                 (unsigned long long)s2.st_ino);
    if (n <= 0 || (size_t)n >= sizeof text)
        _exit(92);
    fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd < 0)
        _exit(93);
    if (write(fd, text, (size_t)n) != (ssize_t)n)
        _exit(94);
    if (close(fd) != 0)
        _exit(95);
}
#endif

int main(void)
{
#if STANDIN_MODE == 1
    put1("pass\\n", 5);
    return 0;
#elif STANDIN_MODE == 2
    {
        struct timespec ts = {0, 50000000};
        (void)nanosleep(&ts, NULL);
    }
    put1("pass\\n", 5);
    return 0;
#elif STANDIN_MODE == 3
    put1("pass", 4);
    return 0;
#elif STANDIN_MODE == 4
    put1("pass\\nextra\\n", 11);
    return 0;
#elif STANDIN_MODE == 5
    put1("pass\\n", 5);
    (void)write(2, "x", 1);
    return 0;
#elif STANDIN_MODE == 6
    put1("pass\\n", 5);
    return 7;
#elif STANDIN_MODE == 7
    put1("pass\\n", 5);
    {
        struct timespec slow = {10, 0};
        (void)nanosleep(&slow, NULL);
    }
    return 0;
#elif STANDIN_MODE == 8
    record("owner.txt");
    put1("pass\\n", 5);
    return 0;
#elif STANDIN_MODE == 9
    record("owner.txt");
    {
        struct timespec slow = {10, 0};
        (void)nanosleep(&slow, NULL);
    }
    return 0;
#else
#error "unknown STANDIN_MODE"
#endif
}
'''


def stat_identity(path):
    st = os.lstat(path)
    return (st.st_dev, st.st_ino)


class OwnedDir:
    """A directory this process created, removed only while it is still ours."""

    def __init__(self, prefix):
        self.path = tempfile.mkdtemp(prefix=prefix, dir=SCRATCH)
        self.identity = stat_identity(self.path)

    def live(self):
        try:
            return stat_identity(self.path) == self.identity
        except FileNotFoundError:
            return False

    def close(self):
        if self.identity is None:
            return
        try:
            current = stat_identity(self.path)
        except FileNotFoundError:
            current = None
        if current is not None and current != self.identity:
            self.identity = None
            raise RuntimeError("refusing to remove a replaced object: " +
                               self.path)
        if current is not None:
            _remove(self.path)
        self.identity = None

    def __enter__(self):
        return self

    def __exit__(self, *unused):
        self.close()
        return False


def _remove(path):
    """Remove a tree this process owns, never following a link."""
    if os.path.islink(path) or not os.path.isdir(path):
        try:
            os.unlink(path)
        except FileNotFoundError:
            pass
        return
    os.chmod(path, 0o700)
    for name in os.listdir(path):
        _remove(os.path.join(path, name))
    os.rmdir(path)


def compile_program(argv, cwd=None):
    proc = subprocess.run([CLANG, *argv], cwd=cwd, stdin=subprocess.DEVNULL,
                          capture_output=True, text=True)
    if proc.returncode != 0:
        raise RuntimeError("compile failed: " + proc.stderr)


class Case:
    """One owned scratch directory holding a stand-in and parent builds."""

    def __init__(self):
        self.dir = OwnedDir("kb-m2b-parent-")
        self.standin_source = os.path.join(self.dir.path, "standin.c")
        with open(self.standin_source, "w", encoding="ascii",
                  newline="\n") as f:
            f.write(STANDIN_SOURCE)
        self._builds = 0

    def standin(self, mode):
        path = os.path.join(self.dir.path, "standin-%d" % mode)
        if not os.path.exists(path):
            compile_program([*FLAGS, "-DSTANDIN_MODE=%d" % mode, "-o", path,
                             self.standin_source])
        return path

    def parent(self, verifier, budget_ms=2000, source=SOURCE, flags=()):
        self._builds += 1
        path = os.path.join(self.dir.path, "parent-%d" % self._builds)
        if verifier is None:
            define = "-DKBP_VERIFIER=NULL"
        else:
            define = '-DKBP_VERIFIER="%s"' % verifier
        compile_program([*FLAGS, *flags, define, "-DKBP_BUDGET_MS=%d" % budget_ms,
                         "-o", path, source])
        return path

    def file(self, name, data=b"", mode=0o600):
        path = os.path.join(self.dir.path, name)
        with open(path, "wb") as f:
            f.write(data)
        os.chmod(path, mode)
        return path

    def entries(self):
        return sorted(os.listdir(self.dir.path))

    def close(self):
        self.dir.close()

    def __enter__(self):
        return self

    def __exit__(self, *unused):
        self.close()
        return False


def run_parent(binary, cwd, argv=(), env=None, timeout=30):
    return subprocess.run([binary, *argv], cwd=cwd, stdin=subprocess.DEVNULL,
                          capture_output=True, env=env, timeout=timeout)


def owner_record(path):
    with open(path, "r", encoding="ascii") as f:
        text = f.read()
    fields = {}
    for token in text.split():
        key, _, value = token.partition("=")
        fields[key] = value
    return fields


def reap_sits_in_the_shared_teardown(text):
    """True when the one owned-reap call is in the single done: teardown that
    every post-fork refusal jumps to, so no refusal can leave a live child."""
    mark = "\ndone:\n"
    call = "kbp_reap(ch.pid, &ch)"
    if text.count(mark) != 1 or text.count(call) != 1:
        return False
    return text.index(call) > text.index(mark)


class ParentTests(unittest.TestCase):
    def setUp(self):
        self.case = Case()
        self.addCleanup(self.case.close)

    def assert_refuse(self, proc, reason):
        self.assertEqual(proc.returncode, 1)
        self.assertEqual(proc.stdout, ("refuse:%s\n" % reason).encode())
        self.assertEqual(proc.stderr, b"")

    def assert_verified(self, proc):
        self.assertEqual(proc.returncode, 0)
        self.assertEqual(proc.stdout, b"verified\n")
        self.assertEqual(proc.stderr, b"")

    def test_disarmed_build_refuses_before_effects(self):
        standin = self.case.standin(8)
        parent = self.case.parent(None, budget_ms=0)
        before = self.case.entries()
        proc = run_parent(parent, self.case.dir.path,
                          env={"KBP_VERIFIER": standin, "KBP_BUDGET_MS": "5000"})
        self.assertEqual(proc.returncode, 2)
        self.assertEqual(proc.stdout, b"")
        self.assertEqual(proc.stderr, b"")
        self.assertEqual(self.case.entries(), before)
        self.assertFalse(os.path.exists(
            os.path.join(self.case.dir.path, "owner.txt")))

    def test_extra_argv_is_a_quiet_usage_refusal(self):
        standin = self.case.standin(8)
        parent = self.case.parent(standin)
        proc = run_parent(parent, self.case.dir.path, argv=("x",))
        self.assertEqual(proc.returncode, 2)
        self.assertEqual(proc.stdout, b"")
        self.assertEqual(proc.stderr, b"")
        self.assertFalse(os.path.exists(
            os.path.join(self.case.dir.path, "owner.txt")))

    def test_exact_pass_is_verified(self):
        standin = self.case.standin(1)
        parent = self.case.parent(standin)
        before = self.case.entries()
        self.assert_verified(run_parent(parent, self.case.dir.path))
        self.assertEqual(self.case.entries(), before)

    def test_slow_verifier_is_verified(self):
        standin = self.case.standin(2)
        parent = self.case.parent(standin)
        self.assert_verified(run_parent(parent, self.case.dir.path))

    def test_repeated_runs_are_independent(self):
        standin = self.case.standin(1)
        parent = self.case.parent(standin)
        for _ in range(3):
            self.assert_verified(run_parent(parent, self.case.dir.path))

    def test_missing_lf_refuses_output(self):
        standin = self.case.standin(3)
        parent = self.case.parent(standin)
        self.assert_refuse(run_parent(parent, self.case.dir.path), "output")

    def test_extra_stdout_refuses_output(self):
        standin = self.case.standin(4)
        parent = self.case.parent(standin)
        self.assert_refuse(run_parent(parent, self.case.dir.path), "output")

    def test_stderr_byte_refuses_stderr(self):
        standin = self.case.standin(5)
        parent = self.case.parent(standin)
        self.assert_refuse(run_parent(parent, self.case.dir.path), "stderr")

    def test_nonzero_status_refuses_status(self):
        standin = self.case.standin(6)
        parent = self.case.parent(standin)
        self.assert_refuse(run_parent(parent, self.case.dir.path), "status")

    def test_non_executable_literal_refuses_exec(self):
        literal = self.case.file("not-executable", b"not a program\n", 0o644)
        parent = self.case.parent(literal)
        self.assert_refuse(run_parent(parent, self.case.dir.path), "exec")

    def test_missing_literal_refuses_exec(self):
        literal = os.path.join(self.case.dir.path, "absent")
        parent = self.case.parent(literal)
        self.assert_refuse(run_parent(parent, self.case.dir.path), "exec")

    def test_relative_literal_refuses_case_before_spawn(self):
        parent = self.case.parent("standin-1")
        proc = run_parent(parent, self.case.dir.path)
        self.assert_refuse(proc, "case")
        self.assertFalse(os.path.exists(
            os.path.join(self.case.dir.path, "owner.txt")))

    def test_zero_budget_literal_refuses_case_before_spawn(self):
        standin = self.case.standin(8)
        parent = self.case.parent(standin, budget_ms=0)
        self.assert_refuse(run_parent(parent, self.case.dir.path), "case")
        self.assertFalse(os.path.exists(
            os.path.join(self.case.dir.path, "owner.txt")))

    def test_hanging_child_hits_the_budget_and_is_reaped(self):
        standin = self.case.standin(9)
        parent = self.case.parent(standin, budget_ms=400)
        started = time.monotonic()
        proc = run_parent(parent, self.case.dir.path)
        elapsed = time.monotonic() - started
        self.assert_refuse(proc, "deadline")
        self.assertLess(elapsed, 3.4)
        fields = owner_record(os.path.join(self.case.dir.path, "owner.txt"))
        pid = int(fields["pid"])
        with self.assertRaises(ProcessLookupError):
            os.kill(pid, 0)

    def test_direct_ownership_and_exact_child_descriptors(self):
        standin = self.case.standin(8)
        parent = self.case.parent(standin)
        popen = subprocess.Popen([parent], cwd=self.case.dir.path,
                                 stdin=subprocess.DEVNULL,
                                 stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE)
        out, err = popen.communicate(timeout=30)
        self.assertEqual(popen.returncode, 0)
        self.assertEqual(out, b"verified\n")
        self.assertEqual(err, b"")
        fields = owner_record(os.path.join(self.case.dir.path, "owner.txt"))
        self.assertEqual(fields["ppid"], str(popen.pid))
        self.assertTrue(fields["fd0"].startswith("c:"), fields)
        self.assertTrue(fields["fd1"].startswith("p:"), fields)
        self.assertTrue(fields["fd2"].startswith("p:"), fields)
        self.assertNotEqual(fields["fd1"], fields["fd2"])
        with self.assertRaises(ProcessLookupError):
            os.kill(int(fields["pid"]), 0)

    def test_output_stays_bounded(self):
        standin = self.case.standin(1)
        parent = self.case.parent(standin)
        for proc in (run_parent(parent, self.case.dir.path),
                     run_parent(self.case.parent(standin), self.case.dir.path,
                                argv=("x",))):
            self.assertLessEqual(len(proc.stdout), 64)
            self.assertEqual(proc.stderr, b"")

    def test_sanitized_build_verifies_and_refuses_cleanly(self):
        san = ("-O1", "-g", "-fno-omit-frame-pointer",
               "-fsanitize=address,undefined")
        good = self.case.parent(self.case.standin(1), flags=san)
        self.assert_verified(run_parent(good, self.case.dir.path))
        bad = self.case.parent(self.case.standin(3), flags=san)
        self.assert_refuse(run_parent(bad, self.case.dir.path), "output")

    def test_binary_imports_only_the_reviewed_primitives(self):
        parent = self.case.parent(self.case.standin(1))
        proc = subprocess.run([NM, "-u", parent], capture_output=True,
                              text=True)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        names = {line.split()[-1] for line in proc.stdout.splitlines()
                 if line.strip()}
        for symbol in ("_fork", "_execve", "_waitpid", "_kill", "_pipe",
                       "_dup2", "_open", "_read", "_write", "_poll",
                       "_fcntl", "_close", "_clock_gettime"):
            self.assertIn(symbol, names)
        forbidden = ("_posix_spawn", "_system", "_popen", "_socket",
                     "_connect", "_bind", "_sendto", "_recvfrom", "_mmap",
                     "_setuid", "_seteuid", "_chmod", "_chown", "_ptrace",
                     "_csrctl", "_unlink", "_rename", "_sigaction")
        for symbol in forbidden:
            self.assertNotIn(symbol, names)

    def test_source_has_one_spawn_site_and_no_extra_primitive(self):
        with open(SOURCE, "r", encoding="ascii") as f:
            text = f.read()
        self.assertEqual(text.count("fork("), 1)
        self.assertEqual(text.count("execve("), 1)
        for token in ("system(", "popen(", "posix_spawn", "sh -c",
                      "/Users/", "/Volumes/", "csrutil"):
            self.assertNotIn(token, text)
        self.assertFalse(os.path.exists(
            os.path.join(HERE, "m2b_direct_parent_case.h")))

    def test_mutation_without_writer_close_hits_the_deadline(self):
        with open(SOURCE, "r", encoding="ascii") as f:
            text = f.read()
        anchor = "    (void)close(outp[1]);\n    outp[1] = -1;\n"
        self.assertEqual(text.count(anchor), 1)
        mutant = self.case.file(
            "mutant-a.c",
            text.replace(anchor, "    outp[1] = -1;\n").encode("ascii"), 0o600)
        parent = self.case.parent(self.case.standin(1), budget_ms=500,
                                  source=mutant)
        self.assert_refuse(run_parent(parent, self.case.dir.path), "deadline")

    def test_owned_reap_is_reached_from_every_post_fork_refusal(self):
        with open(SOURCE, "r", encoding="ascii") as f:
            text = f.read()
        self.assertTrue(reap_sits_in_the_shared_teardown(text))
        fork_at = text.index("ch.pid = fork();")
        done_at = text.index("\ndone:\n")
        self.assertNotIn("return ", text[fork_at:done_at])
        block = ("done:\n    if (ch.pid > 0 && ch.reaped == 0) {\n"
                 "        if (kbp_reap(ch.pid, &ch) != 0)\n"
                 "            fault = \"wait\";\n    }\n")
        self.assertEqual(text.count(block), 1)
        loop = "    for (iter = 0;; iter++) {\n"
        self.assertEqual(text.count(loop), 1)
        old_shape = text.replace(block, "done:\n").replace(
            loop, block[len("done:\n"):] + "\n" + loop)
        self.assertFalse(reap_sits_in_the_shared_teardown(old_shape))
        self.assertFalse(reap_sits_in_the_shared_teardown(
            text.replace(block, "done:\n")))

    def test_mutation_without_status_check_verifies_a_nonzero_child(self):
        with open(SOURCE, "r", encoding="ascii") as f:
            text = f.read()
        anchor = ("    if (!WIFEXITED(ch.status) || "
                  "WEXITSTATUS(ch.status) != 0)\n")
        self.assertEqual(text.count(anchor), 1)
        mutant = self.case.file(
            "mutant-b.c",
            text.replace(anchor, "    if (ch.status == -1)\n").encode("ascii"),
            0o600)
        parent = self.case.parent(self.case.standin(6), source=mutant)
        self.assert_verified(run_parent(parent, self.case.dir.path))


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0]], verbosity=2)
