# Linux Test Project on Keruba

This is a fixed profile of 82 unmodified Linux Test Project commands.
Each runs once in a fresh, single-CPU Ubuntu Base VM. Run the Linux
reference and Keruba against the same input on each architecture.
The tests never run as host programs. Only a passing Linux reference
is eligible for a behavioral comparison.

The input is [LTP 20260930](https://github.com/linux-test-project/ltp/releases/tag/20260930),
[commit 2279d708](https://github.com/linux-test-project/ltp/commit/2279d708c817db657611a30c427c7d06c4360049).
The [fixture builder](fixture.py) pins the tag, source archive digest,
Ubuntu Base 26.04.1 and BusyBox. The commands are split into
[descriptors and pipes](fd.tsv), [paths and metadata](path.tsv) and
[processes, clocks and memory](process.tsv). Each row names a source
directory under `testcases/kernel/syscalls`, a
[compatibility surface](../linux-matrix.json), the prerequisites and
the behavior under test. The command is exactly the ID, with no arguments.
The build checks these pairs against upstream `runtest/syscalls`.

## What runs

The build uses pinned Debian 12 containers and compiler packages.
It configures the official release, builds libltp, then builds only the
named leaf targets. The binaries dynamically link Ubuntu's glibc.
BusyBox init mounts procfs and a fresh tmpfs at `/run`, then runs
[the guest script](guest.sh). It uses `/run/ltp` as its working
directory and `TMPDIR`. Every VM boots with a private copy of a
256 MiB ext4 disk, 512 MiB RAM, 4 KiB pages and an isolated QEMU
user network with no port forwarding. No test needs the network.
A command-line parameter selects one installed program. Init remounts
the root read-only and powers off when the command returns.

The scope is ordinary syscall behavior with small, local inputs. It
excludes stress runs, privilege changes, destructive cases, security
tests, additional devices and arbitrary commands. The results describe
this exact profile, without extrapolating to the full LTP suite.

## Prepare the images

Use Python 3.11 or newer, Docker and curl. Start with the [Arm](../ubuntu/README.md)
or [x86-64](../x86_64/ubuntu/README.md) Ubuntu Base prerequisites, including
the architecture's pinned BusyBox and cached Ubuntu Base archive. Run
from the repository root. If building both guests on one host, install
both BusyBox inputs and use a Docker installation supporting the two
Linux platforms. The default `--ca-file` is `/etc/ssl/cert.pem`. Debian
hosts can use `/etc/ssl/certs/ca-certificates.crt`.

```sh
ltp=compat/ltp
work="$PWD/target/ltp"
arch=aarch64                    # or x86_64
python3 -B "$ltp/prepare.py" fetch "$arch" "$work/cache"
python3 -B "$ltp/prepare.py" build "$arch" "$work/cache" --out "$work/build-$arch"
python3 -B "$ltp/fixture.py" "$arch" "$work/build-$arch" "$work/root-$arch"
```

The fetch step uses the December 1, 2026 Debian snapshot and verifies
the [Arm](arm64.sha256) or [AMD64](amd64.sha256) package list. The
build and image preparation run offline once the container and inputs
are local. The formatter hashes all test binaries, records the configuration,
normalizes ext4 metadata and runs a read-only filesystem check.
Transfer the whole `root-$arch` directory when using a different VM host.

## Capture and review

Use the [pinned Arm Linux image](../../docs/linux-compatibility.md#reproduce-the-kernel-configuration)
with QEMU 11.1.4 TCG or the [x86-64 distro reference](../x86_64/ubuntu/README.md#reproduce-the-comparisons)
with QEMU 9.2.1 KVM. Build Keruba from a clean revision with the network
and Server profiles. The image must be built from the recorded revision.
Each VM has its own 120-second outer deadline. LTP may impose a shorter
timeout inside the guest.

```sh
case "$arch" in
    aarch64) kernel=$(bash scripts/linux_build.sh --network --server-root) ;;
    x86_64) kernel=$(bash scripts/linux_build.sh --x86_64 --network --server-root) ;;
esac
python3 -B "$ltp/run.py" "$work/$arch-linux" --arch "$arch" --system linux \
    --fixture "$work/root-$arch" --jobs 2
python3 -B "$ltp/run.py" "$work/$arch-keruba" --arch "$arch" --system keruba \
    --fixture "$work/root-$arch" --kernel "$kernel" --revision "$(git rev-parse HEAD)" --jobs 2
python3 -B "$ltp/run.py" "$work/$arch-linux" --review
python3 -B "$ltp/run.py" "$work/$arch-keruba" --review
```

`--jobs` sets the number of separate VMs, each with one virtual CPU.
Use a new output directory for every run. Capture writes the machine
description before the first boot and keeps each command, serial output,
QEMU diagnostics, guest exit code, subtest counts, disk hashes and timeout
state. A failure in one guest does not terminate the list. `--resume`
only continues an unfinished run with identical inputs and complete
previous attempts. It refuses to replace an interrupted case. Review
reconstructs the launch and checks the original bytes without running a VM.

## Interpreting a row

A pass requires a matching kernel identity, expected mounts, a single
test start and finish, clean guest shutdown, a zero test status and a
positive LTP result. The runner preserves the five LTP counters when
present. Older tests may only emit individual result lines.
`fail` means LTP reported a failed assertion. `broken` means setup or
execution broke. `skip` means LTP reported an unsupported configuration.
A mixture of passes and skips is `partial`. Warnings, signals, host
timeouts, guest failures and missing or malformed evidence have separate
outcomes. Compare the raw messages before attributing a difference to a
specific syscall.

## Save a paired record

The [first run](../results/ltp-20260930/README.md) includes every guest
transcript and a side-by-side result for each command. A record requires
all four completed captures. Use a fresh destination for every run.
To publish results from separate VM hosts, copy the capture directories
without changing their contents. The guest disks aren't needed for replay.

```sh
record=compat/results/ltp-20260930/first
python3 -B compat/ltp/record.py "$record" --review
python3 -B compat/ltp/record.py "$record" --show aarch64 keruba close02
python3 -B compat/ltp/record.py "$record" --show x86_64 linux close02

# For a subsequent measurement, supply the four run.py output directories.
python3 -B compat/ltp/record.py "$work/next" --capture \
  "$work/aarch64-linux" "$work/aarch64-keruba" "$work/x86_64-linux" "$work/x86_64-keruba"
```

The publisher replays the original launches before replacing the three
local executable and disk paths in the published command. It requires
the same VM settings, disk and test binaries for each pair and one
Keruba source revision across architectures. Review reconstructs the
table and summary from the recorded console bytes and exit statuses.
It needs only Python and the checkout containing the corresponding
runner, fixture recipe and command list.

## Compare the runs

[View all 82 commands side by side](../results/ltp-20260930/history.csv).
To reproduce the [counts](../results/ltp-20260930/history.json) from
the saved output, run the first command below. It needs no VM or
download. Use the second command to compare a new paired record with
the original Linux results.

```sh
python3 -B compat/ltp/history.py
python3 -B compat/ltp/history.py --check "$work/next"
```

The comparison checks the first manifest against its pinned digest
and replays all the consoles. It requires the same fixture, QEMU binary
and VM settings on each architecture. For each command it checks the
outcome, exit status, available summary counters and sequence of
individual `TPASS` and `TCONF` results. Each result must come from the
same source line or legacy subtest number. Message text may contain
different PIDs, file names, inode numbers or timestamps. A difference
in any checked field, a change to a Linux configuration skip or a
changed reference fails the comparison. Use a separate profile to investigate changes to the
release, command list, test environment or Linux version.

## Reproduce the pre-fix run

The original kernel predates this harness. Keep the harness in your
current checkout and build just the kernel from an archive of the
recorded revision. This leaves the working tree alone. Use the
[pinned Rust toolchain](../../rust-toolchain.toml) which includes
the Arm target and LLVM tools. For x86-64, run
`rustup target add x86_64-unknown-none`. Cache the network dependencies
once with `cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml`.

Start with the fixture and variables above. Run this in Bash for
each architecture on its VM host, setting `arch` to `aarch64` or
`x86_64`. Use the built `Image` or PVH ELF directly. The hash check
must pass before recording a reproduction.

```bash
set -euo pipefail
record=compat/results/ltp-20260930/first
read -r rev expected < <(python3 -B - "$record" "$arch" <<'PY'
import json, sys
from pathlib import Path
manifest = json.loads((Path(sys.argv[1]) / 'manifest.json').read_bytes())
kernel = manifest['platforms'][sys.argv[2]]['kernels']['keruba']
print(kernel['revision'], kernel['kernel_sha256'])
PY
)
src=$(mktemp -d "$work/kernel-$arch.XXXXXXXX")
git archive "$rev" | tar -xf - -C "$src"
case "$arch" in
    aarch64) kernel=$(cd "$src" && bash scripts/linux_build.sh --network --server-root) ;;
    x86_64) kernel=$(cd "$src" && bash scripts/linux_build.sh --x86_64 --network --server-root) ;;
esac
python3 -B - "$kernel" "$expected" <<'PY'
import hashlib, sys
with open(sys.argv[1], 'rb') as image:
    actual = hashlib.file_digest(image, 'sha256').hexdigest()
if actual != sys.argv[2]:
    sys.exit(f"Unexpected kernel digest {actual}")
print(actual)
PY
python3 -B "$ltp/run.py" "$work/first-$arch" --arch "$arch" --system keruba \
    --fixture "$work/root-$arch" --kernel "$kernel" --revision "$rev" --jobs 2
```

Collect the two new Keruba runs and the fresh Linux captures from
[the earlier steps](#capture-and-review) on one host. This check
compares each observation with the pre-fix run, including the setup
errors and their exact diagnostic text. The two Linux captures must
also be newer than the first run.

```sh
python3 -B compat/ltp/record.py "$work/rebuilt" --capture \
    "$work/aarch64-linux" "$work/first-aarch64" "$work/x86_64-linux" "$work/first-x86_64"
python3 -B compat/ltp/history.py --baseline "$work/rebuilt"
```
