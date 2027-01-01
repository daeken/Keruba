# Four CPUs on a Jetson AGX Xavier

**The first multicore boot and both repeats passed on 1 January 2027.**
We selected “Keruba SMP test” in CBoot on the same board that reached
the [first shell](../kernel/README.md) fourteen minutes earlier.
[Keruba at 176f210](https://github.com/daeken/Keruba/tree/176f210bf098a4712bc8fd335f7f99db9d7b8da8/kernel/linux)
started three more CPUs with PSCI. Each identified its hardware
affinity and acknowledged its own physical timer interrupt.

```text
Keruba CPU 0 affinity=0x0 timer=30
Keruba CPU 1 affinity=0x1 timer=30
Keruba CPU 2 affinity=0x100 timer=30
Keruba CPU 3 affinity=0x101 timer=30
Keruba SMP online=4
```

The [first transcript](first-attempt.txt) runs from the menu choice
through the return to the menu. The first five [user programs](../../../../scripts/linux_smp.py)
tested concurrent execution, register state across migration, task
lifetime, job control and CPU time accounting. Each exited with
status zero. The last requested shutdown while all three workers
were still active. Each worker returned its thread and parked.
Keruba reported 8,488 retirements and a zeroed 4 KiB frame on
reuse, then reset the board.

| Boot (UTC) | Timer preemptions on CPUs 0 / 1 / 2 / 3 | Migrations | Largest observed overlap (ns) | Workers parked |
| --- | --- | ---: | ---: | ---: |
| [20:32:55](first-serial.bin) | 20 / 18 / 15 / 14 | 155 | 1,999,776 | 3 |
| [20:33:39](boot-2.bin) | 17 / 19 / 14 / 12 | 156 | 2,000,352 | 3 |
| [20:34:11](boot-3.bin) | 18 / 17 / 11 / 14 | 155 | 2,000,032 | 3 |

The [scheduler](../../../../kernel/linux/src/scheduler.rs) compares
the elapsed intervals of different threads on different CPUs.
Those intervals overlap by about 2 ms. This shows concurrency.
We did not measure a speedup. The test used the first two of four
Carmel clusters, 512 MiB of RAM and an initrd. CBoot read the files
from eMMC. We used the original Ubuntu menu option after the last
run and checked its kernel, initrd and both filesystem mounts.

## Check the record

The [record](record.json) gives the source, hashes, byte ranges
and observations. The UTC times come from the host. Each linked
binary above contains all 1,097 serial bytes from its own boot,
including CRLFs. The readable transcript trims trailing whitespace,
uses LF, and marks gaps in firmware output. The full recordings
remain private because they contain hardware identifiers.

Run the offline checker from a current checkout. It checks each
recording against the original results and the live SMP test.

```sh
python3 -B compat/results/xavier-20270101/check.py --smp
```

To compare a rebuild, follow the [multicore instructions](../../../../kernel/xavier/README.md#multicore-test)
in a separate checkout at `176f210`. Pass the files from
`target/xavier/smp/` to the current checker. Add the two
`--raw` and `--repeat-raw` options only with the private recordings.

```sh
python3 -B compat/results/xavier-20270101/check.py --smp \
  --image PATH/Image --initrd PATH/smp.cpio --elf PATH/keruba-linux.elf \
  --raw PATH/first-smp.rx --repeat-raw PATH/repeat-boots.rx
```

We rebuilt all three files byte for byte with Rust 1.100.1 and the
archived BusyBox. QEMU also ran this Image with two and four CPUs.
Its CPU affinities, console and timer frequency differ from the board.
