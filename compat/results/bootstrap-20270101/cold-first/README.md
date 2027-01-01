# First complete run with guest DNS and an empty cache

At [`d2cdfb4`](https://github.com/daeken/Keruba/commit/d2cdfb4666c9959d694da84851c71a313d7e9980),
the Arm and x86-64 guests started with an empty work directory, an empty Cargo
home and only a localhost entry in `/etc/hosts`. Each resolved the
public servers, cloned the project from GitHub over HTTPS, checked the
Git objects, downloaded eight packages and built Keruba offline.
The host checked the contents of all eight archives against the
lockfile on each stopped disk.

| QEMU machine | Linux | First Keruba | Second Keruba | Boot and check |
| --- | ---: | ---: | ---: | --- |
| Arm TCG | [14m 35s](aarch64/cycle/linux.serial.txt) | [55m 02s](aarch64/cycle/first.serial.txt) | [29m 54s](aarch64/cycle/second.serial.txt) | [51 of 51](aarch64/cycle/boot.serial.txt) |
| x86-64 KVM | [38.42 s](x86_64/cycle/linux.serial.txt) | [3m 05s](x86_64/cycle/first.serial.txt) | [3m 11s](x86_64/cycle/second.serial.txt) | [51 of 51](x86_64/cycle/boot.serial.txt) |

Cargo measured the release builds. Times exclude Git, crate downloads,
VM boot and verification. The x86-64 output was identical in all three
VMs. The [record](x86_64/cycle/record.json) gives 1,253,016 bytes
with SHA-256 `4132eeb581440f8b0c8316228156bd6d811826ca05fb2198a6908fbf63215ad0`.

For Arm we used QEMU software emulation on an x86-64 host. The
[three Arm builds](aarch64/cycle/record.json) matched byte for byte.
Each measured 1,024,000 bytes and had SHA-256
`f49042abc76385337c6b683dbfee84c8f24be9dc4352141604ef1852d84db4fc`.

Each second-generation kernel compiled and ran a new Rust program
offline. The [independent Linux run](linux-verus.txt) and the guests
agree on the count for each positive Verus configuration. The sum
of 2,146 includes repeated configurations. The
[next revision](../cold/README.md) adds the UDP batch proof as a
52nd configuration. The [original cached experiment](../README.md)
and these runs use independent checkout disks.

[Check all saved records](../README.md#check-the-evidence-offline)
or [build an empty-cache disk](../../../bootstrap/README.md#start-with-an-empty-cargo-home).
