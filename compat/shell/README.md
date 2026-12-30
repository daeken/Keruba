# Direct serial shell

The [serial launcher](../../scripts/linux_shell.py) makes a deterministic
external `newc` archive with one executable, the pinned upstream BusyBox.
The kernel follows `/init -> bin/busybox`. BusyBox runs its own init
applet as PID 1 and reads [inittab](inittab). It mounts a process view
at `/proc`, waits for a login ash session on `/dev/ttyAMA0`, then runs
`poweroff -f`. The shell reads [profile](profile) and owns its controlling
terminal. The [comparison collector](../m4/README.md) uses its own archive.

```sh
python3 -B scripts/linux_shell.py
python3 -B scripts/linux_shell.py --kernel /absolute/path/to/Image
python3 -B scripts/linux_shell.py --linux-image /absolute/path/to/linux/Image
python3 -B scripts/linux_shell.py --pack-only --archive-out /tmp/keruba-shell.cpio
```

The default builds the current Keruba image. Use an existing non-trace
image with either kernel option. `--busybox` selects a different copy of
the [pinned binary](../m4/README.md). The SHA-256 must match. Use
`--archive-out` with a new filename to keep the CPIO, with or without
launching a guest. Packaging needs Python 3.10+ and the BusyBox binary.
Booting needs QEMU 11.1.4. A kernel build needs the pinned Rust toolchain.

Type `exit` or Ctrl-D to leave. Ctrl-C goes to the guest. When stdin is a
pipe or regular file, input waits for the first prompt and EOF sends an
`exit` command. A foreground program must return before the shell can act
on that command. The launcher restores the host terminal on normal exit
and handled termination signals. A host crash or SIGKILL prevents cleanup.

The serial archive uses 85 of the VFS's 128 inodes including root. It
includes 66 applet links and character devices such as `/dev/zero` and
`/dev/full`. The separate SSH interactive archive uses 97 inodes. Proc
records use another fixed quota. The filesystem lives in RAM and changes
disappear on shutdown. Some applets require Linux interfaces outside
[the supported profile](../../docs/linux-initramfs.md).

For a four-CPU shell, add `--cpus 4` to the serial or SSH launcher.
Compare `nproc` with `taskset 8 nproc` and inspect `/proc/cpuinfo`.

## Paired initrd checks

The following tests each use one archive and four boots. Only the kernel
changes. Use fresh output directories outside the repository.

```sh
linux="$HOME/keruba-oracle/6.12.121/out/Image"
image=target/linux/image/Image
python3 -B compat/shell/test_cpio.py --busybox-init --linux-image "$linux" \
  --kernel "$image" --out /tmp/keruba-init
python3 -B compat/shell/test_cpio.py --linux-image "$linux" \
  --kernel "$image" --out /tmp/keruba-script
python3 -B scripts/linux_smoke.py --pty-exec --kernel "$image" --out /tmp/keruba-probes
python3 -B compat/shell/test_cpio.py --task-probes /tmp/keruba-probes \
  --linux-image "$linux" --kernel "$image" --out /tmp/keruba-names
```

The first uses the direct login archive. It checks the exact prompt, echoed
input, PID 1 name and rewritten command line including both NULs, the
resolved executable link in `/proc/1`, terminal name, login shell identity
and shutdown. The second uses the host's
`cpio -o -H newc` and [a shebang script](simple-init.sh) as PID 1. It
checks the redirected count from `seq 1 10000 | wc -l`, file readback and
poweroff. Host inode and timestamp metadata may change the system archive
between experiments. The third archive uses [a separate init script](task-names.sh)
to run the [task-name and descriptor exec probes](../smoke/README.md)
and checks their printed results and exit statuses. Each run retains the exact CPIO, hashes, QEMU arguments
and serial streams.

## Terminal and filesystem checks

```sh
python3 -B compat/shell/test_shell.py --kernel "$image"
python3 -B compat/shell/test_shell.py --linux-image "$linux"
python3 -B compat/shell/test_metadata.py --linux-image "$linux" \
  --kernel "$image" --out /tmp/keruba-shell-metadata
```

The launcher tests exercise job control, terminal restoration, Ctrl-C,
Ctrl-D, piped EOF, `ps`, device files, archive round trips and applet
pipelines. They check `dd conv=fsync`, `sync -f` and a copy and pipe of
all 1,312,536 BusyBox bytes. To check for lost input, the launcher sends
1,287 bytes of applet commands in a single 1,356-byte burst. A subshell
groups them so ash reads the entire block before printing results.
The test requires nine complete result lines in order, a successful
subshell exit, a fresh prompt and clean poweroff.

Canonical lines cross the software flow-control boundary
and the 4096-byte record limit. BusyBox `read -t 0` polls for the complete
record without consuming it. The shell prints `DRAIN` before starting
the reader. When `IXOFF` is enabled and the record exceeds 3968 bytes,
the stop byte must precede that marker and the start byte must follow it.
Both bytes must be absent below the threshold and with `IXOFF` disabled.
The test compares the entire response, including the count and next prompt.

The metadata comparison packs the login archive once and uses the
same four-boot driver as the PID 1 comparison. It retains `commands.ash`,
`expected.bin`, the archive and the raw streams for each boot. It
records exact directory sizes, links, holes,
truncation, block counts and `du` on both kernels. It opens the second
of two hard links, reopens it through proc and moves it into a directory.
Both descriptors must follow the new name. Unlink and replacement leave
the original data readable. A replacement open keeps its own contents.
The comparison checks independent offsets and the full ` (deleted)`
paths after renaming, deleting and recreating the parent directory.
It also starts the BusyBox `readlink` applet through a hard link and
through a symlink to it. Both must report the selected executable path.
From that alias, reading the executable of PID 1 or the login shell
must return `/bin/busybox`. A second shell runs through a new hard link,
renames and removes it and then creates a replacement. The `readlink`
and `cmp` children must still see the running shell's original binary at
`/proc/$$/exe` after expansion of the shell PID.

During a paste the terminal can echo a suffix of the input while ash
changes modes. In
`check-20261230-09` the echoed suffix began at `META_END` and produced
an extra delimiter before the real results. The comparison failed.
The commands now construct the delimiters with `printf` so the pasted
bytes cannot contain them. The expected output is unchanged and duplicate
delimiters still fail.

## Immediate-interrupt stress

```sh
python3 -B compat/shell/test_immediate.py --kernel "$image" \
  --iterations 500 --out /tmp/keruba-ctrlc-evidence
python3 -B compat/shell/test_immediate.py --linux-image "$linux" \
  --iterations 500 --out /tmp/linux-ctrlc-evidence
```

The stress test sends Ctrl-C as soon as it sees a complete `RACE_READY`
line. It checks every byte through the next prompt. The default writer is
the ash builtin `printf`. Use `--writer echo` for a separate comparison.
The default pause is zero. `--pause-ms` is explicit in the result, as are
the image and archive hashes, raw serial bytes and per-iteration timings.
The driver accepts `--cpus 1` through `--cpus 4` and records the count.
The integrated `--smp --stress` check uses four CPUs on both guests.

An earlier Keruba build duplicated output when interrupted during a write.
The driver now commits each write to a transmit queue before servicing it.
The Linux control also produced duplicate markers in some earlier runs
with the development init. Two separate 500-trial runs saw two duplicates
each. Matching a finite run cannot rule out this timing effect. The
frozen interactive comparison uses a recorded 100 ms pause after its
ready marker. The stress test remains strict and reports any deviation.
