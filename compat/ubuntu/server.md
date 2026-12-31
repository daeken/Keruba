# Boot Ubuntu Server's systemd on Arm

The [Server builder](server.py) takes a small, explicit set of files from
[Ubuntu's 26.04 Server arm64 cloud root](https://cloud-images.ubuntu.com/releases/resolute/release-20261212/).
The disk boots Ubuntu's own `/sbin/init` as PID 1. There is no BusyBox
bootstrap on this image.

Keruba has reached `basic.target` and launched Ubuntu's service executor.
Individual services still fail during setup. The complete service check and
poweroff have passed on the reference Linux kernel at one and four CPUs.

## Try it

Start with the [Arm prerequisites](../../README.md#boot-alpine-linux-on-aarch64).
The Server fixture does not need a BusyBox build. These commands download
and verify the archive once, then build a 256 MiB journaled ext4 disk
offline. Pick a new file name for the image.

```sh
python3 -B compat/ubuntu/server.py fetch
mkdir -p target/integration
disk=target/integration/ubuntu-server.img
python3 -B compat/ubuntu/server.py create "$disk"
python3 -B compat/ubuntu/server.py run --disk "$disk"
```

The runner uses a temporary copy of the disk and a restricted QEMU
network with no forwarded ports. Use `--cpus 4` to run with four virtual
CPUs, `--debug` for systemd's own diagnostics, or `--linux` to boot the
[pinned Linux reference](../m4/README.md#reproduce). The default timeout is
240 seconds. A guest that fails to start the probe may remain at the
console until the timeout expires.

## What the test covers

The image includes Ubuntu's systemd 259.9, its executor, journald, shared
libraries, selected utilities and units for early boot and shutdown.
The builder adds an fstab for the VirtIO root, a [target](keruba-ubuntu-probe.target),
a [oneshot service](keruba-ubuntu-probe.service) and its
[shell script](keruba-ubuntu-probe.sh). The script checks the release,
PID 1, UID, journal socket, CPU architecture and glibc, then asks
`systemctl` to power off the VM. Look for this line followed by a clean
shutdown.

```text
KERUBA-UBUNTU-SERVER: Ubuntu 26.04.1 LTS | PID 1: systemd | aarch64 | glibc 2.43
```

The formatter and the launcher run `e2fsck -fn`. The
[fixture tests](test_server.py) rebuild the disk twice and compare Ubuntu's
systemd, executor, journald, systemctl and Dash with the archive byte for
byte. The full cloud filesystem, cloud-init, installer and multi-user
login are outside this test. For an interactive shell and a full Ubuntu
Base archive, see the [Ubuntu Base guide](README.md).

| Input | SHA-256 |
| --- | --- |
| Server root archive | `ba571e764a704e8b51ae92fddb5e1d9646884f07a563abda78b90ec5f3e3d335` |
| Pristine test disk | `64672e1befbc7c192cd7c4e82c9b47ff77acb0c8c459572cded013462ea36cfd` |
