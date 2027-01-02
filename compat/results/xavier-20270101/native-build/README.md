# A physical Xavier built Keruba under Keruba

On January 2, 2027 (UTC), the Jetson AGX Xavier booted Alpine 3.25.1
on Keruba from the guarded NVMe ext4 filesystem. It got an IPv4 lease,
downloaded Git and the Rust toolchain, and built a **QEMU Arm kernel**
from the [GitHub checkout at 1115167](https://github.com/daeken/Keruba/commit/111516703d2fad4549f5e4922d50e835409ad80d).
CBoot had loaded the running kernel from eMMC. The source, tools and
build output lived in tmpfs.

[Read the serial excerpts](xavier.txt) or [see the first BusyBox shell](busybox.bin).
The board transcript joins wrapped commands, normalizes carriage returns
and omits terminal queries. Each `[...]` marks a cut. We kept the full
serial captures privately because they also contain local network details.

## What happened on the board

1. We set the clock manually. Git used a per-command IPv4 address from
   `getent` on the first clone. Certificate verification stayed on.
   Git checked 3,069 paths. The commit and tree matched the Mac, and
   `git fsck --full` passed.
2. BusyBox wget produced a bad copy of the Rust release manifest. We used
   curl and checked the manifest and all five package hashes. Rust 1.100.1
   ran natively on Alpine. The first host-linker choice was unsupported.
   The second ran into the old 128 MiB ELF window. Alpine's LLD 23.1.6
   linked both host tools and the freestanding kernel on the third attempt.
3. [Cargo's release build](build.log) completed in 35 minutes and four
   seconds with one job. We briefly suspended and resumed it from the
   console. The original checkout remained clean. The board used
   `llvm-objcopy` to produce the Image and calculated both hashes.
4. During the build we replaced the direct proc link with a regular file
   containing the same DHCP resolver settings. After the build, an ordinary
   Git clone without an address override passed on the same boot. That
   checkout had 3,079 paths at [57aae0e](https://github.com/daeken/Keruba/commit/57aae0ed3a0474c4052e159e0310284ed0e15bfe).

## What we checked on other machines

The Studio received the files over TCP and the MacBook Air checked their
lengths and hashes. We compared the full files against two builds on
Alpine Linux AArch64 using the same Rust packages. Both matched byte for
byte, with Rust's bundled LLD 23.1.5 and with Alpine's LLD 23.1.6.
Two macOS builds matched each other but had a different function order.
We make no cross-host reproducibility claim beyond these comparisons.

| Board output | Bytes | SHA-256 |
| --- | ---: | --- |
| Image | 475,136 | `7d3e20c7571582fb35a06069b7a10e6e50d9ff708f194b0e2b947b64e34ffc1b` |
| ELF | 591,864 | `fd97c9c5b8059e4471cc797a8009c6166a9f19b2d06e690e9f1735c482a300cc` |

On the Air, QEMU `virt` booted the file received from the Xavier. The
[26 checks](smoke.txt) include 17 runs that reached userspace and nine
expected boot refusals. A separate four-CPU BusyBox session printed
`uname -a`, `id`, `nproc` and `/proc/version`, then powered off.
This run did not boot the newly built kernel on the physical Xavier.

## Check the record

```sh
python3 -B compat/results/xavier-20270101/native-build/verify.py
```

[The record](record.json) includes sizes and hashes for the original
artifacts and every QEMU serial stream. The verifier checks the public
files and the consistency of the transcript. With the preserved private
build ZIP, add `--bundle PATH` to check the actual binaries and all 26
streams too. The ZIP and the local network information stay out of Git.

To boot a saved Image from a Keruba checkout with the test inputs installed,
run these commands. The second command opens a BusyBox shell.

```sh
python3 -B scripts/linux_smoke.py --kernel /path/to/first-build.Image --cpus 4 --pty-exec
python3 -B scripts/linux_shell.py --kernel /path/to/first-build.Image --cpus 4
```
