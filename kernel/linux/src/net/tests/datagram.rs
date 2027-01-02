use super::*;

#[test]
fn connected_datagram_defaults_to_its_peer_and_filters_replies() {
    let (nic, peer_nic) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = network(nic, &mut storage);
    let mut sockets = [const { SocketStorage::EMPTY }; 2];
    let mut peer = Peer::new(peer_nic, &mut sockets);
    let dns = remote(53);
    let alternate = remote(5300);
    let mut packets = [[[udp::PacketMetadata::EMPTY; 8]; 2]; 2];
    let mut buffers = [[[0; 512]; 2]; 2];
    let mut arenas = packets.iter_mut().zip(buffers.iter_mut());
    let [dns_handle, alternate_handle] = [dns, alternate].map(|address| {
        let ([rxp, txp], [rx, tx]) = arenas.next().unwrap();
        let mut socket = udp::Socket::new(
            udp::PacketBuffer::new(&mut rxp[..], &mut rx[..]),
            udp::PacketBuffer::new(&mut txp[..], &mut tx[..]),
        );
        socket.bind(address.listen()).unwrap();
        peer.sockets.add(socket)
    });

    let socket = provider.open(true).unwrap();
    assert_eq!(provider.address(socket, false), Ok(Address::default()));
    assert_eq!(provider.address(socket, true), Err(NOT_CONNECTED));
    assert_eq!(provider.connect(socket, dns, false, peer.ticks), Ok(()));
    let assigned = provider.address(socket, false).unwrap();
    assert_eq!(assigned.ip, LOCAL_IP);
    assert!(assigned.port >= 49152);
    assert_eq!(provider.address(socket, true), Ok(dns));

    let request = b"dns request";
    let override_request = b"explicit destination";
    let second_request = b"second dns request";
    assert_eq!(provider.send(socket, request, None), Ok(request.len()));
    assert_eq!(
        provider.send(socket, override_request, Some(alternate)),
        Ok(override_request.len())
    );
    assert_eq!(provider.address(socket, true), Ok(dns));
    let off_link = Address {
        ip: [198, 51, 100, 1],
        port: 53,
    };
    assert_eq!(
        provider.connect(socket, off_link, true, peer.ticks),
        Err(101)
    );
    assert_eq!(provider.address(socket, false), Ok(assigned));
    assert_eq!(provider.address(socket, true), Ok(dns));
    assert_eq!(
        provider.send(socket, second_request, None),
        Ok(second_request.len())
    );
    peer.exchange(&mut provider);
    for (handle, expected) in [
        (dns_handle, request.as_slice()),
        (alternate_handle, override_request.as_slice()),
        (dns_handle, second_request.as_slice()),
    ] {
        assert_peer_received(&mut peer, handle, expected, assigned);
    }

    let destination = (assigned.ip(), assigned.port);
    let mut buf = [0; 32];
    peer.sockets
        .get_mut::<udp::Socket>(alternate_handle)
        .send_slice(b"wrong source", destination)
        .unwrap();
    peer.exchange(&mut provider);
    assert_eq!(provider.ready(socket), POLLOUT);
    assert_eq!(provider.receive(socket, &mut buf, true), Err(AGAIN));
    assert_eq!(provider.queued(socket), Ok(0));
    assert_eq!(provider.receive(socket, &mut buf, false), Err(AGAIN));

    let reply = b"dns response";
    peer.sockets
        .get_mut::<udp::Socket>(dns_handle)
        .send_slice(reply, destination)
        .unwrap();
    peer.exchange(&mut provider);
    peer.sockets
        .get_mut::<udp::Socket>(alternate_handle)
        .send_slice(b"wrong source after reply", destination)
        .unwrap();
    peer.exchange(&mut provider);
    assert_eq!(provider.ready(socket), POLLIN | POLLOUT);
    assert_eq!(provider.queued(socket), Ok(reply.len()));
    assert_eq!(provider.receive(socket, &mut buf[..3], true), Ok((3, dns)));
    assert_eq!(&buf[..3], b"dns");
    assert_eq!(provider.queued(socket), Ok(reply.len()));
    assert_eq!(
        provider.receive(socket, &mut buf, false),
        Ok((reply.len(), dns))
    );
    assert_eq!(&buf[..reply.len()], reply);
    assert_eq!(provider.ready(socket), POLLOUT);
    assert_eq!(provider.queued(socket), Ok(0));
    assert_eq!(provider.receive(socket, &mut buf, false), Err(AGAIN));

    assert_eq!(
        provider.connect(socket, alternate, true, peer.ticks),
        Ok(())
    );
    assert_eq!(provider.address(socket, false), Ok(assigned));
    assert_eq!(provider.address(socket, true), Ok(alternate));
    let next_request = b"request after reconnect";
    assert_eq!(
        provider.send(socket, next_request, None),
        Ok(next_request.len())
    );
    peer.sockets
        .get_mut::<udp::Socket>(dns_handle)
        .send_slice(b"old peer", destination)
        .unwrap();
    peer.exchange(&mut provider);
    assert_peer_received(&mut peer, alternate_handle, next_request, assigned);
    let next_reply = b"new peer response";
    peer.sockets
        .get_mut::<udp::Socket>(alternate_handle)
        .send_slice(next_reply, destination)
        .unwrap();
    peer.exchange(&mut provider);
    assert_eq!(provider.ready(socket), POLLIN | POLLOUT);
    assert_eq!(provider.queued(socket), Ok(next_reply.len()));
    assert_eq!(
        provider.receive(socket, &mut buf, true),
        Ok((next_reply.len(), alternate))
    );
    assert_eq!(&buf[..next_reply.len()], next_reply);

    provider.close(socket);
    assert_eq!(provider.ready(socket), POLLERR);
    assert_eq!(provider.open(true), Ok(socket));
    assert_eq!(provider.address(socket, false), Ok(Address::default()));
    assert_eq!(provider.address(socket, true), Err(NOT_CONNECTED));
    assert_eq!(provider.ready(socket), POLLOUT);
    assert_eq!(provider.queued(socket), Ok(0));
    assert_eq!(provider.send(socket, request, None), Err(89));
}

fn assert_peer_received(
    peer: &mut Peer<'_>,
    handle: SocketHandle,
    expected: &[u8],
    source: Address,
) {
    let (data, metadata) = peer.sockets.get_mut::<udp::Socket>(handle).recv().unwrap();
    assert_eq!(data, expected);
    assert_eq!(Address::from(metadata.endpoint), source);
}

#[test]
fn connected_datagram_shutdown_is_separate_from_the_stream_state() {
    let (nic, _) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = network(nic, &mut storage);
    let socket = provider.open(true).unwrap();
    assert_eq!(provider.shutdown(socket, 2), Err(NOT_CONNECTED));
    provider.connect(socket, remote(53), false, 0).unwrap();
    assert_eq!(provider.shutdown(socket, 3), Err(INVALID));
    assert_eq!(provider.shutdown(socket, 1), Ok(()));
    assert_eq!(provider.send(socket, b"query", None), Err(32));
    assert_eq!(provider.ready(socket), POLLOUT);
    assert!(!provider.datagram_read_closed(socket));
    assert_eq!(provider.shutdown(socket, 0), Ok(()));
    assert!(provider.datagram_read_closed(socket));
    assert_eq!(
        provider.ready(socket),
        POLLIN | POLLOUT | POLLRDHUP | POLLHUP
    );
    assert_eq!(provider.receive(socket, &mut [0; 1], false), Err(AGAIN));
    provider.close(socket);
    assert_eq!(provider.open(true), Ok(socket));
    assert!(!provider.datagram_read_closed(socket));
    assert_eq!(provider.send(socket, b"query", None), Err(89));
}

#[test]
fn datagram_errors_track_the_sender_and_clear_on_close() {
    let (nic, peer_nic) = Nic::pair();
    let mut buffers = local_buffers();
    let mut storage = Box::new(Storage::empty(&mut buffers));
    let mut provider = network(nic, &mut storage);
    // The other half of this memory-only link has no listening sockets.
    // Its stack returns the normal ICMPv4 port-unreachable notification.
    let mut sockets = [SocketStorage::EMPTY];
    let mut peer = Peer::new(peer_nic, &mut sockets);
    let id = provider.open(true).unwrap();
    let idle = provider.open(true).unwrap();
    provider.connect(id, remote(53), true, peer.ticks).unwrap();
    provider
        .connect(idle, remote(53), true, peer.ticks)
        .unwrap();
    for socket in [idle, id] {
        assert_eq!(provider.get_opt(socket, 0, 11), Ok(0));
        assert_eq!(provider.set_opt(socket, 0, 11, 1), Ok(()));
        assert_eq!(provider.get_opt(socket, 0, 11), Ok(1));
    }
    let query = b"lookup";
    provider.send(id, query, None).unwrap();
    peer.exchange(&mut provider);
    assert_eq!(provider.ready(id), POLLOUT | POLLERR);
    assert_eq!(provider.get_opt(id, 1, 4), Ok(111));
    assert_eq!(provider.ready(idle), POLLOUT);
    assert!(provider.datagram_error(idle).is_none());
    provider.clear_socket_error(id);
    assert_eq!(provider.get_opt(id, 1, 4), Ok(0));
    assert_eq!(provider.ready(id), POLLOUT | POLLERR);
    let report = provider.datagram_error(id).unwrap();
    assert_eq!((report.errno, report.kind, report.code), (111, 3, 3));
    assert_eq!(report.offender, remote(0));
    assert_eq!(report.destination, remote(53));
    assert_eq!(&report.payload[..report.size], query);
    provider.pop_datagram_error(id);
    assert_eq!(provider.ready(id), POLLOUT);
    assert!(provider.datagram_error(id).is_none());

    provider.send(id, query, None).unwrap();
    peer.exchange(&mut provider);
    assert_eq!(provider.receive(id, &mut [0; 8], false), Err(111));
    assert_eq!(provider.receive(id, &mut [0; 8], false), Err(AGAIN));
    assert!(provider.datagram_error(id).is_some());
    provider.set_opt(id, 0, 11, 0).unwrap();
    assert!(provider.datagram_error(id).is_none());
    assert_eq!(provider.ready(id), POLLOUT);
    provider.set_opt(id, 0, 11, 1).unwrap();
    provider.send(id, query, None).unwrap();
    peer.exchange(&mut provider);
    assert!(provider.datagram_error(id).is_some());
    provider.close(id);
    assert_eq!(provider.open(true), Ok(id));
    assert_eq!(provider.ready(id), POLLOUT);
    assert_eq!(provider.get_opt(id, 0, 11), Ok(0));
    assert_eq!(provider.get_opt(id, 1, 4), Ok(0));
    assert!(provider.datagram_error(id).is_none());
}
