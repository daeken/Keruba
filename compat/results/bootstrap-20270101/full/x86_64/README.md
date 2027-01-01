# A one-line change built by Keruba

After the [two matching builds](cycle/record.json) at
[`3f38da8`](https://github.com/daeken/Keruba/commit/3f38da8568300604958ed229bc2b85a72cde12af),
the host chose a fresh label. Three more x86-64 KVM guests booted copies
of that checkout in succession, each with outbound networking disabled.

| Running kernel | `uname -v` | Guest action |
| --- | --- | --- |
| [Original](edit/edit.serial.txt) | `Keruba Linux personality` | Change the single `UTS_VERSION` declaration, show the Git diff, compile the kernel |
| [Edited](edit/restore.serial.txt) | `Keruba rebuild 010bdc8f44135464` | Read the new version via uname and procfs, restore the source with Git, recompile |
| [Restored](edit/boot.serial.txt) | `Keruba Linux personality` | Check the clean checkout, kernel bytes and restored version |

The edited file was `kernel/linux/src/system.rs`. The other kernel
identity fields stayed at `Linux 6.12.121-keruba`. The original
and restored kernels matched in a direct file comparison, including
all 1,235,432 bytes. Their SHA-256 digests tell the same story.

| Release kernel | SHA-256 |
| --- | --- |
| Original | `e94813cc8ddc491a13f65176fd3fa3804b08f83d42021dcd7e6d3ebb25a22b53` |
| Edited | `7d6088daef179c8d11dd1e87ced5ca2188d5a18d06bf50e5ef3f0349ff446ce0` |
| Restored | `e94813cc8ddc491a13f65176fd3fa3804b08f83d42021dcd7e6d3ebb25a22b53` |

The host read the changed and restored source files from the stopped
disks. It checked both kernel exports against the Cargo artifacts.
All three filesystems passed read-only checks. The
[record](edit/record.json) links each boot's input to its predecessor.
The [runner](../../../../bootstrap/README.md#change-the-kernel-and-boot-the-change)
explains how to reproduce this test with a different label.
