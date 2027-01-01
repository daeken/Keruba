# Journal recovery on the guest-built kernel

The [test binaries](../native/record.json) compiled inside the two
x86-64 guests produced the same set of [filesystem images](../ext4/record.json).
We copied the six interrupted images from the Keruba run and booted
each on Linux 6.12.121 and the [Keruba release](../cycle/record.json)
from the second build. Each system got its own copy.

| Snapshot | Expected result | Linux | Keruba |
| --- | --- | --- | --- |
| Create, before commit | File absent | [Pass](linux-before-commit.serial.txt) | [Pass](keruba-before-commit.serial.txt) |
| Create, after commit | File and payload present | [Pass](linux-after-commit.serial.txt) | [Pass](keruba-after-commit.serial.txt) |
| Create, mid-checkpoint | File and payload present | [Pass](linux-mid-checkpoint.serial.txt) | [Pass](keruba-mid-checkpoint.serial.txt) |
| Replace, before commit | Original inode 101 | [Pass](linux-publish-before-commit.serial.txt) | [Pass](keruba-publish-before-commit.serial.txt) |
| Replace, after commit | Replacement inode 107 | [Pass](linux-publish-after-commit.serial.txt) | [Pass](keruba-publish-after-commit.serial.txt) |
| Replace, mid-checkpoint | Replacement inode 107 | [Pass](linux-publish-mid-checkpoint.serial.txt) | [Pass](keruba-publish-mid-checkpoint.serial.txt) |

On another disk [Keruba](cross-guest.serial.txt) recovered a Linux
write and checked the contents, file mode and a hard link. Keruba
added a file. [Linux](cross-linux-readback.serial.txt) read it back.
All 14 boots shut down cleanly and passed read-only filesystem checks.

The [record](record.json) links the kernel digests, QEMU configuration,
input and output disks, console logs and filesystem reports to each
boot. The [earlier comparison](../../../x86_64/recovery/README.md)
used the same checkpoints at a different kernel revision. These are
guest journal tests on controlled images. They do not simulate losing
the host disk or disconnecting a cable.

[Repeat this test](../../../../../bootstrap/EXT4.md#boot-the-interrupted-images).
