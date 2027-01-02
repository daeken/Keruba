use super::*;
#[cfg(feature = "xavier-ethernet")]
use smoltcp::wire::{EthernetFrame, EthernetProtocol, IpProtocol, Ipv4Packet, TcpPacket};

const QEMU_IP: [u8; 4] = [10, 0, 2, 15];
#[cfg(feature = "bootstrap")]
const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];
const SERVER_IP: [u8; 4] = [203, 0, 113, 80];

#[cfg(feature = "xavier-ethernet")]
impl Ethernet for Nic {
    fn mac(&self) -> [u8; 6] {
        [0x02, 0, 0, 0, 0, 1]
    }

    fn receive(&mut self, frame: &mut [u8; 1536]) -> Option<usize> {
        Nic::receive(self, frame)
    }

    fn can_transmit(&mut self) -> bool {
        true
    }

    fn transmit(&mut self, frame: &[u8]) -> bool {
        Nic::transmit(self, frame);
        true
    }

    fn stop(&mut self) {
        Nic::stop(self)
    }
}

#[test]
fn nonblocking_stream_transfers_data_then_reports_fin() {
    let (nic, peer_nic) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    #[cfg(feature = "bootstrap")]
    let (local_ip, server_ip) = (QEMU_IP, SERVER_IP);
    #[cfg(feature = "xavier-ethernet")]
    let (local_ip, server_ip) = (LOCAL_IP, PEER_IP);
    #[cfg(feature = "bootstrap")]
    let devices = (nic, Rng::default());
    #[cfg(feature = "xavier-ethernet")]
    let devices = Devices::xavier(Box::leak(Box::new(nic)));
    let mut provider = Network::new(devices, &mut storage);
    provider.configure(local_ip, MASK, true).unwrap();

    let mut sockets = [SocketStorage::EMPTY];
    let (mut rx, mut tx) = (vec![0; BUFFER], vec![0; TCP_RECEIVE_BUFFER]);
    let mut peer = Peer::new(peer_nic, &mut sockets);
    let server_addr = Address {
        ip: server_ip,
        port: 443,
    };
    #[cfg(feature = "bootstrap")]
    peer.iface.update_ip_addrs(|ips| {
        ips.clear();
        for (ip, prefix) in [(GATEWAY_IP, 24), (SERVER_IP, 32)] {
            ips.push(IpCidr::new(Address { ip, port: 0 }.ip(), prefix))
                .unwrap();
        }
    });
    let mut server = tcp::Socket::new(
        tcp::SocketBuffer::new(&mut rx[..]),
        tcp::SocketBuffer::new(&mut tx[..]),
    );
    server.listen(server_addr.listen()).unwrap();
    let handle = peer.sockets.add(server);

    let fd = provider.open(false).unwrap();
    provider.set_opt(fd, 6, 1, 1).unwrap();
    provider.set_opt(fd, 1, 9, 1).unwrap();
    assert_eq!(provider.set_opt(fd, 6, 4, 0), Err(INVALID));
    provider.set_opt(fd, 6, 4, 60).unwrap();
    assert_eq!(
        provider.connect(fd, server_addr, true, peer.ticks),
        Err(115)
    );
    let assigned = provider.address(fd, false).unwrap();
    assert_eq!(assigned.ip, local_ip);
    assert!(assigned.port >= 49152);
    assert_eq!(provider.address(fd, true), Err(NOT_CONNECTED));
    assert_eq!(provider.ready(fd), 0);
    assert_eq!(provider.send(fd, b"pending", None), Err(AGAIN));
    assert_eq!(
        provider.connect(fd, server_addr, true, peer.ticks),
        Err(114)
    );

    peer.exchange(&mut provider);
    assert_eq!(provider.ready(fd), POLLOUT);
    assert_eq!(provider.get_opt(fd, 1, 4), Ok(0));
    assert_eq!(provider.get_opt(fd, 6, 1), Ok(1));
    assert_eq!(provider.get_opt(fd, 1, 9), Ok(1));
    assert_eq!(provider.get_opt(fd, 6, 4), Ok(60));
    assert_eq!(provider.address(fd, true), Ok(server_addr));
    let server = peer.sockets.get_mut::<tcp::Socket>(handle);
    assert_eq!(server.state(), tcp::State::Established);
    assert_eq!(server.remote_endpoint().map(Address::from), Some(assigned));

    let request = b"GET / HTTP/1.1\r\n\r\n";
    assert_eq!(provider.send(fd, request, None), Ok(request.len()));
    peer.exchange(&mut provider);
    let mut incoming = [0; 32];
    let server = peer.sockets.get_mut::<tcp::Socket>(handle);
    assert_eq!(server.recv_slice(&mut incoming), Ok(request.len()));
    assert_eq!(&incoming[..request.len()], request);

    // Exercise window updates and receive-ring wrap with multiple socket-buffer
    // loads and userspace transfers smaller than the receive buffer.
    let expected: Vec<u8> = (0..TCP_RECEIVE_BUFFER * 3 + 19)
        .map(|i| (i % 239) as u8)
        .collect();
    let mut sent = 0;
    let mut received = Vec::new();
    let mut buf = [0; 3867];
    for _ in 0..512 {
        let server = peer.sockets.get_mut::<tcp::Socket>(handle);
        if sent < expected.len() {
            sent += server.send_slice(&expected[sent..]).unwrap();
            if sent == expected.len() {
                server.close();
            }
        }
        peer.exchange(&mut provider);
        loop {
            match provider.read(fd, &mut buf, false) {
                Ok(0) | Err(AGAIN) => break,
                Ok(n) => received.extend_from_slice(&buf[..n]),
                result => panic!("unexpected receive: {result:?}"),
            }
        }
        if received.len() == expected.len() {
            break;
        }
    }
    assert_eq!(received, expected);
    peer.exchange(&mut provider);
    assert_eq!(provider.read(fd, &mut buf, false), Ok(0));
    assert_eq!(provider.ready(fd), POLLIN | POLLOUT | 0x2000);
    assert_eq!(provider.shutdown(fd, 1), Ok(()));
    assert_eq!(provider.send(fd, b"late", None), Err(32));
    peer.exchange(&mut provider);
    provider.close(fd);
    peer.ticks += 11_000_000_000;
    peer.exchange(&mut provider);
    assert_eq!(provider.open(false), Ok(fd));
}

#[cfg(feature = "xavier-ethernet")]
fn tcp_segment(frame: &[u8]) -> TcpPacket<&[u8]> {
    let ethernet = EthernetFrame::new_checked(frame).unwrap();
    assert_eq!(ethernet.ethertype(), EthernetProtocol::Ipv4);
    let ip = Ipv4Packet::new_checked(ethernet.payload()).unwrap();
    assert_eq!(ip.next_header(), IpProtocol::Tcp);
    TcpPacket::new_checked(ip.payload()).unwrap()
}

#[cfg(feature = "xavier-ethernet")]
#[test]
fn reopening_zero_window_recovers_unacknowledged_upload_data() {
    let (nic, peer_nic) = Nic::pair();
    let to_peer = peer_nic.incoming.clone();
    let to_client = nic.incoming.clone();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = network(nic, &mut storage);

    let mut sockets = [SocketStorage::EMPTY];
    let mut receive = [0; BUFFER];
    let mut transmit = [0; 256];
    let mut peer = Peer::new(peer_nic, &mut sockets);
    let mut server = tcp::Socket::new(
        tcp::SocketBuffer::new(&mut receive[..]),
        tcp::SocketBuffer::new(&mut transmit[..]),
    );
    server.set_ack_delay(None);
    let remote = remote(4000);
    server.listen(remote.listen()).unwrap();
    let handle = peer.sockets.add(server);
    let fd = provider.open(false).unwrap();
    provider.set_opt(fd, 6, 1, 1).unwrap();
    assert_eq!(provider.connect(fd, remote, true, peer.ticks), Err(115));
    peer.exchange(&mut provider);
    assert_eq!(provider.address(fd, true), Ok(remote));
    assert!(to_client.borrow().is_empty() && to_peer.borrow().is_empty());

    // Fit the entire flight below the fixture NIC's advertised burst window.
    let expected: Vec<_> = (0..10 * 1024).map(|i| (i % 239) as u8).collect();
    assert_eq!(provider.send(fd, &expected, None), Ok(expected.len()));
    for _ in 0..8 {
        provider.poll(peer.ticks);
    }
    let (acked, next_seq) = {
        let mut frames = to_peer.borrow_mut();
        let sent: usize = frames
            .iter()
            .map(|frame| tcp_segment(frame).payload().len())
            .sum();
        assert_eq!(sent, expected.len(), "the whole upload must be in flight");
        let first = tcp_segment(frames.front().unwrap());
        let acked = first.payload().len();
        assert!(acked > 0 && acked < sent);
        let next_seq = first.seq_number() + acked;

        // Lose the rest of the data in flight. No further writes can
        // trigger a send after the existing window reopens.
        frames.truncate(1);
        (acked, next_seq)
    };

    peer.poll(TICK_NS);
    assert_eq!(peer.sockets.get::<tcp::Socket>(handle).recv_queue(), acked);
    let reopen = {
        let mut frames = to_client.borrow_mut();
        assert_eq!(frames.len(), 1);
        frames.pop_front().unwrap()
    };
    let ack = tcp_segment(&reopen);
    assert!(ack.ack() && ack.payload().is_empty());
    assert_eq!(ack.ack_number(), next_seq);
    assert!(ack.window_len() > 0);

    // Advertise zero on the partial ACK, then send the original window as
    // an update with the same ACK number before a persist probe can fire.
    let mut zero = reopen.clone();
    let mut ethernet = EthernetFrame::new_checked(&mut zero[..]).unwrap();
    let mut ip = Ipv4Packet::new_checked(ethernet.payload_mut()).unwrap();
    let (src, dst) = (ip.src_addr().into(), ip.dst_addr().into());
    let mut ack = TcpPacket::new_checked(ip.payload_mut()).unwrap();
    ack.set_window_len(0);
    ack.fill_checksum(&src, &dst);
    to_client.borrow_mut().push_back(zero);
    provider.poll(peer.ticks);
    assert_eq!(provider.tcp(fd).send_queue(), expected.len() - acked);

    peer.ticks += 15_000_000;
    to_client.borrow_mut().push_back(reopen);
    provider.poll(peer.ticks);
    assert_eq!(provider.tcp(fd).send_queue(), expected.len() - acked);
    for _ in 0..32 {
        peer.exchange(&mut provider);
        if provider.tcp(fd).send_queue() == 0 {
            break;
        }
    }

    let server = peer.sockets.get_mut::<tcp::Socket>(handle);
    let mut actual = vec![0; expected.len()];
    assert_eq!(
        server.recv_slice(&mut actual),
        Ok(expected.len()),
        "the reopened window must allow retransmission ({} bytes still unacknowledged)",
        provider.tcp(fd).send_queue()
    );
    assert_eq!(actual, expected);
    assert_eq!(provider.tcp(fd).send_queue(), 0);
}

#[test]
fn blocking_connect_retries_until_completed_and_reports_refused() {
    let (nic, peer_nic) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = network(nic, &mut storage);
    let mut sockets = [SocketStorage::EMPTY];
    let mut rx = [0; 256];
    let mut tx = [0; 256];
    let mut peer = Peer::new(peer_nic, &mut sockets);
    let mut server = tcp::Socket::new(
        tcp::SocketBuffer::new(&mut rx[..]),
        tcp::SocketBuffer::new(&mut tx[..]),
    );

    let refused = provider.open(false).unwrap();
    let addr = remote(4000);
    assert_eq!(
        provider.connect(refused, addr, false, peer.ticks),
        Err(AGAIN)
    );
    let failed_wait = provider.connect_wait(refused);
    assert_eq!(provider.resume_connect(refused, failed_wait), Err(AGAIN));
    peer.exchange(&mut provider);
    assert_eq!(provider.resume_connect(refused, failed_wait), Err(111));
    assert_eq!(provider.address(refused, false), Ok(Address::default()));
    assert_eq!(provider.get_opt(refused, 1, 4), Ok(0));

    server.listen(addr.listen()).unwrap();
    peer.sockets.add(server);
    provider.bind(refused, local(4001)).unwrap();
    assert_eq!(
        provider.connect(refused, addr, false, peer.ticks),
        Err(AGAIN)
    );
    let wait = provider.connect_wait(refused);
    assert_eq!(provider.resume_connect(refused, failed_wait), Err(103));
    assert_eq!(provider.resume_connect(refused, wait), Err(AGAIN));
    peer.exchange(&mut provider);
    assert_eq!(provider.resume_connect(refused, wait), Ok(()));
    assert_eq!(provider.resume_connect(refused, wait), Ok(()));
    assert_eq!(provider.address(refused, false), Ok(local(4001)));
    assert_eq!(provider.address(refused, true), Ok(addr));
    assert_eq!(provider.connect(refused, addr, false, peer.ticks), Err(106));
}

#[test]
fn nonblocking_failure_latches_one_so_error() {
    let (nic, peer_nic) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = network(nic, &mut storage);
    let mut peer = Peer::new(peer_nic, &mut []);
    let socket = provider.open(false).unwrap();
    let addr = remote(4000);

    assert_eq!(provider.connect(socket, addr, true, peer.ticks), Err(115));
    peer.exchange(&mut provider);
    assert_eq!(
        provider.ready(socket) & (POLLOUT | POLLERR | POLLHUP),
        POLLOUT | POLLERR | POLLHUP
    );
    assert_eq!(provider.get_opt(socket, 1, 4), Ok(111));
    provider.clear_socket_error(socket);
    assert_eq!(provider.get_opt(socket, 1, 4), Ok(0));
    assert_eq!(provider.ready(socket) & POLLERR, 0);
    assert_eq!(provider.address(socket, true), Err(NOT_CONNECTED));
    provider.close(socket);
    assert_eq!(provider.open(false), Ok(socket));
    assert_eq!(provider.get_opt(socket, 1, 4), Ok(0));
}

#[test]
fn no_route_and_silent_neighbor_report_distinct_errors() {
    let (nic, _) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = Network::new((nic, Rng::default()), &mut storage);
    let fd = provider.open(false).unwrap();
    let start = memory::nanos();
    assert_eq!(provider.connect(fd, remote(4000), false, start), Err(101));

    provider.configure(LOCAL_IP, MASK, true).unwrap();
    let off_link = Address {
        ip: SERVER_IP,
        port: 443,
    };
    assert_eq!(provider.connect(fd, off_link, true, start), Err(101));
    assert_eq!(provider.address(fd, false), Ok(Address::default()));
    assert_eq!(provider.connect(fd, remote(4000), false, start), Err(AGAIN));
    provider.poll(start);
    provider.poll(start + 127_000_000_000);
    assert_eq!(provider.get_opt(fd, 1, 4), Ok(110));
    assert_eq!(provider.connect(fd, remote(4000), false, start), Err(110));
    assert_eq!(provider.get_opt(fd, 1, 4), Ok(0));
}

#[test]
fn blocking_retry_cannot_start_a_new_connection_after_slot_reuse() {
    let (nic, _) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = network(nic, &mut storage);
    let fd = provider.open(false).unwrap();
    let start = memory::nanos();
    let addr = remote(4000);
    assert_eq!(provider.connect(fd, addr, false, start), Err(AGAIN));
    let wait = provider.connect_wait(fd);
    provider.close(fd);
    provider.poll(start);

    assert_eq!(provider.open(false), Ok(fd));
    assert_eq!(provider.resume_connect(fd, wait), Err(103));
    assert_eq!(provider.address(fd, false), Ok(Address::default()));
    assert_eq!(provider.connect(fd, addr, false, start), Err(AGAIN));

    let other = provider.open(false).unwrap();
    assert_eq!(provider.resume_connect(other, wait), Err(9));
    assert_eq!(provider.address(other, false), Ok(Address::default()));
}

#[cfg(feature = "xavier-ethernet")]
#[test]
fn xavier_ip_configuration_preserves_an_externally_supplied_gateway() {
    let (nic, _) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = Network::new((nic, Rng::default()), &mut storage);
    provider.configure(QEMU_IP, MASK, true).unwrap();
    assert!(provider.iface.routes().get_default_ipv4_route().is_none());

    let gateway = [10, 0, 2, 1];
    provider
        .iface
        .routes_mut()
        .add_default_ipv4_route(gateway.into())
        .unwrap();
    for up in [true, false, true] {
        provider.configure(QEMU_IP, MASK, up).unwrap();
        let route = provider.iface.routes().get_default_ipv4_route().unwrap();
        assert_eq!(
            route.via_router,
            Address {
                ip: gateway,
                port: 0
            }
            .ip()
        );
    }

    let fd = provider.open(false).unwrap();
    let off_link = Address {
        ip: SERVER_IP,
        port: 443,
    };
    assert_eq!(
        provider.connect(fd, off_link, true, memory::nanos()),
        Err(115)
    );
}
