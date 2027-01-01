# Ubuntu 26.04.1 LTS on x86-64 Keruba

The full amd64 cloud root boots to Ubuntu's own systemd and an
interactive Bash console. On both Linux 6.12.121 and Keruba,
`dpkg-query` reported 623 installed packages. Python 3.14.4 mapped
the 33,117,904-byte ICU data file and checked its ELF header and compared its last page with a separate read.
After a disk handoff, systemd ran a Python service and logged the
identity of the kernel that started it.

This is a local root console for a disposable VM. The custom
[`keruba-console.target`](../../ubuntu/keruba-console.target) starts
after basic services. Cloud-init and SSH are disabled, some device
services are masked and no host port is forwarded. A `running` result
from `systemctl is-system-running` describes this target. An installer,
the normal multi-user target and a networked Ubuntu server remain
untested. See the [changes to the cloud image](../../ubuntu/cloud.md#what-changes-for-this-vm).

## Try the full cloud root

Use a Linux x86-64 host with QEMU 9.2.1, KVM, e2fsprogs, Docker, Python
3.11 or newer, the [repository Rust toolchain](../../../rust-toolchain.toml)
and cached network build dependencies. Run from the repository root.
The Linux host user needs access to `/dev/kvm`. Guest root runs inside
QEMU. The formatter works on both amd64 Linux and Apple Silicon with
Docker Desktop. On Arm, use the
[Arm formatter image](../../../README.md#boot-alpine-linux-on-aarch64)
in place of the Docker pull below.

```sh
rustup target add x86_64-unknown-none
cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml
docker pull --platform linux/amd64 debian@sha256:311f7a192fd9a92b165a86b32fa3aae9005b11849bfb1db2d4fd784559ee464f
u=compat/x86_64/ubuntu
work="$PWD/target/ubuntu-amd64"
mkdir -p "$work"
python3 -B "$u/images.py" fetch cloud
python3 -B "$u/images.py" create cloud "$work/cloud.img"
server=$(bash scripts/linux_build.sh --x86_64 --network --server-root)
python3 -B "$u/boot.py" cloud "$work/cloud.img" --kernel "$server" --cpus 4 --disposable
```

The `fetch` command downloads and verifies the
[official amd64 root archive](https://cloud-images.ubuntu.com/releases/resolute/release-20261212/).
The offline formatter copies 54,640 archive entries and the preserved
ACLs and capabilities into a 2 GiB ext4 filesystem. The pristine disk
must match the [pinned digest](images.py). `--disposable` boots a private
copy. Set `TMPDIR` to a directory with room for it. To keep changes,
make a writable copy yourself and omit `--disposable`. Use one guest
per writable copy. In Bash, try

```sh
uname -srm
nproc
cat /proc/1/comm
systemctl is-system-running --wait
systemctl is-active systemd-journald
dpkg --print-architecture
python3 -I -c 'import sysconfig; print(sysconfig.get_platform())'
exit
```

Exiting asks systemd to power down. The launcher checks the disk after
shutdown. For the Linux reference use `--linux-image /path/to/bzImage`
in place of `--kernel`.

## Use the firmware RAM map

The dynamic kernel booted the same four-CPU cloud disk with 2 GiB
and 4 GiB on q35. At 4 GiB it used RAM from both sides of the PCI
hole. It mapped the high VirtIO registers in a separate supervisor
window. Fresh Linux and Keruba boots and both disk handoffs passed.
The checker verifies the requested memory size and the RAM accounting
in each dynamic Keruba boot. The default launch still uses 512 MiB.

```sh
runtime=$(bash scripts/linux_build.sh --x86_64 --network --dynamic-disk --server-root)
python3 -B "$u/boot.py" cloud "$work/cloud.img" --kernel "$runtime" --cpus 4 --ram-mib 4096 --disposable
python3 -B "$u/cloud_check.py" "$work/cloud-4g" --kernel "$runtime" --ram-mib 4096 \
  --disk "$work/cloud.img" --cpus 4
python3 -B "$u/cloud_check.py" "$work/cloud-4g" --review
```

## Smaller images

All three use the large-root network kernel and 256 MiB raw disks.
The Base profile needs the [pinned x86-64 BusyBox](../README.md#build-the-reference-inputs).
The console profile takes Bash and the package database from Base, then
adds selected systemd files from the Server archive. The service profile
runs a oneshot and powers off automatically.

```sh
small=$(bash scripts/linux_build.sh --x86_64 --network --large-root)
python3 -B "$u/images.py" fetch console
for profile in base console server; do
    python3 -B "$u/images.py" create "$profile" "$work/$profile.img"
done
python3 -B "$u/boot.py" console "$work/console.img" --kernel "$small" --disposable
```

Use `base` for a BusyBox-initialized Bash session or `server` for
the service check. Every formatter checks the pinned archive and
pristine disk hashes. The formatter normalizes the ext4 directory
hash flag and backup superblock checksums so the same inputs produce
the same bytes on Arm and x86 hosts.

## Reproduce the comparisons

Start with the [Linux source and build dependencies](../README.md#build-the-reference-inputs).
The Ubuntu comparison uses a separate kernel configuration for inotify,
cgroups, tmpfs extended attributes and other systemd dependencies.
The minimum BusyBox reference remains unchanged. The measured build
used GCC 14.2.0-19ubuntu2 and binutils 2.44 on Ubuntu 25.04.

```sh
inputs="$HOME/keruba-oracle/x86-inputs"
ref="$HOME/keruba-oracle/x86_64/distro"
JOBS=6 "$u/build-reference.sh" "$inputs" "$ref"
python3 -B "$u/base_check.py" "$work/base-run" --disk "$work/base.img" --kernel "$small"
for profile in console server; do
    python3 -B "$u/cloud_check.py" "$work/$profile-run" --profile "$profile" \
        --disk "$work/$profile.img" --kernel "$small"
done
python3 -B "$u/cloud_check.py" "$work/cloud-run" --disk "$work/cloud.img" --kernel "$server"
python3 -B "$u/cloud_check.py" "$work/cloud-run" --review
python3 -B "$u/journal_check.py" "$work/fresh-logs" --cloud-run "$work/cloud-run"
python3 -B "$u/journal_check.py" "$work/handoff-logs" --handoff-run "$work/cloud-run"
```

Give each run a new directory. Keep about 45 GiB free for copies and
logs if running all of the above. The one- and four-CPU checks retain
commands, serial input, raw output, kernel and disk hashes, exit status
and read-only filesystem checks. `--cpus 1` or `--cpus 4` selects a
partial run. For a full fresh and handoff journal review, use both.
The journal checker boots the pinned Linux reference with a read-only
copy of each disk, verifies the journal on disk and compares hashes
again. Its `--review` option replays the evidence checks without a boot.

The fresh test queries Ubuntu's package database, shell job control,
Python and the dynamic linker cache. The handoff test checks the
previous boot ID and journal message, reloads systemd, starts a
Python oneshot and verifies the resulting log. The tests preserve
nonfatal diagnostics. Keruba still reports gaps in resource limits,
cgroup mount options, netlink, timezone notifications and IP filtering.

The same cloud run also supplies the x86-64 inputs for the
[Ubuntu Python syscall checks](../../ubuntu/cloud.md#exercise-syscalls-from-ubuntu-python).
These commands make fresh copies of the original disk and leave the
handoff captures untouched.

```sh
for n in 1 4; do
    python3 -B compat/ubuntu/abi_check.py "$work/abi-$n" --cloud-run "$work/cloud-run" --cpus "$n"
    python3 -B compat/ubuntu/abi_check.py "$work/abi-$n" --cloud-run "$work/cloud-run" --cpus "$n" --review
done
```
