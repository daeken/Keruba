# Future VirtIO: one RX witness and one independent TX witness, then retire

Offline-only scope, based on public main `77484705bab2832d2df6adb2926c1704bfb4630f`.
[C4–C7](contracts.md#c4--frame-ownership-and-access) govern this work. The
[M2b paused capture](m2b-platform.md) remains device/DMA-excluded and unchanged.
No device admission, guest build, launch or provisioning is part of this note.

## Profile and three separate checks

**Modern PCI only:** QEMU 11.1.4 `virt-10.0`, AArch64 Cortex-A72, one PE,
single-thread TCG, one non-transitional `virtio-net-pci` function at `00:01.0`
(MAC `02:00:00:00:00:01`). A private Unix-stream peer injects one fixed
60-byte frame and independently observes a different precomputed 60-byte TX
frame, posted before teardown without using RX bytes. Not an echo, ARP reply
or other causal witness; that would need a separately admitted fresh phase.
The fixtures are untagged Ethernet II. The QEMU peer in this profile supplies
neither FCS nor a vnet header. No external network, vhost, passthrough, ATS,
hotplug, other active bus masters or fallback. The VMM/enforcer is trusted;
device results and peer bytes are not.

1. **PCI requester identity** is the realized endpoint/routing binding to be
   checked, from the pinned root-bus function to the effective SMMUv3 stream
   and domain. A BDF, device ID or guest description alone is not proof of
   that binding or of containment. Stock `virtio-mmio` does not use this PCI
   requester path. PCI uses capabilities and BAR subranges, `queue_enable`,
   and a 16-bit queue number at `cap.offset + queue_notify_off ×
   notify_off_multiplier`, not MMIO-transport `QueueReady`/`QueueNotify`.
   PCI BARs themselves are CPU MMIO, never RAM.
2. **VirtIO negotiation** selects the address-use contract, not permission or
   the effective routing. Require `VIRTIO_F_VERSION_1` (32),
   `VIRTIO_F_ACCESS_PLATFORM` (33, QEMU `iommu_platform`), `VIRTIO_NET_F_MAC`
   (5) and `VIRTIO_NET_F_MRG_RXBUF` (15), exactly `0x0000000300008020`.
   No other bits (packed, indirect, event index, in-order, platform order,
   notification data, queue reset, multiqueue/control, hash, status or
   offloads). Reject missing bits or failed `FEATURES_OK`, with no fallback
   to untranslated guest-physical addresses. See VirtIO 1.2 §6.
3. **Actual SMMUv3 containment and withdrawal** are future platform effects.
   C7 needs effective, default-deny translations for that exact requester,
   with no bypass even across disabled/reset states. Require a stage-2-only
   SMMUv3 stream table entry (STE), or a reviewed equivalent that enforces
   asymmetric R/W; stage-1 AP alone cannot grant W-only RX. The pinned QEMU
   model supports stage 2 ([`virt.c`][virt], [`smmu-common.c`][smmu]). Install
   the constraints before exposing queue addresses, enabling queues (which
   can create QEMU region caches before `DRIVER_OK`), or enabling bus mastering. Prove exclusion outside the dedicated pages for the pool's
   lifetime, including other built-in requesters and aliases. At teardown
   prove that this requester's old accesses cannot continue or recur. An
   advertised SMMU or an installed mapping alone proves neither exclusion
   nor withdrawal. Authority comes separately from C1/C7, not any of these
   observations, the PCI device or the peer.

## One cycle

- Admit only scoped config and BAR fields (checked offset, extent, width and
  R/W; privileged device attributes, NX, no user map) and directional DMA
  against live pinned leases. Use six zeroed dedicated 4 KiB pages, a
  contiguous run of three per queue: descriptor table and avail (offsets 0
  and 128; device R), used (device R/W for suppression-flag RMW), and payload
  (TX R, RX W-only). At size 8 the descriptor table is 128 bytes, avail
  22, used 70 (avail/used include optional event slots); alignments 16/2/4. Record the owner/frame
  incarnations, requester/domain, checked nonoverlapping IOVA extents,
  permissions and map generations before publication. Only those IOVAs go
  in queue registers/descriptors; no CPU VA, user/allocator page, code, table
  or MMIO range is a DMA target.
- Follow VirtIO §3.1: write reset and read status zero, set `ACKNOWLEDGE` then
  `DRIVER`, negotiate and reread `FEATURES_OK`; read and match the MAC within
  eight `config_generation` brackets. Set size 8 on RX 0 and TX 1 only if
  both support it; program ring addresses and enable these queues before
  `DRIVER_OK`. Post only after `DRIVER_OK`, once per queue: head 0, one 16-byte
  LE descriptor, no chain, RX `WRITE` length 1526, TX read-only length 72
  (12 zero header bytes plus the 60-byte frame). Write `avail.ring[0] = 0`,
  release/order descriptor, TX bytes and entry before `avail.idx = 1`; order
  that store before reading used flags and ringing the PCI doorbell. Honor
  `NO_NOTIFY`. Coherent Normal memory still needs compiler and device-visible
  AArch64 barriers (conservatively full-system, including Normal-to-MMIO).
  CPU owns the leases; device protocol access is not ownership. CPU never
  rewrites an offered descriptor, slot or payload.
- Poll only, INTx/MSI/MSI-X disabled; avail `NO_INTERRUPT` is advisory. Cap
  completion and reset waits at the first of 100,000 polls or one second each,
  with a separate future host deadline. `used.idx` is an **untrusted signal**:
  from zero only delta 0 (pending) or 1 for an outstanding post is valid.
  Latch 1 once per queue, then stop polling that queue. Reject jumps,
  rollback, a second latch/replay, unsolicited progress, failure/reset-needed
  or expiry. Order reads after progress (device acquire); before acknowledged
  withdrawal, poll only the untrusted index, not the used entry or RX payload.

**Exact successful completion, after withdrawal.** In each stable ring
snapshot require `used.idx == 1` and slot 0's full LE32 `id == 0` matching
its one outstanding post. VirtIO §2.7.8 `len` describes the device-written
prefix, not the offered length or bytes read. TX requires LE32 `len == 0`;
that does not establish peer delivery. RX requires LE32 `len == 72` exactly
(`12 + 60`, within the posted 1526 bytes) before interpreting any header.
The modern no-hash header (§5.1.6) has `flags`/`gso_type` at offsets 0/1,
four LE16 offload fields at 2–9, and LE16 `num_buffers` at 10–11. Require
`num_buffers == 1`, GSO none, and no recognized offload flags (`NEEDS_CSUM`,
`DATA_VALID`, `RSC_INFO`). Ignore unrecognized flag bits per §5.1.6.4.2 and
unused words at 2–9. The pinned positive fixture header is
`00 00 00 00 00 00 00 00 00 00 01 00`. Consume both posts
once; any other completion fails closed, no result and no repost. After
these checks, copy only `[12,72)` into private owned bytes; never read the
unreported tail. Publish only after both frame comparisons succeed, including
peer-observed TX. Net-wire sees owned Ethernet bytes only, without a VirtIO
header, device metadata, DMA alias or CPU/user authority. Ethernet II and
VLAN classification belong to net-wire; length alone implies neither.

**Later ARP-to-TX boundary, not part of this witness.** Net-wire's ARP
reply is 42 owned protocol bytes (14-byte Ethernet header plus 28-byte ARP
message). A later Ethernet TX adapter owns zero-padding responsibility: add
18 zero bytes to reach the 60-byte medium minimum excluding FCS. The typed
driver boundary takes owned Ethernet frame bytes with no FCS. This profile's
QEMU peer supplies no FCS; the VirtIO driver does not detect or strip one.
The 42-byte protocol length, the adapter's 60-byte frame length, and the
opaque device envelope lengths are distinct. For example, a 72-byte TX
staging descriptor includes the 12-byte VirtIO header but its used length
is 0; ARP length is never derived from either descriptor or used length.
This note does not implement or wire the adapter.

**Why bit 15 with one buffer?** VirtIO §§5.1.6.3–5.1.6.4 specify the receive
buffer count; a single buffer yields 1, and without bit 15 the modern spec
still requires 1. In [pinned QEMU `virtio-net.c`][net], `receive_header`
writes the ten-byte zero/no-offload base header on the no-vnet-header path.
`virtio_net_receive_rcu` writes the used buffer count into guest memory via
`mhdr_cnt` on the mergeable path; without it, setting the temporary value to
1 does not write those two bytes to the guest in this no-hash profile. The
1526-byte RX buffer fits the full frame; only one is offered and only count 1
is accepted. No merge, scatter/gather or second RX buffer is implemented.

**Withdrawal before copy or reuse.** Wait for both completion signals and
collect the peer's bounded TX observation, or fail on fault/expiry. Close
submission, stop peer traffic and drain software uses. Request bounded
whole-device reset and require status zero for a successful run;
reset initiation is not completion, and status zero only acknowledges the
VirtIO protocol. Disable bus mastering, enforce the requester block and
withdraw translations with required SMMU synchronization. Separately prove
transport stop/reset drained in-flight work, QEMU's retained ring region
caches (including deferred cleanup), and direct-mapped payload iovecs (see
[pinned `virtio.c`][ring]). Retain the domain and pins until all such references
are gone. Drain posted MMIO effects and withdraw scoped MMIO access. Require
fresh, sealed C7 evidence for the exact requester/domain, MMIO/DMA scopes,
rights, incarnations, map generations and cut. Neither used progress, reset
initiation/status, BME/readback, SMMU `CMD_SYNC` nor a C5 CPU TLB receipt is a
substitute for that evidence.
Only then take the stable snapshot under the still-live scoped C5 access.
Then close the leases; C5 withdrawal and C6 scrub still precede freeing.
A malformed completion, timeout or uncertain cleanup means no result and no
reissue in this trial; unresolved effects leave storage pinned/quarantined.

## Evidence boundary and block follow-on

**Offline slice:** [`crates/m6-virtio-rx/src/lib.rs`](../crates/m6-virtio-rx/src/lib.rs)
is a standalone host test module, not linked into the workspace or guest.
It encodes one RX post and checks completion over local owned arrays. Encode inert IOVA `0x0000000123456000` as
`00 60 45 23 01 00 00 00 f6 05 00 00 02 00 00 00` (full descriptor), then
verify the avail head/index bytes. Set `idx=1, id=0, len=72`, exact header and
one owned frame; require exactly that frame in a distinct owned result even
with a sentinel at offset 72. Mutate that cycle to reject an index jump,
wrong full-width ID, another length, bad header/count or replay without
publishing bytes. No actual address, MMIO, barriers, or receipt is modeled.
Run only this host test from the repository root:

```sh
t=$(mktemp -d) && trap 'rm -rf -- "$t"' EXIT &&
  rustc --edition 2024 --test -D warnings crates/m6-virtio-rx/src/lib.rs -o "$t/rx" && "$t/rx"
```

**Live trial remains blocked.** The base has no admitted device path,
SMMUv3 enforcement/withdrawal backend, or provider for the exact C7 receipts
above. If the pinned translation path cannot enforce a required direction or
establish drain, do not widen rights or substitute a reset receipt. Public
source pins a candidate, not an executable or evidence of realized effects.
Those need separate review and real observations: both accepted
completions, both frame comparisons (including
peer-observed TX), and acknowledged withdrawal before copy/reuse. If the
platform cannot provide the exact gate, this remains offline.

**Later read-only block:** same range, pin, completion and retirement
obligations, not a shared framework. Storage sees bounded byte-offset/length
reads against a generation-stable admitted capacity, returning exact owned
bytes or error. Check `sector × 512`, sizes and ends; capacity change stops
reads. A bounded `IN` chain has readable request, then writable data and
status; return data only on `OK` and exact used length `data_len + 1`.
Short/error responses publish no bytes. No writes, flush or image activation.

Sources: [OASIS VirtIO 1.2](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html)
(§§2.4–2.7, 3.1, 4.1.4–4.1.5, 5.1.5–5.1.6, 5.2.4–5.2.6, 6); QEMU
11.1.4 source `d82d183997549b1c62836a19621dad1cb48fbaf5`:
[`virt.c` topology][virt], [`virtio-net.c`][net], [`virtio.c`][ring].

[virt]: https://github.com/qemu/qemu/blob/d82d183997549b1c62836a19621dad1cb48fbaf5/hw/arm/virt.c
[net]: https://github.com/qemu/qemu/blob/d82d183997549b1c62836a19621dad1cb48fbaf5/hw/net/virtio-net.c
[ring]: https://github.com/qemu/qemu/blob/d82d183997549b1c62836a19621dad1cb48fbaf5/hw/virtio/virtio.c
[smmu]: https://github.com/qemu/qemu/blob/d82d183997549b1c62836a19621dad1cb48fbaf5/hw/arm/smmu-common.c
