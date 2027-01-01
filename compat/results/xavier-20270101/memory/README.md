# One million files and 30 GiB on a Jetson AGX Xavier

At 22:29:25 UTC on 1 January 2027 we chose the memory test entry
on the same kit as the [first Alpine run](../alpine/README.md).
Keruba `fc16804` ran an Alpine 3.25.1 RAM root with four CPUs.
The [full console](first-attempt.txt) includes all six musl thread
cases, the two forms of the local package install, and shutdown.

| Test in the same boot | Observed result |
| --- | --- |
| Private 24 GiB, twice | All 6,291,456 pages checked in each pass |
| 150,000 files | Finished in under a minute after the directory index change |
| Shared 256 MiB | Child and parent saw each other's changes |
| Private 30 GiB, twice | All 7,864,320 pages checked in each pass |
| 1,000,000 files | Verified all files, replaced half, verified the whole directory again |
| Shared 2 GiB | 524,288 shared pages, per-process protection changes and a futex wakeup |

The [memory probe](../../../alpine/ram/ram-check.c) checks every byte
for zero before writing tags to each page, then reads all tags while
the mapping is resident. The 30 GiB runs started and ended with
32,450,822,144 bytes free. Both dropped to 49,823,744 bytes free.
The kernel accounted for all 34,099,691,520 bytes listed as RAM.
It reserved 756,932,608 bytes, spent 874,512,384 on bookkeeping
and managed 32,468,246,528. These numbers reflect this exact image.
The process never owned firmware, kernel or allocator pages.

The [file probe](../../../alpine/ram/inode-check.c) compared directory
inode numbers with `fstat`, checked distinct identities, kept a removed
file open across replacement and verified data. It also checked a 17 MiB
file and a sparse write at 8 GiB. The first test ran on an older build
for more than an hour before we stopped it. Both runs here completed.
The filesystem was in RAM. Persistent storage is covered separately.

The same binaries and musl loader on the kit's Linux 4.9.253-tegra-virt
kernel passed at 24 GiB, both file counts on tmpfs, and both shared sizes.
We skipped the 30 GiB Linux comparison because the running Ubuntu system
had less than 30 GiB available. Linux processes outside the test can
move its free-memory counters.

## Check the recording

```sh
python3 -B compat/results/xavier-20270101/check.py --memory
```

The [record](record.json) pins the exact [serial bytes](first-serial.bin),
the first prompt, source tree, Image, ELF and initramfs. The readable
transcript removes terminal cursor queries, normalizes line endings and
strips trailing whitespace. Both Macs have matching private recordings,
including firmware messages that contain board identifiers. With the
archive extracted, add `--raw live-first.rx --image KerubaMemory.Image
--initrd KerubaMemory.cpio --elf KerubaMemory.elf`.
