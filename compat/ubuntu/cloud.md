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
dpkg-query -W systemd python3.14
python3 -c 'import platform; print(platform.python_version(), platform.system())'
dpkg-query -W -f='${db:Status-Status}\n' | grep -cx installed
systemctl --failed --no-pager
exit 0
```

In the captured session, systemd reported `running` and Python printed
`3.14.4 Linux`. Programs that test the system name see `Linux`. The
release `6.12.121-keruba` identifies the kernel. The `python3`
metapackage has its own version.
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

| Input | SHA-256 |
| --- | --- |
| Ubuntu archive | `ba571e764a704e8b51ae92fddb5e1d9646884f07a563abda78b90ec5f3e3d335` |
| Pristine disk | `20838389fde688724fb16f2c58a15160ef9874fab31dc10c67aa7eccfbe06679` |
