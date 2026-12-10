use m6_net_wire::{
    ConfigError, Ipv4Address, LocalEndpoint, MacAddress, REPLY_FRAME_LEN, Refusal, answer,
};

const LOCAL_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x01];
const LOCAL_IP: [u8; 4] = [192, 0, 2, 10];
const PEER_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x02];

// The committed vectors are literal hex, not produced by the library. The
// Python oracle in `vectors.py` rebuilds the reply independently from the
// request with `struct.pack` and requires the same bytes.
const REQUEST_HEX: &str = include_str!("../testdata/broadcast-request.hex");
const REPLY_HEX: &str = include_str!("../testdata/broadcast-reply.hex");

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .map(|byte| match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => panic!("non-hex vector byte {byte:#04x}"),
        })
        .collect();
    assert!(digits.len().is_multiple_of(2), "odd number of hex digits");
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (pair[0] << 4) | pair[1])
        .collect()
}

fn local() -> LocalEndpoint {
    LocalEndpoint::new(MacAddress::new(LOCAL_MAC), Ipv4Address::new(LOCAL_IP))
        .expect("the test identity is usable")
}

fn request() -> Vec<u8> {
    hex(REQUEST_HEX)
}

fn expected_reply() -> Vec<u8> {
    hex(REPLY_HEX)
}

fn set(bytes: &mut [u8], offset: usize, value: &[u8]) {
    bytes[offset..offset + value.len()].copy_from_slice(value);
}

fn set_u16(bytes: &mut [u8], offset: usize, value: u16) {
    set(bytes, offset, &value.to_be_bytes());
}

fn refused(frame: &[u8]) -> Refusal {
    answer(local(), frame).expect_err("frame must be refused")
}

/// A second, hand-written RFC 826 reply builder used only by the tests. It does
/// not call the library and uses the request's raw offsets directly, so the
/// committed reply literal is checked against two independent paths.
fn independently_built_reply(request: &[u8]) -> [u8; REPLY_FRAME_LEN] {
    let mut frame = [0u8; REPLY_FRAME_LEN];
    frame[0..6].copy_from_slice(&request[22..28]); // SHA -> destination
    frame[6..12].copy_from_slice(&LOCAL_MAC); // local MAC -> source
    frame[12..14].copy_from_slice(&[0x08, 0x06]); // ARP
    frame[14..16].copy_from_slice(&[0x00, 0x01]); // Ethernet
    frame[16..18].copy_from_slice(&[0x08, 0x00]); // IPv4
    frame[18] = 6;
    frame[19] = 4;
    frame[20..22].copy_from_slice(&[0x00, 0x02]); // reply
    frame[22..28].copy_from_slice(&LOCAL_MAC); // local SHA
    frame[28..32].copy_from_slice(&LOCAL_IP); // local SPA
    frame[32..38].copy_from_slice(&request[22..28]); // requester SHA -> THA
    frame[38..42].copy_from_slice(&request[28..32]); // requester SPA -> TPA
    frame
}

#[test]
fn literal_broadcast_request_emits_exact_committed_reply() {
    let request = request();
    assert_eq!(request.len(), REPLY_FRAME_LEN);

    let expected = expected_reply();
    assert_eq!(expected.len(), REPLY_FRAME_LEN);
    assert_eq!(independently_built_reply(&request).as_slice(), expected);

    let reply = answer(local(), &request).expect("the literal request must be answered");
    assert_eq!(reply.as_bytes().as_slice(), expected.as_slice());
    assert_eq!(reply.into_bytes().as_slice(), expected.as_slice());
}

#[test]
fn emitted_reply_fields_are_the_rfc826_swap() {
    let reply = answer(local(), &request()).expect("request must be answered");
    let bytes = reply.as_bytes();

    assert_eq!(&bytes[0..6], &PEER_MAC);
    assert_eq!(&bytes[6..12], &LOCAL_MAC);
    assert_eq!(&bytes[12..14], &[0x08, 0x06]);
    assert_eq!(&bytes[14..16], &[0x00, 0x01]);
    assert_eq!(&bytes[16..18], &[0x08, 0x00]);
    assert_eq!(bytes[18], 6);
    assert_eq!(bytes[19], 4);
    assert_eq!(&bytes[20..22], &[0x00, 0x02]);
    assert_eq!(&bytes[22..28], &LOCAL_MAC);
    assert_eq!(&bytes[28..32], &LOCAL_IP);
    assert_eq!(&bytes[32..38], &PEER_MAC);
    assert_eq!(&bytes[38..42], &[192, 0, 2, 20]);
}

#[test]
fn reply_uses_the_configured_identity_as_a_value() {
    let other_mac = [0x02, 0, 0, 0, 0, 0xaa];
    let other_ipv4 = [198, 51, 100, 7];
    let other = LocalEndpoint::new(MacAddress::new(other_mac), Ipv4Address::new(other_ipv4))
        .expect("the alternate identity is usable");
    let mut frame = request();
    set(&mut frame, 38, &other_ipv4);
    let reply = answer(other, &frame).expect("request must be answered");
    let bytes = reply.as_bytes();

    assert_eq!(&bytes[0..6], &PEER_MAC);
    assert_eq!(&bytes[6..12], &other_mac);
    assert_eq!(&bytes[22..28], &other_mac);
    assert_eq!(&bytes[28..32], &other_ipv4);
    assert_eq!(&bytes[32..38], &PEER_MAC);
    assert_eq!(&bytes[38..42], &[192, 0, 2, 20]);
}

#[test]
fn unicast_request_to_the_local_mac_is_answered() {
    let mut frame = request();
    set(&mut frame, 0, &LOCAL_MAC);
    let reply = answer(local(), &frame).expect("unicast request must be answered");
    assert_eq!(reply.as_bytes().as_slice(), expected_reply().as_slice());
}

#[test]
fn sixty_byte_zero_padded_request_is_answered_like_the_bare_frame() {
    let mut frame = request();
    frame.resize(60, 0);
    let reply = answer(local(), &frame).expect("zero padding is accepted");
    assert_eq!(reply.as_bytes().as_slice(), expected_reply().as_slice());
}

#[test]
fn target_hardware_address_is_ignored() {
    let mut frame = request();
    set(&mut frame, 32, &[0x02, 0, 0, 0, 0, 0x77]);
    let reply = answer(local(), &frame).expect("THA is not interpreted");
    assert_eq!(reply.as_bytes().as_slice(), expected_reply().as_slice());
}

#[test]
fn unspecified_sender_protocol_address_is_echoed() {
    // An RFC 5227 probe uses 0.0.0.0 as the sender. This crate keeps no cache
    // and performs no conflict detection, so it simply echoes the value.
    let mut frame = request();
    set(&mut frame, 28, &[0, 0, 0, 0]);
    let reply = answer(local(), &frame).expect("a zero sender protocol address is accepted");
    assert_eq!(&reply.as_bytes()[38..42], &[0, 0, 0, 0]);
}

#[test]
fn nonzero_trailer_is_refused() {
    let mut frame = request();
    frame.resize(60, 0);
    frame[59] = 1;
    assert_eq!(refused(&frame), Refusal::NonZeroTrailer);
}

#[test]
fn vlan_tags_are_refused_before_their_inner_bytes_are_read() {
    for tpid in [0x8100u16, 0x88a8, 0x9100] {
        let mut frame = request();
        frame.resize(46, 0);
        // Real inner ARP bytes past offset 42 are not zero padding. They must
        // not turn the classification into NonZeroTrailer.
        frame[42..46].copy_from_slice(&[192, 0, 2, 10]);
        set_u16(&mut frame, 12, tpid);
        assert_eq!(refused(&frame), Refusal::VlanTagged, "TPID {tpid:#06x}");
    }
}

#[test]
fn non_arp_ethertypes_are_refused_before_trailer_bytes() {
    for ethertype in [0x0800u16, 0x8035, 0x86dd] {
        let mut frame = request();
        frame.resize(60, 0xff); // nonzero bytes after 42 are payload, not padding
        set_u16(&mut frame, 12, ethertype);
        assert_eq!(
            refused(&frame),
            Refusal::NotArp,
            "EtherType {ethertype:#06x}"
        );
    }
}

#[test]
fn unsupported_arp_fields_are_refused() {
    let mut frame = request();
    set_u16(&mut frame, 14, 6);
    assert_eq!(refused(&frame), Refusal::UnsupportedHardwareType);

    let mut frame = request();
    set_u16(&mut frame, 16, 0x86dd);
    assert_eq!(refused(&frame), Refusal::UnsupportedProtocolType);

    let mut frame = request();
    frame[18] = 8;
    assert_eq!(refused(&frame), Refusal::UnsupportedHardwareLength);

    let mut frame = request();
    frame[19] = 16;
    assert_eq!(refused(&frame), Refusal::UnsupportedProtocolLength);

    for operation in [0u16, 2, 3, 4, 8] {
        let mut frame = request();
        set_u16(&mut frame, 20, operation);
        assert_eq!(
            refused(&frame),
            Refusal::UnsupportedOperation,
            "operation {operation}"
        );
    }
}

#[test]
fn foreign_link_destinations_are_refused() {
    for destination in [
        [0x02, 0, 0, 0, 0, 0x03],
        [0x01, 0x00, 0x5e, 0, 0, 0x01],
        [0, 0, 0, 0, 0, 0],
    ] {
        let mut frame = request();
        set(&mut frame, 0, &destination);
        assert_eq!(refused(&frame), Refusal::ForeignLinkDestination);
    }
}

#[test]
fn foreign_target_protocol_address_is_refused_without_output() {
    let mut frame = request();
    set(&mut frame, 38, &[192, 0, 2, 11]);
    assert_eq!(refused(&frame), Refusal::ForeignProtocolDestination);
}

#[test]
fn sender_link_mismatch_is_refused() {
    let mut frame = request();
    set(&mut frame, 6, &[0x02, 0, 0, 0, 0, 0x09]);
    assert_eq!(refused(&frame), Refusal::SenderLinkMismatch);
}

#[test]
fn unusable_sender_hardware_is_refused() {
    let mut frame = request();
    set(&mut frame, 6, &[0; 6]);
    set(&mut frame, 22, &[0; 6]);
    assert_eq!(refused(&frame), Refusal::UnusableSenderHardware);

    let mut frame = request();
    let group = [0x01, 0x00, 0x5e, 0, 0, 0x02];
    set(&mut frame, 6, &group);
    set(&mut frame, 22, &group);
    assert_eq!(refused(&frame), Refusal::UnusableSenderHardware);
}

#[test]
fn frame_length_bounds_are_refused() {
    for len in 0..REPLY_FRAME_LEN {
        let frame = vec![0u8; len];
        assert_eq!(refused(&frame), Refusal::ShortFrame, "length {len}");
    }

    for len in 61..=100 {
        let mut frame = request();
        frame.resize(len, 0);
        assert_eq!(refused(&frame), Refusal::LongFrame, "length {len}");
    }
}

#[test]
fn local_endpoint_rejects_unusable_identities() {
    let good_mac = MacAddress::new(LOCAL_MAC);
    let good_ip = Ipv4Address::new(LOCAL_IP);
    assert!(LocalEndpoint::new(good_mac, good_ip).is_ok());
    assert!(
        LocalEndpoint::new(
            MacAddress::new([0x02, 0, 0, 0, 0, 0x01]),
            Ipv4Address::new([127, 0, 0, 1])
        )
        .is_ok()
    );
    assert!(
        LocalEndpoint::new(
            MacAddress::new([0x02, 0, 0, 0, 0, 0x01]),
            Ipv4Address::new([169, 254, 1, 1])
        )
        .is_ok()
    );

    for mac in [[0u8; 6], [0xff; 6], [0x01, 0, 0, 0, 0, 1]] {
        assert_eq!(
            LocalEndpoint::new(MacAddress::new(mac), good_ip),
            Err(ConfigError::UnusableMac),
            "MAC {mac:02x?}"
        );
    }

    for ipv4 in [[0u8; 4], [0xff; 4], [224, 0, 0, 1], [239, 255, 255, 255]] {
        assert_eq!(
            LocalEndpoint::new(good_mac, Ipv4Address::new(ipv4)),
            Err(ConfigError::UnusableIpv4),
            "IPv4 {ipv4:?}"
        );
    }
}

#[test]
fn every_input_byte_is_handled_without_panic_or_partial_output() {
    // 60 x 256 calls: a bounded sweep over a valid 60-byte frame. Some
    // mutations are accepted and some are refused; every call must return a
    // complete 42-byte reply or a closed refusal, and none may panic.
    let local = local();
    let mut accepted = 0usize;
    let mut refused_count = 0usize;
    for offset in 0..60 {
        for value in 0..=255u8 {
            let mut frame = vec![0u8; 60];
            frame[..REPLY_FRAME_LEN].copy_from_slice(&request());
            frame[offset] = value;
            match answer(local, &frame) {
                Ok(reply) => {
                    assert_eq!(reply.as_bytes().len(), REPLY_FRAME_LEN);
                    accepted += 1;
                }
                Err(_) => refused_count += 1,
            }
        }
    }
    assert!(accepted > 0);
    assert!(refused_count > 0);
}
