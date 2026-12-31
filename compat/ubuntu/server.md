# Boot Ubuntu Server's systemd on Arm

The [Server builder](server.py) takes a small, explicit set of files from
[Ubuntu's 26.04 Server arm64 cloud root](https://cloud-images.ubuntu.com/releases/resolute/release-20261212/).
The disk boots Ubuntu's own `/sbin/init` as PID 1. There is no BusyBox
bootstrap on this image.

Keruba reaches `basic.target`, starts Ubuntu's journal service, runs a
test service and powers off. The console shows warnings about unsupported
features including netlink, mount propagation and some cgroup options.
Use this image with trusted programs in a disposable VM. The kernel
doesn't enforce all of systemd's service isolation settings.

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
PID 1, UID, journal socket, CPU architecture and glibc. It also asks
`systemctl` whether `systemd-journald.service` is active. Its unit uses
`SuccessAction=poweroff` so PID 1 only starts shutdown once the service
has finished successfully. Look for this line followed by a clean shutdown.

```text
KERUBA-UBUNTU-SERVER: Ubuntu 26.04.1 LTS | PID 1: systemd | aarch64 | glibc 2.43
```

## Compare with Linux

With the reference Linux image cached, these commands run both kernels
on one and four CPUs. Keep about 2 GiB free on the output volume.

```sh
python3 -B compat/ubuntu/server_check.py target/ubuntu-server --disk "$disk"
python3 -B compat/ubuntu/server_check.py --review target/ubuntu-server
```

[The check](server_check.py) starts each VM with an identical disk and
no console input. It requires the systemd version, journal startup,
exact probe message, successful service completion and shutdown in order.
The review checks the original commands, retained logs, kernel and disk
hashes and reruns `e2fsck -fn`. The check covers a running journal service.
In a separate one-CPU run, Ubuntu's `journalctl --verify` accepted the
[ext4-backed journal](../../docs/linux-storage.md#shared-file-mappings)
after Keruba powered off. It contained the probe's complete message and
`Journal stopped`. The same log recorded ACL warnings. Keruba doesn't
implement Linux ACLs.

The formatter and the launcher also run `e2fsck -fn`. The
[fixture tests](test_server.py) rebuild the disk twice and compare Ubuntu's
systemd, executor, journald, systemctl and Dash with the archive byte for
byte. The full cloud filesystem, cloud-init, installer and multi-user
login are outside this test. For an interactive shell and a full Ubuntu
Base archive, see the [Ubuntu Base guide](README.md).

| Input | SHA-256 |
| --- | --- |
| Server root archive | `ba571e764a704e8b51ae92fddb5e1d9646884f07a563abda78b90ec5f3e3d335` |
| Pristine test disk | `176829d3da15fb1eb5d07dc59f3fb7b26c688c79ae3a4cab294f376b3f256c65` |
