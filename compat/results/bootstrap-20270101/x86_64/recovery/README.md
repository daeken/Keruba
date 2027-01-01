# Booting the interrupted filesystems

**14 of 14 boots passed** on x86-64 KVM. Every shutdown was followed
by a clean read-only ext4 check. Linux 6.12.121 and the
[second Keruba rebuild](../cycle/second.serial.txt) each booted a copy
of every snapshot made by the [guest's own Rust tests](../ext4/README.md).

| Point of interruption | Expected file contents or state | Linux | Keruba |
| --- | --- | --- | --- |
| Before commit | No new file | [Pass](linux-before-commit.serial.txt) | [Pass](keruba-before-commit.serial.txt) |
| After commit | New file and payload | [Pass](linux-after-commit.serial.txt) | [Pass](keruba-after-commit.serial.txt) |
| During checkpoint | New file and payload | [Pass](linux-mid-checkpoint.serial.txt) | [Pass](keruba-mid-checkpoint.serial.txt) |
| Before replacement commit | Previous file at inode 101 | [Pass](linux-publish-before-commit.serial.txt) | [Pass](keruba-publish-before-commit.serial.txt) |
| After replacement commit | Replacement at inode 107 | [Pass](linux-publish-after-commit.serial.txt) | [Pass](keruba-publish-after-commit.serial.txt) |
| During replacement checkpoint | Replacement at inode 107 | [Pass](linux-publish-mid-checkpoint.serial.txt) | [Pass](keruba-publish-mid-checkpoint.serial.txt) |

The replacement test also checks directory exchange, hard links and
the cleanup of unlinked files. Each system kept the old contents before
commit and recovered the new contents at both later interruption points.

On a separate disk, [Keruba](cross-guest.serial.txt) recovered an
interrupted Linux write, checked the data and permissions, and wrote
a new file. [Linux](cross-linux-readback.serial.txt) read that file on
the very next boot. This is a guest filesystem test using copies of
raw images in QEMU. It does not model loss of storage on the host.

The [record](record.json) includes the normalized QEMU command,
kernel and disk hashes, console digests and all 14 filesystem reports.
The console logs retain the shell's original line wrapping.
[Repeat these boots](../../../../bootstrap/EXT4.md#boot-the-interrupted-images).
