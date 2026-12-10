# Keruba

Keruba is a from-scratch Rust kernel designed for compositional verification
with Verus. Its long-term goal is to replace Linux without changes to userspace;
Linux kernel modules and internal kernel APIs are not targets. The core is
personality-agnostic, with explicit capability authority. Components share a
privileged address space and interact through ordinary Rust calls and explicit
contracts.

## First boot: AArch64 QEMU

Install [rustup](https://rustup.rs/), Python 3, and QEMU with
`qemu-system-aarch64` (`brew install qemu` on macOS). From the repo root:

```sh
./scripts/build.sh
./scripts/boot.sh
python3 scripts/smoke.py
```

The boot image prints `Hello from Keruba`. The smoke test also boots a separate
panic-probe image to check `¡AY KERUBA!`. See the [boot contract](docs/boot-contract.md)
for the supported platform and assumptions. This is a single-core serial boot,
not a milestone for memory isolation, Linux compatibility, or verified boot.

Run `python3 scripts/x86_smoke.py` for the parallel x86-64 slice: `qemu-system-x86_64`
boots a PVH-loaded image on `pc-q35-10.0`, prints the same hello line on COM1 and
stops through the `isa-debug-exit` test device, plus a separate panic probe. The
x86-64 target is an opt-in, not part of the default toolchain pin, so add it once:

```sh
rustup target add x86_64-unknown-none
```

See the [x86-64 boot contract](docs/x86-boot-contract.md); no interrupt, MMU-policy,
SMP or userspace behavior is included.

Run `python3 scripts/entry_smoke.py` for the separate M2 entry probe: a planned
EL1 exception returns, a GICv3 timer IRQ is acknowledged and torn down, and two
unexpected privileged traps stop the guest. See the [entry contract](docs/m2-entry-contract.md).
These are QEMU tests, not a proof of the exception or IRQ code.

## Design and evidence

- [Architecture and component dependencies](docs/architecture.md)
- [Foundational contracts](docs/contracts.md)
- [Decision records](docs/adr/0001-core-authority-boundaries.md)
- [Verification workflow and trust inventory](docs/verification.md)
- [Linux behavioral reference and compatibility tracking](docs/linux-compatibility.md)

Verus checks standalone byte-range arithmetic and the internal transitions of
an [authority fixture](docs/authority-slice.md): grant use, attenuation and
delegation, plus a bounded host revoke with a synthetic retained effect and
exact retirement. Neither proof target is linked into the kernel. Kernel caller
binding, platform discovery and managed memory are still open parts of M2.
The first Linux userspace milestone runs an unmodified statically linked init
fixture; a working BusyBox shell follows. An early x86-64 port will test that the
core contracts aren't tied to AArch64.

Licensed under [MIT](LICENSE). Use public specifications, public reference
implementations, and appropriately licensed dependencies.
