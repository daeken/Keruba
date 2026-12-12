# Keruba M3 syscall-service slice

This document is the normative contract for the second Keruba slice that
executes the M3 decision-case fixture's own bytes, and the first that serves
them: an opt-in `service` build of `kernel/m3-fixture-probe` serves the
fixture's first `svc` as its `write(1, buf, 11)`, copies the eleven bytes into
a pinned record, returns to EL0, and observes the fixture's second `svc` (its
`exit`) as a terminal panic line. It is the text `scripts/m3_fixture_smoke.py`
checks for the six `service-` scenarios and the scope the verification
inventory records as `M3-SYSCALL-SERVICE`.

The fixture is the same exact 400-byte file the Linux oracle booted
(`docs/linux-compatibility.md`, `memory/linux-oracle-boot.md`), committed
byte-identically and admitted against its pinned digest by
`scripts/m3_fixture_package.py`. It is the same file, not the same
observation: the bytes the Linux boot collected are not used here, and no
comparison with them is made. The pinned machine, the two generated pages,
the fixed EL1 page tables, the transition leaf and the capture body are the
stop slice's, and [the fixture probe contract](m3-fixture-probe.md) describes
them; this document covers what a service build adds and re-states the
boundary. Where the two documents describe the same material, the stop
document's description applies unchanged.

## 1. Scope

A service build does everything a stop build does through step 7 of the stop
contract (boot contract, copy of the two generated pages, five tables, vector
install, translation regime, page readback, one entry through the self-checking
leaf), and then:

1. Runs two boot self-checks before entering EL0: it zeroes the 0x50-byte sink
and reads every byte back, then runs nine admission cases and refuses any
answer other than the expected one. It prints one evidence line,
`M3 fixture probe: admission self-check ok cases=9`, between the page readback
and the entry line.
2. On the first trap, compares the whole captured context against the seven
service words for the first `svc`: `ESR_EL1`, `ELR_EL1`, the installed
`SPSR_EL1`, the entry `SP_EL0`, and the captured `x0`, `x8`, `x30`. The
fixture's two `write` arguments (`x1`, `x2`) are deliberately not compared:
they are the inputs this slice exists to test.
3. Dispatches on the captured `x8`, which must equal the one number this slice
implements, `0x40`; anything else is the context refusal, not a served write.
4. Admits `(x1, x2)` with a closed rule (§6), copies exactly `count` bytes from
the user address into the sink, records the buffer and the length, writes the
return value (the count) into the captured frame's `x0` slot, and returns to
EL0 through the self-checking service leaf.
5. On the second trap, compares the whole captured context against the nine
service words for the exit: the same `ESR_EL1` word, the second `ELR_EL1`, the
expected `SPSR_EL1` (the installed word with the `cmp`'s flags), the entry
`SP_EL0`, and the captured `x0`, `x1`, `x2`, `x8`, `x30`. When it matches, it
prints the served line and powers the machine off through PSCI.
6. On anything else, prints `M3 fixture probe: service refused` with one of
three closed reasons: `reason=count` (zero or past the capacity),
`reason=pointer` (the range is not wholly inside mapped EL0 pages) and
`reason=context` (the captured context is neither of the two traps).

The observation is the served line, which prints the fixture's arguments, the
record, and the second trap's captured registers, in this order on one line
after the M1 panic banner (`¡AY KERUBA! kernel panic: `):

- `buf`, the first trap's captured `x1` (the fixture's buffer address);
- `count`, the second trap's captured `x2`;
- `len`, the length the first trap recorded in the sink;
- `sink`, the address read from `M3FP_SINK` in the built image;
- `data`, the copied bytes as lowercase hexadecimal, never as text;
- `elr`, `x0`, `x1`, `x2`, `x8`, `x30`, `spsr`, `sp_el0`, the second trap's
  captured values, `x0` being the exit code and `x8` the exit number.

`count` and `len` are separately observable even though this fixture leaves
`x2` untouched across the return. The captured `ESR_EL1` is never printed.

## 2. Non-claims

The service build does **not** claim, and must not be read as claiming:

- any proof: every instruction, table entry, admission rule and copy is
  reviewed code, not a verified function (`M3-SYSCALL-SERVICE` is
  `specified_unverified`);
- a syscall table, a dispatcher, a descriptor table, an `errno`, a return-value
  convention or any Linux ABI. `0x40` and `0x5d` are the frozen fixture's own
  constants; `0x40` is the only number this slice dispatches on, and only
  because the fixture uses it. The fixture's `write` descriptor (`x0 = 1`) is
  compared as part of the gate and never interpreted;
- a general EL0 facility: one program, one `write`, one return, one exit. There
  is no second process, scheduler, allocator, signal, pipe or isolation;
- the real materialisation and entry path: the two pages are probe statics in
  `.bss`, not C1/C4-C7 admitted frames, not a live user-memory lease, not a
  scoped copy and not a sealed entry. The sink is a probe static, not a
  provisioned sink;
- ownership of user memory or the validity of the user pointer beyond the walk
  of §6: the admission rule asks whether the live table maps every 4 KiB page of
  the range at EL0, not whether the caller owns it. This rule is weaker than
  ownership and must be re-derived, not inherited, by any slice that introduces
  owned user memory;
- the interrupt story: the image arms no interrupt controller, and the claim
  that DAIF stays masked rests on the pinned exception entry and on the blocks
  the runner inspects (§9);
- behaviour on silicon, cache-coherent or otherwise, or on any QEMU machine
  other than the pinned one - in particular the EL1 read of EL0 memory in §6 is
  permitted on this model and §9 says exactly what is not established;
- that any unadmitted exception is contained: every other vector slot is a
  terminal stop, which the runner sees as a non-expected line, and nothing more;
- the oracle pair and every case of the compatibility matrix: the eleven bytes
  this image serves are the fixture's own constant; the Linux-side observation
  (`memory/linux-oracle-boot.md`) is not read, not copied and not compared here,
  and no case is paired, so nothing in this slice is evidence for or against
  `ac-3` or any matrix row. What the two sides share is the fixture and the
  payload constant - a shared input, not a measured agreement.

## 3. Pinned profile

| Item | Value |
| --- | --- |
| Emulator | `qemu-system-aarch64` 11.1.4 (the runner refuses any other release) |
| Machine | `-M virt-10.0,gic-version=3,virtualization=off,secure=off` |
| Accelerator | `-accel tcg,thread=single` |
| CPU / topology | `-cpu cortex-a72 -smp 1` |
| Memory | `-m 128` (RAM at `0x4000_0000`, 128 MiB) |
| Serial | PL011 at `0x0900_0000`, file-backed, no monitor |
| Crate | `kernel/m3-fixture-probe`, features `image,service-<name>` |
| Image | `<target dir>/aarch64-unknown-none-softfloat/release/m3-fixture-probe` |
| Acceptance | `python3 scripts/m3_fixture_smoke.py` |

`service` implies `image`; each of the six `service-<name>` features implies
`service`. The crate is release-only for the same reasons as the stop slice,
and `build.rs` refuses a debug build of the `service` family before the link.

## 4. The fourteen-word service vector

`package.Service` derives one vector per code page from the page itself, not
from a remembered layout. It refuses any page whose three `svc` sites are not
at the frozen offsets, whose first site is not followed by `cmp x0, #imm12`
and a `b.ne` to the alternate exit past the second `svc`, or whose four `movz`
loads (the exit code, the exit number, and the same two after the branch) are
not the shape they are. The fourteen words are:

| Word | Meaning |
| --- | --- |
| 0 | first `ESR_EL1`: EC `0x15`, IL, the `svc` word's imm16 (`0x5600_0000`) |
| 1 | first `ELR_EL1`: the first `svc`'s VA + 4 (`0x4000_8c`) |
| 2 | first `SPSR_EL1`: the word this build installed (`0x3c0`) |
| 3 | `SP_EL0`: the entry stack pointer this build installed (`0x402f70`) |
| 4 | `x0` at the first trap: the fixture's descriptor (`0x1`) |
| 5 | `x8` at the first trap: the fixture's syscall number (`0x40`) |
| 6 | `x30` at the first trap (`0x0`, witnessing the entry scrub) |
| 7 | second `ESR_EL1`: the same `0x5600_0000` (both traps are `svc #0`) |
| 8 | second `ELR_EL1`: the second `svc`'s VA + 4 (`0x4000_a0`) |
| 9 | second `SPSR_EL1`: installed `0x3c0` plus the `cmp`'s flags (`0x6000_03c0`) |
| 10 | `x0` at the second trap: the exit code the page loads (`0x2a`) |
| 11 | `x1` at the second trap: the buffer (`0x4000_b0`) |
| 12 | `x2` at the second trap: the count (`0xb`) |
| 13 | `x8` at the second trap: the exit number (`0x5d`) |

Word 7 reuses the first site's immediate rather than reading the second
site's word: the second `svc`'s immediate is never checked, and every service
mutant moves a `movz` or `adr` word rather than an `svc` word.

The second `SPSR_EL1` is not scripted: word 9 is the installed word plus the
`NZCV` a `cmp x0, #count` produces when `x0` equals the count, and the
generator's selftest carries controls for ten, eleven and twelve bytes, which
yield `0x3c0`, `0x6000_03c0` and `0x2000_03c0` respectively.

Because the vector follows the page, a page whose own words move moves the
gate with them. `service-nr` is the case that makes this visible: it changes
the page's `movz x8, #0x40` to `#0x41`, so words 5 and 13 carry `0x41`, the
first gate passes, and the dispatch against the image's literal `0x40` is what
refuses the build.

The vector is emitted as `M3FP_SERVICE`, fourteen `u64` in `.m3fp_service`,
which the linker script places at the fixed address `0x4008_8080` inside the
single gate output page: the nine gate words occupy the first `0x48` bytes,
the fourteen service words the next `0x70`, and the page is zero everywhere
else. A build without the feature emits no `.m3fp_service` section and keeps
the gate page exactly as the stop slice published it.

## 5. The image

The six service scenarios are six feature sets and six binaries. Everything
that is not listed here is the stop slice's image, byte for byte: the RX
LOAD, the vector table, the capture body, the two generated pages, the tables,
the transition leaf, the copy loop and the MMU-enable sequence. In these
builds:

- `m3f_lower_a64_stop` is a different Rust function: the stop build's version
  is compiled out and the service version reads `M3FP_SERVICE` in place of
  `M3FP_GATE`, which is still emitted and still pinned in both families, so the
  capture body's one `bl` reaches the serving handler with the same frame
  layout;
- `M3FP_SINK` is one `.bss` static of `0x50` bytes: a `len` word, a `buf` word
  and 64 data bytes, the capacity the count rule closes on;
- `service.s` adds `m3f_service_return`, the return leaf, whose refusal stubs
  are outside its symbol;
- `m3f_service_admit`, `m3f_copy_user`, `m3f_check_sink`,
  `m3f_check_admission`, `m3f_service_boot`, `m3f_service_served`,
  `m3f_service_count`, `m3f_service_context`, `m3f_service_pointer` and
  `m3f_service_refused` are new terminal and support functions;
- the image's build marker is `M3 fixture probe: service-<name>`, and the
  image carries no other scenario's marker.

The measured `service-write` image is 75,936 bytes with SHA-256
`7374851eba9cf3d6b9f8feb42dcf55602c8da0d13e4b0d332e46f8a0f8184e8c`; the runner
prints that digest and does not pin it. In that image `M3FP_GATE` is `R`, 0x48
bytes at `0x4008_8000`, `M3FP_SERVICE` is `R`, 0x70 bytes at `0x4008_8080`,
`M3FP_SINK` is `B`, 0x50 bytes at `0x4008_f000`, and the output sections are
the stop slice's: `.m3fp_rx` 0x8000, `.m3fp_gate`, `.m3fp_code` and
`.m3fp_stack` one page each, `.m3fp_ro` two pages, `.m3fp_bss` 0xc000 and the
64 KiB boot stack. The runner reads the sink's address from the image rather
than pinning a constant; a pinned constant here would only prove the constant.

## 6. The served route

**Admission.** `m3f_service_admit(buf, count)` answers `0` admit, `1` bad
count, `2` bad pointer, in this order:

1. `count != 0` and `count <= 0x40`; the length is bounded first because it
   bounds the copy;
2. `buf + count` does not wrap;
3. `buf < 2^39` and `buf + count <= 2^39` (`TCR_EL1.T0SZ = 25`, so the TTBR0
   walk reaches nothing at or past `2^39`);
4. every 4 KiB page of `[buf, buf + count)` is a leaf at each level of the live
   table rooted at `L1`, and its leaf descriptor has `AP[1]` set.

The walk reads the live tables through the same `L1` symbol the regime was
built from; `prepare` compared `TTBR0_EL1` with its address before enabling
the regime and nothing writes either afterwards.

**Copy.** `m3f_copy_user(buf, count)` copies exactly `count` bytes with volatile
byte reads and writes, from the admitted user address into `M3FP_SINK.data`.
The load of the user page is an ordinary EL1 data access through the TTBR0
mapping; §9 states what that rests on and what it does not.

**A refused or faulting write returns nothing to the fixture.** The three
refusals are terminal: the fixture never resumes, no served line is printed
and no status reaches any caller. A fault inside the copy is not a refusal at
all: it takes the current-EL synchronous slot (`+0x200`) and stops as an
unexpected exception. The review's mutant of this image, whose copy read
`0x401000`, stopped as:

    ¡AY KERUBA! kernel panic: M3 fixture probe: unexpected exception kind=4 esr=0x96000007 elr=0x40083680 spsr=0x200003c5

with no served line and no return to EL0. The runner has no scenario for that
build: both shapes of the mutant - a literal buffer at the copy call, and a
copy body that reads a fixed address - are refused statically before boot,
because the copy call's argument provenance is part of the checked handler, so
the line comes from booting the built mutant directly, which the review did and
which reproduces this line from the committed tree. The admission rule exists
to make that path unreachable from the fixture's arguments; it does not make it
unreachable in code.

**Record and return.** The handler writes the captured count and buffer into
the sink's two words, writes the count into the captured frame's `x0` slot, and
calls `m3f_service_return(frame)`. The leaf:

1. takes the frame base into `x9` and restores `SP_EL1` to `frame + 0x120`,
   the value it held before the exception, discarding the handler's own frame;
2. loads `ELR_EL1`, `SPSR_EL1` and `SP_EL0` from the frame's `0x100`, `0x108`
   and `0xf8` slots, installs them, and reads all three back with `mrs` and
   `cmp`; a disagreement branches to a stub that reports `field=1`, `2` or `3`
   to `m3f_service_refused` instead of returning;
3. restores all thirty general registers from the frame, `x9` last through the
   restored `SP_EL1`, `isb`, and `eret`.

No disassembled block in the image writes `ELR_EL1`, `SPSR_EL1` or `SP_EL0`
anywhere but the two leaves, and the image holds exactly two `eret`
instructions, one `hvc` (the PSCI power-off) and no `svc` instruction at all:
the fixture's three `svc` words are bytes of the image's read-only data page,
not instructions of the linked text.

## 7. What the runner pins

Per service image, in addition to the checks the stop slice shares (shape, the
three PT_LOADs, the eight allocated sections, the sixteen vector slots, the
two generated pages and their digests, the gate vector and the zero remainder
of its page, the capture body, the MMU-enable sequence, the transition leaf,
the copy loop and the boot order):

- the service symbols: `M3FP_SERVICE` at `0x4008_8080` as an `R` symbol of
  `0x70` bytes, `M3FP_SINK` of `0x50` bytes and 8-byte aligned inside the RW
  LOAD and sharing no address with a frame or the boot-SCTLR word, and the
  presence of the eight functions by name suffix (four demangle into the
  crate's module path);
- the gate page holds exactly `M3FP_GATE` and `M3FP_SERVICE`, and the section's
  bytes are the nine gate words, zeros to `0x80`, the fourteen service words,
  zeros to the end of the page;
- no second copy of the service vector in any other file-backed section or
  symbol;
- every memory instruction in the return leaf uses an addressing mode the
  checks model, like the stop slice's pinned blocks;
- the handler: exactly the seven service calls once each and no other `bl`; no
  `mrs` and no pair load; a first-instruction frame allocation with every store
  through `sp` inside those bytes; the nine captured slots loaded as the
  8-byte `ldr` into x-registers and no other load except the fourteen words of
  `M3FP_SERVICE`; exactly one immediate comparison ending `, #0x40`; the sink
  written once by a pair store at its first two fields, from the captured
  count then the captured buffer, both as x-registers; the captured frame
  written once at slot `0x00` from the captured count; the two calls that act on
  the buffer receiving the captured `x1` and `x2`; the order copy, sink, slot
  0, return; and `mov x0, <frame address>` immediately before the return call;
- the return leaf: its exact 55-instruction sequence, mnemonic by mnemonic and
  operand by operand - three installs, three `mrs`/compare pairs, the thirty
  restores in register order, `x9` through `SP_EL1`, `isb`, `eret` - and three
  refusal stubs outside the leaf, each one `mov x0, #<field>` and one branch to
  `m3f_service_refused`, each branch targeting its own stub;
- the support functions: the boot function calls the sink check and then the
  admission check exactly once each and prints its evidence line after both;
  the admission check runs nine cases and calls only the admission decision and
  the panic; the sink check bounds its loop by `0x50` once, stores zero bytes
  and reads bytes back, and addresses `M3FP_SINK`; the copy loop reads user
  bytes and calls nothing; the return-refusal terminal ends at the panic; and
  the two boot checks have the boot function as their only caller;
- the return registers: only the two leaves write `ELR_EL1`/`SPSR_EL1`/`SP_EL0`,
  the leaf's readbacks being the one allowed `mrs` on the stop path, and the
  boot order is store, copy, enable, boot checks, leaf;
- the call graph: the reachable set from the handler gains exactly the seven
  service functions and still reaches the panic and power-off path.

**Runtime.** The serial log must be exactly the four pre-entry lines (the stop
slice's two, the admission evidence line, and the entry line), then one
terminal line, then at most one `  at <path>:<line>:<col>` line. The terminal
line is compared as one exact string, banner included: a served line carries
the payload's hexadecimal form exactly once and the second trap's next PC, a
refusal carries neither. The log may not name the next PC of an `svc` the
build did not stop at: a served build may not report `0x4000_8c` (the first
site) or `0x4000_ac` (the third), and a refused build may not report
`0x4000_a0` or `0x4000_ac`. It also may not hold the payload's raw bytes, nor a
second banner or second stop line.

**Negative evidence for the analysis and the checks.** The runner's
`--selftest` drives the same functions on hand-built disassembly and synthetic
logs, with no build and no emulator: the served line accepted and another sink
refused; the payload hex in a tolerated line refused; a missing admission
line; the `service-nr` refusal exact; a tampered refusal field; and one
planted control per handler rule - a captured field loaded into a `w`
register, a service word into a `w` register, `ldrh` at a service word, a store
at a service word, a load from a nameless address, a store past the frame, a
missing captured field, a missing service word, a second `#0x40` comparison, an
`mrs`, a vector read from the gate's own address, a store into the sink's data,
the sink fields swapped, a return call without the frame in `x0`, a buffer call
without the captured buffer, and a call made twice. The generator's
`--selftest` covers the vector's literal witness, each of its refusal rules at
a page that differs in exactly the word the rule reads, and the flags controls
of §4.

## 8. Scenarios and exact evidence

| Scenario | Page | Expected outcome |
| --- | --- | --- |
| `service-write` | frozen | served, exit code `0x2a` |
| `service-exitcode` | `movz x0, #0x2b` | served, exit code `0x2b` |
| `service-nr` | `movz x8, #0x41` | refused: `reason=context`, `x8=0x41` |
| `service-guard` | `adr x1, 0x401000` | refused: `reason=pointer buf=0x401000` |
| `service-bigcount` | `movz x2, #0x41` | refused: `reason=count count=0x41 capacity=0x40` |
| `service-zero` | `movz x2, #0` | refused: `reason=count count=0x0 capacity=0x40` |

The exact terminal lines, after the banner
`¡AY KERUBA! kernel panic: `:

    M3 fixture probe: served write buf=0x4000b0 count=0xb len=0xb sink=0x4008f000 data=4b4552554241204d33000a elr=0x4000a0 x0=0x2a x1=0x4000b0 x2=0xb x8=0x5d x30=0x0 spsr=0x600003c0 sp_el0=0x402f70
    M3 fixture probe: served write buf=0x4000b0 count=0xb len=0xb sink=0x4008f000 data=4b4552554241204d33000a elr=0x4000a0 x0=0x2b x1=0x4000b0 x2=0xb x8=0x5d x30=0x0 spsr=0x600003c0 sp_el0=0x402f70
    M3 fixture probe: service refused reason=context esr=0x56000000 elr=0x40008c spsr=0x3c0 sp_el0=0x402f70 x0=0x1 x1=0x4000b0 x2=0xb x8=0x41 x30=0x0
    M3 fixture probe: service refused reason=pointer buf=0x401000 count=0xb elr=0x40008c
    M3 fixture probe: service refused reason=count count=0x41 capacity=0x40 elr=0x40008c
    M3 fixture probe: service refused reason=count count=0x0 capacity=0x40 elr=0x40008c

which are `service-write`, `service-exitcode`, `service-nr`, `service-guard`,
`service-bigcount` and `service-zero`, in that order. The two served lines
differ in one field, `x0`. The location lines observed in these six builds are
`image.rs:1193:5` for a served line,
`image.rs:1327:5` for the context refusal, `image.rs:1337:5` for the count
refusal and `image.rs:1347:5` for the pointer refusal; those are panic sites,
so they move with any edit above them, and the runner matches the line's shape
only.

The served line is also the evidence that the fixture's own control flow
depended on the value this slice returned: the fixture compares `x0` with
`0xb` and branches to its alternate exit when they differ, so a write that
returned anything but eleven would have ended at the third `svc`, whose next
PC `0x4000_ac` a served build's log forbids and whose captured context the
second gate does not accept - that run could not print the served line.

## 9. Honest limits

1. **The four support bodies are reviewed and boot-self-checked, not
   instruction-pinned.** `m3f_service_admit`, `m3f_copy_user`,
   `m3f_check_sink` and `m3f_check_admission` are not walked by the address
   checks: the admission walk loads its table entries with a register offset
   (`ldr x12, [x11, x12, lsl #3]`), a form the checks refuse by name in the
   blocks they do walk, and the copy loop's tail store has a runtime base. What
   the runner pins instead is what can be seen around them: the call sites, the
   count of calls, the arguments' provenance (the captured `x1`/`x2` at both
   buffer calls), the sink's bounds and the served observation.
2. **The dispatch comparison's register is not pinned.** The single-`#0x40`
   rule counts immediate comparisons and matches the immediate; a build that
   compared a different register with `0x40` would pass it. Nothing else here
   would see that, so the assurance is review, not a check.
3. **The gate's comparison chain is reviewed, not pinned.** The checks pin what
   is loaded - the nine frame slots at the capture body's offsets and the
   fourteen expected words from `M3FP_SERVICE` - and the single immediate
   comparison ending `, #0x40`, but nothing reads what a comparison computes:
   not its operands, not its width, not how the conditions are joined. Two
   mutants of this image measure it.
   Masking the first trap's `ELR` comparison to twelve bits,
   `(elr & 0xfff) == (first_elr & 0xfff)`, passes every static rule and prints
   the exact served line, so an `ELR` with the same low twelve bits - the same
   offset in any 4 KiB page - would be accepted as the first `svc`. Deleting
   that conjunct instead is refused, because its load is `read_volatile` and
   survives as `ldr xzr` (`reads memory with ldr into xzr, expected the
   8-byte ldr into an x-register`). The counterweight is partial: each gate's
   expected values are distinct, so a gate comparing the wrong pair refuses
   the legitimate run and fails the exact served line, but no scenario
   isolates a single conjunct and a loosened one is invisible. The second
   gate's nine conjuncts are the same shape. The assurance is review of
   `m3f_lower_a64_stop`.
4. **Comparison widths are not checked.** `cmp w8, #0x40` would pass every
   rule in this slice, and the same class of narrowing the stop contract §8
   bounds applies here: every captured value and every literal on this path is
   at most `0xffff_ffff` (the largest is the `ESR_EL1` word, `0x5600_0000`), so
   a `w` comparison changes no value the log can see. A captured GPR above
   `2^32` would expose it; none occurs here, and none is checked. A mask is not
   a width and is equally unchecked: `(elr & 0xfff)` keeps a 64-bit comparison
   but changes the value the log would see - that is the shape limit 3
   measures.
5. **The copy's store resolution is partial.** The unrolled four-byte step's
   stores resolve to the sink's data bytes and are checked; the byte loop's own
   store has a runtime base and resolves to nothing. A misplaced store whose
   base is a runtime register is not visible to the static check. The
   counterweight is the positive run: the served line prints the record's bytes
   and the exact line compares them with the payload, and the boot self-check
   zeroes and reads the whole record back first.
6. **The EL1 read of EL0 memory is permitted on this model, and nothing here
   establishes the general case.** The code sets no `PAN`/`UAO` policy and does
   not read `ID_AA64MMFR1_EL1`. The recorded pre-MMU word (`0xc50838`, pinned by
   the stop slice's runner) has bit 23 set, which on an implementation with
   `PAN` is `SCTLR_EL1.SPAN` and means exception entry does not set
   `PSTATE.PAN`. On this model the copy's byte loads do read the user page -
   the served line is the observation - and those two facts are the account of
   why. On a core where `PAN` is implemented and armed differently the first
   load would take a permission fault instead of copying. That is a machine
   dependence, not a claim about other models.
7. **The admission walk models the table shape, not the whole permission
   model.** It checks table and page kinds and `AP[1]`; it does not check `AF`,
   the memory attributes, `AP[2]`, `UXN` or `PXN`. A user-accessible device page,
   or a leaf whose access flag is clear, would be admitted by this check and
   could fault in hardware. The pinned tables set all of these for the two user
   pages literally, which is why the walk is written as "the walk reaches an EL0
   page" rather than as a permission model.
8. **DAIF writes are pinned only where the blocks are.** The handler, the
   capture body and the vector slots are checked for no `msr` of DAIF and no
   unmasking, and the return leaf is pinned instruction for instruction, but
   the four functions of limit 1 are not enumerated, so a DAIF write inside them
   would not be refused by any check.
9. **The return leaf's block is pinned only through its fifty-five
   instructions and the three two-instruction refusal stubs that follow
   them.** The check compares a prefix of the block and never the block's
   length, so a `ret`, `br x30` or `nop` appended after the last stub passes:
   on the built block - sixty-one instructions, no error - a `ret` and a `nop`
   appended gave no error either. What is appended is dead code, since the
   leaf ends at `eret` and the stubs branch to the terminal, so the cost is
   that a tail can be added unverified.
10. **The exit is observed, not implemented.** No exit status is returned to
    anything, no process state, file descriptor or `errno` exists, and `x8`'s
    `0x5d` is only compared as a captured word. The fixture's third `svc` is
    unreachable because the second is terminal, and the log refuses a third
    site's next PC rather than a state machine forbidding it.
11. **One entry, one return.** The return happens once because the leaf never
    returns to the handler and nothing loops; a second entry would have to come
    from a second trap, which would produce a second banner or a forbidden next
    PC in the log. There is no re-entry guard and no admission state.
12. **The second trap overwrites the first trap's frame.** The capture body
    allocates its frame at the same place each time, so the served line's
    evidence is the second trap's captured values plus the record; the first
    trap's frame is gone by then. That is why the record is copied out before
    the return, and why the served line prints `len` beside `count`.
13. **Nothing here is an admission, lease or capability.** The pages are probe
    statics, the sink is a probe static, the copy is not a scoped copy, and the
    return is not a checked entry authority. No proof covers any part of this.

## 10. Evidence and external trust

The verification inventory records:

| Kind | Id |
| --- | --- |
| claim | `M3-SYSCALL-SERVICE` (`specified_unverified`) |
| trusted code | `TRUST-M3-SERVICE-ASM`, `TRUST-M3-SERVICE-UNSAFE`, plus the reused `TRUST-M3-FIXTURE-ASM`, `TRUST-M3-FIXTURE-UNSAFE`, `TRUST-M3-FIXTURE-LINK`, `BOOT-ENTRY-TCB`, `BOOT-MMIO-TCB`, `TRUST-PANIC-PATH` |
| external specifications | `SPEC-ARM-EXCEPTIONS`, `SPEC-ARM-VMSA`, `SPEC-PSCI` |
| hardware assumption | `HW-QEMU-VIRT-MMU`, `HW-QEMU-VIRT-EXCEPTION-TRANSFER` (the pinned invocation above) |
| tool assumption | `TOOL-RUST-LLVM-M3` |

In words: the vector is derived offline from the pinned fixture page and the
page's digests are re-hashed at build time; the handler's decision structure,
the sink's bounds and the return leaf are reviewed and largely pinned in the
smoke disassembly; the admission rule and the copy are reviewed Rust whose
bodies the runner does not walk (§9); and the architecture's behaviour
(exception entry, `ERET`, the preferred return addresses, the `cmp` flags,
fault syndromes) is external specification, not a proof. No proof obligation is
recorded, because nothing here is proved.

## 11. References

- ARM Architecture Reference Manual for A-profile, ARMv8-A: exception model,
  `ELR_EL1`/`SPSR_EL1`/`ESR_EL1`, `ERET`, `PAN`/`UAO`.
- ARM VMSA-format translation tables: descriptor formats, stage-1 permissions,
  `TCR_EL1`, `MAIR_EL1`.
- PSCI specification: `SYSTEM_OFF` over the HVC conduit.
- [M3 fixture probe](m3-fixture-probe.md) for the shared material, the stop
  slice's contract and the class bound §9.4 reuses.
- [M3 EL0 probe](m3-el0-probe.md) for the fixed-regime probe both slices are
  modelled on.
- [Linux compatibility plan](linux-compatibility.md) for where the fixture and
  its two `svc`s sit relative to the future M3 milestone.
