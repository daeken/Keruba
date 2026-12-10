# Paused M2b platform observations

Read-only observations of the `virt10-m2b-v1` machine of [the M2b enabling
contract](m2b-platform.md), taken with `-S` so no guest instruction ever runs.
They are reproducibility evidence for review, not an admission check: no arm of
the section 1 admission table is decided, and no allowlist, planner, backend,
proof or Linux differential is involved.

## Pinned inputs

Two runs of this build; the executable is digested before and after each one.

- **QEMU.** `qemu-system-aarch64`, version line `QEMU emulator version 11.1.4`,
  arm64 macOS Homebrew build, 31,494,480 bytes, sha256
  `bc1a2abefbf006430f8aac798aaaf66e64e1c4888e8778ccbcd817267a736522`.
- **Image.** M2 entry-probe ELF, sha256
  `826cb749ff8ae7023184fc294c468c1a33a46e5f98c4b1d360faf2c54a19a685`,
  46,928 bytes, ELF64 little-endian `ET_EXEC`/`EM_AARCH64`, entry
  `0x0000_0000_4008_0000`.

The version line alone does not identify the reviewed build; compare the digest.
The image is the M2 entry-probe image standing in for a not-yet-existing M2b one,
so its digest is recorded, not admitted.

## Reproduce it by hand

From Keruba, build the entry image without booting it:

```sh
CARGO_TARGET_DIR="$PWD/target/paused-observation" cargo build --release --locked --offline \
  --target aarch64-unknown-none-softfloat -p kernel --features entry-probe
```

Verify the resulting `target/paused-observation/aarch64-unknown-none-softfloat/release/kernel`
and the QEMU executable against the hashes above. Copy the image to a `0400`
file in a fresh `0700` directory. Use short, launcher-owned paths that cannot
inject QEMU sub-options or change during the run. Start the exact section 1
vector with those paths (substitute the placeholders):

```sh
qemu-system-aarch64 \
  -machine virt-10.0,gic-version=3,virtualization=off,secure=off,highmem=off,acpi=off,its=off,msi=off,iommu=none,usb=off,virtio-mmio-transports=0,dtb-randomness=off \
  -accel tcg,thread=single -cpu cortex-a72 -smp 1 -m 128M \
  -nodefaults -no-user-config -nic none -global fw_cfg_mem.dma_enabled=off \
  -no-reboot -display none -monitor none -serial file:<log> \
  -qmp unix:<private-socket>,server=on,wait=off -S -kernel <checked-elf>
```

Attach to `<private-socket>` with any QMP client: one JSON object per line, a
`QMP` greeting, one `{"execute": "qmp_capabilities"}`, then `query-status`,
`query-cpus-fast`, `query-memory-size-summary`, and `query-pci`. Send five
`human-monitor-command` requests with `{"command-line": "..."}` in `arguments`:
`info qtree`, `info mtree`, `info mtree -f`, `info roms`, `info registers`.
Finish with a second `query-status`. Keep one request outstanding at a time and
record its reply separately from asynchronous events. Both status replies must
report `prelaunch` and `running: false`.

Nothing else is sent: no `cont`, `stop`, `quit`, `system_reset`, migration,
hotplug or QOM/register write. Use a 20 s deadline for connection and replies;
close the socket and terminate QEMU on completion, error or timeout. Stop only
the QEMU process you launched, from the host: send `SIGTERM`, then `SIGKILL` if
it has not exited within a bounded wait. Confirm exit before reading the serial
file (zero bytes in the recorded runs) or removing the private directory.

## What the paused machine shows

**Machine state.** `query-status` is `prelaunch`/not running at both ends.
`query-cpus-fast` lists one CPU, `cortex-a72-arm-cpu`, target `aarch64` (its
`thread-id` is host data and varies); `query-memory-size-summary` reports
`base-memory` 134,217,728, `plugged-memory` 0. `info registers` prints
`PC=0000000040080000`, `PSTATE=00000000400003c5 -Z-- EL1h FPU disabled`, every
`X0`-`X30` and `SP` zero: reset state, not a running guest.

**Device graph.** `info qtree` realizes ten devices on `main-system-bus`:
`platform-bus-device`, `fw_cfg_mem`, `gpio-key`, `pl061`, `gpex-pcihost`,
`pl031`, `pl011`, `arm-gicv3` and two `cfi.pflash01`; `gpex-root` sits alone on
`pcie.0`, and no ITS, virtio transport, USB controller, block or net device
appears. `query-pci` agrees: one bus, one vendor `0x1b36` device `0x0008`, class
`0x0600` (`Host bridge`), slot 0.

Three reachability properties come from the graph, not the argv: `fw_cfg_mem`
reports `dma_enabled = false`, `gpex-pcihost` `bypass-iommu = false`, and
`arm-gicv3` `has-lpi = true` although `its=off,msi=off`. No `gicv3_its` MMIO row
exists. The name `gicv3-its-sysmem` is not evidence of an ITS or an active
requester. Both `cfi.pflash01` devices show `drive = ""`: unbacked flash.

**Memory map.** `info mtree` prints the `memory` address space below, with
inclusive ranges; add one for the half-open end the contract uses:

```text
0000000000000000-0000000003ffffff (prio 0, romd): virt.flash0
0000000004000000-0000000007ffffff (prio 0, romd): virt.flash1
0000000008000000-000000000800ffff (prio 0, i/o): gicv3_dist
00000000080a0000-00000000080bffff (prio 0, i/o): gicv3_redist_region[0]
0000000009000000-0000000009000fff (prio 0, i/o): pl011
0000000009010000-0000000009010fff (prio 0, i/o): pl031
0000000009020000-0000000009020007 (prio 0, i/o): fwcfg.data
0000000009020008-0000000009020009 (prio 0, i/o): fwcfg.ctl
0000000009030000-0000000009030fff (prio 0, i/o): pl061
0000000040000000-0000000047ffffff (prio 0, ram): mach-virt.ram
```

The remaining rows are containers and aliases: platform bus
`0x0c00_0000-0x0dff_ffff`, PCI MMIO alias `0x1000_0000-0x3efe_ffff`, ioport
window `0x3eff_0000-0x3eff_ffff` with a nested `gpex_ioport`, ECAM alias
`0x3f00_0000-0x3fff_ffff`, CXL host window `0x0040_0000_0000-0x0040_000f_ffff`.
`mach-virt.ram` is the only `ram` row, at `[0x4000_0000, 0x4800_0000)`. The other
address spaces are `I/O`, `cpu-memory-0`, `gicv3-its-sysmem` and `gpex-root`.
`info mtree` lists no separate rows under `gicv3-its-sysmem`; the flattened view
actually shares the `system` root with `memory` and `cpu-memory-0`. The CXL
window has no populated flat region. **Address-space order and FlatView
numbering vary between launches**: compare named spaces and their mappings,
not just line order or view numbers.

**ELF ROM inventory.** `info roms` lists exactly three loader rows, all `mem=ram`,
from the checked image: `0x4008_0000`/`0x004824`, `0x4008_4828`/`0x00110b` and
`0x4008_5938`/`0x010048` (address/size), one per program header segment. Row names
embed the launch path. No DTB or other loader row in RAM is listed.

## What this does not establish

These records decide nothing: nothing is compared against the reviewed
allowlist, schema, property set or map, so no device and no pool is admitted and
no `cont` is authorised. No instruction ran, so nothing is claimed about the
registers after `cont`, the `GICR_CTLR.EnableLPIs` read, timer or IRQ behaviour,
MMU or pool ownership, scratch retirement, the A/B discriminator, M2b proofs or
Linux compatibility. `has-lpi = true` is a capability reading and excludes no LPI
table work by itself; the cold-state argument and the one `EnableLPIs == 0` read
are separate obligations. Gates still open before any real guest: a reviewed M2b
image and its pinned digest (the one above is a stand-in), an admission check
comparing these records against the contract that refuses on any mismatch
including the reject/no-`cont` branch, and only then the single authorized resume.
Do not carry these observations over to a different build, argv or device graph.
