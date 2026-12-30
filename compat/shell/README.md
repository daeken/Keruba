# Direct serial shell

`scripts/linux_shell.py` builds a small freestanding PID 1, packs it with the
pinned unmodified BusyBox, and boots directly to `ash -i` on `/dev/ttyAMA0`.
The shell runs in its own session with a controlling terminal. PID 1 waits for
it and powers the guest off when it exits. There is no acceptance collector.

```sh
python3 -B scripts/linux_shell.py
python3 -B scripts/linux_shell.py --kernel /absolute/path/to/Image
python3 -B scripts/linux_shell.py --linux-image /absolute/path/to/linux/Image
```

The default builds the current Keruba image. `--kernel` selects an existing
non-trace Keruba image; `--linux-image` boots Linux with the same kind of
archive. `--busybox` can select another copy of the pinned binary (its SHA-256
must match the reference). `--archive-out` saves the generated archive to a
new file. QEMU 11.1.4, clang, the Rust toolchain's `rust-lld`, and the local
BusyBox artifact are required; none is downloaded.

Type `exit` or Ctrl-D to leave; Ctrl-C is sent to the guest. When stdin is a
pipe or regular file, input is held until the first prompt and EOF sends an
`exit` command. The launcher puts a terminal into raw mode and restores its
settings on normal exit and handled termination signals. `SIGKILL` and host
failure cannot be caught. For a piped command that intentionally keeps running,
EOF does not forcibly interrupt that command.

The archive has 81 inodes including root, leaving 47 of the VFS's 128 inode
slots free. The SSH interactive archive with the same applets and its PTY
marker uses 95 inodes including root, leaving 33 slots free; the frozen SSH
reference and paired archives do not gain these nodes. The serial archive
includes `/dev/zero` (1:5), `/dev/full` (1:7), and 64 BusyBox applet links, including `cmp`, `truncate`, `awk`, `uniq`, `diff`, `gzip`, and
`gunzip`. PID 1 mounts a read-only process view at `/proc` before entering the
shell; the additional per-task records use a separate fixed quota. `tty`, `ps`
and `readlink /proc/self/fd/0` are checked on Linux and Keruba.
The selected applets are enabled in the pinned BusyBox configuration, but an
applet's presence does not guarantee its required kernel operations are
implemented. The filesystem is in RAM and changes disappear on shutdown.

A noninteractive regression exercises the prompt, interrupt, later command,
Ctrl-D, exit, short piped EOF and host terminal restoration. It also drives
commands one prompt at a time to check `cp`, a `tar` round trip, `cmp`, `/dev/zero`,
`/dev/full`, and the new applet pipelines on each kernel. A separate test sends
the same 1,287 bytes in one burst, checks all nine outcome lines and requires a
clean shutdown. That burst exposed lost input on the earlier frozen image; it
passes on the revised image. The check does not establish that arbitrary bulk
input is lossless:

```sh
python3 -B compat/shell/test_shell.py --kernel /absolute/path/to/Image
python3 -B compat/shell/test_shell.py --linux-image /absolute/path/to/linux/Image
```

The paired [metadata regression](test_metadata.py) compares directory, file,
hard-link, symlink, sparse-file, truncate and `du` observations on Linux and
Keruba with the same generated archive. It retains the commands, exact output,
image and archive hashes, and logs in a new directory outside the repository:

```sh
python3 -B compat/shell/test_metadata.py \
  --linux-image /absolute/path/to/linux/Image --kernel /absolute/path/to/Image \
  --out /tmp/keruba-shell-metadata
```

The optional immediate-interrupt stress check sends Ctrl-C as soon as it sees
the complete `RACE_READY` line, without a built-in delay. It checks the exact
bytes through the next prompt and fails on duplicate output or another
unexpected tail. Each run saves the raw terminal transcript, generated archive,
per-iteration marker/send times, and hashes in a new directory outside the repo.
An image must be selected explicitly; the test makes a hash-checked snapshot so
all iterations use the same kernel bytes.

```sh
python3 -B compat/shell/test_immediate.py --kernel /absolute/path/to/Image \
  --iterations 500 --out /tmp/keruba-ctrlc-evidence
python3 -B compat/shell/test_immediate.py --linux-image /absolute/path/to/linux/Image \
  --iterations 500
```

`--pause-ms` is available for an explicitly delayed comparison; its default is
zero. Different runs should compare their recorded archive hashes before being
interpreted as using identical inputs. A passing finite stress run is evidence
for those runs, not proof that an intermittent race is absent.
