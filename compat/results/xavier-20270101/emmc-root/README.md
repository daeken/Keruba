# Writable eMMC, eight CPUs and RTC time on Xavier

On January 2, 2027 UTC, the physical Jetson AGX Xavier booted Alpine 3.25.1
with a writable ext4 root on the soldered eMMC. CBoot loaded the same
`46652f8` kernel for both successful runs. Its test entry selected four
CPUs first and all eight on the next boot. Ubuntu's `primary` entry
remained the default. Ubuntu booted again and independently checked the
test extent and its own kernel and initrd.

| CBoot selection (UTC) | Run | Kernel | Result | eMMC reads / writes / flushes |
| --- | --- | --- | --- | ---: |
| 03:20:48 | 68 | `57aae0e`, built on the Xavier under Keruba `1115167` | [First refusal](first-refusal-legacy.bin) at CMD1 during legacy initialization | |
| 03:24:11 | 70 | Uncommitted timing-preserving build | [Second refusal](first-refusal-address.bin) at CMD13, addressed to card 1 | |
| 03:26:12 | 71 | `46652f8` | [First writable eMMC prompt](first-prompt-four.bin), four CPUs | 2,640 / 1,148 / 37 |
| 03:28:59 | 72 | `46652f8` | [First eight-CPU eMMC prompt](first-prompt-eight.bin), data persisted | 2,620 / 36 / 16 |

Both refusals reported interrupt status `98305` and root errno `5`.
Ubuntu confirmed byte-for-byte continuity of the guarded file across
both refusals. The first refusal capture has SHA-256
`cc910d180d5e851dc36fc808bb0c737204d86d164044e040c4bd838e9e0dbfae`.
The second has SHA-256
`751dff01b675dd6545e702d300b9ec3e19e09f4c1f91d3dae06bbef53f5cf494`.
The working driver kept CBoot's 102 MHz bus timing, checked the USER
area in EXT_CSD and confirmed transfer-ready status at card address 2.

## Writes and persistence

Keruba mounted 16,384 writable 4 KiB ext4 pages inside one preallocated
eMMC extent. Ubuntu's direct reads matched the complete 16,386-page
backing file, including both guards. The combined guard SHA-256 matched
on all four runs. Ubuntu completed all five passes of `e2fsck -fn` after
each successful boot. The first exit image matched the second entry
image byte for byte.

The four-CPU guest synced its first-boot marker, downloaded a
[deterministic 2,097,289-byte payload](../../../xavier/root_peer.py),
and committed it with `fsync`, rename and `sync`. It also made a mode-0640
sparse file of 8,388,613 bytes with 8,192 bytes allocated, then linked a
second name to the same inode. The eight-CPU guest found the marker and
both names and sent the original payload back for byte-by-byte comparison
on the Mac Studio. Ubuntu checked each file's SHA-256 and confirmed that
the two sparse-file names still shared inode 544 and had a link count
of two. Both successful eMMC runs shut down cleanly.

Local QEMU `virt` rehearsals with the same kernel each booted off a
copy of the Alpine fixture twice, with four CPUs and with eight CPUs.
Each second QEMU boot recovered the first boot's marker.

## Eight physical CPUs

The eight-CPU guest reported `0-7` online and `nproc` returned 8. It passed
`smp`, `smp-context`, `smp-lifetime`, `smp-job-control` and `smp-times`
once, then ran all five ten more times. The final `smp-stop` probe
confirmed its seven CPU-bound children had reached their assigned
CPUs. Poweroff found seven outstanding worker returns, drained a
distinct child TID per secondary CPU and parked all seven workers.
Keruba recorded 3,728 migrations and 2,012,576 ns of parallel overlap.

| CPU | Affinity | Physical timer PPI | Work runs (4 / 8 CPUs) | Timer preemptions (4 / 8 CPUs) | Drained TID (8 CPUs) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | `0x0` | 30 | 12,724 / 39,633 | 0 / 414 | |
| 1 | `0x1` | 30 | 1,061 / 3,789 | 0 / 310 | 739 |
| 2 | `0x100` | 30 | 96 / 1,767 | 0 / 231 | 740 |
| 3 | `0x101` | 30 | 0 / 1,551 | 0 / 251 | 741 |
| 4 | `0x200` | 30 | — / 1,502 | — / 225 | 742 |
| 5 | `0x201` | 30 | — / 1,501 | — / 252 | 743 |
| 6 | `0x300` | 30 | — / 1,451 | — / 213 | 744 |
| 7 | `0x301` | 30 | — / 1,439 | — / 206 | 745 |

## UTC from the PMIC

The MAX20024 calendar had been set earlier under Linux. Keruba read it
at warm boot and initialized UTC before starting Alpine. The four-CPU boot
read 03:26:17 and the guest first printed 03:26:24. The eight-CPU boot
read 03:29:03 and the guest first printed 03:29:13. During the eight-CPU
run, Keruba wrote and synced the value 1798860608 (03:30:08 UTC).
Ubuntu read back that value and the matching ext4 modification time.

Each row below intersects nine serial measurements of the guest's
whole-second `date -u +%s` result. The Mac Studio timestamped each
command before sending it and after receiving the response. The bounds
include command latency and the guest clock’s one-second granularity. They describe
agreement with the Studio's clock over each measurement group. The
experiment used warm reboots and a local clock reference.

| Boot and workload stage | First bracketed guest UTC | Guest minus Studio (ms) |
| --- | --- | ---: |
| Four CPUs, before writing | 03:26:30 | [−111.447, +87.947) |
| Four CPUs, after writing | 03:27:10 | [−132.420, +97.865) |
| Eight CPUs, before SMP stress | 03:29:19 | [−401.810, −96.424) |
| Eight CPUs, after SMP stress | 03:30:11 | [−574.584, −143.990) |

## Evidence replay

The [record](record.json) holds the image and capture digests, each
clock bracket, the CPU and controller counters, and Ubuntu's filesystem
results. The four linked binary captures above contain the initial
Keruba output. Full serial recordings and disk images remain private.

Run `python3 -B compat/results/xavier-20270101/emmc-root/check.py` from
the repository root to validate the public record. The optional
`--legacy-archive`, `--address-archive`, `--four-archive` and
`--eight-archive` arguments take the corresponding private capture
directories. Replay verifies their pinned files and derives the recorded
results again. See the [board procedure](../../../../kernel/xavier/README.md)
for the eMMC setup.
