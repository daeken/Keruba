# First Alpine shell on the Jetson AGX Xavier

On 1 January 2027 at 21:18:11 UTC we selected the Alpine image from
commit `d0eb1f4`. [The console](first-attempt.txt) starts with the
first Keruba banner and ends at shutdown. This is a disposable RAM
root loaded from eMMC by CBoot. All four CPUs ran. All six musl
thread cases passed, and the interactive shell installed four local
packages after repeating the request with `--force-non-repository`.

The board reported 34,099,691,520 bytes across ten memory ranges.
After reservations and metadata Keruba managed 32,562,683,904 bytes.
A single process wrote and checked **6,291,456 pages** in a 24 GiB
mapping, unmapped it and repeated the entire test. Free RAM returned
to 32,545,509,376 bytes both times.

The first 150,000-file test did **not** finish. After 61 minutes with
only the start marker, we sent Ctrl-C and exited the shell. The
kernel parked all three workers and returned to CBoot. Keep this run
separate from subsequent boots with the directory index.

[The original bytes](first-serial.bin) include CRLF, terminal cursor
queries and the interrupt. The readable transcript removes the queries,
normalizes line endings and strips trailing whitespace. The private
recording also includes firmware output and board identifiers. Its
copies on the two Macs matched. The [record](record.json) pins the
kernel, archive, prompt and byte ranges.

From the repo root, run

```sh
python3 -B compat/results/xavier-20270101/check.py --alpine
```

With the private files, add `--raw live-first.rx --image KerubaAlpine.Image
--initrd KerubaAlpine.cpio --elf KerubaAlpine.elf`.
