# Static AArch64 Dropbear build

This recipe builds upstream Dropbear 2026.95 with the pinned native AArch64
Alpine toolchain from the [M4 recipe](../m4/README.md). It uses GCC 14.2.0-r6,
binutils 2.44-r3 and musl 1.2.5-r14. The source archive SHA-256 is
`931b8ed5e8f5493951af656bf0e52164e7cc49a073f8942fabb580472680ad36`.
The detached tarball signature and the published signed SHA-256 list both
verified with the publisher's release key
`F7347EF2EE2E07A267628CA944931494F29C6773`.
[Release archive, signatures and public key](https://matt.ucc.asn.au/dropbear/releases/).

The build uses the upstream release tarball, bundled libraries and the
supported `localoptions.h` configuration mechanism. Server authentication
is public-key only. The build disables PAM, shadow password lookups, X11,
agent, TCP and Unix stream forwarding, zlib, syslog and login accounting.
Server logs go to stderr. The `dbclient` and `dropbearkey` binaries are
available for later offline fixture setup and checks.

## Reproduce

Use the cached and verified Alpine APKs from the M4 build, or fetch the
filenames in [the toolchain lock](../m4/busybox-toolchain.sha256) from the
Alpine v3.22 main AArch64 repository. The build verifies each package before
installation and verifies the source tarball before extraction.

```sh
dropbear_dir="$HOME/keruba-oracle/dropbear"
mkdir -p "$dropbear_dir/inputs" "$dropbear_dir/build-c"
cp -R "$HOME/keruba-oracle/m4-busybox/inputs/apk" "$dropbear_dir/inputs/"
curl -fLo "$dropbear_dir/inputs/dropbear-2026.95.tar.bz2" \
  https://matt.ucc.asn.au/dropbear/releases/dropbear-2026.95.tar.bz2

alpine_image=alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
docker run --rm --network none --platform linux/arm64 \
  -v "$dropbear_dir/inputs:/dropbear/inputs:ro" \
  -v "$dropbear_dir/build-c:/dropbear/build" \
  -v "$PWD/compat/dropbear:/recipe:ro" \
  -v "$PWD/compat/m4/busybox-toolchain.sha256:/toolchain.sha256:ro" \
  "$alpine_image" sh /recipe/build.sh >"$dropbear_dir/build-c.log" 2>&1

docker run --rm --network none --platform linux/arm64 --read-only \
  -v "$dropbear_dir/build-c:/dropbear/build:ro" \
  -v "$PWD/compat/dropbear:/recipe:ro" \
  "$alpine_image" sh /recipe/verify.sh
```

Use an empty `build-c` for a fresh checkout. This is the artifact directory
used by both launchers. The default local Docker context is `desktop-linux`.
Key generation uses the cached image above with `--pull=never` and no network.
Keep the Docker engine running when launching SSH.

The recipe captures `config.h`, `localoptions.h`, the configure log,
ELF header inventories and artifact hashes. The container runs version/help
checks only. Inputs, compiled binaries, build logs and signature verification
logs live outside the repository. The build contains no guest setup or keys.

Two fresh offline builds produced identical binaries and configuration.
[The artifact lock](artifacts.sha256) records all five digests. The server
ELF is 396,280 bytes and its entry is `0x40026c`. All three binaries are
little-endian AArch64 ELF64 `ET_EXEC` with no interpreter, dynamic table,
relocations or loadable TLS image. The server headers declare an RW stack,
GNU RELRO and these load segments.

| Type | Offset | VA | File bytes | Memory bytes | Alignment |
| --- | ---: | ---: | ---: | ---: | ---: |
| RX | `0x0` | `0x400000` | `0x56368` | `0x56368` | `0x10000` |
| RW | `0x5f250` | `0x46f250` | `0x1548` | `0x3190` | `0x10000` |

The writable segment requires `0x1c48` bytes of zero fill. Static musl still
uses `TPIDR_EL0` for its main thread and the usual Linux process-entry stack
and auxiliary vector.

## Isolated SSH guest profile

The [SSH driver](run-ssh-reference.py) boots a separate, disposable initramfs.
It configures eth0 as 10.0.2.15/24 and starts foreground Dropbear on port 22.
QEMU provides one virtio-net device, a virtio-rng device and a restricted user
network with one TCP forward bound to a dynamically selected IPv4 loopback
port. OpenSSH uses `-F /dev/null`, an explicit Ed25519 client key and a private
known-hosts file with strict host-key checking. It disables agent use and SSH
forwarding. No host user SSH files participate.

The driver generates a new client and server key pair for each invocation, and
an additional unauthorized client key in extended mode. It uses the local
Docker engine only to execute the pinned AArch64 `dropbearkey` with networking
disabled, a zero core limit and Docker logging disabled for the helper.
The packer uses the same deterministic newc encoding as M4. The
credentials and key-bearing archive are temporary mode-0600 files in a private
mode-0700 directory. The standalone server key is removed after reading,
the archive is removed after QEMU starts serial output, and remaining temporary
files are removed on completion or handled SIGHUP, SIGINT and SIGTERM.
The paired run keeps its shared archive until all four boots finish.

On macOS and Linux, the entry points set the soft and hard host core limits
to zero before generating keys. Linux also marks the Python driver
non-dumpable. Host child processes inherit the core limits, and QEMU uses
the disposable directory as its working directory. System crash-reporting
configuration and forcible termination remain outside these cleanup
guarantees.

The archive contains the BusyBox shell and a static root account with
`root:*:0:0:root:/root:/bin/sh`, a root group and the shell list. The guest
authorization path is root-owned with SSH directory mode 0700 and
`authorized_keys` mode 0600. SSH and QEMU status, raw serial, and per-session
stdout/stderr go into a fresh evidence directory. The serial log may contain
public-key fingerprints from Dropbear. The evidence contains no key files or
initramfs.

```sh
linux_image="$HOME/keruba-oracle/6.12.121/out/Image"
python3 -B compat/dropbear/run-ssh-reference.py \
  --kernel "$linux_image" --out "$dropbear_dir/ssh-baseline" --extended --pty

python3 -B compat/dropbear/test_run_ssh_reference.py
```

Pass `--kernel` a Keruba boot artifact to use the same driver for debugging.
The default command compares exact stdout, stderr and exit 37 from real
remote BusyBox applets, including a NUL in the input echoed through `cat`.
Use `--extended` for an unauthorized-key rejection with empty remote output,
the default command, and a second authenticated, non-PTY session that echoes
139,264 generated bytes exactly. Extended mode attempts a guest poweroff at
the end and records whether the serial markers and QEMU status confirm it.
Use `--pty` for an additional session with a real terminal, a fixed prompt,
`stty` size 24 by 80, terminal path `/dev/pts/0`, the names and executable
links of both Dropbear processes, command output and shell exit 23. That profile also
attempts the devpts mount during guest startup.

The pinned Linux Image passed all of these sessions, and the guest powered
down cleanly in extended mode. The default, extended and extended-plus-PTY
reference manifests are under `~/keruba-oracle/dropbear/` in
`ssh-linux-default-final`, `ssh-linux-extended-final` and `ssh-linux-pty-final`.

The server disables core dumps before processing options. The inetd path
takes a connected stream on fd 0 and initializes signal handling and secure
randomness before negotiation. The build enables the `getrandom` path.
The server also expects usable user and group lookups, owner/mode checks on
the authorization files, process creation, descriptor passing and a shell
exec. For an interactive SSH channel, musl `openpty` and the Dropbear PTY
path require working `/dev/ptmx`, slave PTY paths under `/dev/pts`, termios,
window size, session and controlling-terminal operations. The Linux evidence
does not establish Keruba coverage for these paths.

## Interactive Keruba SSH console

From the repository root, use a local terminal.

```sh
python3 -B scripts/linux_ssh.py
```

The launcher builds the network-enabled Keruba Image with
`scripts/linux_build.sh --network`, boots the disposable Dropbear guest and
waits for its listener. OpenSSH inherits the terminal directly and allocates a
guest PTY. The BusyBox shell has the same pinned applet links as the serial
shell. For example, `ls`, `cat`, `id`, `stty` and `uname` can be invoked by
name. Use Ctrl-C to interrupt a guest command and `exit` to close the shell.
The default artifact paths use the existing pinned BusyBox and Dropbear
builds under `~/keruba-oracle`. Use the reference tool flags to select
different paths with the same pinned contents.

Run `cat /proc/1/comm /proc/$PPID/comm` to see the server and the shell's
parent. Both lines should read `dropbear`. Run `readlink /proc/1/exe` and
`readlink /proc/$PPID/exe` to check that each of them is running
`/sbin/dropbear`. The server re-executes the
worker from a file descriptor. A previous Keruba build reported its
descriptor number as the worker name. The [task name probes](../smoke/README.md)
exercise the Linux naming rules independently of the SSH program.

The launcher attempts guest poweroff after the shell exits and stops the
emulator if shutdown does not complete. It restores the host's terminal
settings and returns the shell status. The disposable guest files and the
ephemeral client, host and known-host credentials are removed when the session
ends. Use `--kernel /path/to/Image` for an existing Image.

The launcher tests can drive a real local OpenSSH process through a synthetic
host PTY. They check the terminal dimensions, applet links, Ctrl-C,
continued command execution, exit status and terminal restoration. A separate
SIGHUP case checks terminal restoration and QEMU termination.

```sh
KERUBA_SSH_TEST_KERNEL="$HOME/keruba-oracle/6.12.121/out/Image" \
  python3 -B compat/dropbear/test_linux_ssh.py
KERUBA_SSH_TEST_KERNEL=build python3 -B compat/dropbear/test_linux_ssh.py
```

## Four-boot SSH differential

```sh
python3 -B compat/dropbear/run-ssh-pair.py \
  --keruba "$keruba_image" --out "$dropbear_dir/ssh-pair"
python3 -B compat/dropbear/test_run_ssh_pair.py
```

The paired driver generates one disposable host key and two disposable client
keys and packs one archive in a private temporary directory. It boots the
identical archive twice with the pinned Linux Image and twice with the selected
Keruba Image, then removes the key-bearing archive and credentials. Only
the kernel, raw serial destination and loopback forward port vary in the QEMU
argv. The manifest lists those exact argument differences and the shared
archive digest. Each OpenSSH connection checks the same pinned host key and
uses the designated fixture client identity.

Each boot checks unauthorized-key rejection, the command with NUL-bearing
input and exit 37, the separate 139,264-byte echo and exit 0, and the
interactive PTY session with exit 23. The comparator checks raw stdout,
stderr and the raw PTY transcript byte-for-byte across all four boots. It
also requires the guest-specific serial shutdown authority after the
authenticated poweroff request and QEMU exit 0 before any host cleanup.
Complete raw logs and the first differing byte of any mismatched stream
are retained in the private evidence directory.

The [integrated comparison](../results/arm64-2026-12-30.json) records the
latest measured pair. Run `python3 -B scripts/linux_check.py --network --smp`
to repeat it together with the serial corpus and overlapping sessions.
Add `--stress` for 25 sequential four-CPU logins and the separate
immediate Ctrl-C checks on both serial shells.
Credentials are regenerated for each comparison, so the SSH archive hash
only identifies the four boots of its own run.

An earlier paired release run used Keruba Image SHA-256
`36e288a20688a4b278f594a8f20c78d780813f5d6a54799eab19774347b7e8ae`.
Both Linux boots and both Keruba boots matched. The run manifest is
`~/keruba-oracle/dropbear/ssh-pair-release-final/manifest.json`.

The focused concurrent-session check keeps one authenticated PTY at its prompt
while a second authenticated connection exchanges binary stdin, stdout and stderr
and exits. It then checks the original PTY and authenticated guest poweroff.
Run `python3 -B compat/dropbear/test_concurrent.py --kernel /path/to/Image
--out /path/to/new-private-evidence-directory` separately for Linux and
Keruba. The directory retains raw streams and a manifest. The runner
removes its temporary credentials. With `--cpus 4`, the original shell
also checks that `nproc` reports four CPUs and a command restricted to
the last CPU sees one. The integrated `--network --smp` run includes
both the single-CPU and four-CPU comparisons.

## Shared ext4 data disk

The [disk check](run-ssh-disk.py) creates a new 16 MiB journaled volume
in a fresh directory and attaches it to the same isolated SSH profile.
The two writable guests share one temporary initramfs. The two read-only
guests share another. Dropbear runs as PID 1 on the RAM root. Only
`/mnt` persists. Use the pinned [SSH inputs](#isolated-ssh-guest-profile)
and [offline disk tools](../ext4/README.md).

```sh
keruba_image="$(bash scripts/linux_build.sh --network --disk)"
python3 -B compat/dropbear/run-ssh-disk.py --cpus 4 --kernel "$keruba_image" \
  --out target/integration/ssh-disk
```

Keruba creates a mode 0600 file from 65,539 binary bytes, hard-links it
and renames the original. Linux reads the file and appends 8,193 bytes
through its other name. Keruba and then Linux mount the disk read-only.
Both must reject creation and return all 73,732 bytes through each name.
The check compares the exact streams, mode, link count and length on each
boot, requires orderly unmount and poweroff, and runs `e2fsck -fn` after
every boot. The disk hash must remain unchanged on both read-only boots.
The output directory contains the image, logs and a local manifest.
The harness removes the temporary keys and archives.

## Sequential SSH reuse

The [series runner](run-ssh-series.py) exercises up to 30 consecutive,
authorized non-PTY command sessions on one guest boot. It uses the same
isolated network and per-boot disposable credentials. The default is 25
sessions. Each command echoes a unique input with NUL and 0xff bytes,
reports its guest soft `RLIMIT_NOFILE` on stderr, and exits 37. The runner
requires one Dropbear disconnect record per command and then an additional
authenticated connection for orderly guest poweroff. Use `--cpus 4`
with the series runner to repeat this check on an SMP guest.

```sh
python3 -B compat/dropbear/run-ssh-series.py \
  --kernel "$keruba_image" --out "$dropbear_dir/ssh-series-keruba-25"
python3 -B compat/dropbear/run-ssh-series.py \
  --kernel "$HOME/keruba-oracle/6.12.121/out/Image" \
  --nofile 1024 --out "$dropbear_dir/ssh-series-linux-25"
python3 -B compat/dropbear/test_run_ssh_series.py
```

The Keruba release Image identified in the paired section passed 25 sessions
in 15.196 seconds, and the pinned Linux Image passed 25 in 6.001 seconds.
The respective guest file descriptor limits were 64 and 1024. The 30-session
Keruba repetition passed in 21.707 seconds with macOS `vmmap -summary`
sampling. A 20-session repetition with `vmmap -w` passed in 12.480 seconds.
Each run reached the guest shutdown marker, QEMU exit 0 and credential
cleanup. Evidence is under `~/keruba-oracle/dropbear/` in
`ssh-series-keruba-25`, `ssh-series-linux-25`,
`ssh-series-keruba-30-vmmap` and `ssh-series-keruba-20-regions`.

The series manifest samples host QEMU RSS at listener readiness and after
each command. In the 20-session run, the resident portion of one 1 GiB
executable host mapping grew from 14.9 MiB at session 1 to 108.2 MiB at
session 17. Resident memory in the two 128 MiB writable private regions
was unchanged at both samples. The host measurements are consistent with
QEMU TCG code-cache growth and are independent of guest frame ownership.
The detailed samples are in `ssh-series-keruba-20-regions.log`.
Keruba reached its poweroff line after the frame-bank and address-space drain
assertions.
