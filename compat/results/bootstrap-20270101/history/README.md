# Keruba reads the history and checks the results

We booted the [Arm kernel built inside Keruba](../cold/aarch64/cycle/record.json)
on another copy of the empty developer disk. This time Git cloned the
public repository with its history. The only option to `git clone`
was `--quiet`. No script supplied the source tree or the crate files.

At [`e1bfe32`](https://github.com/daeken/Keruba/commit/e1bfe321df043c03b9ab89a53aed4be0563567ff)
Git reported a non-shallow checkout, **822 reachable commits** and a
clean tree. The guest ran `git fsck`, fetched all eight crates with
Cargo, then compiled offline. The host reread the crate archives and
compared both copies of the release with the original guest-built
kernel. The kernel sources were unchanged from `e98c618`.

| Machine | Full checkout and release build | Boot on that release |
| --- | --- | --- |
| AArch64 HVF | [1,024,000 identical bytes](aarch64/build.serial.txt) | [All 20 lines match Linux](aarch64/again.serial.txt) |

We booted the resulting kernel on its build disk with QEMU outbound
networking disabled. Inside that guest we ran

```sh
cd /work/Keruba
python3 -B compat/results/bootstrap-20270101/check.py --git
```

The checker read the local Git objects and reviewed the earlier
bootstrap logs in the checkout. Its output matched the [Linux
control](linux.txt) exactly, including the version edits. This
checks the evidence already present at `e1bfe32`. The guest did
not start a nested VM or re-run the earlier builds from those logs.

## What failed first

At `b2c29f3`, the [first Arm review](first-arm-review.txt) stopped
during `import ctypes` with `MemoryError`. The clone and kernel
build had already succeeded. Constructing a QEMU command for comparison
had imported a Python module needed only by the live Linux launcher.
The [change](https://github.com/daeken/Keruba/commit/e1bfe321df043c03b9ab89a53aed4be0563567ff)
moved that import to the function that uses it. The host still applies
the same process settings. The [guest ctypes issue](../../../ubuntu/service.md)
remains open.

See the [reproduction steps](../../../bootstrap/README.md#clone-the-full-history-and-check-the-results).
The [Arm run record](aarch64/record.json) identifies the starting disk,
release kernel, both VM launches, and the disk after each shutdown.
