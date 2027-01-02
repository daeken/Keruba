//! Ethernet frames cross only this in-memory link. Both endpoints use smoltcp
//! with deterministic time and no host sockets or device handles.

use std::{cell::RefCell, collections::VecDeque, rc::Rc};

use super::{
    link::{Driver, Link},
    *,
};
use smoltcp::phy::{Device, RxToken, TxToken};

fn local_buffers() -> Box<unix::Buffers> {
    vec![[0; unix::BUFFER]; unix::SOCKETS]
        .into_boxed_slice()
        .try_into()
        .unwrap_or_else(|_| unreachable!())
}

const LOCAL_IP: [u8; 4] = [192, 0, 2, 15];
const PEER_IP: [u8; 4] = [192, 0, 2, 2];
const MASK: [u8; 4] = [255, 255, 255, 0];
const TICK_NS: u64 = 10_000_000;

type Wire = Rc<RefCell<VecDeque<Vec<u8>>>>;

pub(crate) struct Nic {
    incoming: Wire,
    outgoing: Wire,
    stopped: bool,
}

impl Nic {
    fn pair() -> (Self, Self) {
        let a = Wire::default();
        let b = Wire::default();
        (
            Self {
                incoming: a.clone(),
                outgoing: b.clone(),
                stopped: false,
            },
            Self {
                incoming: b,
                outgoing: a,
                stopped: false,
            },
        )
    }

    pub(super) fn receive(&mut self, frame: &mut [u8; 1536]) -> Option<usize> {
        assert!(!self.stopped);
        let data = self.incoming.borrow_mut().pop_front()?;
        frame[..data.len()].copy_from_slice(&data);
        Some(data.len())
    }

    pub(super) fn transmit(&mut self, frame: &[u8]) {
        assert!(!self.stopped);
        let mut pending = self.outgoing.borrow_mut();
        assert!(pending.len() < 32, "test link full");
        pending.push_back(frame.to_vec());
    }

    pub(super) fn stop(&mut self) {
        self.stopped = true;
    }
}

#[derive(Default)]
pub(crate) struct Rng {
    next: u8,
    stopped: bool,
}

impl Rng {
    pub(super) fn fill(&mut self, out: &mut [u8]) -> Result<()> {
        if self.stopped {
            return Err(19);
        }
        for byte in out {
            *byte = self.next;
            self.next = self.next.wrapping_add(1);
        }
        Ok(())
    }

    pub(super) fn stop(&mut self) {
        self.stopped = true;
    }
}

fn local(port: u16) -> Address {
    Address { ip: LOCAL_IP, port }
}

fn remote(port: u16) -> Address {
    Address { ip: PEER_IP, port }
}

fn network<'a>(nic: Nic, storage: &'a mut Storage<'a>) -> Network<'a> {
    let mut provider = Network::new((nic, Rng::default()), storage);
    provider.configure(LOCAL_IP, MASK, true).unwrap();
    provider
}

#[test]
fn netlink_dump_snapshots_interface_state_and_poll_readiness() {
    let (nic, peer) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Storage::empty(&mut buffers);
    let mut net = network(nic, &mut storage);
    let id = net.routes.open(3).unwrap();
    let mut request = [0; 20];
    request[..4].copy_from_slice(&20u32.to_ne_bytes());
    request[4..6].copy_from_slice(&22u16.to_ne_bytes()); // RTM_GETADDR
    request[6..8].copy_from_slice(&0x301u16.to_ne_bytes());
    request[8..12].copy_from_slice(&12u32.to_ne_bytes());
    let send = |net: &mut Network<'_>, data: &[u8]| {
        net.write(id, data, 7, keruba_linux::vfs::Timespec::default(), false)
    };
    assert_eq!(net.ready(id), POLLOUT);
    assert_eq!(send(&mut net, &request), Ok(20));
    assert_eq!(send(&mut net, &request), Err(16));
    assert_eq!(net.ready(id), POLLOUT | POLLIN);
    let len = net.queued(id).unwrap();
    assert!(len > 20 && len <= route::REPLY);
    let mut out = [0; route::REPLY];
    assert_eq!(net.read(id, &mut out[..16], true), Ok(16));
    assert_eq!(out[4..6], 20u16.to_ne_bytes()); // RTM_NEWADDR
    assert_eq!(out[8..12], 12u32.to_ne_bytes());
    assert_eq!(out[12..16], 7u32.to_ne_bytes());
    assert_eq!(net.queued(id), Ok(len));
    net.configure(LOCAL_IP, MASK, false).unwrap();
    assert_eq!(net.read(id, &mut out, false), Ok(len));
    assert!(out[..len].windows(4).any(|v| v == LOCAL_IP));
    assert_eq!(net.read(id, &mut out, false), Err(AGAIN));
    assert_eq!(net.ready(id), POLLOUT);
    assert_eq!(send(&mut net, &request), Ok(20));
    assert_eq!(net.queued(id), Ok(20)); // only NLMSG_DONE when down
    assert_eq!(net.read(id, &mut out[..2], false), Ok(2));
    assert_eq!(net.queued(id), Ok(0));
    assert_eq!(send(&mut net, &[0; route::REQUEST + 1]), Err(90));
    request[4] = 24; // RTM_NEWROUTE is not a query
    assert_eq!(send(&mut net, &request), Err(95));
    assert_eq!(net.queued(id), Ok(0));
    assert!(peer.incoming.borrow().is_empty());
    net.close(id);
    assert_eq!(net.routes.open(2), Ok(id));
    assert_eq!(net.queued(id), Ok(0));
}

#[test]
fn kobject_monitor_memberships_portids_readiness_and_last_close() {
    let (nic, peer) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Storage::empty(&mut buffers);
    let mut net = network(nic, &mut storage);
    let route_id = net.routes.open(3).unwrap();
    net.routes
        .bind(route::slot(route_id).unwrap(), 0, 42)
        .unwrap();
    let first = net.routes.open_protocol(3, uevent::PROTOCOL).unwrap();
    let second = net.routes.open_protocol(2, uevent::PROTOCOL).unwrap();
    let a = route::slot(first).unwrap();
    let b = route::slot(second).unwrap();
    assert_eq!(net.routes.bind_monitor(a, 0, 42, 3), Ok(()));
    assert_eq!(net.routes.id(a), 42); // separate protocol from route
    assert_eq!(net.routes.bind_monitor(b, 42, 42, 2), Err(98));
    assert_eq!(net.routes.bind_monitor(b, 0, 42, 2), Ok(()));
    assert_ne!(net.routes.id(b), 42);
    assert_eq!(net.routes.bind_monitor(a, 0, 42, 1), Err(INVALID));
    assert_eq!(net.routes.bind_monitor(a, 42, 42, 4), Err(INVALID));
    let m = net.routes.monitor_mut(a).unwrap();
    assert_eq!(m.groups(), 3);
    m.set(270, 2, 2).unwrap(); // leave group two
    assert_eq!(m.groups(), 1);
    assert_eq!(m.set(270, 1, 3), Err(INVALID));
    m.set(270, 1, 2).unwrap();
    assert_eq!(m.groups(), 3);
    assert_eq!(m.list_bytes(), 4);
    m.set(1, 16, 1).unwrap();
    assert_eq!(m.option(16), Ok(1));
    m.set(1, 8, 65536).unwrap();
    assert_eq!(m.option(8), Ok(131072));
    assert_eq!(net.ready(first), POLLOUT);
    assert_eq!(net.queued(first), Ok(0));
    assert_eq!(net.read(first, &mut [0; 16], true), Err(AGAIN));
    assert_eq!(
        net.write(
            first,
            &[0; 20],
            42,
            keruba_linux::vfs::Timespec::default(),
            true
        ),
        Err(NOT_SUPPORTED)
    );
    assert_eq!(net.read(second, &mut [0; 16], false), Err(AGAIN));
    assert!(peer.incoming.borrow().is_empty());
    net.close(first);
    assert_eq!(net.routes.open_protocol(3, uevent::PROTOCOL), Ok(first));
    let m = net.routes.monitor(a).unwrap();
    assert_eq!((m.groups(), m.list_bytes(), m.option(16)), (0, 0, Ok(0)));
    assert_eq!(net.routes.id(a), 0);
    assert_eq!(net.routes.monitor(b).unwrap().groups(), 2);
}

#[cfg(feature = "xavier-ethernet")]
fn echo_request<const N: usize>(sequence: u16) -> [u8; N] {
    use smoltcp::wire::Icmpv4Packet;
    let mut bytes = [0xa3; N];
    bytes[..6].copy_from_slice(&[8, 0, 0, 0, 12, 13]);
    bytes[6..8].copy_from_slice(&sequence.to_be_bytes());
    Icmpv4Packet::new_unchecked(&mut bytes[..]).fill_checksum();
    bytes
}

#[cfg(feature = "xavier-ethernet")]
#[test]
fn echo_ipv4_retains_the_ip_header_and_demultiplexes_odd_and_maximum_payloads() {
    use smoltcp::wire::{Icmpv4Message, Icmpv4Packet, Ipv4Packet};
    let (nic, other) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Storage::empty(&mut buffers);
    let mut net = network(nic, &mut storage);
    let mut other_storage = [SocketStorage::EMPTY];
    let mut peer = Peer::new(other, &mut other_storage);
    let first = net.open_echo().unwrap();
    let second = net.open_echo().unwrap();
    assert_eq!(net.open_echo(), Err(NO_BUFFER));
    let i = echo::slot(first).unwrap();
    let j = echo::slot(second).unwrap();
    let a = echo_request::<33>(100);
    let b = echo_request::<1480>(101);
    assert_eq!(net.ready(first), POLLOUT);
    assert_eq!(net.send_echo(i, &a, Some(remote(0))), Ok(33));
    assert_eq!(net.send_echo(j, &a, Some(remote(0))), Err(98));
    net.connect_echo(j, remote(0)).unwrap();
    assert_eq!(
        net.write(second, &b, 1, Default::default(), false),
        Ok(1480)
    );
    peer.exchange(&mut net);
    let mut out = [0; 1500];
    for (id, original) in [(second, b.as_slice()), (first, a.as_slice())] {
        let slot = echo::slot(id).unwrap();
        let expected = 20 + original.len();
        assert_eq!(net.ready(id), POLLIN | POLLOUT);
        assert_eq!(net.queued(id), Ok(expected));
        assert_eq!(net.recv_echo(slot, &mut out[..3], true), Ok((3, remote(0))));
        assert_eq!(net.queued(id), Ok(expected));
        assert_eq!(net.read(id, &mut out, false), Ok(expected));
        let ip = Ipv4Packet::new_checked(&out[..expected]).unwrap();
        assert_eq!(ip.src_addr().octets(), PEER_IP);
        assert_eq!(ip.dst_addr().octets(), LOCAL_IP);
        assert!(ip.hop_limit() != 0 && ip.verify_checksum());
        let packet = Icmpv4Packet::new_checked(ip.payload()).unwrap();
        assert_eq!(packet.msg_type(), Icmpv4Message::EchoReply);
        assert!(packet.verify_checksum());
        assert_eq!(&ip.payload()[4..], &original[4..]);
        assert_eq!(net.queued(id), Ok(0));
        assert_eq!(net.read(id, &mut out, false), Err(AGAIN));
        net.close(id);
    }
    assert_eq!(net.open_echo(), Ok(first));
    assert_eq!(net.echo_name(i, true), Err(NOT_CONNECTED));
    assert_eq!(net.queued(first), Ok(0));
}

#[cfg(feature = "xavier-ethernet")]
#[test]
fn echo_checks_destination_message_type_and_checksum_before_queuing() {
    let (nic, other) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Storage::empty(&mut buffers);
    let mut net = network(nic, &mut storage);
    let id = net.open_echo().unwrap();
    let i = echo::slot(id).unwrap();
    let mut request = echo_request::<8>(1);
    assert_eq!(net.send_echo(i, &request, None), Err(89));
    assert_eq!(
        net.send_echo(
            i,
            &request,
            Some(Address {
                ip: [192, 0, 2, 255],
                port: 0
            })
        ),
        Err(13)
    );
    for ip in [
        [0; 4],
        [127, 0, 0, 1],
        [224, 0, 0, 1],
        [255; 4],
        [192, 0, 3, 1],
    ] {
        assert_eq!(
            net.send_echo(i, &request, Some(Address { ip, port: 0 })),
            Err(101)
        );
    }
    assert_eq!(net.bind_echo(i, remote(0)), Err(99));
    net.bind_echo(i, local(0)).unwrap();
    net.connect_echo(i, remote(0)).unwrap();
    assert_eq!(net.send_echo(i, &request[..7], None), Err(INVALID));
    assert_eq!(net.send_echo(i, &[0; 1481], None), Err(90));
    request[7] ^= 1;
    assert_eq!(net.send_echo(i, &request, None), Err(INVALID));
    request[0] = 0;
    assert_eq!(net.send_echo(i, &request, None), Err(NOT_SUPPORTED));
    assert!(other.incoming.borrow().is_empty());
    assert_eq!(net.set_echo_ttl(i, 0), Err(INVALID));
    net.set_echo_ttl(i, 17).unwrap();
    assert_eq!(net.echo_ttl(i), 17);
    net.close(id);
    assert_eq!(net.open_echo(), Ok(id));
    assert_eq!(net.echo_ttl(i), 64);
}

struct Peer<'a> {
    iface: Interface,
    sockets: SocketSet<'a>,
    nic: Link,
    ticks: u64,
}

impl<'a> Peer<'a> {
    fn new(nic: Nic, storage: &'a mut [SocketStorage<'a>]) -> Self {
        let mut nic = Link::new(Driver::Virtio(nic));
        let mac = EthernetAddress([0x02, 0, 0, 0, 0, 2]);
        let ticks = memory::nanos();
        let mut iface = Interface::new(Config::new(mac.into()), &mut nic, now(ticks));
        iface.update_ip_addrs(|ips| ips.push(IpCidr::new(remote(0).ip(), 24)).unwrap());
        Self {
            iface,
            sockets: SocketSet::new(storage),
            nic,
            ticks,
        }
    }

    fn poll(&mut self, elapsed_ns: u64) {
        self.ticks += elapsed_ns;
        let t = now(self.ticks);
        self.iface.poll_maintenance(t);
        for _ in 0..8 {
            self.iface
                .poll_ingress_single(t, &mut self.nic, &mut self.sockets);
            self.iface.poll_egress(t, &mut self.nic, &mut self.sockets);
        }
    }

    fn exchange(&mut self, provider: &mut Network<'_>) {
        for _ in 0..8 {
            self.poll(TICK_NS);
            provider.poll(self.ticks);
        }
    }

    fn connect(&mut self, handle: SocketHandle, source_port: u16, target_port: u16) {
        self.sockets
            .get_mut::<tcp::Socket>(handle)
            .connect(
                self.iface.context(),
                (local(target_port).ip(), target_port),
                (remote(source_port).ip(), source_port),
            )
            .unwrap();
    }
}

#[test]
fn bind_checks_local_addresses_port_collisions_and_transport_namespaces() {
    let (nic, _) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = network(nic, &mut storage);
    assert_eq!(
        provider.configure(LOCAL_IP, [255, 0, 255, 0], true),
        Err(INVALID)
    );
    assert_eq!(
        (provider.ip(), provider.mask(), provider.up()),
        (LOCAL_IP, MASK, true)
    );

    let tcp = provider.open(false).unwrap();
    assert_eq!(provider.bind(tcp, remote(4000)), Err(99));
    provider.bind(tcp, local(4000)).unwrap();
    assert_eq!(provider.bind(tcp, local(4001)), Err(INVALID));
    let duplicate = provider.open(false).unwrap();
    assert_eq!(
        provider.bind(
            duplicate,
            Address {
                ip: [0; 4],
                port: 4000
            }
        ),
        Err(98)
    );
    assert_eq!(provider.configure(LOCAL_IP, MASK, false), Err(16));

    let udp = provider.open(true).unwrap();
    assert_eq!(provider.bind(udp, local(4000)), Ok(()));
    assert_eq!(provider.listen(udp), Err(NOT_SUPPORTED));

    provider.listen(duplicate).unwrap();
    let assigned = provider.address(duplicate, false).unwrap();
    assert_eq!(assigned.ip, [0; 4]);
    assert!(assigned.port >= 49152);
    assert_eq!(provider.accept(duplicate), Err(AGAIN));
    let seed = provider.seed().unwrap().unwrap();
    assert_eq!(seed, core::array::from_fn(|i| i as u8 + 8));
    provider.stop();
    assert!(matches!(&provider.devices.link.driver, Driver::Virtio(nic) if nic.stopped));
    assert_eq!(provider.entropy(&mut [0]), Err(19));
}

#[test]
fn listen_hands_off_connections_without_changing_the_listener_identity() {
    let (nic, peer_nic) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = network(nic, &mut storage);
    let mut sockets = [const { SocketStorage::EMPTY }; 2];
    let mut peer = Peer::new(peer_nic, &mut sockets);
    let mut receive = [[0; 512]; 2];
    let mut transmit = [[0; 512]; 2];
    let mut arenas = receive.iter_mut().zip(transmit.iter_mut());
    let [first, second] = core::array::from_fn(|_| {
        let (rx, tx) = arenas.next().unwrap();
        peer.sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut rx[..]),
            tcp::SocketBuffer::new(&mut tx[..]),
        ))
    });

    let listener = provider.open(false).unwrap();
    provider.bind(listener, local(4000)).unwrap();
    provider.set_opt(listener, 1, 9, 1).unwrap();
    provider.listen(listener).unwrap();
    assert_eq!(provider.listen(listener), Ok(()));
    assert_eq!(provider.ready(listener), 0);
    peer.connect(first, 5001, 4000);
    peer.exchange(&mut provider);
    assert_eq!(provider.ready(listener), POLLIN);

    let full: [usize; STREAMS - 1] = core::array::from_fn(|_| provider.open(false).unwrap());
    assert_eq!(provider.accept(listener), Err(NO_BUFFER));
    assert_eq!(provider.ready(listener), POLLIN);
    for slot in full {
        provider.close(slot);
    }
    let (child, address) = provider.accept(listener).unwrap();
    assert_ne!(child, listener);
    assert_eq!(address, remote(5001));
    assert_eq!(provider.address(child, false), Ok(local(4000)));
    assert_eq!(provider.address(child, true), Ok(remote(5001)));
    assert_eq!(provider.address(listener, true), Err(NOT_CONNECTED));
    assert_eq!(provider.get_opt(listener, 1, 30), Ok(1));
    assert_eq!(provider.get_opt(child, 1, 30), Ok(0));
    assert_eq!(provider.get_opt(child, 1, 9), Ok(1));
    assert_eq!(provider.ready(listener), 0);

    peer.connect(second, 5002, 4000);
    peer.exchange(&mut provider);
    assert_eq!(provider.ready(listener), POLLIN);
    let (other, address) = provider.accept(listener).unwrap();
    assert_ne!(other, child);
    assert_eq!(address, remote(5002));
    assert_eq!(provider.ready(listener), 0);

    let input = b"one client";
    assert_eq!(
        peer.sockets.get_mut::<tcp::Socket>(first).send_slice(input),
        Ok(input.len())
    );
    peer.exchange(&mut provider);
    assert_eq!(provider.queued(child), Ok(input.len()));
    assert_ne!(provider.ready(child) & POLLIN, 0);
    assert_eq!(provider.ready(other) & POLLIN, 0);
    let mut peek = [0; 3];
    assert_eq!(
        provider.receive(child, &mut peek, true),
        Ok((3, remote(5001)))
    );
    assert_eq!(&peek, b"one");
    assert_eq!(provider.queued(child), Ok(input.len()));
    let mut output = [0; 32];
    assert_eq!(
        provider.receive(child, &mut output, false),
        Ok((input.len(), remote(5001)))
    );
    assert_eq!(&output[..input.len()], input);
    assert_eq!(provider.read(child, &mut output, false), Err(AGAIN));

    let reply = b"one reply";
    assert_eq!(
        provider.write(child, reply, 10, Default::default(), false),
        Ok(reply.len())
    );
    peer.exchange(&mut provider);
    let first_peer = peer.sockets.get_mut::<tcp::Socket>(first);
    assert_eq!(first_peer.recv_slice(&mut output), Ok(reply.len()));
    assert_eq!(&output[..reply.len()], reply);

    assert_eq!(provider.shutdown(child, 1), Ok(()));
    assert_eq!(
        provider.write(child, b"late", 10, Default::default(), false),
        Err(32)
    );
    peer.exchange(&mut provider);
    assert_eq!(
        peer.sockets.get::<tcp::Socket>(first).state(),
        tcp::State::CloseWait
    );
    peer.sockets.get_mut::<tcp::Socket>(first).close();
    peer.exchange(&mut provider);
    assert_eq!(
        provider.receive(child, &mut output, false),
        Ok((0, remote(5001)))
    );
    provider.close(child);
    assert_eq!(provider.ready(child), POLLERR);
    peer.ticks += 11_000_000_000;
    peer.exchange(&mut provider);
    assert_eq!(provider.open(false), Ok(child));
    assert_eq!(provider.address(child, false), Ok(Address::default()));
    assert_eq!(provider.address(child, true), Err(NOT_CONNECTED));
    assert_eq!(provider.get_opt(child, 1, 9), Ok(0));
}

#[test]
fn datagrams_preserve_packet_boundaries_peer_addresses_and_readiness() {
    let (nic, peer_nic) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = network(nic, &mut storage);
    let mut sockets = [SocketStorage::EMPTY];
    let mut peer = Peer::new(peer_nic, &mut sockets);
    let mut packets = [[udp::PacketMetadata::EMPTY; 8]; 2];
    let mut buffers = [[0; 512]; 2];
    let [rxp, txp] = &mut packets;
    let [rx, tx] = &mut buffers;
    let peer_handle = peer.sockets.add(udp::Socket::new(
        udp::PacketBuffer::new(&mut rxp[..], &mut rx[..]),
        udp::PacketBuffer::new(&mut txp[..], &mut tx[..]),
    ));
    peer.sockets
        .get_mut::<udp::Socket>(peer_handle)
        .bind(remote(5100).listen())
        .unwrap();
    let socket = provider.open(true).unwrap();
    provider.bind(socket, local(4100)).unwrap();
    assert_eq!(provider.ready(socket), POLLOUT);
    assert_eq!(provider.send(socket, b"missing destination", None), Err(89));
    assert_eq!(
        provider.send(
            socket,
            b"off-link",
            Some(Address {
                ip: [198, 51, 100, 1],
                port: 5100
            })
        ),
        Err(101)
    );

    let destination = (local(4100).ip(), 4100);
    let peer_socket = peer.sockets.get_mut::<udp::Socket>(peer_handle);
    peer_socket.send_slice(b"", destination).unwrap();
    peer_socket
        .send_slice(b"first datagram", destination)
        .unwrap();
    peer_socket
        .send_slice(b"second datagram", destination)
        .unwrap();
    assert_eq!(provider.ready(socket) & POLLIN, 0);
    peer.exchange(&mut provider);
    assert_eq!(provider.ready(socket), POLLIN | POLLOUT);
    let mut buf = [0; 32];
    assert_eq!(provider.queued(socket), Ok(0));
    assert_eq!(provider.queued(socket), Ok(0));
    assert_eq!(
        provider.receive(socket, &mut buf, true),
        Ok((0, remote(5100)))
    );
    assert_eq!(
        provider.receive(socket, &mut buf, false),
        Ok((0, remote(5100)))
    );
    assert_eq!(provider.queued(socket), Ok(b"first datagram".len()));
    assert_eq!(
        provider.receive(socket, &mut buf[..3], true),
        Ok((3, remote(5100)))
    );
    assert_eq!(&buf[..3], b"fir");
    assert_eq!(
        provider.receive(socket, &mut buf[..5], false),
        Ok((5, remote(5100)))
    );
    assert_eq!(&buf[..5], b"first");
    assert_eq!(provider.ready(socket) & POLLIN, POLLIN);
    let next = b"second datagram";
    assert_eq!(
        provider.receive(socket, &mut buf, false),
        Ok((next.len(), remote(5100)))
    );
    assert_eq!(&buf[..next.len()], next);
    assert_eq!(provider.receive(socket, &mut buf, false), Err(AGAIN));
    assert_eq!(provider.queued(socket), Ok(0));
    assert_eq!(provider.ready(socket), POLLOUT);

    let reply = b"datagram reply";
    assert_eq!(
        provider.send(socket, reply, Some(remote(5100))),
        Ok(reply.len())
    );
    peer.exchange(&mut provider);
    let (data, info) = peer
        .sockets
        .get_mut::<udp::Socket>(peer_handle)
        .recv()
        .unwrap();
    assert_eq!(data, reply);
    assert_eq!(Address::from(info.endpoint), local(4100));

    provider.close(socket);
    assert_eq!(provider.ready(socket), POLLERR);
    assert_eq!(provider.open(true), Ok(socket));
    assert_eq!(provider.address(socket, false), Ok(Address::default()));
    assert_eq!(provider.ready(socket), POLLOUT);
}

#[cfg(keruba_net_client)]
#[path = "tests/client.rs"]
mod client;
#[cfg(keruba_net_client)]
#[path = "tests/datagram.rs"]
mod datagram;

#[test]
fn ethernet_frame_counters_are_local_to_each_link() {
    let (nic, peer) = Nic::pair();
    let mut first = Link::new(Driver::Virtio(nic));
    let mut second = Link::new(Driver::Virtio(peer));
    let t = Instant::ZERO;
    assert_eq!(first.stats(), Some(LinkStats::default()));
    assert!(first.receive(t).is_none());

    assert!(first.transmit(t).is_some());
    assert_eq!(first.stats(), Some(LinkStats::default()));
    first
        .transmit(t)
        .unwrap()
        .consume(60, |frame| frame.fill(0x4a));
    let (rx, tx) = second.receive(t).unwrap();
    rx.consume(|frame| assert_eq!(frame, &[0x4a; 60]));
    tx.consume(128, |frame| frame.fill(0xa4));
    let (rx, _) = first.receive(t).unwrap();
    rx.consume(|frame| assert_eq!(frame, &[0xa4; 128]));

    assert_eq!(
        first.stats(),
        Some(LinkStats {
            rx_packets: 1,
            rx_bytes: 128,
            tx_packets: 1,
            tx_bytes: 60,
            tx_errors: 0,
        })
    );
    assert_eq!(
        second.stats(),
        Some(LinkStats {
            rx_packets: 1,
            rx_bytes: 60,
            tx_packets: 1,
            tx_bytes: 128,
            tx_errors: 0,
        })
    );
}

#[cfg(feature = "xavier-ethernet")]
#[test]
fn physical_device_uses_its_mac_and_preserves_receive_while_tx_is_busy() {
    #[derive(Default)]
    struct State {
        busy: bool,
        reject_transmit: bool,
        received: usize,
        sent: Vec<u8>,
        stopped: bool,
    }

    struct EthernetFixture(Rc<RefCell<State>>);
    const MAC: [u8; 6] = [0x02, 0x98, 0x4a, 0xec, 0xb7, 0x31];
    impl Ethernet for EthernetFixture {
        fn mac(&self) -> [u8; 6] {
            MAC
        }
        fn receive(&mut self, frame: &mut [u8; 1536]) -> Option<usize> {
            self.0.borrow_mut().received += 1;
            frame[..14].fill(0x14);
            Some(14)
        }
        fn can_transmit(&mut self) -> bool {
            !self.0.borrow().busy
        }
        fn transmit(&mut self, frame: &[u8]) -> bool {
            let mut state = self.0.borrow_mut();
            if state.reject_transmit {
                return false;
            }
            state.sent.extend_from_slice(frame);
            true
        }
        fn stop(&mut self) {
            self.0.borrow_mut().stopped = true;
        }
    }

    let state = Rc::new(RefCell::new(State {
        busy: true,
        ..State::default()
    }));
    let driver = Box::leak(Box::new(EthernetFixture(state.clone())));
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut net = Network::new(Devices::xavier(driver), &mut storage);
    assert_eq!(net.mac(), Ok(MAC));
    assert_eq!(net.iface.hardware_addr(), EthernetAddress(MAC).into());
    assert_eq!(net.seed(), Ok(None));
    let mut bytes = [0xa5; 4];
    assert_eq!(net.entropy(&mut bytes), Err(19));
    assert_eq!(bytes, [0xa5; 4]);

    let t = Instant::ZERO;
    let nic = &mut net.devices.link;
    assert!(nic.receive(t).is_none());
    assert!(nic.transmit(t).is_none());
    assert_eq!(state.borrow().received, 0);
    state.borrow_mut().busy = false;
    let (rx, tx) = nic.receive(t).unwrap();
    rx.consume(|frame| assert_eq!(frame, &[0x14; 14]));
    tx.consume(64, |frame| frame.fill(0x64));
    assert_eq!(state.borrow().received, 1);
    assert_eq!(state.borrow().sent, &[0x64; 64]);
    state.borrow_mut().reject_transmit = true;
    nic.transmit(t).unwrap().consume(128, |_| ());
    assert_eq!(state.borrow().sent, &[0x64; 64]);
    assert_eq!(
        net.link_stats(),
        Some(LinkStats {
            rx_packets: 1,
            rx_bytes: 14,
            tx_packets: 1,
            tx_bytes: 64,
            tx_errors: 1,
        })
    );

    net.stop();
    assert!(state.borrow().stopped);
    assert!(net.devices.link.receive(t).is_none());
}

#[cfg(feature = "xavier-ethernet")]
#[test]
fn missing_physical_device_leaves_network_down_without_requiring_entropy() {
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut net = Network::new(Devices::offline(), &mut storage);
    assert_eq!(net.mac(), Err(19));
    assert_eq!(net.link_stats(), None);
    assert_eq!(net.configure(LOCAL_IP, MASK, true), Err(19));
    assert!(!net.up());
    assert_eq!(net.seed(), Ok(None));
    net.stop();
}
#[cfg(feature = "xavier-ethernet")]
#[path = "tests/dhcp.rs"]
mod dhcp;

#[cfg(feature = "xavier-ethernet")]
#[test]
fn physical_entropy_is_independent_of_link_and_never_uses_the_clock_for_userspace() {
    struct Source(u8);
    impl RandomSource for Source {
        fn fill(&mut self, bytes: &mut [u8]) -> Result<()> {
            if self.0 == 0 {
                return Err(5);
            }
            bytes.fill(self.0);
            self.0 -= 1;
            Ok(())
        }
        fn stop(&mut self) {
            self.0 = 0;
        }
    }

    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut net = Network::new(
        Devices::offline().with_random_source(Source(3)),
        &mut storage,
    );
    assert!(!net.up());
    // The first fill belongs to the IP stack.
    assert_eq!(net.seed(), Ok(Some([2; 16])));
    let mut bytes = [0; 17];
    assert_eq!(net.entropy(&mut bytes), Ok(()));
    assert_eq!(bytes, [1; 17]);
    assert_eq!(net.seed(), Err(5));
    net.stop();
    assert_eq!(net.entropy(&mut bytes), Err(5));

    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut net = Network::new(
        Devices::offline().with_random_source(Source(0)),
        &mut storage,
    );
    assert_eq!(net.seed(), Ok(None));
    assert_eq!(net.entropy(&mut bytes), Err(19));
    assert_eq!(net.entropy(&mut []), Ok(()));
}

#[cfg(not(feature = "disk"))]
mod receive_timeout;
