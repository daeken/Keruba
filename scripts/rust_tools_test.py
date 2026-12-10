#!/usr/bin/env python3
"""Host tests for `scripts/rust_tools.py`, the shared compiler choice.

Every case runs an executable this test wrote into a fresh temporary directory
and selected through `RUSTC`, `CARGO_BUILD_RUSTC` or `PATH`. Nothing here runs
QEMU, starts a build or needs a real compiler. What is pinned is the rule the
smoke scripts share (`scripts/x86_smoke.py`, `scripts/smoke.py`,
`scripts/entry_smoke.py`, `scripts/m3_el0_smoke.py` and
`crates/frame-pool/frame_smoke.py`):

* which `rustc` answers, in cargo's own precedence, with the variable named in
  every message and a blank value counting as unset;
* that only a `<tool> <version>` line on the command's stdout is a version - a
  rustup notice, on stdout or stderr, is never quoted as one;
* that a set compiler wrapper is refused before any lookup, so no LLVM tool can
  be located through a compiler that cannot be identified;
* that a disassembler that cannot run, or runs and fails, is a `ToolProblem`
  naming the compiler that chose it, never an empty answer that would read as
  "no such instruction found".

Run with `python3 scripts/rust_tools_test.py`; exit 0 means every case behaved
as reviewed. These cases are the evidence for this module, not any smoke's
green run.
"""

import os
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import rust_tools  # noqa: E402

VARIABLES = ("RUSTC", "CARGO_BUILD_RUSTC", "RUSTC_WRAPPER",
             "RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER")
TRIPLE = "aarch64-unknown-none-softfloat"
VERSION = "rustc 1.100.1 (stub 2026-01-01)"


class Case(unittest.TestCase):
    """A fresh directory, stub executables and a clean compiler environment."""

    def setUp(self):
        # The ambient environment must not decide a case: every compiler
        # variable is cleared before the body, and `PATH` is the only one a body
        # may extend. All six are restored in tearDown.
        self.saved = {name: os.environ.get(name)
                      for name in (*VARIABLES, "PATH")}
        for name in VARIABLES:
            os.environ.pop(name, None)
        self.directories = []

    def tearDown(self):
        for name, value in self.saved.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value
        for directory in reversed(self.directories):
            shutil.rmtree(directory, ignore_errors=True)

    def scratch(self):
        """A directory created and named in one step, removed on teardown."""
        directory = tempfile.mkdtemp(prefix="keruba-rust-tools-")
        self.directories.append(directory)
        return directory

    def stub(self, directory, name, body):
        """A `#!/bin/sh` executable called `name` inside `directory`."""
        os.makedirs(directory, exist_ok=True)
        path = os.path.join(directory, name)
        with open(path, "w", encoding="utf-8") as handle:
            handle.write("#!/bin/sh\n" + body)
        os.chmod(path, 0o755)
        return path

    def setenv(self, **values):
        for name, value in values.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value

    def toolchain(self, objdump_body="echo 'disassembly'\n"):
        """A stub compiler that answers `--print`, and its sibling objdump.

        Returns `(rustc, objdump, bin_dir)`, with `bin_dir` the `bin` directory
        beside the target libdir the stub compiler reports.
        """
        directory = self.scratch()
        libdir = os.path.join(directory, "lib", "rustlib", TRIPLE, "lib")
        os.makedirs(libdir)
        bin_dir = os.path.join(os.path.dirname(libdir), "bin")
        os.makedirs(bin_dir)
        rustc = self.stub(
            directory, "rustc",
            "case \"$1\" in\n--print) echo '%s' ;;\n*) exit 9 ;;\nesac\n"
            % libdir)
        objdump = self.stub(bin_dir, "llvm-objdump", objdump_body)
        return rustc, objdump, bin_dir


class Selection(Case):
    """`rustc_program` follows cargo: `RUSTC`, `CARGO_BUILD_RUSTC`, `PATH`."""

    def test_nothing_set_is_path(self):
        self.assertEqual(rust_tools.rustc_program(),
                         ("rustc", rust_tools.PATH_SOURCE))

    def test_rustc_is_first_and_named(self):
        self.setenv(RUSTC="/opt/compiler/rustc")
        self.assertEqual(rust_tools.rustc_program(),
                         ("/opt/compiler/rustc", "`RUSTC` (/opt/compiler/rustc)"))

    def test_cargo_build_rustc_is_the_second_choice(self):
        self.setenv(CARGO_BUILD_RUSTC="/opt/cargo/rustc")
        program, source = rust_tools.rustc_program()
        self.assertEqual(program, "/opt/cargo/rustc")
        self.assertIn("CARGO_BUILD_RUSTC", source)
        self.assertIn("/opt/cargo/rustc", source)

    def test_rustc_wins_over_cargo_build_rustc(self):
        self.setenv(RUSTC="/opt/compiler/rustc",
                    CARGO_BUILD_RUSTC="/opt/cargo/rustc")
        self.assertEqual(rust_tools.rustc_program()[0], "/opt/compiler/rustc")

    def test_blank_value_counts_as_unset(self):
        self.setenv(RUSTC="   ", CARGO_BUILD_RUSTC="/opt/cargo/rustc")
        self.assertEqual(rust_tools.rustc_program()[0], "/opt/cargo/rustc")

    def test_blank_rustc_with_nothing_else_is_path(self):
        self.setenv(RUSTC="")
        self.assertEqual(rust_tools.rustc_program(),
                         ("rustc", rust_tools.PATH_SOURCE))


class WrapperRefusal(Case):
    """A set wrapper leaves the compiler unidentifiable, so it is refused."""

    def test_no_wrapper_is_no_problem(self):
        self.assertIsNone(rust_tools.wrapper_problem())

    def test_each_wrapper_is_refused(self):
        for name in rust_tools.RUSTC_WRAPPER_VARIABLES:
            with self.subTest(variable=name):
                self.setenv(**{name: "sccache"})
                problem = rust_tools.wrapper_problem()
                self.assertIsNotNone(problem)
                self.assertIn(name, problem)
                self.assertIn("sccache", problem)
                self.setenv(**{name: None})

    def test_message_says_to_unset_it(self):
        self.setenv(RUSTC_WORKSPACE_WRAPPER="/usr/local/bin/wrap")
        self.assertIn("unset", rust_tools.wrapper_problem())
        self.assertIn("/usr/local/bin/wrap", rust_tools.wrapper_problem())

    def test_blank_wrapper_counts_as_unset(self):
        self.setenv(RUSTC_WRAPPER="  \t ")
        self.assertIsNone(rust_tools.wrapper_problem())

    def test_refusal_comes_before_any_lookup(self):
        # The stub compiler records that it ran; a refusal must not ask it.
        directory = self.scratch()
        marker = os.path.join(directory, "asked")
        rustc = self.stub(directory, "rustc", ": > '%s'\n" % marker)
        self.setenv(RUSTC=rustc, RUSTC_WRAPPER="sccache")
        tool, problem = rust_tools.llvm_tool("llvm-nm")
        self.assertIsNone(tool)
        self.assertIn("RUSTC_WRAPPER", problem)
        self.assertFalse(os.path.exists(marker),
                         "a wrapper-chosen compiler was asked for its libdir")


class VersionLine(Case):
    """Only a line whose first word is the tool name counts as a version."""

    def test_a_version_line_is_the_answer(self):
        self.assertEqual(rust_tools.version_line(VERSION + "\n", "rustc"),
                         VERSION)

    def test_a_notice_before_the_version_is_ignored(self):
        text = "info: syncing channel updates for '1.100.1'\n" + VERSION + "\n"
        self.assertEqual(rust_tools.version_line(text, "rustc"), VERSION)

    def test_a_notice_after_the_version_is_ignored(self):
        text = VERSION + "\ninfo: component 'rust-std' is up to date\n"
        self.assertEqual(rust_tools.version_line(text, "rustc"), VERSION)

    def test_a_notice_only_is_not_a_version(self):
        text = "info: syncing channel updates for '1.100.1-aarch64-apple-darwin'\n"
        self.assertIsNone(rust_tools.version_line(text, "rustc"))

    def test_a_line_that_mentions_the_tool_is_not_a_version(self):
        self.assertIsNone(
            rust_tools.version_line("info: rustc 1.100.1 was installed\n", "rustc"))


class CompilerVersion(Case):
    """`compiler_version` reads stdout only and names the selector it used."""

    def test_path_compiler_reports_its_version(self):
        directory = self.scratch()
        self.stub(directory, "rustc", "echo '%s'\n" % VERSION)
        self.setenv(PATH=directory + os.pathsep + self.saved["PATH"])
        self.assertEqual(rust_tools.compiler_version(), (VERSION, None))

    def test_an_override_is_named_as_the_source(self):
        directory = self.scratch()
        rustc = self.stub(directory, "rustc", "echo '%s'\n" % VERSION)
        self.setenv(RUSTC=rustc)
        self.assertEqual(rust_tools.compiler_version(),
                         (VERSION, "`RUSTC` (%s)" % rustc))

    def test_a_notice_on_stderr_is_not_merged(self):
        directory = self.scratch()
        self.stub(directory, "rustc",
                  "echo 'info: syncing channel updates' >&2\n"
                  "echo '%s'\n" % VERSION)
        self.setenv(PATH=directory + os.pathsep + self.saved["PATH"])
        self.assertEqual(rust_tools.compiler_version(), (VERSION, None))

    def test_a_notice_on_stdout_before_the_version(self):
        directory = self.scratch()
        self.stub(directory, "rustc",
                  "echo 'info: syncing channel updates'\n"
                  "echo '%s'\n" % VERSION)
        self.setenv(PATH=directory + os.pathsep + self.saved["PATH"])
        self.assertEqual(rust_tools.compiler_version(), (VERSION, None))

    def test_a_notice_only_reports_no_version(self):
        directory = self.scratch()
        self.stub(directory, "rustc", "echo 'info: syncing channel updates'\n")
        self.setenv(PATH=directory + os.pathsep + self.saved["PATH"])
        line, source = rust_tools.compiler_version()
        self.assertEqual(line, "no `rustc <version>` line on stdout")
        self.assertIsNone(source)

    def test_a_failing_compiler_names_the_selector(self):
        # The returned source is what the smokes print beside the line, so the
        # attribution is not lost even though the reason text carries only the
        # command that failed.
        self.setenv(RUSTC="/nonexistent/rustc")
        line, source = rust_tools.compiler_version()
        self.assertIn("/nonexistent/rustc", line)
        self.assertIn("cannot run", line)
        self.assertEqual(source, "`RUSTC` (/nonexistent/rustc)")

    def test_a_failing_run_quotes_its_first_stderr_line(self):
        directory = self.scratch()
        rustc = self.stub(directory, "rustc",
                          "echo 'compiler exploded' >&2\n"
                          "echo '' >&2\nexit 7\n")
        self.setenv(RUSTC=rustc)
        line, source = rust_tools.compiler_version()
        self.assertIn("failed with exit status 7: compiler exploded", line)
        self.assertEqual(source, "`RUSTC` (%s)" % rustc)


class LlvmTool(Case):
    """The tool comes from the selected compiler's own libdir, or is a problem."""

    def test_tool_lives_beside_the_compilers_libdir(self):
        rustc, objdump, bin_dir = self.toolchain()
        self.setenv(RUSTC=rustc)
        tool, problem = rust_tools.llvm_tool("llvm-objdump")
        self.assertIsNone(problem)
        self.assertEqual(tool, objdump)
        self.assertEqual(rust_tools.llvm_tool("llvm-nm")[0],
                         os.path.join(bin_dir, "llvm-nm"))

    def test_unanswerable_libdir_names_the_selector(self):
        directory = self.scratch()
        rustc = self.stub(directory, "rustc",
                          "echo 'no libdir' >&2\nexit 3\n")
        self.setenv(RUSTC=rustc)
        tool, problem = rust_tools.llvm_tool("llvm-objdump")
        self.assertIsNone(tool)
        self.assertIn("`RUSTC` (%s)" % rustc, problem)
        self.assertIn("exit status 3: no libdir", problem)

    def test_empty_libdir_is_a_problem(self):
        directory = self.scratch()
        rustc = self.stub(directory, "rustc",
                          "case \"$1\" in\n--print) echo '' ;;\n*) exit 9 ;;\nesac\n")
        self.setenv(RUSTC=rustc)
        tool, problem = rust_tools.llvm_tool("llvm-objdump")
        self.assertIsNone(tool)
        self.assertIn("printed an empty path", problem)


class ToolOutput(Case):
    """`llvm_tool_output` returns stdout or raises with the attribution."""

    def test_a_successful_run_returns_stdout(self):
        rustc, objdump, _ = self.toolchain("echo 'a; b; c'\n")
        self.setenv(RUSTC=rustc)
        self.assertEqual(rust_tools.llvm_tool_output("llvm-objdump", ["-d", "x"]),
                         "a; b; c\n")

    def test_a_failed_run_names_the_compiler_by_source(self):
        rustc, objdump, _ = self.toolchain("echo 'broken objdump' >&2\nexit 7\n")
        self.setenv(RUSTC=rustc)
        with self.assertRaises(rust_tools.ToolProblem) as raised:
            rust_tools.llvm_tool_output("llvm-objdump", ["-d", "x"])
        message = str(raised.exception)
        self.assertTrue(message.startswith("`llvm-objdump` under `RUSTC` (%s): "
                                           % rustc), message)
        self.assertIn("exit status 7: broken objdump", message)

    def test_a_failed_run_under_path_names_path_source(self):
        rustc, objdump, _ = self.toolchain("echo 'broken objdump' >&2\nexit 7\n")
        self.setenv(PATH=(os.path.dirname(rustc) + os.pathsep
                          + self.saved["PATH"]))
        with self.assertRaises(rust_tools.ToolProblem) as raised:
            rust_tools.llvm_tool_output("llvm-objdump", ["-d", "x"])
        self.assertIn("`llvm-objdump` under %s:" % rust_tools.PATH_SOURCE,
                      str(raised.exception))

    def test_a_lookup_failure_is_a_toolproblem(self):
        self.setenv(RUSTC="/nonexistent/rustc")
        with self.assertRaises(rust_tools.ToolProblem) as raised:
            rust_tools.llvm_tool_output("llvm-nm", ["x"])
        self.assertIn("`RUSTC` (/nonexistent/rustc)", str(raised.exception))


class ToolStdout(Case):
    """stderr is never merged into the answer, and a failed run is a problem."""

    def test_stdout_only_keeps_stderr_out(self):
        directory = self.scratch()
        exe = self.stub(directory, "tool",
                        "echo 'the answer'\necho 'noise' >&2\n")
        self.assertEqual(rust_tools.tool_stdout(exe, []), ("the answer\n", None))

    def test_nonzero_exit_quotes_the_first_stderr_line(self):
        directory = self.scratch()
        exe = self.stub(directory, "tool",
                        "echo '' >&2\necho 'real reason' >&2\nexit 5\n")
        stdout, problem = rust_tools.tool_stdout(exe, [])
        self.assertIsNone(stdout)
        self.assertIn("failed with exit status 5: real reason", problem)

    def test_unrunnable_executable_is_a_problem(self):
        stdout, problem = rust_tools.tool_stdout("/nonexistent/tool", ["-d", "x"])
        self.assertIsNone(stdout)
        self.assertIn("cannot run", problem)


if __name__ == "__main__":
    unittest.main(verbosity=1)