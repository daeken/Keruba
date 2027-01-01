# Verus running inside a guest-built kernel

On 1 January 2027, an x86-64 Keruba guest built
[`14ff1b1`](https://github.com/daeken/Keruba/commit/14ff1b1b977e5fd83cb50734d0fda1255bfba3a3)
from GitHub. We booted its ELF on a copy of the build disk, disabled
outbound networking and ran the checkout's own verifier driver.

**All 50 positive runs passed.** The [guest transcript](prove.serial.txt)
and [native Linux comparison](native-linux.txt) agree on every case name,
execution order and verified count, with zero errors. The counts add
to 2,094 across configurations. This includes repeated checks of shared
code. The authority and memory-plan cases concern standalone code.

| Stage | Observation | Disk check |
| --- | --- | --- |
| [Linux guest](linux.serial.txt) | Fresh GitHub build in 24.82 seconds | [Clean](linux.e2fsck.txt) |
| [Keruba](rebuild.serial.txt) | Fresh GitHub rebuild in 1 minute 37 seconds | [Clean](rebuild.e2fsck.txt) |
| [Rebuilt Keruba](prove.serial.txt) | Checked Git history, ran Verus and Z3 offline, left the tree clean | [Clean](prove.e2fsck.txt) |

Both builds produced SHA-256
`189f4a0ca836ef579a4dabe2b52651f7ba196f19a24312b36350d53147c94d29`.
The [record](record.json) includes case counts, VM inputs, commands and
disk hashes. The [tool manifest](tools.json) identifies the prepared
base including the compiler and verifier. The native Linux comparison
used the same proof sources and pinned tools on the test host.

The [runner at this revision](https://github.com/daeken/Keruba/blob/14ff1b1b977e5fd83cb50734d0fda1255bfba3a3/compat/bootstrap/prove.py)
ran the Linux `rust_verify` driver with `--no-cheating`, one worker and
the release's Z3. Its full list had 36 linked suites, additional build
configurations, and three standalone inputs. The later Arm developer
descriptor proof is absent from this first run.

These results cover the specified contracts. They rely on the toolchain,
solver, VM and hardware. The host runs the separate mutation and native
test gates. The [proof inventory](../../../../verification/profiles.md)
describes which contracts are linked and where assumptions remain.

The published logs use LF and omit trailing whitespace. Host filenames
in QEMU arguments are normalized. Use `shasum -a 256 -c SHA256SUMS` here
to check the saved files.
