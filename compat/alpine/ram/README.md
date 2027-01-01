# Alpine in an initramfs

The [Xavier rehearsal](../../../scripts/xavier_alpine.py) boots the
same uncompressed archive on the pinned Linux kernel and Keruba.
It uses the AArch64 Alpine 3.25.1 minirootfs, including the original
musl loader, BusyBox and package manager. It requires no disk or network.
The archive preserves the original file contents, modes and ownership
except for a new serial `/etc/inittab`. It normalizes timestamps and
adds the `/init` link, device nodes, shell profile snippet, test programs
and four packages. BusyBox init runs as PID 1. This is a minirootfs
with a login shell. The [OpenRC image](../README.md) uses an ext4 root.

## Run on QEMU

Use the [Xavier tools](../../../kernel/xavier/README.md#multicore-test),
the [pinned minirootfs and packages](../README.md) and the musl headers
from the [native thread build](../threads/README.md#build-from-the-offline-cache).
These commands assume those files are in the usual offline cache.

```sh
python3 -B scripts/xavier_alpine.py --smoke --linux ~/keruba-oracle/6.12.121/out/Image
```

The build reads the archive and APKs from the host and checks their
digests. `--archive`, `--packages` and `--headers` accept alternate
paths. The files under `target/xavier/alpine/` include `Image`,
`keruba-linux.elf`, `alpine.cpio` and the serial recordings and
observations for each requested boot. With no test flags the script
only builds the three artifacts. It never writes to a board.

The four-CPU command line for the Keruba image includes the following.

```text
rdinit=/init keruba.audit=memory keruba.cpus=4 keruba.musl_threads=01,02,03,04,05,06
```

The first six checks exercise native [musl pthreads](../threads/README.md).
They include a broadcast to three waiters, a fork from a worker and 128
create and join cycles. After the login shell appears the runner checks
the release, CPU count, identity, [four parallel sums](parallel.sh)
and filesystem types. Each command waits for a new prompt.
The checker accepts the known cursor-position query from ash and the
Linux entropy initialization message. It checks the package diagnostics,
counts, command results and shutdown separately.

## Why one install must fail

An ordinary local install would disappear when this RAM root shuts down.
On Linux, `apk` reports that condition and returns 99. The first Keruba
comparison accepted the install because the initrd build had no
`statfs` syscall. Both kernels now report tmpfs for `/` and proc for
`/proc` and give the same refusal. The shell helper `local_apk` runs
`apk --no-network --repositories-file /dev/null` with the arguments
you supply.

```sh
stat -f -c "%t %T" / /proc
local_apk add /opt/apks/*.apk
local_apk add --force-non-repository /opt/apks/*.apk
jq -M -n "6*7"
tree -L 1 /opt
exit
```

The second command tests the warning. The third explicitly permits
the temporary installation of ed, oniguruma, jq and tree. Alpine still
checks the packages with its own keys. The expected jq answer is 42.
The test never requests a persistent change. The serial input and
device handoff differ between QEMU virt and the physical Xavier.
