#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exercise public-key SSH to a disposable QEMU guest on host loopback."""

import argparse
import base64
from contextlib import contextmanager, nullcontext
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import resource
import runpy
import selectors
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
X86 = runpy.run_path(str(HERE.parents[1] / "scripts/linux_x86.py"))
ORACLE = Path.home() / "keruba-oracle"
M4_RUNNER = HERE.parent / "run-busybox-reference.py"
M4 = runpy.run_path(str(M4_RUNNER))
PACK = M4["pack_newc"]
ENTRY = M4["Entry"]
BUSYBOX_SHA = M4["BUSYBOX_SHA"]
QEMU_VERSION = M4["QEMU_VERSION"]
CONTAINER = "alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412"
MACHINE = (
    "virt-10.0,gic-version=3,msi=off,iommu=none,virtualization=off,"
    "secure=off,acpi=off,dtb-randomness=off,virtio-mmio-transports=32"
)
CMDLINE = M4["CMDLINE"]
TIMEOUT = 35
EXTENDED_TIMEOUT = 80
HOST_ENV = {"PATH": os.defpath, "LC_ALL": "C", "TZ": "UTC", "SSH_ASKPASS_REQUIRE": "never"}
SESSION_SIGNALS = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)
INPUT = b"keruba SSH stdin\x00bytes\n"
STDOUT = b"keruba SSH stdout\n" + INPUT
STDERR = b"keruba SSH stderr\n"
EXIT = 37
REMOTE_COMMAND = (
    "/bin/busybox printf 'keruba SSH stdout\\n'; "
    "/bin/busybox cat; "
    "/bin/busybox printf 'keruba SSH stderr\\n' >&2; "
    "exit 37"
)
BULK = b"".join(hashlib.sha256(f"keruba-ssh-bulk/1:{counter}".encode("ascii")).digest()
                for counter in range(4352))
AUTH_DENIAL = re.compile(rb"root@127\.0\.0\.1: Permission denied \(publickey\)\.\r?\n")
PTY_PROMPT = b"keruba-ssh$ "
PTY_DRIVE = (
    (b"/bin/busybox stty rows 24 cols 80; /bin/busybox stty size\n", b"24 80\n"),
    (b"/bin/busybox tty\n", b"/dev/pts/0\n"),
    (b"/bin/busybox cat /proc/1/comm /proc/$PPID/comm\n", b"dropbear\ndropbear\n"),
    (b"/bin/busybox readlink /proc/1/exe\n", b"/sbin/dropbear\n"),
    (b"/bin/busybox readlink /proc/$PPID/exe\n", b"/sbin/dropbear\n"),
    (b"/bin/busybox echo PTY_OK\n", b"PTY_OK\n"),
    (b"exit 23\n", b""),
)
PTY_EXPECTED = b"".join(PTY_PROMPT + command + output for command, output in PTY_DRIVE)
POWEROFF = (
    "/bin/busybox echo 'KERUBA-SSH v1 poweroff requested' >/dev/console; "
    "exec /bin/busybox poweroff -f"
)


@dataclass(frozen=True)
class BatchCase:
    name: str
    command: str
    input: bytes
    stdout: bytes
    stderr: bytes
    status: int


@dataclass(frozen=True)
class Guest:
    process: subprocess.Popen
    ssh: str
    port: int
    identity: Path
    known_hosts: Path
    archive: Path | None
    unauthorized: Path | None

    def command(self, remote=REMOTE_COMMAND, *, pty=False, identity=None):
        selected = self.identity if identity is None else identity
        return ssh_command(self.ssh, self.port, str(selected), str(self.known_hosts), remote, pty)


@dataclass(frozen=True)
class Fixture:
    root: Path
    archive: Path
    archive_size: int
    archive_sha256: str
    identity: Path
    unauthorized: Path | None
    host_public: bytes


COMMAND = BatchCase("command", REMOTE_COMMAND, INPUT, STDOUT, STDERR, EXIT)
DENIED = BatchCase("unauthorized", "/bin/busybox echo UNEXPECTED_AUTH", b"", b"", b"", 255)
LARGE = BatchCase("bulk", "exec /bin/busybox cat", BULK, BULK, b"", 0)


class RunError(Exception):
    """The isolated SSH test could not produce the declared observation."""


class Interrupted(RunError):
    def __init__(self, signum):
        super().__init__(f"interrupted by signal {signum}")
        self.signum = signum


def disable_core_dumps():
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    if sys.platform == "linux":
        # Only live Linux sessions need ctypes. Offline reviewers also
        # import this file to reproduce the QEMU arguments inside Keruba.
        import ctypes

        # Linux may pipe dumps despite RLIMIT_CORE. Protect this process as
        # well. A normal exec can reset dumpability in child programs.
        pr_set_dumpable = 4
        prctl = ctypes.CDLL(None, use_errno=True).prctl
        prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
        prctl.restype = ctypes.c_int
        if prctl(pr_set_dumpable, 0, 0, 0, 0) != 0:
            errno = ctypes.get_errno()
            raise OSError(errno, "could not disable launcher dumpability")


@contextmanager
def protected_session():
    """Set the host dump policy before handling credentials and unwind on hangup."""
    disable_core_dumps()
    previous = {number: signal.getsignal(number) for number in SESSION_SIGNALS}

    def interrupt(signum, _frame):
        for number in SESSION_SIGNALS:
            signal.signal(number, signal.SIG_IGN)
        raise Interrupted(signum)

    try:
        for number in SESSION_SIGNALS:
            signal.signal(number, interrupt)
        yield
    finally:
        for number, handler in previous.items():
            signal.signal(number, handler)


@contextmanager
def finish_cleanup():
    previous = signal.pthread_sigmask(signal.SIG_BLOCK, SESSION_SIGNALS)
    try:
        yield
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, previous)


@contextmanager
def private_directory(**options):
    temporary = tempfile.TemporaryDirectory(**options)
    try:
        yield Path(temporary.name)
    finally:
        with finish_cleanup():
            temporary.cleanup()


def sha(path):
    with path.open("rb") as handle:
        digest = hashlib.sha256()
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def checked_artifacts(args):
    expected = dict(
        (name, digest) for digest, name in
        (line.split() for line in (HERE / "artifacts.sha256").read_text().splitlines())
    )
    busybox_sha = BUSYBOX_SHA
    if getattr(args, "x86_64", False):
        busybox_sha = X86["BUSYBOX_SHA"]
        expected = {"dropbear": X86["DROPBEAR_SHA"], "dropbearkey": X86["DROPBEARKEY_SHA"]}
    for path, digest in (
        (args.busybox, busybox_sha),
        (args.dropbear, expected["dropbear"]),
        (args.dropbearkey, expected["dropbearkey"]),
    ):
        if sha(path) != digest:
            raise RunError(f"artifact digest changed: {path}")
    return {
        "busybox": {"path": str(args.busybox), "sha256": busybox_sha},
        "dropbear": {"path": str(args.dropbear), "sha256": expected["dropbear"]},
        "dropbearkey": {"path": str(args.dropbearkey), "sha256": expected["dropbearkey"]},
    }


def key_line(output):
    candidates = [
        line.split()[:2] for line in output.splitlines()
        if line.startswith(b"ssh-ed25519 ")
    ]
    if len(candidates) != 1 or len(candidates[0]) != 2:
        raise RunError("expected one Ed25519 public key from the generator")
    algorithm, value = candidates[0]
    try:
        blob = base64.b64decode(value, validate=True)
    except ValueError as error:
        raise RunError("invalid Ed25519 key encoding") from error
    if len(blob) != 51 or not blob.startswith(b"\0\0\0\x0bssh-ed25519\0\0\0\x20"):
        raise RunError("unexpected Ed25519 key structure")
    return algorithm + b" " + value


def tool(name):
    executable = shutil.which(name)
    if executable is None:
        raise RunError(f"executable not found: {name}")
    return str(Path(executable).resolve())


def quiet_key_command(command, env, *, platform=None):
    # Keep helper output private even when Docker fails before starting it.
    try:
        result = subprocess.run(command, env=env, capture_output=True, timeout=20)
    except subprocess.TimeoutExpired as error:
        raise RunError("disposable key helper timed out") from error
    if platform and result.returncode == 125:
        raise RunError(f"Docker could not start the key helper (125). Check that {CONTAINER} "
                       f"is cached for {platform} in the selected context.")
    if result.returncode != 0:
        raise RunError(f"disposable key helper exited {result.returncode}")
    return result.stdout


def container_host_key(args, isolated, env):
    platform = "linux/amd64" if getattr(args, "x86_64", False) else "linux/arm64"
    docker = [tool(args.docker), "--context", args.docker_context]
    endpoint = quiet_key_command(
        [*docker, "context", "inspect", args.docker_context, "--format", "{{.Endpoints.docker.Host}}"],
        env,
    ).strip()
    if not endpoint.startswith(b"unix://"):
        raise RunError("the Dropbear key helper requires a local Docker Unix socket")
    return quiet_key_command(
        [*docker, "run", "--rm", "--pull=never", "--network", "none", "--read-only",
         "--ulimit", "core=0:0", "--log-driver", "none",
         "--platform", platform, "--user", f"{os.getuid()}:{os.getgid()}",
         "-v", f"{isolated}:/keys", "-v", f"{args.dropbearkey}:/dropbearkey:ro",
         CONTAINER, "/dropbearkey", "-t", "ed25519", "-f", "/keys/host"],
        env, platform=platform,
    )


def native_helper(args):
    return (getattr(args, "x86_64", False) and sys.platform == "linux"
            and os.uname().machine == "x86_64")


def create_keys(args, root):
    """Create separate server and client fixtures under the private directory."""
    env = {**HOST_ENV, "HOME": str(Path.home())}
    isolated = root / "server"
    isolated.mkdir(mode=0o700)
    if native_helper(args):
        if sha(args.dropbearkey) != X86["DROPBEARKEY_SHA"]:
            raise RunError("unexpected x86-64 dropbearkey binary")
        host_public = quiet_key_command(
            [str(args.dropbearkey.resolve()), "-t", "ed25519", "-f", str(isolated / "host")], env)
    else:
        host_public = container_host_key(args, isolated, env)
    identity = generate_identity(args, root / "client")
    host = isolated / "host"
    if any(stat.S_IMODE(path.stat().st_mode) & 0o077 for path in (identity, host)):
        raise RunError("disposable private key has group or world permissions")
    client_public = identity.with_suffix(".pub")
    try:
        return identity, key_line(client_public.read_bytes()), host.read_bytes(), key_line(host_public)
    finally:
        host.unlink()
        client_public.unlink()


def generate_identity(args, path):
    quiet_key_command(
        [tool(args.ssh_keygen), "-q", "-t", "ed25519", "-N", "", "-C", "keruba-fixture",
         "-f", str(path)],
        HOST_ENV,
    )
    if stat.S_IMODE(path.stat().st_mode) & 0o077:
        raise RunError("disposable client key has group or world permissions")
    return path


def make_archive(busybox, server, host, authorized, pty=False, applets=(), *, disk_mode=None, x86=False):
    directory = stat.S_IFDIR
    file = stat.S_IFREG
    device = stat.S_IFCHR
    entries = [
        ENTRY("bin", directory | 0o755),
        ENTRY("sbin", directory | 0o755),
        ENTRY("dev", directory | 0o755),
        ENTRY("dev/pts", directory | 0o755),
        ENTRY("etc", directory | 0o755),
        ENTRY("etc/dropbear", directory | 0o700),
        ENTRY("proc", directory | 0o555),
        ENTRY("root", directory | 0o700),
        ENTRY("root/.ssh", directory | 0o700),
        ENTRY("tmp", directory | 0o1777),
        ENTRY("var", directory | 0o755),
        ENTRY("var/run", directory | 0o755),
        ENTRY("dev/console", device | 0o600, major=5, minor=1),
        ENTRY("dev/null", device | 0o666, major=1, minor=3),
        ENTRY("dev/tty", device | 0o666, major=5, minor=0),
        ENTRY("dev/ttyS0" if x86 else "dev/ttyAMA0", device | 0o600, major=4 if x86 else 204, minor=64),
        ENTRY("dev/random", device | 0o666, major=1, minor=8),
        ENTRY("dev/urandom", device | 0o666, major=1, minor=9),
        ENTRY("dev/ptmx", device | 0o666, major=5, minor=2),
        ENTRY("bin/sh", stat.S_IFLNK | 0o777, b"busybox"),
        ENTRY("bin/busybox", file | 0o755, busybox),
        ENTRY("sbin/dropbear", file | 0o755, server),
        ENTRY("init" if disk_mode is None else "sbin/network-init",
              file | 0o755, (HERE / "init.sh").read_bytes()),
        ENTRY("etc/passwd", file | 0o644, b"root:*:0:0:root:/root:/bin/sh\n"),
        ENTRY("etc/group", file | 0o644, b"root:x:0:\n"),
        ENTRY("etc/shells", file | 0o644, b"/bin/sh\n"),
        ENTRY("etc/dropbear/host_ed25519_key", file | 0o600, host),
        ENTRY("root/.ssh/authorized_keys", file | 0o600, authorized + b"\n"),
    ]
    if disk_mode is not None:
        if disk_mode not in ("ro", "rw"):
            raise ValueError("expected ro or rw mount mode")
        # The console keeps its temporary login material on the RAM root.
        # Only /mnt is backed by the caller's persistent volume.
        init = (f"#!/bin/sh\nset -eu\n/bin/busybox mount -n -t ext4 -o {disk_mode} "
                "/dev/vda /mnt\nexec /sbin/network-init\n")
        entries.extend([
            ENTRY("mnt", directory | 0o755),
            ENTRY("dev/vda", stat.S_IFBLK | 0o600, major=254, minor=0),
            ENTRY("init", file | 0o755, init.encode("ascii")),
        ])
    if pty:
        entries.append(ENTRY("etc/keruba-ssh-pty", file | 0o444))
    # Only interactive convenience archives gain these devices. The frozen
    # SSH reference and paired archives pass applets=() and stay byte-identical.
    if applets:
        entries.extend([
            ENTRY("dev/zero", device | 0o666, major=1, minor=5),
            ENTRY("dev/full", device | 0o666, major=1, minor=7),
        ])
    entries.extend(
        ENTRY(f"bin/{name}", stat.S_IFLNK | 0o777, b"busybox")
        for name in applets if name not in ("sh", "busybox")
    )
    return PACK(entries)


def loopback_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as bound:
        bound.bind(("127.0.0.1", 0))
        return bound.getsockname()[1]


def write_private(path, data):
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "wb") as handle:
        handle.write(data)


def qemu_command(qemu, kernel, archive, serial, port, *, cpus=1):
    network = "user,id=net0,restrict=on,ipv6=off"
    if port is not None:
        network += f",hostfwd=tcp:127.0.0.1:{port}-10.0.2.15:22"
    tcg_thread = "single" if cpus == 1 else "multi"
    return [
        qemu, "-machine", MACHINE, "-global", "fw_cfg_mem.dma_enabled=off",
        "-global", "virtio-mmio.force-legacy=false", "-no-user-config", "-nodefaults",
        "-cpu", "cortex-a72", "-accel", f"tcg,thread={tcg_thread}", "-smp", str(cpus), "-m", "512M",
        "-display", "none", "-monitor", "none", "-serial", f"file:{serial}" if serial else "stdio", "-no-reboot",
        "-netdev", network,
        "-device", "virtio-net-device,netdev=net0,mac=52:54:00:12:34:56",
        "-object", "rng-random,filename=/dev/urandom,id=rng0",
        "-device", "virtio-rng-device,rng=rng0",
        "-kernel", str(kernel), "-initrd", archive, "-append", CMDLINE,
    ]


def ssh_command(ssh, port, identity, known, remote=REMOTE_COMMAND, pty=False):
    options = [
        "IgnoreUnknown=UseKeychain", "UseKeychain=no",
        "BatchMode=yes", "IdentitiesOnly=yes", "IdentityAgent=none", "CertificateFile=none",
        "AddKeysToAgent=no", "PreferredAuthentications=publickey", "PubkeyAuthentication=yes",
        "PasswordAuthentication=no", "KbdInteractiveAuthentication=no", "GSSAPIAuthentication=no",
        "HostbasedAuthentication=no", "PubkeyAcceptedAlgorithms=ssh-ed25519",
        "HostKeyAlgorithms=ssh-ed25519", f"UserKnownHostsFile={known}",
        "GlobalKnownHostsFile=/dev/null", "StrictHostKeyChecking=yes", "UpdateHostKeys=no",
        "VerifyHostKeyDNS=no", "CheckHostIP=no", "ClearAllForwardings=yes", "ForwardAgent=no",
        "ForwardX11=no", "ControlMaster=no", "ControlPath=none", "ProxyCommand=none",
        "ProxyJump=none", "PermitLocalCommand=no", "LogLevel=ERROR",
        "ConnectionAttempts=1", "ConnectTimeout=2",
    ]
    flags = [argument for option in options for argument in ("-o", option)]
    return [
        ssh, "-tt" if pty else "-T", "-F", "/dev/null", "-i", identity, *flags, "-p", str(port),
        "root@127.0.0.1", remote,
    ]


def output_stem(case):
    return "ssh" if case.name == "command" else f"ssh-{case.name}"


def compare(observed, case=COMMAND):
    if observed.returncode != case.status:
        raise RunError(f"{case.name}: SSH exit was {observed.returncode}; expected {case.status}")
    if observed.stdout != case.stdout:
        raise RunError(f"{case.name}: remote stdout did not match declared bytes")
    if case.name == DENIED.name:
        if not AUTH_DENIAL.fullmatch(observed.stderr):
            raise RunError(f"{case.name}: expected only the local public-key denial diagnostic")
    elif observed.stderr != case.stderr:
        raise RunError(f"{case.name}: remote stderr did not match declared bytes")


def discard_archive(archive, serial):
    # Serial output starts only once QEMU has read all boot inputs.
    if archive is not None and archive.exists() and serial.exists() and serial.stat().st_size:
        archive.unlink()


def exercise(guest, command, case, archive, out, results, deadline):
    stem = output_stem(case)
    session = {
        "name": case.name, "status": None, "attempts": 0, "stdin_bytes": len(case.input),
        "stdin_sha256": hashlib.sha256(case.input).hexdigest(),
    }
    results["sessions"].append(session)
    while time.monotonic() < deadline:
        if guest.poll() is not None:
            raise RunError(f"QEMU ended before SSH completed: {guest.returncode}")
        discard_archive(archive, out / "serial.log")
        results["ssh_attempts"] += 1
        session["attempts"] += 1
        try:
            observed = subprocess.run(
                command, input=case.input, capture_output=True, env=HOST_ENV,
                timeout=min(15, max(0.1, deadline - time.monotonic())),
            )
        except subprocess.TimeoutExpired as error:
            observed = None
            if error.stdout:
                (out / f"{stem}-stdout.bin").write_bytes(error.stdout)
            if error.stderr:
                (out / f"{stem}-stderr.bin").write_bytes(error.stderr)
        if observed is not None:
            (out / f"{stem}-stdout.bin").write_bytes(observed.stdout)
            (out / f"{stem}-stderr.bin").write_bytes(observed.stderr)
            session["status"] = observed.returncode
            if case.name == COMMAND.name:
                results["ssh_status"] = observed.returncode
            if observed.returncode != 255 or AUTH_DENIAL.fullmatch(observed.stderr):
                compare(observed, case)
                session["result"] = "pass"
                return
            if any(problem in observed.stderr for problem in (
                b"Host key verification failed",
                b"REMOTE HOST IDENTIFICATION HAS CHANGED",
                b"Permission denied (publickey)",
                b"Bad configuration option",
                b"error in libcrypto",
            )):
                raise RunError("OpenSSH rejected the pinned host key, identity or configuration")
        time.sleep(0.15)
    raise RunError(f"{case.name}: deadline expired before SSH produced its observations")


def exercise_pty(command, out, results, deadline):
    stdout = bytearray()
    stderr = bytearray()
    phase = cursor = 0
    session = {"name": "pty", "status": None, "sent": []}
    results["sessions"].append(session)
    results["ssh_attempts"] += 1
    with subprocess.Popen(
        command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        env={**HOST_ENV, "TERM": "dumb"},
    ) as process:
        try:
            with selectors.DefaultSelector() as watcher:
                watcher.register(process.stdout, selectors.EVENT_READ, stdout)
                watcher.register(process.stderr, selectors.EVENT_READ, stderr)
                while watcher.get_map():
                    remaining = max(0, deadline - time.monotonic())
                    events = watcher.select(remaining)
                    if not events:
                        raise RunError(f"pty: deadline expired at prompt {phase + 1}")
                    for event, _ in events:
                        chunk = os.read(event.fd, 4096)
                        if not chunk:
                            watcher.unregister(event.fileobj)
                            continue
                        event.data.extend(chunk)
                        if len(event.data) > 65536:
                            raise RunError("pty: transcript exceeds its byte limit")
                    if phase < len(PTY_DRIVE):
                        prompt = stdout.find(PTY_PROMPT, cursor)
                        if prompt != -1:
                            data, _ = PTY_DRIVE[phase]
                            cursor = prompt + len(PTY_PROMPT)
                            process.stdin.write(data)
                            process.stdin.flush()
                            session["sent"].append(data.hex())
                            phase += 1
            status = process.wait(timeout=max(0, deadline - time.monotonic()))
            session["status"] = status
            if phase != len(PTY_DRIVE) or status != 23:
                raise RunError(f"pty: sent {phase} of {len(PTY_DRIVE)} commands, exit {status}")
            if stdout.replace(b"\r\n", b"\n") != PTY_EXPECTED or stderr:
                raise RunError("pty: terminal transcript or host stderr did not match")
            session["result"] = "pass"
        finally:
            if process.poll() is None:
                process.kill()
            (out / "ssh-pty-transcript.bin").write_bytes(stdout)
            (out / "ssh-pty-stderr.bin").write_bytes(stderr)


def request_poweroff(command, guest, out, results):
    observation = {"graceful": False}
    results["poweroff"] = observation
    try:
        outcome = subprocess.run(command, input=b"", capture_output=True, env=HOST_ENV, timeout=5)
        observation["ssh_status"] = outcome.returncode
        (out / "ssh-poweroff-stdout.bin").write_bytes(outcome.stdout)
        (out / "ssh-poweroff-stderr.bin").write_bytes(outcome.stderr)
        observation["qemu_status"] = guest.wait(timeout=3)
    except subprocess.TimeoutExpired:
        observation["detail"] = "poweroff request or QEMU exit timed out"
    if guest.poll() == 0:
        serial = (out / "serial.log").read_bytes()
        errors = (b"kernel panic", b"keruba boot refused", b"keruba fault")
        observation["graceful"] = (
            b"KERUBA-SSH v1 poweroff requested" in serial
            and (b"reboot: Power down" in serial or b"Keruba power down" in serial)
            and not any(error in serial.lower() for error in errors)
        )


@contextmanager
def prepare_fixture(args):
    """Create the keys and pack one archive in a private temporary directory."""
    with private_directory(prefix=".keruba-ssh-", dir=Path.home()) as root:
        root.chmod(0o700)
        identity, authorized, host, host_public = create_keys(args, root)
        denied_identity = None
        if args.extended:
            denied_identity = generate_identity(args, root / "unauthorized")
            denied_identity.with_suffix(".pub").unlink()
        archive = make_archive(
            args.busybox.read_bytes(), args.dropbear.read_bytes(), host, authorized, args.pty,
            args.applets, x86=getattr(args, "x86_64", False),
            disk_mode=("ro" if args.read_only else "rw") if getattr(args, "disk", None) else None,
        )
        archive_file = root / "initramfs.cpio"
        write_private(archive_file, archive)
        fixture = Fixture(root, archive_file, len(archive), hashlib.sha256(archive).hexdigest(),
                          identity, denied_identity, host_public)
        del host, authorized, archive
        yield fixture


@contextmanager
def launch_guest(args, out, results, fixture=None, *, cpus=1):
    """Own the boot, disposable credentials and QEMU cleanup for one guest."""
    qemu = tool(args.qemu)
    version = subprocess.check_output([qemu, "--version"], env=HOST_ENV, text=True).splitlines()[0]
    match = re.fullmatch(r"QEMU emulator version ([^ ]+)(?: .*)?", version)
    x86 = getattr(args, "x86_64", False)
    if match is None or (not x86 and match[1] != QEMU_VERSION):
        raise RunError(f"expected QEMU {QEMU_VERSION}; found {version}")
    results["qemu"] = {"path": qemu, "version": version, "sha256": sha(Path(qemu))}
    ssh = tool(args.ssh)
    ssh_version = subprocess.check_output([ssh, "-V"], env=HOST_ENV, stderr=subprocess.STDOUT, text=True).strip()
    results["ssh"] = {"path": ssh, "version": ssh_version, "sha256": sha(Path(ssh))}
    results["dropbearkey_container"] = None if native_helper(args) else CONTAINER
    reuse = fixture is not None
    private = nullcontext(fixture) if reuse else prepare_fixture(args)
    with (
        private as secret,
        (out / "qemu-stderr.log").open("wb") as qerr,
    ):
        if sha(secret.archive) != secret.archive_sha256:
            raise RunError("shared initramfs changed before boot")
        port = loopback_port()
        known = secret.root / f"known_hosts-{port}"
        write_private(known, f"[127.0.0.1]:{port} ".encode("ascii") + secret.host_public + b"\n")
        results["archive"] = {"bytes": secret.archive_size, "sha256": secret.archive_sha256}
        if x86:
            command = X86["qemu_command"](
                qemu, args.kernel, secret.archive, cpus=cpus, accel=args.accel, network=True,
                serial=out / "serial.log", port=port, disk=getattr(args, "disk", None),
                readonly=getattr(args, "read_only", False))
        else:
            command = qemu_command(qemu, args.kernel, str(secret.archive), out / "serial.log", port, cpus=cpus)
        if not x86 and getattr(args, "disk", None):
            data = runpy.run_path(str(HERE.parents[1] / "scripts/linux_disk.py"))
            command.extend(data["block_options"](args.disk, args.read_only))
        client_command = ssh_command(ssh, port, str(secret.identity), str(known))
        scratch = str(secret.root)
        results["qemu_argv"] = [part.replace(scratch, "<private-temp>") for part in command]
        results["ssh_argv"] = [part.replace(scratch, "<private-temp>") for part in client_command]
        with subprocess.Popen(
            command, env=HOST_ENV, cwd=secret.root, stdin=subprocess.DEVNULL, stdout=qerr, stderr=qerr,
        ) as process:
            try:
                yield Guest(process, ssh, port, secret.identity, known,
                            None if reuse else secret.archive, secret.unauthorized)
            finally:
                with finish_cleanup():
                    results["qemu_exit_before_cleanup"] = process.poll()
                    if process.poll() is None:
                        process.terminate()
                        try:
                            process.wait(timeout=2)
                        except subprocess.TimeoutExpired:
                            process.kill()
                            process.wait()
                    results["qemu_exit"] = process.returncode
                    known.unlink()


def execute(args, out, results, fixture=None, *, cpus=1):
    limit = EXTENDED_TIMEOUT if args.extended or args.pty else TIMEOUT
    results["deadline_seconds"] = limit
    with launch_guest(args, out, results, fixture, cpus=cpus) as guest:
        deadline = time.monotonic() + limit
        cases = [(COMMAND, guest.identity)]
        if args.extended:
            cases = [(DENIED, guest.unauthorized), *cases, (LARGE, guest.identity)]
        for case, client in cases:
            argv = guest.command(case.command, identity=client)
            exercise(guest.process, argv, case, guest.archive, out, results, deadline)
        if args.pty:
            launch = "PS1='keruba-ssh$ ' TERM=dumb exec /bin/sh -i"
            exercise_pty(guest.command(launch, pty=True), out, results, deadline)
        if args.extended:
            request_poweroff(guest.command(POWEROFF), guest.process, out, results)


def add_tool_args(parser):
    X86["options"](parser)
    parser.add_argument("--busybox", type=Path)
    parser.add_argument("--dropbear", type=Path)
    parser.add_argument("--dropbearkey", type=Path)
    parser.add_argument("--qemu")
    parser.add_argument("--ssh", default="ssh")
    parser.add_argument("--ssh-keygen", default="ssh-keygen")
    parser.add_argument("--docker", default="docker")
    parser.add_argument("--docker-context", default="desktop-linux")


def resolve_tools(parser, args):
    X86["defaults"](parser, args)
    args.busybox = args.busybox or ORACLE / "m4-busybox/build/busybox"
    args.dropbear = args.dropbear or ORACLE / "dropbear/build-c/dropbear"
    args.dropbearkey = args.dropbearkey or ORACLE / "dropbear/build-c/dropbearkey"
    args.qemu = args.qemu or "qemu-system-aarch64"


def add_cpu_arg(parser):
    parser.add_argument("--cpus", type=int, choices=range(1, 5), default=1, help="guest CPUs (default: 1)")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel", type=Path, required=True, help="Linux Image or raw Keruba boot artifact")
    parser.add_argument("--out", type=Path, required=True, help="fresh evidence directory")
    add_tool_args(parser)
    add_cpu_arg(parser)
    parser.add_argument("--extended", action="store_true", help="verify rejected auth and an independent bulk echo, then request guest poweroff")
    parser.add_argument("--pty", action="store_true", help="drive a separate interactive session using a real allocated guest PTY")
    parser.set_defaults(applets=())
    args = parser.parse_args(argv)
    resolve_tools(parser, args)
    for attribute in ("kernel", "busybox", "dropbear", "dropbearkey", "out"):
        setattr(args, attribute, getattr(args, attribute).resolve())
    out = args.out
    try:
        out.mkdir(mode=0o700)
    except OSError as error:
        print(error, file=sys.stderr)
        return 1

    results = {
        "schema": "keruba-dropbear-observation/1",
        "result": "incomplete",
        "ssh_attempts": 0,
        "sessions": [],
        "extended": args.extended, "pty": args.pty,
        "expected": {"stdin_hex": INPUT.hex(), "stdout_hex": STDOUT.hex(), "stderr_hex": STDERR.hex(), "exit": EXIT},
        "source_sha256": sha(Path(__file__)), "init_sha256": sha(HERE / "init.sh"),
        "newc_builder_sha256": sha(M4_RUNNER),
    }
    try:
        with protected_session():
            results["kernel"] = {"path": str(args.kernel), "sha256": sha(args.kernel)}
            results["binaries"] = checked_artifacts(args)
            execute(args, out, results, cpus=args.cpus)
        results["result"] = "pass"
        print(f"SSH public-key session matched stdout, stderr and exit {EXIT}.")
        if args.extended:
            poweroff = "graceful" if results["poweroff"]["graceful"] else "host cleanup"
            print(f"Rejected the unauthorized key, echoed {len(BULK)} bulk bytes and recorded {poweroff}.")
        if args.pty:
            print("Interactive PTY matched terminal size, prompt, command output and exit 23.")
    except (RunError, OSError, subprocess.SubprocessError, KeyboardInterrupt) as error:
        results["result"] = "failure"
        results["detail"] = str(error)
        print(error, file=sys.stderr)
    finally:
        results["evidence_sha256"] = {
            path.name: sha(path) for path in sorted(out.iterdir()) if path.is_file()
        }
        (out / "manifest.json").write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    print(out / "manifest.json")
    return 0 if results["result"] == "pass" else 1


if __name__ == "__main__":
    sys.exit(main())
