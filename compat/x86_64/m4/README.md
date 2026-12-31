# x86-64 M4 archive

Build a new archive directory with Clang and LLD. No Linux sysroot is needed.

```sh
python3 -B compat/x86_64/m4/build.py --out /tmp/keruba-m4-x86
```

The default inputs are the pinned BusyBox executable and config under
`~/keruba-oracle/x86_64/guestbin` and the original BusyBox 1.37.0 source
tarball under `~/keruba-oracle/m4-busybox/inputs`. Use `--busybox`,
`--busybox-config`, and `--busybox-source` for other locations. The builder
verifies each input digest. `--clang` and `--linker` select tool paths.

The output contains `initramfs.cpio`, `archive.json`, and the freestanding
collector and guests. The archive reuses the original case scripts and
expected observations from the [AArch64 M4 runner](../../m4/README.md).
It contains `/dev/ttyS0` as character device 4:64, and the collector opens it
for the interactive shell. Boot with `console=ttyS0,115200n8 rdinit=/init`
and read the `KERUBA-M4 v1` stream with the existing strict serial parser.
