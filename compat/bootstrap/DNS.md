# DNS in the developer guest

The developer kernel can use the C library resolver. In a VM with
only `localhost` in the hosts file, glibc resolved GitHub and the two
crates.io endpoints through QEMU's nameserver at `10.0.2.3`. The first
empty-cache trial built [3f38da8](https://github.com/daeken/Keruba/commit/3f38da8568300604958ed229bc2b85a72cde12af)
on an x86-64 development kernel. Cargo downloaded all eight archives.
Their SHA-256 values matched the lockfile and the resulting kernel
matched the earlier Linux build, including the bytes at the Cargo
target path.

## What was missing

The initial cached run used a host-provided address for GitHub.
Without a cache, Cargo stopped at `index.crates.io`. BusyBox could issue
a DNS request while glibc could not. In a separate VM we traced the
normal resolver syscalls. glibc requested IPv4 error notifications
before connecting its UDP socket. For a dual query it then called
[sendmmsg](https://man7.org/linux/man-pages/man2/sendmmsg.2.html).
Those two operations accounted for the difference.

The developer profile now supports connected on-link IPv4 datagrams,
scatter/gather messages and batched sends. A connected socket chooses
its local address and port without a handshake. A different destination
on one send leaves the default peer intact. Only datagrams matching
the peer can reach the front of the receive queue. A batch that has
sent at least one message returns the completed count when a later
message cannot be sent. A blocked first send can restart on a handled
signal under the [same rule as other socket calls](../../verification/futex-wake/README.md).
The proof covers the decision based on the decoded call and signal
flags. It does not establish the correctness of DNS or the IP stack.

## Limits and checks

- UDP stays on the guest subnet. The resolver can return both IPv4 and
  IPv6 records. Keruba uses IPv4 for the connections.
- Each socket can hold one [IPv4 error report](https://man7.org/linux/man-pages/man2/IP_RECVERR.2const.html)
  for its most recent destination. IPv4 destination unreachable codes
  0 through 4 and time exceeded codes 0 and 1 are handled.
  [recvmsg](https://man7.org/linux/man-pages/man2/recvmsg.2.html) with
  `MSG_ERRQUEUE` returns the quoted data, destination, error and
  reporting address. The internal ICMP receiver has no userspace
  descriptor or send buffer.
- Each UDP message is limited to 1,472 bytes and 64 buffers. A send
  batch processes at most 1,024 messages. The socket queues each hold
  eight packets. Generic send-side control messages and UDP corking
  are outside this implementation.
- [Network tests](../../kernel/linux/src/net/tests/datagram.rs) use an
  in-memory Ethernet pair for delivery, peer filtering, shutdown,
  slot reuse and port-unreachable errors. [ABI tests](../../kernel/linux/src/socket/datagram.rs)
  cover control message layout. The [batch proof](../../verification/datagram-batch/README.md)
  checks message addresses and the count returned after a failed send.
  The live test uses ordinary Git, glibc and Cargo inside a VM.

Run the focused Rust tests from the repository root with the locked
dependencies available locally.

```sh
host=$(rustc -vV | awk '/^host:/ { print $2 }')
RUST_MIN_STACK=100663296 cargo test --locked --offline --target "$host" \
  --manifest-path kernel/linux-net/Cargo.toml --features bootstrap \
  --bin keruba-linux datagram -- --test-threads=1
```
