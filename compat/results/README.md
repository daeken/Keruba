# Reading the AArch64 observations

The [matrix](../linux-matrix.json) points into the JSON record using
JSON Pointers. Each row covers the named cases only. The record contains
stream bytes in hex for small cases, EOF, wait results, declared file
effects, seeds, tool versions, image and input digests and the hashes of
the external manifests. For SSH it gives byte counts and SHA-256 digests
of the matched streams. `ssh.pty_transcript` contains the complete ASCII
terminal exchange with CRLF preserved, including both Dropbear names
and executable paths.
Key-bearing archives and private keys are excluded.

With [the pinned inputs](../../docs/linux-initramfs.md) installed locally,
choose a fresh directory and run the following from the checkout root.

```sh
run="$HOME/keruba-oracle/paired-review"
python3 -B scripts/linux_check.py --network --smp --out "$run"
python3 -B compat/review-linux-check.py "$run" > "$run/observations.json"
python3 -B compat/test_review_linux_check.py "$run"
```

The reviewer requires a successful complete run and the original sources,
tools and raw files in place. It rechecks the Linux and Keruba transcripts,
the command lines and hashes, and the independent SSH, login and probe
checks. It rebuilds the expected serial initrd, each probe archive and
the separate paired task-name archive from the retained executables.
For both the PID 1 and filesystem transcripts it checks the saved input
script and expected bytes, each of the four QEMU commands, raw serial
output, exit status and poweroff. For SSH it checks the pinned binaries
and reconstructs the QEMU and client commands for each boot. A different
host, system cpio metadata, ephemeral credentials and fresh run paths can
change digests between experiments. Use one archive
within each comparison. Keep the original run directory outside Git.

With `--smp`, the reviewer compares the full BusyBox observations across
all four processor counts, checks that one- and four-CPU guest probes
used the same programs and archives, and replays the standalone SMP
parser against each retained serial log. It checks the commands and
transcripts of overlapping SSH sessions at both processor counts.

The last command checks the original run before and after trying
altered observations in memory. These include a missing boot, a wrong
guest result with a matching checksum and wrong terminal and executable
paths shared by all four SSH boots. All alterations must be rejected.

With `--stress`, the reviewer also requires the 25-login series and both
500-iteration immediate-interrupt tests. Without that flag these metrics
are null. A failed run cannot be substituted for a passing record. See
[the log](../../docs/progress.md) for observed Linux timing failures.
