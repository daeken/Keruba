#!/usr/bin/env python3
"""The one compiler choice every smoke script's toolchain query goes through.

Cargo honours `RUSTC` and its config spelling `CARGO_BUILD_RUSTC` before `rustc`
on `PATH`, and it runs the executable they name. A script that asks `rustc`
directly for a version or a target libdir can therefore be answered by a
different compiler than the one that built the image it is checking, and the
`llvm-nm`/`llvm-objdump` it finds that way belong to that other compiler too.
So `scripts/smoke.py`, `scripts/entry_smoke.py`, `scripts/m3_el0_smoke.py`,
`scripts/x86_smoke.py` and `crates/frame-pool/frame_smoke.py` all select the
compiler here, and take the LLVM tools from the `bin` directory beside that
compiler's own target libdir.

Two behaviours are shared here so no script can drift from them:

* a query's **stdout** is the answer and stderr is never merged into it. rustup
  announces its own work on stderr (`info: syncing channel updates for ...`),
  and a probe that reads that as the value reports a bogus path or a bogus
  version - and a version printed as the last non-empty line of a merged stream
  is the notice, not the compiler;
* a set `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` or
  `CARGO_BUILD_RUSTC_WRAPPER` means the compiler cannot be identified at all: a
  wrapper chooses or wraps the compiler itself, so its own `--version` says
  nothing about the compiler behind it. `wrapper_problem` is that rule, and the
  scripts that resolve the compiler act on it: `scripts/smoke.py`,
  `scripts/entry_smoke.py` and `scripts/m3_el0_smoke.py` exit 3 at startup, and
  `llvm_tool` refuses before it will locate a tool, so no lookup can fall back to
  another compiler's `llvm-nm`/`llvm-objdump`. `scripts/x86_smoke.py` refuses the
  same variables in its own pin check.

What this does **not** do is check the compiler against `rust-toolchain.toml`.
Only `scripts/x86_smoke.py` carries that pin guard, because that contract's
evidence states the pinned version; every other script here uses the compiler
cargo would run without verifying which one it is, and says so in its own
documentation.
"""

from __future__ import annotations

import os
import shlex
import subprocess

# The repository root, derived the way each smoke script derives its own: this
# file lives in `scripts/`.
REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# Environment variables that decide which compiler cargo runs. The first two
# name an executable, so a query can ask it; the wrappers choose or wrap the
# compiler on their own, so a set wrapper is refused rather than trusted.
# `CARGO_BUILD_RUSTC*` are cargo's config-file settings spelled as environment
# variables.
RUSTC_SELECTOR_VARIABLES = ("RUSTC", "CARGO_BUILD_RUSTC")
RUSTC_WRAPPER_VARIABLES = ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
                           "CARGO_BUILD_RUSTC_WRAPPER")

# What `rustc_program` reports as the source when nothing chose the compiler.
PATH_SOURCE = "`rustc` on PATH"


class ToolProblem(Exception):
    """A toolchain query or a tool run that produced no usable answer.

    Raised by `llvm_tool_output` and caught by the scripts, so a disassembler or
    symbol reader that could not run is reported in each script's own words and
    exit code instead of reading as an empty result or a traceback.
    """


def rustc_program():
    """The `rustc` the builds will run, and where that choice came from.

    Cargo prefers `RUSTC` (or its config spelling `CARGO_BUILD_RUSTC`) over
    `rustc` on `PATH`, so a query that asks `PATH`'s `rustc` can be answered by a
    different compiler than the one that built the image. The first set variable
    wins, as it does for cargo, and an empty or whitespace-only value counts as
    unset; the returned source string names the choice in every message.
    """
    for name in RUSTC_SELECTOR_VARIABLES:
        value = (os.environ.get(name) or "").strip()
        if value:
            return value, f"`{name}` ({value})"
    return "rustc", PATH_SOURCE


def wrapper_problem():
    """Why a set compiler wrapper leaves the compiler unidentifiable, or None.

    A wrapper chooses or wraps the compiler itself, so neither `RUSTC` nor
    `PATH` says which compiler's `llvm-nm`/`llvm-objdump` belongs beside the
    image, and the wrapper's own `--version` says nothing about the compiler
    behind it. The same three variables `scripts/x86_smoke.py` refuses in its
    pin check are refused here, and a non-empty value (after stripping) is what
    counts as set; the sentence names the variable and its value so a caller can
    say what to unset.
    """
    for name in RUSTC_WRAPPER_VARIABLES:
        value = (os.environ.get(name) or "").strip()
        if value:
            return (f"`{name}` is set to {value!r}: a compiler wrapper chooses "
                    "or wraps the compiler itself, so the compiler whose LLVM "
                    "tools would check the image cannot be identified - unset it")
    return None


def tool_stdout(exe, argv):
    """Return `(stdout, problem)` for `<exe> <argv>` run from the repository root.

    stderr is captured separately and never merged into the answer: rustup
    announces its own work there (`info: syncing channel updates for ...`), and a
    probe that reads that as the value reports a bogus path or a bogus version.
    A non-zero exit status, or an executable that cannot be started at all, is a
    problem - its message quotes the first non-empty stderr line as the reason.
    The working directory is the repository root because a rustup shim resolves
    `rust-toolchain.toml` from the process working directory: asked from
    anywhere else it would answer for another toolchain.
    """
    command = [exe, *argv]
    shown = " ".join(shlex.quote(word) for word in command)
    try:
        completed = subprocess.run(command, cwd=REPO, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True, check=False)
    except OSError as error:
        return None, f"`{shown}` cannot run ({error})"
    if completed.returncode != 0:
        complained = [line.strip() for line in completed.stderr.splitlines()
                      if line.strip()]
        noise = f": {complained[0]}" if complained else ""
        return None, f"`{shown}` failed with exit status {completed.returncode}{noise}"
    return completed.stdout, None


def version_line(text, tool):
    """The `<tool> <version> ...` line of `text`, or None.

    Only a line whose first word is the tool's own name counts as the answer.
    rustup prints its own progress (`info: syncing channel updates for ...`) while
    it installs a channel, and a first run on a fresh clone would otherwise be
    reported with that notice quoted as the compiler's version. Every other line
    is noise: it is reported as the reason a version could not be read, never
    used as one. Scanning all of the text, not just its first line, also covers a
    notice that ends up on stdout.
    """
    for line in text.splitlines():
        fields = line.split()
        if fields and fields[0] == tool:
            return line.strip()
    return None


def compiler_version():
    """`(line, source)` for the version line the smoke scripts print.

    `line` is the `<tool> <version> ...` line of the selected compiler's stdout,
    or a sentence saying why no version could be read - never a version taken
    from a notice. `source` names the variable that chose the compiler, or is
    None when the choice was plain `rustc` on `PATH`, so a caller can mention an
    override only when there is one.
    """
    exe, source = rustc_program()
    stdout, problem = tool_stdout(exe, ["--version"])
    line = None if problem is not None else version_line(stdout, "rustc")
    if line is not None:
        return line, (None if source == PATH_SOURCE else source)
    if problem is not None:
        return problem, (None if source == PATH_SOURCE else source)
    return "no `rustc <version>` line on stdout", (
        None if source == PATH_SOURCE else source)


def llvm_tool(name):
    """The `<name>` executable in the LLVM `bin` directory beside the compiler.

    Returns `(path, problem)`. The libdir comes from that compiler's
    `--print target-libdir` - the same
    compiler every other query here uses - so a `RUSTC` override cannot build the
    image and leave a different compiler's tools checking it. A set compiler
    wrapper is refused before the query: the compiler it leaves behind cannot be
    identified, so its tools are not a safe fallback. A query that cannot be
    answered, or that answers with an empty path, is a problem naming the
    compiler, never a path built out of nothing.
    """
    problem = wrapper_problem()
    if problem is not None:
        return None, problem
    exe, source = rustc_program()
    libdir, problem = tool_stdout(exe, ["--print", "target-libdir"])
    if problem is not None:
        return None, f"{source}: {problem}"
    libdir = libdir.strip()
    if not libdir:
        return None, f"{source}: `--print target-libdir` printed an empty path"
    return os.path.join(os.path.dirname(libdir), "bin", name), None


def llvm_tool_output(name, argv):
    """Return the stdout of `<name> <argv>`, or raise `ToolProblem` saying why not.

    `name` is an LLVM tool (`llvm-nm`, `llvm-objdump`) and the executable is the
    one `llvm_tool` locates. Both the lookup and the run are problems rather than
    empty answers when they fail: a disassembler that did not run must never read
    as "no such instruction found". A failed run names the compiler that chose
    the tool as well - the same `RUSTC`/`CARGO_BUILD_RUSTC`/PATH attribution a
    failed lookup carries - so the message still says whose LLVM tools these are.
    """
    tool, problem = llvm_tool(name)
    if problem is not None:
        raise ToolProblem(problem)
    output, problem = tool_stdout(tool, argv)
    if problem is not None:
        _, source = rustc_program()
        raise ToolProblem(f"`{name}` under {source}: {problem}")
    return output
