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
systemctl is-active systemd-journald
nproc
getconf GNU_LIBC_VERSION
dpkg-query -W systemd python3.14
python3 -c 'import os, sys; print(sys.version.split()[0], os.uname().sysname)'
dpkg-query -W -f='${db:Status-Status}\n' | grep -cx installed
systemctl --failed --no-pager
exit 0
```

The captured session printed `3.14.4 Keruba`. This is the version of
the interpreter. The `python3` metapackage has a separate version.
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
journal directory ACLs. Keruba preserves these on disk. The kernel
does not enforce Linux capabilities or ACLs. Use trusted programs in a
private VM. All guest programs run with the same root identity.

[The launcher](systemd_console.py) disables cloud-init, automatic gettys
and SSH and uses restricted user networking with no host forwards.
It masks the resolver and its sockets, Netplan configuration, multipath,
device-mapper and LVM monitoring, keyboard setup, initramfs shutdown
helpers and the update notification download timer and service. These
settings apply to both kernels in the comparison. This is a local
console boot. It does not exercise an installer, cloud provisioning, a
multi-user login or remote administration.

## Compare Keruba with Linux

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
records. `--python` adds a native Python arithmetic check. Each stopped
disk must pass all five read-only `e2fsck` passes. The review command
rechecks the retained inputs, logs and filesystems without booting.
Warnings from other services are kept in `result.json` for inspection.

| Input | SHA-256 |
| --- | --- |
| Ubuntu archive | `ba571e764a704e8b51ae92fddb5e1d9646884f07a563abda78b90ec5f3e3d335` |
| Pristine disk | `20838389fde688724fb16f2c58a15160ef9874fab31dc10c67aa7eccfbe06679` |
