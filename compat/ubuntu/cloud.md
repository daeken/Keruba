# Ubuntu Server on Keruba

The Arm VM boots the Ubuntu Server 26.04.1 LTS cloud root from a 2 GiB
writable ext4 disk. Ubuntu's `/sbin/init` starts systemd as PID 1. It
brings up the basic system and the journal, then starts an interactive
root Bash shell on the serial console. The original package database
lists 614 installed packages. That count describes the image. It does
not mean every program or service works on Keruba.

[![Live four-CPU console with Ubuntu's Python reporting Keruba](../../docs/images/ubuntu-server-aarch64.png)](../../docs/images/ubuntu-server-aarch64.png)

## Try the console

Start with the [Arm prerequisites](../../README.md#boot-alpine-linux-on-aarch64)
and `xz`. The formatter uses a temporary 1.5 GiB RAM filesystem in
Docker. Allow room for the archive and two 2 GiB disk images on the
checkout volume. The guest itself runs in 512 MiB of RAM.

For the read-only check of a prepared Arm cloud image you can use a
local e2fsprogs installation. Put its `e2fsck` on `PATH` and set
`KERUBA_UBUNTU_FSCK=native` on the run and on review. The default
is `docker`. Both execute `e2fsck -fn` after the same geometry and
journal checks. Either checker must exit successfully and report all
five passes. An error stops the run. The setting leaves the formatter
unchanged. On x86-64 the platform runner already chooses its checker.

```sh
python3 -B compat/ubuntu/server.py fetch
python3 -B compat/ubuntu/systemd_console.py create --cloud target/ubuntu-server.img
python3 -B compat/ubuntu/systemd_console.py run --cloud --disk target/ubuntu-server.img
```

Only `fetch` needs to download Ubuntu. The launcher builds Keruba with
`--network --server-root`. The default is four virtual CPUs. Add
`--cpus 1` to run on one. Allow several minutes for the first boot
under emulation, including the root filesystem scan and the dynamic
linker cache rebuild. At `ubuntu# `, try these commands.

```sh
uname -a
grep PRETTY_NAME /etc/os-release
cat /proc/1/comm
systemctl is-system-running --wait
systemctl is-active systemd-journald
nproc
getconf GNU_LIBC_VERSION
dpkg --print-architecture
dpkg-query -W systemd python3.14
python3 -I -c 'import sysconfig as s; print(s.get_platform(), s.get_config_var("MULTIARCH"), s.get_config_var("EXT_SUFFIX"))'
python3 -c 'import platform; print(platform.python_version(), platform.system())'
dpkg-query -W -f='${db:Status-Status}\n' | grep -cx installed
systemctl --failed --no-pager
exit 0
```

In the captured session, systemd reported `running` and Python printed
`3.14.4 Linux`. Programs that test the system name see `Linux`. The
release `6.12.121-keruba` identifies the kernel. The `python3`
metapackage has its own version.

On both kernels `dpkg` reports `arm64`. Python selects the platform
`linux-aarch64`, the library directory name `aarch64-linux-gnu` and the
extension suffix `.cpython-314-aarch64-linux-gnu.so`. These checks
exercise the names that package tools use to choose binary builds.

`openssh-server` is installed on that image but its service is disabled.

With `--disk` each session uses a private copy of the pinned starting
disk. Running `run --cloud` without a disk prepares a fresh image
offline. Keep the original pristine. For a persistent session, make a
separate copy once and pass that file with `--writable` on each boot.

```sh
cp target/ubuntu-server.img target/ubuntu-work.img
python3 -B compat/ubuntu/systemd_console.py run --cloud --writable target/ubuntu-work.img
```

Never run two writers on the same disk. Exit the shell and wait for
`Keruba power down` before opening the image elsewhere.

### Choose where the writable copy lives

For an interactive Arm boot, `--disk` selects the pristine input.
By default QEMU writes to a temporary copy under the checkout's
`target/integration` directory. If the checkout lives on a removable
drive, moving only the input image leaves the active guest disk on
that drive. A [USB disconnect](../results/thread-mount-rejected-20270101/README.md#when-the-volume-disappeared)
interrupted three guests using writable copies during testing.

Use `--disk-dir` to choose an existing directory on a stable volume.
For example, if your home directory is on the internal SSD, run
these commands after creating the image above.

```sh
mkdir -p "$HOME/keruba-disks"
python3 -B compat/ubuntu/systemd_console.py run --cloud --disk target/ubuntu-server.img --disk-dir "$HOME/keruba-disks"
```

Each run gets its own temporary directory there. The launcher removes
it when the session ends. If the named directory is missing, the
launcher stops. Use `--writable` alone for a disk you want to keep.
`--disk-dir` moves only the temporary guest disk. The checkout,
compiler outputs and input image must still be available when the run starts.

For [automated checks](cloud_check.py), the first positional argument
sets the output directory, including the writable disks. Choose a
new path on the intended volume and use that same path with `--review`.
Other workloads such as the
[Python thread tests](../threads/README.md#ubuntu-server-python)
also keep their own disks under the output directory you give them.

## Run a Python service

At the `ubuntu#` prompt, ask Ubuntu's systemd to run the installed
Python interpreter. This temporary service lives under `/run` and
disappears on reboot. Under emulation, `systemctl daemon-reload` can
take a minute while systemd reads the unit files. Wait for the prompt
to return before starting the service.

```sh
printf '%s\n' '[Unit]' 'Description=Keruba Python example' \
  '[Service]' 'Type=oneshot' 'SyslogIdentifier=keruba-example' \
  'ExecStart=/usr/bin/python3 -I -S -c "import os; print(os.uname().sysname, os.uname().release)"' \
  >/run/systemd/system/keruba-example.service
systemctl daemon-reload
systemctl start keruba-example.service
journalctl --sync
journalctl --no-pager -b 0 -t keruba-example -o cat
```

The journal should print `Linux 6.12.121-keruba` once. When you boot
the same image under the reference kernel, the service prints
`Linux 6.12.121`. A one-shot service exits after it prints the line.
Use `exit 0` when you're ready to shut down the VM.

## What changes for this VM

[The builder](cloud.py) takes the pinned
[Ubuntu Arm64 Server root archive](https://cloud-images.ubuntu.com/releases/resolute/release-20261212/ubuntu-26.04-server-cloudimg-arm64-root.tar.xz).
It keeps the Ubuntu programs, hard links, libraries and package database.
It stages 54,740 entries from 54,747 archive paths with these changes.

- Keruba supplies `/dev`. The formatter omits nine archive device nodes.
- [A local target](keruba-console.target) and [one service](keruba-console.service)
  open Bash after `basic.target` and journald. Exiting Bash requests
  poweroff. The kernel command line selects this target for this boot.
- The root entry in `/etc/fstab` uses `/dev/vda / ext4 defaults 0 1`.
  The VM has one whole VirtIO disk and no udev-created disk label links.
  The cloud image's discard and timed commit options are omitted.

The formatter restores and checks four file capability records and two
journal directory ACLs. Keruba preserves these on disk, including
the access ACL on a journal file created later by Linux. The kernel
does not enforce Linux capabilities or ACLs. Use trusted programs in a
private VM. All guest programs run with the same root identity.

[The launcher](systemd_console.py) disables cloud-init, automatic gettys
and SSH and uses restricted user networking with no host forwards.
It masks the resolver and its sockets, Netplan configuration, the wait
for an online interface, multipath, device-mapper and LVM monitoring,
keyboard setup, initramfs shutdown
helpers and the update notification download timer and service. These
settings apply to both kernels in the comparison. The guest has no
provisioned interface. Without that last network setting, Linux waits
for a connection until the service times out. `running` describes this
local console target. It does not exercise an installer, cloud provisioning, a
multi-user login or remote administration. A separate `systemd-run`
trial needed the system bus. The stock D-Bus service could not change
its group ID during startup on Keruba, so that trial failed.

## Compare Keruba with Linux

See the [recorded console and journal results](../results/README.md#ubuntu-server-on-aarch64).
Cache the [pinned Linux 6.12.121 Arm image](../m4/README.md#reproduce).
Use a new results directory for each run. The default comparison keeps
one pristine disk and four private boot disks.

The output directory determines where QEMU writes those disks. For
a checkout on a removable drive, choose a new path on a reliable
internal volume in place of `target/ubuntu-server-check` in **both**
commands below. Keep the source image and logs on reliable storage too.
A successful sync cannot protect a running VM from a later disconnect.
If a drive disappears, keep the interrupted images and use a new
directory for the next run. Recover journals only on copies.

For ordinary Server tests the [launcher](cloud_check.py) calls
`fsync` on the new private copy before starting QEMU. The copy and
hash check can finish while the host still has data to write. Waiting
for the copy here keeps that work out of the guest's first disk flush.
If the host reports a sync error the test stops before recording a
launch. No kernel deadline changes. The
[diagnostic runner](../diagnostics/mount_repeat.py) controls preparation
separately so it can compare the same guest with and without this step.

```sh
python3 -B compat/ubuntu/cloud_check.py target/ubuntu-server-check --disk target/ubuntu-server.img --python
python3 -B compat/ubuntu/cloud_check.py target/ubuntu-server-check --review
```

[The comparison](cloud_check.py) runs each kernel with one and four
CPUs. It checks the kernel and release, interactive terminal and job
control, PID 1, journal service, SSH state, disabled cloud-init, package
count and versions, clean systemd shutdown and the kernel's poweroff
records. It compares `uname` to `/proc/version` and the matching kernel
settings under `/proc/sys/kernel`. Systemd must report `running`, the
dynamic linker cache must include ICU and Python, and Ubuntu must
record a message with `systemd-cat` and sync the journal.

`--python` also runs Ubuntu's own interpreter. It checks the kernel name
and release, calls `select` on file descriptor 255, maps the entire
33,163,072-byte ICU data library read-only and compares the last page
with a separate read. Each stopped disk must pass all five read-only
`e2fsck` passes. The review command rechecks the retained inputs, logs
and filesystems without booting. The checker still accepts earlier
version 1 captures in review mode, using their original probes.
Warnings from other services are kept in `result.json` for inspection.

### Exercise syscalls from Ubuntu Python

The [guest program](abi_guest.py) extends the usual cloud checks on
fresh copies of the pristine disk. It checks memory totals, positioned
vector I/O, short packet reads, clock queries and a shared write across
a page boundary after `fork()`. The parent also checks that a private
mapping stayed private and a new shared mapping starts with zeros.

```sh
for n in 1 4; do
    python3 -B compat/ubuntu/abi_check.py "target/ubuntu-abi-$n" --cloud-run target/ubuntu-server-check --cpus "$n"
    python3 -B compat/ubuntu/abi_check.py "target/ubuntu-abi-$n" --cloud-run target/ubuntu-server-check --cpus "$n" --review
done
```

Each invocation without `--review` boots both kernels and keeps two
more 2 GiB disk copies. [The results](../results/ubuntu-syscalls-2026-12-31.json)
include kernel and console hashes, shutdown filesystem checks and any
boot warnings on both architectures. We keep these checks separate
from the [Linux Test Project profile](../ltp/README.md).

### Switch kernels between boots

The [handoff test](cloud_handoff.py) takes the four stopped disks
from the complete `--python` run above. It copies each disk privately
and boots the other kernel with the same CPU count. Allow room for
four more 2 GiB disks.

```sh
python3 -B compat/ubuntu/cloud_handoff.py target/ubuntu-handoff --cloud-run target/ubuntu-server-check
python3 -B compat/ubuntu/cloud_handoff.py target/ubuntu-handoff --cloud-run target/ubuntu-server-check --review
```

Each guest must find two different boot IDs. The current ID must match
`/proc/sys/kernel/random/boot_id`. The guest reads the previous boot's
test message, checks the package architecture and Python platform values
above, runs the [Python service](#run-a-python-service) and checks its
output in this boot's journal. Systemd must still report `running`.
A successful reload can hide a generator failure, so a failure reported
on the console also fails the check. The reviewer checks the original
and new disk hashes, the exact commands, both sets of serial logs and
each final filesystem. Version 1 handoff records remain reviewable with
their original checks.

### Read the journal from Linux

Use a complete version 2 run and the [pinned Arm BusyBox](../m4/README.md#reproduce).
The verifier boots Linux with each stopped disk attached read-only.
It runs Ubuntu's own `journalctl --verify`, checks for the message
`Keruba Ubuntu Server journal check` exactly once before `Journal stopped`
and compares both disk hashes before and after. Allow space for four
more 2 GiB copies.

```sh
python3 -B compat/ubuntu/journal_check.py target/ubuntu-server-journals --cloud-run target/ubuntu-server-check
```

To verify the second boots as well, use the two retained directories
and a fresh output directory. This creates four more private copies.

```sh
python3 -B compat/ubuntu/journal_check.py target/ubuntu-handoff-journals \
  --cloud-run target/ubuntu-server-check --handoff-run target/ubuntu-handoff
```

The [read-only verifier](journal_check.py) checks the active journal
and any rotated system journals. It looks up both boot IDs directly,
since VM clocks can move backward between boots. Both boots must have
one test message and one orderly journal shutdown. Only the second
boot should have the Python message, and that message must come from
`keruba-example.service` and name the expected kernel.

To recheck either journal capture, repeat its command with `--review`.
Keep the original source and verifier directories in place. Review
rebuilds the expected initramfs in memory, checks the saved QEMU
command, images and disk hashes, and reads the verifier's serial output
again. It leaves the retained files untouched. Run the command with a
fresh output directory to execute `journalctl --verify` in Linux again.

| Input | SHA-256 |
| --- | --- |
| Ubuntu archive | `ba571e764a704e8b51ae92fddb5e1d9646884f07a563abda78b90ec5f3e3d335` |
| Pristine disk | `20838389fde688724fb16f2c58a15160ef9874fab31dc10c67aa7eccfbe06679` |
