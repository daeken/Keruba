# Xavier SSH and terminal checks

Three physical Keruba boots on January 2, 2027 (UTC) exercised hardware
entropy, Dropbear, the serial shell, and an Alpine root on writable NVMe
ext4. These are the results of the recorded functional checks.

| Selected (UTC) | Kernel | Observed result |
| --- | --- | --- |
| 00:14:16 | `41aa0b8` | RNG1 reported its clock gated. Alpine wrote and synced the ext4 marker. |
| 00:17:12 | `fb69a9a` | RNG1 provided hardware entropy. A Dropbear command and interactive PTY session succeeded. The serial shell then reported a process-group error and showed no controlling terminal or foreground group. |
| 00:28:42 | `a6b2ab1` | The interactive PTY session succeeded again. The serial shell had a controlling terminal and foreground group after SSH. |

Both interactive sessions reported 32 rows and 96 columns and returned
the expected exit status 23. The clean terminal `uname -a` output is in
the transcript. The peer saved and compared all 2,097,289 deterministic
payload bytes over SSH on the second boot. It read and compared the same
bytes after the third boot.

Each exit image matches the next recorded entry image by SHA-256. The
first boot's entry is the archived seed. All three exit images match
the digests independently read back on Ubuntu, whose logs show all five
`e2fsck -fn` passes. The guard digest is consistent across the three
checks. The private manifests cover 74 files in total.

The [transcript](transcript.txt) is a projection. It retains the PTY size
and uname lines and summarizes the other checks. It omits the shell
session and device details. The [record](record.json) pins the inputs
by digest. The raw captures and images remain private.

From the repository root, check the published record and replay any
available unpacked capture directories. Replay reads files and verifies
their manifests. Run the final command to exercise the negative checks.

```sh
python3 -B compat/results/xavier-20270101/ethernet/ssh/check.py
python3 -B compat/results/xavier-20270101/ethernet/ssh/check.py \
  --nvme-entropy-archive "$ENTROPY_ARCHIVE" \
  --rng1-clock-archive "$RNG_ARCHIVE" \
  --ssh-terminal-archive "$TERMINAL_ARCHIVE"
python3 -B compat/results/xavier-20270101/ethernet/ssh/test_check.py
```

These checks complement the earlier [NVMe root record](../../nvme-root/README.md).
