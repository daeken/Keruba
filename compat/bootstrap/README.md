# Build Keruba inside Keruba

The acceptance test starts with a developer disk that has a compiler,
Git and an empty `/work`. A Linux guest and two successive Keruba guests
each fetch [the public repository](https://github.com/daeken/Keruba)
and build the same pinned revision. The last kernel boots with outbound
networking disabled and runs a Rust program and the selected proofs.

| Boot | Kernel supplied to QEMU | Starting disk | Required result |
| --- | --- | --- | --- |
| Linux control | Linux 6.12.121 | Fresh copy | Release kernel from GitHub |
| First | Linux guest's build | Fresh copy | Same kernel bytes |
| Second | First Keruba guest's build | Fresh copy | Same kernel bytes |
| Offline | Second Keruba guest's build | Copy of second checkout and tools | New Rust executable, verified Git objects, clean tree and requested proofs |

QEMU and the host handle power, storage and launching each kernel. Git,
Cargo, rustc, the linker, and on Arm the image converter, run in the guest.
The two architectures produce different formats. Compare the raw Arm
Image with the Arm control and the x86-64 PVH ELF with the x86-64 control.

## Select the public source

From a clean checkout of a **trusted, published** revision with the
developer profile and proof runner, use the following shell variables.

```sh
commit=$(git rev-parse HEAD)
tree=$(git rev-parse 'HEAD^{tree}')
cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml
registry=${CARGO_HOME:-"$HOME/.cargo"}/registry
```

Run the image assembler on Linux. Use a private working directory with
room for the 2 GiB base, four disposable copies, the extracted tools
and the package cache. The runner uses copy-on-write where available.
It needs Python 3.11+, `e2fsck`, `debugfs` and QEMU. Run it as an
ordinary user with access to hardware virtualization. Use trusted input
tools and fresh filenames. Everyone in the developer guest is root.

With `--registry`, the assembler copies only the public registry index entries and checked
crate archives named by [Cargo.lock](../../kernel/linux-net/Cargo.lock).
The image contains no Keruba source, SSH key or Git credentials. Git
uses the public HTTPS URL and checks the certificate. The assembler
records the IPv4 address it resolved for GitHub in cached mode. Rebuild the image if
that address goes stale. The guest must have a current clock.

### x86-64

Use a Debian-family x86-64 host with GCC, binutils, Git, Bash,
Python, glibc development files, CA certificates, e2fsprogs and a
trusted static BusyBox with init, shell, mount and poweroff applets.
Install Rust 1.100.1 with the `x86_64-unknown-none` target.
Use the [pinned Verus release](../../verification/toolchain.lock.json)
and its x86 Linux ZIP for the proof steps.

```sh
rustup target add --toolchain 1.100.1 x86_64-unknown-none
python3 -B compat/bootstrap/image.py dev.img \
  --rust "$(rustc +1.100.1 --print sysroot)" --registry "$registry" \
  --busybox "$BUSYBOX_STATIC" --verus-zip "$VERUS_X86_ZIP"
python3 -B compat/bootstrap/cycle.py "$LINUX_BZIMAGE" dev.img run-x86 \
  "$commit" "$tree" --arch x86_64 --accel kvm --outbound --proofs all
```

### AArch64

The [Arm assembler](ARM.md) downloads native Rust, the bare-metal
target, LLVM tools and signed Ubuntu Ports packages. It can run on
an x86-64 Ubuntu host. Use the Arm Linux ZIP from the same verifier
release. To run on a Mac, copy both the finished image and its
`.json` sidecar to a local APFS directory. Install the QEMU and
e2fsprogs utilities on the Mac and put them on `PATH`.

```sh
python3 -B compat/bootstrap/arm_image.py arm-dev.img \
  --work arm-cache --registry "$registry" --verus-zip "$VERUS_ARM_ZIP"
python3 -B compat/bootstrap/cycle.py "$LINUX_IMAGE" arm-dev.img run-arm \
  "$commit" "$tree" --arch aarch64 --accel hvf --outbound --proofs all
```

Use a Linux Image with the virt machine's PL011 and VirtIO devices
built in. The Mac runs the guest with Apple's Hypervisor.framework.
The control uses native Linux tools in the same VM as the two rebuilds.
A macOS cross-build can have different bytes.

## Start with an empty Cargo home

For a [developer kernel with DNS](DNS.md), replace `--registry "$registry"`
on either image assembler with `--cold`. Skip the host `cargo fetch` step.
Use the same flag on the cycle and review commands. Use fresh names for
the disk and the output directory. For example, on x86-64 run

```sh
python3 -B compat/bootstrap/image.py cold.img --cold \
  --rust "$(rustc +1.100.1 --print sysroot)" --busybox "$BUSYBOX_STATIC" \
  --verus-zip "$VERUS_X86_ZIP"
python3 -B compat/bootstrap/cycle.py "$LINUX_BZIMAGE" cold.img cold-x86 \
  "$commit" "$tree" --cold --outbound --proofs all --build-timeout 2100 --proof-timeout 7200
```

The initial disk must have an empty `/opt/cargo`, a localhost-only
hosts file and QEMU's resolver. The runner checks the actual disk before
launch. In each of the three build VMs, Git and Cargo resolve their own
hosts. Cargo gets network access only for `cargo fetch --locked`, after
checking the committed lockfile digest. It downloads the public crates
through HTTPS and builds offline. The host reads every downloaded
archive back from ext4 and compares its hash to the lockfile. The last
boot still has outbound networking disabled. The compiler, Git, CA
certificates and optional verifier are installed on the initial disk.

Cold builds need working guest DNS and HTTPS access to GitHub,
`index.crates.io` and `static.crates.io`. The cached command remains
available for older source revisions and runs with less network traffic.

## What counts as a pass

1. The host verifies the base image hash, empty work directory, build
   scripts and tool manifest. `--outbound` enables QEMU user networking
   for the three builds. No ports are forwarded. This gives guests
   outbound access beyond GitHub, so use trusted revisions and disks.
2. [The guest script](build.sh) makes a shallow HTTPS clone, fetches
   the requested commit if main moved, checks the object graph, prints
   the commit and tree and rejects pre-existing build output. It runs
   [the regular build](../../scripts/linux_build.sh) with `--bootstrap`
   and locked dependencies in offline mode. The checkout must remain clean.
3. After each shutdown the host checks all five passes of read-only
   `e2fsck`. It checks the persisted Git HEAD and origin and extracts
   both the actual release output and the copy in `/work/kernel`.
   It compares the full bytes with one another and with Linux's result.
   Pass `--reference FILE` for an additional independent comparison.
4. The last boot runs offline. It must compile and run a new Rust
   program, recheck the source, finish the requested proofs and power
   off cleanly. A command failure, timeout or missing result fails the run.

The default `--proofs memory` covers the shared user range, frame ID
and copy checks plus the Arm and x86-64 page descriptor proofs.
`--proofs all` runs every positive case selected by
[prove.py](prove.py), including repeated configurations, standalone
arithmetic, authority and memory planning. Use `--proofs none` with
a disk made without `--verus-zip` for a build-only test. The final boot
still compiles and runs the sample program.

## Review a saved run

Each run directory keeps the disks, unedited serial captures and launch
commands. Its `evidence/` subdirectory keeps a smaller record with stable
filenames, the manifest, serial text, filesystem reports and content
hashes. Supply the expected commit, tree and kernel SHA-256 separately.

```sh
python3 -B compat/bootstrap/review.py run-arm/evidence \
  "$commit" "$tree" --sha256 "$EXPECTED_SHA256"
```

The reviewer checks internal consistency and the supplied identities.
It requires a fresh compile of every locked crate, Keruba itself and
the Arm platform crate where applicable. It accepts different Cargo
scheduling orders. Missing or duplicate builds, changes in package
versions and a missing release result all fail review. Every VM must
have written its own disk. The last boot checks both `uname -a` and
`/proc/version` and must run the program it just compiled.
A transcript alone cannot authenticate the machine that produced it.
Full reproduction requires rerunning the guests. The compiler, initial
Linux kernel, verifier binaries, solver, VM and host are trusted inputs.
The proofs cover [recorded contracts](../../verification/profiles.md).
The [host gate](../../docs/verification.md) also runs native tests and
checks that intentionally incorrect variants fail verification.

## Clone the full history and check the results

The normal cycle uses a shallow clone. For the [full-history run](../results/bootstrap-20270101/history/README.md)
we booted the kernel from the empty-cache `e98c618` cycle on another
empty disk. The guest cloned all of main, selected `e1bfe32` and
rebuilt the kernel. Both revisions have the same kernel sources.
A second offline boot ran the recorded-results checker from the
new checkout, including its Git object checks. The host compared
the entire report to Linux.

For an x86-64 replay, use the `cold-x86` directory and `cold.img`
from the [empty-cache cycle](#start-with-an-empty-cargo-home) at
[`e98c618`](../results/bootstrap-20270101/cold/README.md#reproduce-the-comparison).
Run the following from the current checkout. The commit, tree,
reachable commit count and Linux output refer to the later checkout.
The SHA-256 value identifies the kernel used to boot it.

```sh
python3 -B compat/bootstrap/history.py cold-x86 cold.img full-x86 \
  e1bfe321df043c03b9ab89a53aed4be0563567ff \
  17b8cd64743b0a58dc54bcad275165323c6beba9 822 \
  compat/results/bootstrap-20270101/history/linux.txt \
  --sha256 a45e60155077b74a18802e40bf9a5abe036a4fc834ee0d3bb3d5071e503937c2 \
  --accel kvm --outbound
```

For Arm, use the corresponding Arm cycle and image, a fresh output
directory, the Arm release SHA-256 from its cycle record and
`--accel hvf` on Apple silicon. The script checks both releases,
the persisted crate archives, the two disk checks, every command,
the Git history and the final report. The original disks stay intact.
Use a trusted public checkout. The first boot has outbound access.

## Work in the rebuilt kernel

The [interactive shell](shell.py) boots the actual second kernel on
a private, writable copy of its build disk. Use a completed cycle
directory on a trusted host. You need the original `second/kernel`,
`second/root.img`, and `evidence/`. The public text records alone are
insufficient. The host needs QEMU and `e2fsck`.

```sh
python3 -B compat/bootstrap/shell.py run-arm work-arm "$commit" "$tree"
```

At the `builder#` prompt, try these commands on a disk with Verus.

```sh
uname -a
cd /work/Keruba
git remote get-url origin
git rev-parse HEAD
git status --short
sha256sum /work/kernel
rustc -V
python3 -B compat/bootstrap/prove.py --only range
printf '%s\n' 'fn main() { println!("Hello from Keruba!"); }' >/work/hello.rs
rustc /work/hello.rs -o /work/hello
/work/hello
exit
```

`exit` shuts down the VM. The host checks the filesystem without
repairing it and saves the disk hash in the workspace. Start the same
kernel with your edits and run `/work/hello` again.

```sh
python3 -B compat/bootstrap/shell.py run-arm work-arm "$commit" "$tree" --resume
```

Use the corresponding x86-64 directories for a KVM run. To change
hosts, supply `--accel` and optionally `--qemu`. Supply `--sha256` with
the expected kernel digest for another identity check. The workspace
survives shutdown, including edits outside Git. The original build disk
remains unchanged. If a session ends abnormally, the runner leaves the
disk in place and refuses to resume an unverified copy. Preserve it for
inspection and use a new workspace for a fresh copy.

The session runs as root. Outbound access is disabled unless you
request `--outbound` on **that boot**. The host does not forward any
ports. Keep credentials off this experimental system.

### Open the full-history checkout

After a [full clone and replay](#clone-the-full-history-and-check-the-results),
you can use the later build disk in a separate workspace. Pass the
seed cycle’s commit and tree as before. Add `--history` with the
full-history run directory and the host comparison file. For the
x86-64 example above, use

```sh
python3 -B compat/bootstrap/shell.py cold-x86 work-full \
  e98c618c523ce6a0142e4c22cc13b94c0eefd1c3 \
  65c40e2589c0eeb5c89ceb254d186116703b1b11 \
  --history full-x86 compat/results/bootstrap-20270101/history/linux.txt
```

In the VM, run `cd /work/Keruba`, `git rev-list --count HEAD` and
`python3 -B compat/results/bootstrap-20270101/check.py --git`.
The example has 822 commits at `e1bfe32`. Its checker reviews the
records in that checkout. You can repeat it without outbound access.
Type `exit`, then add `--resume` to the same host command for the
next session. A workspace from a different checkout is rejected even
when the kernel files are identical.

## Change the kernel and boot the change

The [edit test](edit.py) starts from a private copy of the second
build disk. It chooses a fresh 16-digit hexadecimal label after the
baseline build, then runs three more VMs with outbound access disabled.

1. Keruba changes the single `UTS_VERSION` declaration in
   [system.rs](../../kernel/linux/src/system.rs) and shows the Git diff.
   It recompiles the kernel with Cargo offline.
2. The edited kernel must expose the new label in `uname -a`, `uname -v`
   and `/proc/version` before any file changes. The guest runs
   `git restore` and rebuilds. Every byte of that output must match the
   second kernel from the original bootstrap.
3. The restored kernel boots and reports the original version again.
   All three boots retain the `Linux 6.12.121-keruba` system and release.

The host compares the actual source file on each stopped disk with
the expected one-line change or original file, checks the kernel image
and reads the filesystem without repairing it. The developer fixture
needs BusyBox with the `sed` applet. The build disks and host checkout
are unchanged.

```sh
python3 -B compat/bootstrap/edit.py run-x86 edit-x86 "$commit" "$tree"
python3 -B compat/bootstrap/edit.py run-x86/evidence edit-x86/evidence \
  "$commit" "$tree" --review
```

Use a new output directory for each live run. As with the other
follow-ups, use `--accel`, `--qemu` and `--timeout` for a different host.

## Compile the tests in Keruba

After a completed cycle, run the Rust kernel tests on copies of the
Linux and second-generation disks. This uses the same Git checkouts
and the same release kernel that passed the bootstrap test. Both test
VMs run with outbound access disabled.

```sh
python3 -B compat/bootstrap/native.py run-x86 test-x86 \
  "$commit" "$tree" --linux "$LINUX_BZIMAGE"
python3 -B compat/bootstrap/native.py run-x86/evidence test-x86/evidence \
  "$commit" "$tree" --review --require-names
```

Use the corresponding directories and Linux Image for Arm. The live
command uses the original accelerator unless given `--accel`. Allow a
longer `--timeout` for software emulation. The runner verifies the
release kernel and both disk hashes before boot. It compares the test
executables extracted from both disks byte for byte and requires a
clean shutdown of each VM.

Each new run also compares the name and outcome of every test, including
expected panics and reasons for skipping a case. The reviewer recomputes
a digest of the sorted test lines for each executable. When running the
ext4 follow-up, it checks that the fixture suite lists exactly the tests
skipped by the same library binary. The first published run used Rust's
quiet output. Omit `--require-names` to review its binaries and totals.

Compiling with a 96 MiB minimum stack for each compiler thread led to
`ENOMEM` while launching the test linker. We use an 8 MiB stack and
one code generation unit for the test build, then the larger stack for
the test fixtures. The test artifacts go under the ignored top-level
`target/` directory. Neither run changes the tracked source.

The [ext4 follow-up](EXT4.md) supplies real disk images for the 15
ignored tests and boots the resulting journal snapshots.

Run the offline regression checks with the following command.

```sh
python3 -B -m unittest compat.bootstrap.test_bootstrap compat.bootstrap.test_ext4_cases compat.bootstrap.test_edit compat.bootstrap.test_gate compat.bootstrap.test_shell compat.bootstrap.test_provenance compat.bootstrap.test_history
```

The tests check both kernel identities. They reject a
wrong Git tree, missing command, mismatched binary, dirty filesystem
report, skipped proof configuration or failed verifier.

## Run the entire verifier command in one boot

Use [gate.py](gate.py) after a cycle with `--proofs all`. This tests
whether a single session can run the ordinary repository command
`python3 -B verification/verify.py` from start to finish. The control
boots Linux on a copy of its build disk. The second boot uses the
kernel and disk from the last Keruba build. The two VMs have the
same CPU count, memory, compiler and verifier. Both run offline.

```sh
python3 -B compat/bootstrap/gate.py run-arm gate-arm "$commit" "$tree" \
  --linux "$LINUX_IMAGE" --accel hvf --jobs 2 --verus-timeout 300
python3 -B compat/bootstrap/gate.py run-arm/evidence gate-arm/evidence \
  "$commit" "$tree" --review
```

For x86-64 use the x86 directories, Linux bzImage and `--accel kvm`.
Omit `--jobs 2` to run the VMs in sequence. Each needs 3 GiB of RAM
and a private disk. Allow hours per VM. The default `--timeout` is
72,000 seconds per boot. `--verus-timeout` sets the same wall clock
allowance for both guests without changing the solver's resource limit.
Both VMs must exit successfully and pass read-only filesystem checks.

The reviewer checks Git status and the pinned Git tree before and
after the command. It checks the count for every proof configuration
against the offline bootstrap. Then it compares the two runs by suite,
including the individual Rust test names, expected contract failures
and compiler diagnostics. Timing and log hashes can differ. Supply
`--summary host.json` with a separate Linux `--cases` summary to compare
both VMs against a third run of the same revision.

A successful boot has an individual record in `gate-arm/evidence/`.
If a VM is interrupted, move that VM's directory and any incomplete
evidence aside. Rerun with `--resume` to recheck the completed boot
and start the missing one. The interrupted command starts over.
For separate VMs per suite, use the runner below.

## Run the memory suites

After `--proofs all`, use the saved second-generation kernel and checkout
to run the developer memory suites offline. Each starts a separate VM and
runs its normal `verify.py`. This includes negative checks on temporary
copies and native tests with the guest's compiler. Allow space for a
copy of the checkout disk per suite. The VM gets one CPU.

```sh
python3 -B compat/bootstrap/linked.py run-x86 memory-x86 "$commit" "$tree"
python3 -B compat/bootstrap/linked.py run-x86/evidence memory-x86/evidence \
  "$commit" "$tree" --review
```

Supply `--summary` with a [host summary](../../docs/verification.md)
for the same revision to require matching counts for each run. Use
`--suite` to select a different linked suite on both commands. Repeat
it for several suites. For large suites raise the per-VM time budget
with `--timeout`. Use `--verus-timeout 300` to give each timed Verus
invocation up to five minutes in revisions that support
`KERUBA_VERUS_TIMEOUT`. This leaves solver resource limits unchanged.
The frame-window suite needs the matching Rust `rustdoc` executable,
now included on the x86-64 disk. [Recorded results](../results/bootstrap-20270101/x86_64/memory/README.md)
include the transcripts, command lines and filesystem reports.

Use `--suite standalone` for checked arithmetic, tool tests, authority
and memory planning. The [saved run](../results/bootstrap-20270101/x86_64/standalone/README.md)
also includes the Rust compiler's diagnostics for the private API checks.

Use `--all` for the 38 linked suites plus the standalone scripts.
The first archived runs had 37 suites. The reviewer selects their
original schedule by full Git revision. Unknown revisions always
require the current suite list. The new [UDP batch suite](../../verification/datagram-batch/README.md)
uses the same offline Cargo cache as the developer kernel.
The longest suite runs hundreds of verifier processes. Budget hours
for the full set. Each VM uses one vCPU, 3 GiB of RAM and a private
copy of a 2 GiB disk. By default the runner uses one VM at a time and
keeps all copies.
Use a guest from a revision supporting the longer verifier timeout.
For a separate Linux control, run the normal full gate in a clean
checkout of that **same revision** with all its pinned tools. Use
the current summary reader to record the exact cases.

```sh
# Run this first in the pinned Linux checkout.
python3 -B verification/verify.py > "$HOME/keruba-host.log" 2>&1

# After a successful exit, use the checkout containing the replay tools.
python3 -B verification/summary.py "$HOME/keruba-host.log" --revision "$commit" \
  --cases > host.json
python3 -B compat/bootstrap/linked.py run-x86 full-x86 "$commit" "$tree" \
  --all --verus-timeout 300 --timeout 75200 --summary host.json
python3 -B compat/bootstrap/linked.py run-x86/evidence full-x86/evidence \
  "$commit" "$tree" --review --all --summary host.json
```

For a faster live run on a larger machine, add `--jobs 3` to start up
to three independent VMs. The runner starts the longest suites first.
Use `--discard-images` to remove each newly created VM disk after its
successful review. The source disks, failed runs, logs and per-suite
records stay in place.

To recover from an interrupted live run, move any incomplete suite
directory aside and rerun the same command with `--resume`. Each saved
suite must still pass review against the requested kernel, disk, source
revision, execution settings and optional Linux summary. An invalid
checkpoint stops the run. A completed collection is read with `--review`.
The offline reviewer requires the same set of results for serial and
parallel runs.

The optional case lists preserve repeated tests. The reviewer compares
their names independent of order and checks each rejection label in
sequence. The compiler probes have their own labels with Rust error
codes. The positive schedule includes the linked Xavier profiles and
one extra retirement configuration that the normal linked script only
uses for rejection tests. The reviewer keeps the published bootstrap
schedules at their recorded revisions.
