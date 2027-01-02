use super::*;
use smoltcp::{
    phy::ChecksumCapabilities,
    wire::{
        ArpOperation, ArpPacket, ArpRepr, DhcpMessageType, DhcpOption, DhcpPacket, DhcpRepr,
        EthernetFrame, EthernetProtocol, EthernetRepr, IpProtocol, Ipv4Address, Ipv4Packet,
        Ipv4Repr, UdpPacket, UdpRepr,
    },
};

const SERVER_MAC: EthernetAddress = EthernetAddress([2, 0, 0, 0, 0, 2]);
const CLIENT_MAC: EthernetAddress = EthernetAddress(link::VIRTIO_MAC);
const SERVER: Ipv4Address = Ipv4Address::new(192, 0, 2, 2);
const LEASE: Ipv4Address = Ipv4Address::new(192, 0, 2, 15);
const ROUTER: Ipv4Address = Ipv4Address::new(192, 0, 2, 1);
const NETMASK: Ipv4Address = Ipv4Address::new(255, 255, 255, 0);
const SECOND: u64 = 1_000_000_000;

fn outgoing(peer: &mut Nic) -> (Ipv4Address, DhcpMessageType, u32) {
    let mut data = [0; 1536];
    while let Some(len) = peer.receive(&mut data) {
        let ethernet = EthernetFrame::new_checked(&data[..len]).unwrap();
        if ethernet.ethertype() != EthernetProtocol::Ipv4 {
            continue;
        }
        let ip = Ipv4Packet::new_checked(ethernet.payload()).unwrap();
        let udp = UdpPacket::new_checked(ip.payload()).unwrap();
        assert_eq!((udp.src_port(), udp.dst_port()), (68, 67));
        let packet = DhcpPacket::new_checked(udp.payload()).unwrap();
        let repr = DhcpRepr::parse(&packet).unwrap();
        assert_eq!(repr.client_hardware_address, CLIENT_MAC);
        return (ip.dst_addr(), repr.message_type, repr.transaction_id);
    }
    panic!("the client did not send DHCP");
}

fn response(
    peer: &mut Nic,
    kind: DhcpMessageType,
    transaction_id: u32,
    router: Option<Ipv4Address>,
) {
    let renew = 2u32.to_be_bytes();
    let rebind = 4u32.to_be_bytes();
    // The wire emitter requires explicit options for T1 and T2.
    let timers = [
        DhcpOption {
            kind: 58,
            data: &renew,
        },
        DhcpOption {
            kind: 59,
            data: &rebind,
        },
    ];
    let repr = DhcpRepr {
        message_type: kind,
        transaction_id,
        secs: 0,
        client_hardware_address: CLIENT_MAC,
        client_ip: Ipv4Address::UNSPECIFIED,
        your_ip: LEASE,
        server_ip: SERVER,
        router,
        subnet_mask: Some(NETMASK),
        relay_agent_ip: Ipv4Address::UNSPECIFIED,
        broadcast: true,
        requested_ip: None,
        client_identifier: None,
        server_identifier: Some(SERVER),
        parameter_request_list: None,
        max_size: None,
        lease_duration: Some(6),
        renew_duration: None,
        rebind_duration: None,
        dns_servers: router.map(|ip| [ip, ip].into_iter().collect()),
        additional_options: &timers,
    };
    let udp = UdpRepr {
        src_port: 67,
        dst_port: 68,
    };
    let ip = Ipv4Repr {
        src_addr: SERVER,
        dst_addr: Ipv4Address::BROADCAST,
        next_header: IpProtocol::Udp,
        payload_len: udp.header_len() + repr.buffer_len(),
        hop_limit: 64,
    };
    let ethernet = EthernetRepr {
        src_addr: SERVER_MAC,
        dst_addr: EthernetAddress::BROADCAST,
        ethertype: EthernetProtocol::Ipv4,
    };
    let checksum = ChecksumCapabilities::default();
    let mut data = [0; 1536];
    let len = ethernet.buffer_len() + ip.buffer_len() + ip.payload_len;
    let mut frame = EthernetFrame::new_unchecked(&mut data[..len]);
    ethernet.emit(&mut frame);
    let mut packet = Ipv4Packet::new_unchecked(frame.payload_mut());
    ip.emit(&mut packet, &checksum);
    udp.emit(
        &mut UdpPacket::new_unchecked(packet.payload_mut()),
        &ip.src_addr.into(),
        &ip.dst_addr.into(),
        repr.buffer_len(),
        |payload| repr.emit(&mut DhcpPacket::new_unchecked(payload)).unwrap(),
        &checksum,
    );
    peer.transmit(&data[..len]);
}

fn cache_server(peer: &mut Nic) {
    let ethernet = EthernetRepr {
        src_addr: SERVER_MAC,
        dst_addr: CLIENT_MAC,
        ethertype: EthernetProtocol::Arp,
    };
    let arp = ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Reply,
        source_hardware_addr: SERVER_MAC,
        source_protocol_addr: SERVER,
        target_hardware_addr: CLIENT_MAC,
        target_protocol_addr: LEASE,
    };
    let mut data = [0; 64];
    let len = ethernet.buffer_len() + arp.buffer_len();
    let mut frame = EthernetFrame::new_unchecked(&mut data[..len]);
    ethernet.emit(&mut frame);
    arp.emit(&mut ArpPacket::new_unchecked(frame.payload_mut()));
    peer.transmit(&data[..len]);
}

fn acquire(provider: &mut Network<'_>, peer: &mut Nic, start: u64) -> u64 {
    provider.start_dhcp().unwrap();
    assert_eq!(
        (provider.ip(), provider.mask(), provider.up()),
        ([0; 4], [0; 4], true)
    );
    provider.poll(start);
    let (dst, kind, xid) = outgoing(peer);
    assert_eq!(
        (dst, kind),
        (Ipv4Address::BROADCAST, DhcpMessageType::Discover)
    );

    response(peer, DhcpMessageType::Offer, xid, Some(ROUTER));
    provider.poll(start + TICK_NS);
    let (_, kind, request_xid) = outgoing(peer);
    assert_eq!(kind, DhcpMessageType::Request);
    assert_eq!(provider.ip(), [0; 4]);

    response(peer, DhcpMessageType::Ack, request_xid, Some(ROUTER));
    let acquired = start + 2 * TICK_NS;
    provider.poll(acquired);
    assert_eq!(
        (provider.ip(), provider.mask(), provider.up()),
        (LEASE.octets(), MASK, true)
    );
    assert_eq!(route(provider), Some(ROUTER.into()));
    assert_eq!(
        provider.ipv4_config(),
        Some(Ipv4Config {
            address: LEASE.octets(),
            prefix: 24,
            gateway: Some(ROUTER.octets()),
            dns: [ROUTER.octets(), [0; 4], [0; 4]],
            dhcp: true,
        })
    );
    acquired
}

fn route(provider: &Network<'_>) -> Option<IpAddress> {
    provider
        .iface
        .routes()
        .get_default_ipv4_route()
        .map(|route| route.via_router)
}

#[test]
fn acquires_renews_and_expires_a_physical_lease() {
    let (nic, mut server) = Nic::pair();
    let mut buffers = local_buffers();
    let mut arena = Box::new(Storage::empty(&mut buffers));
    let mut provider = Network::new((nic, Rng::default()), &mut arena);
    let start = memory::nanos();
    provider.poll(start);
    assert!(server.incoming.borrow().is_empty());

    let acquired = acquire(&mut provider, &mut server, start);
    let owner = provider.dhcp;
    provider.start_dhcp().unwrap();
    assert_eq!(provider.dhcp, owner);
    assert_eq!(route(&provider), Some(ROUTER.into()));
    cache_server(&mut server);
    provider.poll(acquired + TICK_NS);

    let renewal = acquired + 2 * SECOND + TICK_NS;
    provider.poll(renewal);
    let (dst, kind, xid) = outgoing(&mut server);
    assert_eq!((dst, kind), (SERVER, DhcpMessageType::Request));
    response(&mut server, DhcpMessageType::Ack, xid, Some(SERVER));
    provider.poll(renewal + TICK_NS);
    assert_eq!(route(&provider), Some(SERVER.into()));
    assert_eq!(
        provider.ipv4_config().unwrap().dns,
        [SERVER.octets(), [0; 4], [0; 4]]
    );
    assert_eq!(provider.ip(), LEASE.octets());
    provider.poll(acquired + 6 * SECOND + TICK_NS);
    assert_eq!(
        provider.ip(),
        LEASE.octets(),
        "the initial deadline was renewed"
    );

    provider.poll(renewal + 6 * SECOND + 2 * TICK_NS);
    assert_eq!(
        (provider.ip(), provider.mask(), provider.up()),
        ([0; 4], [0; 4], true)
    );
    assert_eq!(route(&provider), None);
    assert_eq!(provider.ipv4_config(), None);
    assert_eq!(provider.dns, [[0; 4]; 3]);
    assert_eq!(provider.dhcp, owner);
}

#[test]
fn valid_static_configuration_takes_over_and_stops_discovery() {
    let (nic, mut server) = Nic::pair();
    let mut buffers = local_buffers();
    let mut arena = Box::new(Storage::empty(&mut buffers));
    let mut provider = Network::new((nic, Rng::default()), &mut arena);
    let acquired = acquire(&mut provider, &mut server, memory::nanos());
    assert_eq!(
        provider.configure(LOCAL_IP, [255, 0, 255, 0], true),
        Err(INVALID)
    );
    assert!(provider.dhcp.is_some());
    assert_eq!(route(&provider), Some(ROUTER.into()));
    provider.configure(LEASE.octets(), MASK, true).unwrap();
    assert!(provider.dhcp.is_some());

    let static_ip = [192, 0, 2, 22];
    provider.configure(static_ip, MASK, true).unwrap();
    assert_eq!(provider.dhcp, None);
    assert_eq!(route(&provider), None);
    assert_eq!((provider.ip(), provider.mask()), (static_ip, MASK));
    assert_eq!(
        provider.ipv4_config(),
        Some(Ipv4Config {
            address: static_ip,
            prefix: 24,
            ..Ipv4Config::default()
        })
    );
    provider.poll(acquired + 50 * SECOND);
    assert!(server.incoming.borrow().is_empty());
    assert_eq!(provider.ip(), static_ip);

    let i = provider.open(true).unwrap();
    provider
        .bind(
            i,
            Address {
                ip: static_ip,
                port: 9000,
            },
        )
        .unwrap();
    assert_eq!(provider.start_dhcp(), Err(16));
    assert_eq!(provider.ip(), static_ip);
}

#[test]
fn ifconfig_down_discards_the_lease_and_up_restarts_discovery() {
    let (nic, mut server) = Nic::pair();
    let mut buffers = local_buffers();
    let mut arena = Box::new(Storage::empty(&mut buffers));
    let mut provider = Network::new((nic, Rng::default()), &mut arena);
    let acquired = acquire(&mut provider, &mut server, memory::nanos());
    let owner = provider.dhcp;

    provider.configure(LEASE.octets(), MASK, false).unwrap();
    assert_eq!(
        (provider.ip(), provider.up(), route(&provider)),
        ([0; 4], false, None)
    );
    assert_eq!(provider.dhcp, owner);
    provider.poll(acquired + SECOND);
    assert!(server.incoming.borrow().is_empty());

    provider.configure([0; 4], [0; 4], true).unwrap();
    assert_eq!(
        (provider.ip(), provider.up(), route(&provider)),
        ([0; 4], true, None)
    );
    provider.poll(acquired + 2 * SECOND);
    let (dst, kind, _) = outgoing(&mut server);
    assert_eq!(
        (dst, kind),
        (Ipv4Address::BROADCAST, DhcpMessageType::Discover)
    );
    assert_eq!(provider.dhcp, owner);
}

#[test]
fn dhcp_default_gateway_permits_off_link_udp() {
    let (nic, mut server) = Nic::pair();
    let mut buffers = local_buffers();
    let mut arena = Box::new(Storage::empty(&mut buffers));
    let mut provider = Network::new((nic, Rng::default()), &mut arena);
    acquire(&mut provider, &mut server, memory::nanos());
    let i = provider.open(true).unwrap();
    let remote = Address {
        ip: [198, 51, 100, 20],
        port: 9000,
    };
    assert_eq!(provider.send(i, b"x", Some(remote)), Ok(1));
}
