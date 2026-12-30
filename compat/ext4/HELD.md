# Held sparse orphans across power loss

`test_held.py` creates a disposable, bootable journaled root image, then boots
Keruba with a fixed virtual RTC. It writes a persistent marker and creates
24 MiB and 32 MiB logical sparse files. The guest opens both files for reading,
unlinks them, confirms their initial bytes through the still-open descriptors,
and syncs. Only then does it emit the complete serial line
`HELD-CRASH-READY`. The runner stops its own QEMU subprocess immediately upon
that line, without sending shell exit or requesting an orderly guest shutdown.
Both descriptors are still open at simulated power loss. The small initial writes and `truncate` keep physical use low.

The preserved `forced.img` is inspected without changing it. The runner uses
`test_orphan.disk_state` to require the recovery flag and an exact two-entry
legacy orphan chain with the two guest-reported inode numbers, each allocated
and unlinked. `forced.chk`, `forced.e2fsck.txt`, `forced.logdump.txt`,
`forced.state.json`, and `forced.sha256` record the crash specimen and offline
diagnostics. Journal scheduling may affect whether the primary superblock
already exposes the chain; if this assertion fails, the specimen and logs are
retained for inspection.

Independent copies boot under Linux and Keruba. Each must preserve the marker,
leave the deleted names absent, clear the orphan chain and recovery flag, free
both inode bits, and pass the strict offline e2fsck check. Their free block and
inode counts must agree and differ from the original clean image by exactly
one block and one inode for the persistent marker. Keruba also checkpoints
the primary counters before the interruption. Recovery must free two blocks
and two inodes relative to that checkpoint. In the `--linux-only` reference
the dirty Linux superblock can still contain its initial counters. A final
read-only Linux boot must leave the recovered image unchanged.

Each phase (`forced`, `recovered-linux`, `recovered-keruba`, `readback`) records
its `.command.txt`, `.serial.log`, `.stderr.log`, `.e2fsck.txt`, and `.sha256`.
`forced.guest.txt` records the exact guest command, including the readiness
marker. `HELD-INODES:<one>:<two>` records the pre-unlink inode numbers.
`ROOT-TEST-PASS` remains the clean-boot marker used by `test_root.boot`.

```sh
python3 -B compat/ext4/test_held.py --linux-only --inodes 4096 \
  --out /tmp/held-linux-new
python3 -B compat/ext4/test_held.py --kernel target/linux/image,disk/Image \
  --inodes 4096 --cpus 4 --out /tmp/held-paired-new
```

`--out` must be a new local directory. `--linux-image`, `--qemu`, `--cpus`,
`--inodes`, `--blocks-per-group` and `--timeout` select the same inputs and
geometry as `test_orphan.py`. The pinned formatter and BusyBox inputs are
required. There are no host mounts or physical devices. Failed runs retain
artifacts for diagnosis.
