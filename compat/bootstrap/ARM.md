# AArch64 developer fixture

Run the assembler on an Ubuntu Linux host with Python 3.11+, APT,
`dpkg-deb`, `curl`, `tar`, and e2fsprogs installed. It uses the Ubuntu
archive keyring and a staging directory writable by the invoking user.
The host can be x86-64 or AArch64.

```sh
python3 compat/bootstrap/arm_image.py /path/to/arm-dev.img \
  --work /path/to/download-cache \
  --registry /path/to/cargo/registry
```

The assembler resolves AArch64 Ubuntu Ports packages in a private APT
configuration and checks each extracted package against its signed
archive metadata. The pinned [Rust 1.100.1 distribution manifest](https://static.rust-lang.org/dist/channel-rust-1.100.1.toml)
supplies the SHA-256 values for the Linux compiler, Cargo, host
standard library, `aarch64-unknown-none-softfloat` standard library,
and LLVM tools. Only public crates named in `kernel/linux-net/Cargo.lock`
are seeded into the guest cache. The initial image's `/work` is empty.
The adjacent JSON records the package versions and checksums, boot
scripts, lockfile, and image checksum. Updated Ubuntu archive packages
can change the resulting image.

Boot a writable copy or a snapshot as a VirtIO block device on AArch64
QEMU `virt` with a PL011 serial console. Linux uses
`console=ttyAMA0 root=/dev/vda rw rootwait init=/sbin/init`. Enable QEMU
user networking with IPv6 disabled and set the VM clock to current UTC
for the HTTPS checkout. The assembler resolves a public GitHub IPv4
address for the guest's hosts file. Pass `--github` with a verified
public address to reproduce that selection. The guest uses the shared
`/opt/console.sh` and `/opt/build.sh <public-commit>` entry points.

## Empty Cargo home

With the developer DNS changes, use `--cold` in place of `--registry`
and omit `--github`. This leaves the guest's Cargo home empty and
puts only localhost in its hosts file. Run the
[full cycle](README.md#start-with-an-empty-cargo-home) with `--arch aarch64`,
`--cold` and `--outbound` to fetch the source and locked crates.

## Optional verifier

Add `--verus-zip /path/to/verus-0.2026.12.06.d8ac11a-arm64-linux.zip` to
the assembler command to include the release's verifier and solver
under `/opt/verus`. The assembler checks the ZIP against the arm64-linux
SHA-256 and Rust release in
[`verification/toolchain.lock.json`](../../verification/toolchain.lock.json).

After checking out the public source in the guest, run
`python3 compat/bootstrap/prove.py --only range` from the checkout.
