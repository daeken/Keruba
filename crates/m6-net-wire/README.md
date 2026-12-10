# `m6-net-wire`: bounded RFC 826 ARP endpoint reply

One pure Ethernet/IPv4 wire step: read an immutable frame, and if it is an
untagged RFC 826 ARP request for one configured local identity, return the
exact reply frame as a fixed 42-byte owned value. Everything else is a closed
refusal with no output. The crate is `no_std`, dependency-free, safe Rust and
has no I/O, allocator, global state, clock, randomness or device handle.

This is host-only, **not proved**, and links into no kernel image. It opens no
NIC, owns no queue or buffer, sends no frame and captures nothing. The caller
retains every device and transmit authority. The ARP message follows the public
RFC 826 field/procedure text; Ethernet II framing and the 46-byte minimum data
field follow RFC 894. The accepted-frame rules below -- untagged Ethernet II
only, 42 to 60 bytes in, zero-only trailer -- are one **local admission
profile**, not a general RFC 826 or Ethernet conformance claim. The tests are
evidence about their inputs, not a proof or a compatibility claim.

## Status

| Item | State |
| --- | --- |
| Acceptance and refusal for the stated subset | implemented, host-tested; **not proved** |
| Accepted-frame profile | one local profile (untagged, 42..=60 bytes, zero-only trailer); **not a broad RFC 826 or Ethernet conformance claim** |
| Exact reply bytes | committed literal vector plus an independent Python oracle; **not proved** |
| Host tests | default `cargo test`, locked and offline |
| Kernel linkage, NIC, DMA, queue, link state, transmit | not in this crate |
| Proof inventory | `M6-NET-WIRE-ARP-REPLY = specified_unverified` |

`bash crates/m6-net-wire/check.sh` is the only runner. It pins the compiler
from the repository `rust-toolchain.toml`, uses `--locked --offline`, runs the
tests, Clippy and formatting checks, cross-builds the library for the
bare-metal `aarch64-unknown-none-softfloat` target, runs the independent vector
oracle, and structurally checks for `unsafe`, `std`/`alloc`, includes, links and
dependencies. It also fails unless the literal-vector test and a
foreign-target refusal test printed `ok`, so deleting either cannot leave a
green run.

A checkout run refuses to proceed unless this crate is clean against `HEAD`,
counting untracked files: an untracked `build.rs`, test or source file would
otherwise join the build and the test count while the run still looked exact.
A source tree with no git metadata (an exported archive of a commit) is accepted
instead, and is identified by a `source-tree sha256` over every crate file
except `target/`, together with an optional `KERUBA_REVISION`; a clean checkout
run of the same commit reproduces that digest. Evidence should be quoted with
the revision and either the clean-crate line or that digest.

## Interface

```rust
pub const REPLY_FRAME_LEN: usize = 42;

pub struct LocalEndpoint { /* private MAC + IPv4 value */ }
impl LocalEndpoint {
    pub fn new(mac: MacAddress, ipv4: Ipv4Address) -> Result<Self, ConfigError>;
    pub fn mac(self) -> MacAddress;
    pub fn ipv4(self) -> Ipv4Address;
}

pub fn answer(local: LocalEndpoint, frame: &[u8]) -> Result<Reply, Refusal>;

pub struct Reply { /* exactly [u8; 42] */ }
impl Reply {
    pub fn as_bytes(&self) -> &[u8; REPLY_FRAME_LEN];
    pub fn into_bytes(self) -> [u8; REPLY_FRAME_LEN];
}
```

`LocalEndpoint` is a configured identity value, not a NIC and not authority. It
has no device, link, lease, route or queue: two values with the same octets are
interchangeable. `LocalEndpoint::new` rejects a MAC that is all-zero, broadcast
or has the group bit set, and an IPv4 address that is `0.0.0.0`,
`255.255.255.255` or in `224.0.0.0/4`. It deliberately does not classify
subnets, loopback, link-local or reserved ranges; that is interface and routing
semantics and does not belong to this value.

`answer` takes only the value and an immutable byte slice. On success the
returned `Reply` owns a complete 42-byte frame. On refusal there is no byte
buffer, no partial write, no log and no state change: the closed `Refusal` is
the entire result.

## Exact accepted input

Input is an Ethernet II frame, not 802.3 LLC/SNAP. The adapter must strip the
link FCS before calling; this interface never sees or validates it. The complete
accepted subset is:

| Field | Offset | Accepted value |
| --- | --- | --- |
| Frame length | 0 | `42..=60` bytes; bytes after 42 must all be zero |
| Ethernet destination | `0..6` | the configured MAC, or `ff:ff:ff:ff:ff:ff` |
| Ethernet source | `6..12` | equal to the ARP sender hardware address |
| EtherType | `12..14` | `0x0806` (ARP); no VLAN tag |
| Hardware type | `14..16` | `1` (Ethernet) |
| Protocol type | `16..18` | `0x0800` (IPv4) |
| Hardware length | `18` | `6` |
| Protocol length | `19` | `4` |
| Operation | `20..22` | `1` (request only) |
| Sender hardware (SHA) | `22..28` | nonzero unicast; group bit clear |
| Sender protocol (SPA) | `28..32` | any IPv4 value, including `0.0.0.0`; echoed |
| Target hardware (THA) | `32..38` | any value; ignored |
| Target protocol (TPA) | `38..42` | the configured IPv4 address |

Consequences of that table:

* **Length and padding.** A bare header plus ARP payload is 42 bytes. An adapter
  that keeps the medium's zero padding may present up to 60 bytes, which is the
  Ethernet minimum after the 4-byte FCS. A nonzero byte after offset 42 is
  refused, as is any frame longer than 60 bytes. The FCS is outside this
  interface: the adapter must strip it, and this code never detects or validates
  one. At the minimum frame size a retained FCS makes 64 bytes and is refused;
  a short frame with four extra bytes cannot be distinguished from padding and
  is accepted only if those bytes are zero.

  Requiring zero trailer bytes and capping the input at 60 bytes is a **local
  admission profile**, not a rule taken from RFC 826 or a general Ethernet
  receiver obligation. Ethernet II frames carry no length field, so bytes after
  the ARP message are medium padding rather than part of the message; RFC 894's
  zero-padding guidance addresses the sender's IP data field, and a receiver on
  the wire normally ignores trailer content. This endpoint is deliberately
  stricter: one bounded, checkable rule instead of arbitrary trailing bytes. An
  adapter that owns the buffer can zero-fill the medium padding before handing
  bytes in, and a later profile can relax the rule under its own contract.
* **EtherType and VLAN.** Only untagged Ethernet II ARP is accepted. TPIDs
  `0x8100` (IEEE 802.1Q), `0x88a8` (IEEE 802.1ad) and legacy `0x9100` are
  refused as `VlanTagged`; the crate never de-tags or skips a tag, and never
  reads bytes behind one. RARP (`0x8035`), IPv4 (`0x0800`), IPv6 (`0x86dd`) and
  every other EtherType are `NotArp`.
* **ARP mapping.** Only the Ethernet/IPv4 mapping (`1`/`0x0800`/`6`/`4`) and
  only a request (`1`) are accepted. Replies, other operation codes, other
  hardware or protocol types and other address lengths are refused. The THA is
  not validated because a request does not carry information this endpoint
  uses.
* **Addresses.** The frame must be addressed to the configured MAC or to
  broadcast. The Ethernet source must equal the ARP SHA (a mismatched pair is
  `SenderLinkMismatch`), and that SHA must be a usable unicast address. The TPA
  must equal the configured IPv4 address. The SPA is not interpreted: it is
  copied into the reply's TPA field, so an RFC 5227 probe with SPA `0.0.0.0` is
  answered. No ARP cache is consulted or updated, and no duplicate-address or
  conflict detection is performed.

The check order is fixed: length, then EtherType (VLAN/not-ARP), then trailer
bytes, then ARP fixed fields, then destination MAC, source/SHA consistency, SHA
usability and TPA. The EtherType check deliberately precedes the trailer check:
bytes behind a VLAN tag or another EtherType are that encapsulation's payload,
not padding. A frame with several independent faults yields the first
applicable reason in that order; no other priority is specified.

## Exact emitted reply

Success returns exactly 42 bytes, in wire order, with no padding and no FCS:

| Field | Offset | Value |
| --- | --- | --- |
| Ethernet destination | `0..6` | request SHA |
| Ethernet source | `6..12` | configured local MAC |
| EtherType | `12..14` | `0x0806` |
| Hardware type | `14..16` | `0x0001` |
| Protocol type | `16..18` | `0x0800` |
| Hardware length | `18` | `0x06` |
| Protocol length | `19` | `0x04` |
| Operation | `20..22` | `0x0002` (reply) |
| Sender hardware | `22..28` | configured local MAC |
| Sender protocol | `28..32` | configured local IPv4 |
| Target hardware | `32..38` | request SHA |
| Target protocol | `38..42` | request SPA |

This is RFC 826's swap: the local hardware/protocol pair goes in the sender
fields, and the requester's pair goes in the target fields. The committed
literal pair for local `02:00:00:00:00:01` / `192.0.2.10` and requester
`02:00:00:00:00:02` / `192.0.2.20` is:

```text
request  ffffffffffff 020000000002 0806 0001 0800 06 04 0001
         020000000002 c0000214 000000000000 c000020a
reply    020000000002 020000000001 0806 0001 0800 06 04 0002
         020000000001 c000020a 020000000002 c0000214
```

`testdata/broadcast-request.hex` and `testdata/broadcast-reply.hex` hold those
bytes. Rust tests compare the emitted frame to the committed reply literal and
to a second hand-written builder in the test file. `vectors.py` independently
decodes the request with `struct.unpack`, applies the swap, packs the reply and
requires an exact match with the committed reply file, without calling the
crate. Vectors are stable under review; their SHA-256 values are:

| File | SHA-256 |
| --- | --- |
| `broadcast-request.hex` | `59f0543134434df386c450b819ab5960b6b06a0a2aab6c40b3bf9eed99eb5986` |
| `broadcast-reply.hex` | `c34e6602cdcb4198b5aa96e0bb35d0ba68ad1f5f1d609b9f7d39bd09c2ea17a8` |

## Refusal set and bounded cost

`Refusal` is a closed enum: `ShortFrame`, `LongFrame`, `NonZeroTrailer`,
`VlanTagged`, `NotArp`, `UnsupportedHardwareType`, `UnsupportedProtocolType`,
`UnsupportedHardwareLength`, `UnsupportedProtocolLength`, `UnsupportedOperation`,
`ForeignLinkDestination`, `SenderLinkMismatch`, `UnusableSenderHardware`,
`ForeignProtocolDestination`. The variants are exhaustive by construction;
there is no catch-all error and no diagnostic text.

Cost is bounded and constant for one call:

* the input slice must be 42 to 60 bytes, so at most 60 input bytes are readable;
* fixed-index field reads plus at most 18 trailer-byte comparisons;
* on success exactly 42 bytes are written into a stack-owned `[u8; 42]`;
* on refusal zero output bytes are produced;
* no heap allocation, syscall, I/O, lock, atomic, timer, randomness, retry or
  unbounded loop. There is no progress or concurrency obligation: the function
  is pure over its two arguments.

## Authority and ownership boundary

This crate is a codec, not a device driver or a stack. It has no raw pointers
or `unsafe`, and it cannot send. In a future receive path, the adapter that owns
an RX buffer supplies an immutable copied slice; the endpoint returns a fixed
`Reply` that the adapter (or its owner) may place in a TX path under separate
authority. Padding to the medium minimum, FCS generation/checking, queue
ownership, DMA mapping, descriptor lifetimes, link state, MTU, interrupts and
the decision to transmit all remain outside this crate. The parallel VirtIO
device-boundary design is independent and is not a dependency of this slice.

## Smallest next real increment and what stays separate

The next real wire increment this crate is shaped for is an IPv4/ICMPv4 echo
reply over the same immutable-in, owned-out boundary, not an entire stack. Its
smallest defensible subset would be: untagged Ethernet II, EtherType `0x0800`,
IPv4 version 4 with IHL 5 (no options), a total length that exactly matches the
payload, a valid IPv4 header checksum, protocol `1`, the configured local IPv4
destination, no fragments (MF clear, fragment offset zero; no reassembly), and
an ICMPv4 echo request (type `8`, code `0`) with a valid ICMP checksum and a
fixed bounded payload. The reply would swap source/destination, change the ICMP
type to `0`, recompute both checksums and fit a fixed owned buffer. That
increment needs its own contract for the payload bound and checksum arithmetic;
it is not implemented or claimed here.

Three boundaries stay separate on purpose:

1. **Ingress/ownership adapters.** Device discovery, feature negotiation,
   descriptor and buffer custody, DMA address translation, queue lifetime,
   interrupt handling, link state and transmit authority belong to the device
   boundary. This crate only accepts bytes and returns bytes, so the adapter can
   be reviewed against its own ownership contract.
2. **IPv4/ICMP and later protocols.** Each protocol increment gets its own
   concrete contract and evidence instead of a premature abstraction over the
   whole stack. IPv4 fragmentation/options, routing, ARP caching, ICMP errors
   and timers are not implied by the echo step.
3. **TCP.** Connection state, sequence/acknowledgement, windows, retransmission
   and timers, congestion control, demultiplexing, socket semantics and the
   Linux userspace ABI are a much larger, later component. No TCP module,
   speculative state machine or generic stack trait is introduced here. A trait
   chosen before a second real implementation would freeze buffer ownership,
   error and progress questions that are not yet answered; composition belongs
   to the owners of those components and their contracts.

## Evidence and non-claims

`bash crates/m6-net-wire/check.sh` is host-only and offline. It establishes that
the pinned compiler builds and tests this source, that the committed literal
request produces the committed literal reply, that the independent Python
oracle agrees, that the named refusal cases hold, and that the source has no
`unsafe`, `std`/`alloc`, includes, links or dependencies. It does **not**
establish a proof, kernel linkage, device behavior, packet transmission,
capture, QEMU behavior, Linux ABI compatibility or any milestone. No packet was
sent or captured while producing this crate.

## Public references

* RFC 826, *An Ethernet Address Resolution Protocol*:
  <https://www.rfc-editor.org/rfc/rfc826>
* RFC 894, *A Standard for the Transmission of IP Datagrams over Ethernet
  Networks* (Ethernet II header, 46-byte minimum data field and zero padding):
  <https://www.rfc-editor.org/rfc/rfc894>
* IANA *Address Resolution Protocol (ARP) Parameters* (hardware type 1,
  operation codes): <https://www.iana.org/assignments/arp-parameters/>
* IEEE EtherType registry for `0x0800`, `0x0806`, `0x8100`, `0x88a8` and legacy
  `0x9100`: <https://standards-oui.ieee.org/ethertype/eth.txt>
* IEEE 802.1Q / 802.1ad for VLAN and service-VLAN tag semantics (TPIDs above);
  the tagged frame is excluded, not parsed.
* RFC 5227, *IPv4 Address Conflict Detection*, for the `0.0.0.0` sender probe
  that this endpoint answers without cache or conflict semantics:
  <https://www.rfc-editor.org/rfc/rfc5227>
