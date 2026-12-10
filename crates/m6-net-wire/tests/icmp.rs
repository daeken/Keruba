use m6_net_wire::{
    EchoRefusal, Ipv4Address, LocalEndpoint, MAX_ECHO_FRAME_LEN, MAX_ECHO_PAYLOAD_LEN,
    MIN_ECHO_FRAME_LEN, MacAddress, echo_reply,
};

const LOCAL_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x01];
const LOCAL_IP: [u8; 4] = [192, 0, 2, 10];
const PEER_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x02];
const PEER_IP: [u8; 4] = [192, 0, 2, 20];
const PAYLOAD: &[u8] = b"keruba!";

const IP: usize = 14;
const ICMP: usize = 34;
const PAYLOAD_START: usize = 42;

// Committed literal vectors, not produced by the library. The payload is seven
// bytes, so the 15-byte ICMP message is odd-length and exercises the RFC 1071
// zero pad; the 20-byte IPv4 header is always even. `vectors.py` rebuilds the
// reply independently and requires the same bytes.
const REQUEST_HEX: &str = include_str!("../testdata/icmp-echo-request.hex");
const REPLY_HEX: &str = include_str!("../testdata/icmp-echo-reply.hex");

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

fn refused(frame: &[u8]) -> EchoRefusal {
    echo_reply(local(), frame).expect_err("frame must be refused")
}

/// Independent RFC 1071 sum used only by the tests: it verifies the library's
/// checksums and re-signs deliberately malformed frames so that later semantic
/// checks are the ones reached.
fn checksum_sum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut index = 0;
    while index + 1 < data.len() {
        sum += u32::from(u16::from_be_bytes([data[index], data[index + 1]]));
        index += 2;
    }
    if index < data.len() {
        sum += u32::from(data[index]) << 8;
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    sum
}

fn verifies(data: &[u8]) -> bool {
    checksum_sum(data) == 0xffff
}

/// Recomputes both checksums of a frame the test has edited.
fn sign(frame: &mut [u8]) {
    frame[IP + 10..IP + 12].fill(0);
    let header = (!checksum_sum(&frame[IP..IP + 20]) & 0xffff) as u16;
    frame[IP + 10..IP + 12].copy_from_slice(&header.to_be_bytes());
    frame[ICMP + 2..ICMP + 4].fill(0);
    let icmp = (!checksum_sum(&frame[ICMP..]) & 0xffff) as u16;
    frame[ICMP + 2..ICMP + 4].copy_from_slice(&icmp.to_be_bytes());
}

/// Builds a valid echo request. It must reproduce the committed literal for
/// `PAYLOAD` exactly, so the literal and this builder are two independent
/// routes to the same bytes.
fn build_request(payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0u8; PAYLOAD_START + payload.len()];
    frame[0..6].copy_from_slice(&LOCAL_MAC);
    frame[6..12].copy_from_slice(&PEER_MAC);
    frame[12..14].copy_from_slice(&[0x08, 0x00]);
    frame[IP] = 0x45;
    frame[IP + 2..IP + 4].copy_from_slice(&((20 + 8 + payload.len()) as u16).to_be_bytes());
    frame[IP + 4..IP + 6].copy_from_slice(&[0x12, 0x34]);
    frame[IP + 8] = 63;
    frame[IP + 9] = 1;
    frame[IP + 12..IP + 16].copy_from_slice(&PEER_IP);
    frame[IP + 16..IP + 20].copy_from_slice(&LOCAL_IP);
    frame[ICMP] = 8;
    frame[ICMP + 4..ICMP + 6].copy_from_slice(&[0xbe, 0xef]);
    frame[ICMP + 6..ICMP + 8].copy_from_slice(&[0x00, 0x07]);
    frame[PAYLOAD_START..].copy_from_slice(payload);
    sign(&mut frame);
    frame
}

#[test]
fn icmp_echo_literal_vector_is_exact() {
    let request = hex(REQUEST_HEX);
    let expected = hex(REPLY_HEX);
    assert_eq!(request.len(), 49);
    assert_eq!(expected.len(), 49);
    assert_eq!(build_request(PAYLOAD), request);
    assert!(verifies(&request[IP..IP + 20]));
    assert!(verifies(&request[ICMP..]));

    let reply = echo_reply(local(), &request).expect("the literal request must be answered");
    assert_eq!(reply.frame_len(), 49);
    assert_eq!(reply.as_bytes(), expected.as_slice());
    assert_eq!(&reply.as_bytes()[PAYLOAD_START..], PAYLOAD);
}

#[test]
fn echo_reply_swaps_addresses_and_recomputes_checksums() {
    let reply = echo_reply(local(), &build_request(PAYLOAD)).expect("request must be answered");
    let bytes = reply.as_bytes();

    assert_eq!(&bytes[0..6], &PEER_MAC);
    assert_eq!(&bytes[6..12], &LOCAL_MAC);
    assert_eq!(&bytes[12..14], &[0x08, 0x00]);
    assert_eq!(bytes[IP], 0x45);
    assert_eq!(&bytes[IP + 2..IP + 4], &[0x00, 0x23]); // 35-byte datagram
    assert_eq!(&bytes[IP + 4..IP + 6], &[0, 0]); // fresh identification
    assert_eq!(&bytes[IP + 6..IP + 8], &[0, 0]); // MF clear, offset zero, DF clear
    assert_eq!(bytes[IP + 8], 64);
    assert_eq!(bytes[IP + 9], 1);
    assert_eq!(&bytes[IP + 12..IP + 16], &LOCAL_IP);
    assert_eq!(&bytes[IP + 16..IP + 20], &PEER_IP);
    assert!(verifies(&bytes[IP..IP + 20]));

    assert_eq!(bytes[ICMP], 0); // echo reply
    assert_eq!(bytes[ICMP + 1], 0);
    assert_eq!(&bytes[ICMP + 4..ICMP + 6], &[0xbe, 0xef]);
    assert_eq!(&bytes[ICMP + 6..ICMP + 8], &[0x00, 0x07]);
    assert!(verifies(&bytes[ICMP..]));

    // Literal checksums of the committed reply: the ICMP message is 15 bytes,
    // so its trailing zero pad is part of that checksum; the IPv4 header is
    // even and is not padded.
    assert_eq!(&bytes[IP + 10..IP + 12], &[0xf6, 0xbb]);
    assert_eq!(&bytes[ICMP + 2..ICMP + 4], &[0xdf, 0xcc]);
}

#[test]
fn empty_payload_is_answered() {
    let request = build_request(&[]);
    assert_eq!(request.len(), MIN_ECHO_FRAME_LEN);

    let reply = echo_reply(local(), &request).expect("an empty payload is accepted");
    assert_eq!(reply.frame_len(), MIN_ECHO_FRAME_LEN);
    assert_eq!(&reply.as_bytes()[IP + 2..IP + 4], &[0x00, 0x1c]); // 28-byte datagram
    assert!(verifies(&reply.as_bytes()[IP..IP + 20]));
    assert!(verifies(&reply.as_bytes()[ICMP..]));
}

#[test]
fn payload_bound_is_the_ipv4_minimum_reassembly_buffer() {
    let largest = build_request(&[0x5a; MAX_ECHO_PAYLOAD_LEN]);
    assert_eq!(largest.len(), MAX_ECHO_FRAME_LEN);
    let reply = echo_reply(local(), &largest).expect("the largest admitted payload is answered");
    assert_eq!(reply.frame_len(), MAX_ECHO_FRAME_LEN);
    assert!(verifies(&reply.as_bytes()[ICMP..]));

    let too_long = build_request(&[0x5a; MAX_ECHO_PAYLOAD_LEN + 1]);
    assert_eq!(too_long.len(), MAX_ECHO_FRAME_LEN + 1);
    assert_eq!(refused(&too_long), EchoRefusal::LongFrame);
}

#[test]
fn corrupted_checksums_are_refused() {
    let mut frame = build_request(PAYLOAD);
    frame[IP + 8] ^= 0x01; // TTL, leaving the header checksum stale
    assert_eq!(refused(&frame), EchoRefusal::BadHeaderChecksum);

    let mut frame = build_request(PAYLOAD);
    frame[IP + 4] ^= 0xff; // identification
    assert_eq!(refused(&frame), EchoRefusal::BadHeaderChecksum);

    let mut frame = build_request(PAYLOAD);
    frame[PAYLOAD_START] ^= 0x01;
    assert_eq!(refused(&frame), EchoRefusal::BadIcmpChecksum);

    let mut frame = build_request(PAYLOAD);
    frame[ICMP + 2] ^= 0x01; // the stored ICMP checksum itself
    assert_eq!(refused(&frame), EchoRefusal::BadIcmpChecksum);
}

#[test]
fn truncation_and_extra_bytes_are_refused() {
    let request = build_request(PAYLOAD);

    for len in 0..MIN_ECHO_FRAME_LEN {
        assert_eq!(
            refused(&vec![0u8; len]),
            EchoRefusal::ShortFrame,
            "length {len}"
        );
    }
    for cut in MIN_ECHO_FRAME_LEN..request.len() {
        assert_eq!(
            refused(&request[..cut]),
            EchoRefusal::LengthMismatch,
            "cut at {cut}"
        );
    }

    let mut extra = request.clone();
    extra.push(0);
    assert_eq!(refused(&extra), EchoRefusal::LengthMismatch);

    for len in (MAX_ECHO_FRAME_LEN + 1)..=(MAX_ECHO_FRAME_LEN + 10) {
        assert_eq!(
            refused(&vec![0u8; len]),
            EchoRefusal::LongFrame,
            "length {len}"
        );
    }
}

#[test]
fn unsupported_ip_header_shapes_are_refused() {
    let mut frame = build_request(PAYLOAD);
    frame[IP] = 0x65; // version 6
    assert_eq!(refused(&frame), EchoRefusal::UnsupportedVersion);

    let mut frame = build_request(PAYLOAD);
    frame[IP] = 0x46; // IHL 6, options are refused rather than skipped
    assert_eq!(refused(&frame), EchoRefusal::UnsupportedHeaderLength);

    let mut frame = build_request(PAYLOAD);
    frame[IP + 2..IP + 4].copy_from_slice(&[0x00, 0x24]); // 36, one too many
    sign(&mut frame);
    assert_eq!(refused(&frame), EchoRefusal::LengthMismatch);

    let mut frame = build_request(PAYLOAD);
    frame[IP + 9] = 17; // UDP
    sign(&mut frame);
    assert_eq!(refused(&frame), EchoRefusal::NotIcmp);

    let mut frame = build_request(PAYLOAD);
    frame[IP + 6] = 0x20; // MF
    sign(&mut frame);
    assert_eq!(refused(&frame), EchoRefusal::Fragmented);

    let mut frame = build_request(PAYLOAD);
    frame[IP + 6..IP + 8].copy_from_slice(&[0x00, 0x01]); // fragment offset 1
    sign(&mut frame);
    assert_eq!(refused(&frame), EchoRefusal::Fragmented);

    // DF alone is admitted: this codec never fragments, and a don't-fragment
    // datagram is still one whole echo request.
    let mut frame = build_request(PAYLOAD);
    frame[IP + 6..IP + 8].copy_from_slice(&[0x40, 0x00]);
    sign(&mut frame);
    assert!(echo_reply(local(), &frame).is_ok());
}

#[test]
fn icmp_types_and_codes_are_refused() {
    let mut frame = build_request(PAYLOAD);
    frame[ICMP] = 0; // echo reply
    sign(&mut frame);
    assert_eq!(refused(&frame), EchoRefusal::NotEchoRequest);

    let mut frame = build_request(PAYLOAD);
    frame[ICMP] = 3; // destination unreachable
    sign(&mut frame);
    assert_eq!(refused(&frame), EchoRefusal::NotEchoRequest);

    let mut frame = build_request(PAYLOAD);
    frame[ICMP + 1] = 1;
    sign(&mut frame);
    assert_eq!(refused(&frame), EchoRefusal::UnsupportedCode);
}

#[test]
fn foreign_and_unusable_addresses_are_refused() {
    for destination in [[0x02, 0, 0, 0, 0, 0x03], [0xff; 6], [0; 6]] {
        let mut frame = build_request(PAYLOAD);
        frame[0..6].copy_from_slice(&destination);
        assert_eq!(
            refused(&frame),
            EchoRefusal::ForeignLinkDestination,
            "MAC {destination:02x?}"
        );
    }

    for source in [[0u8; 6], [0x01, 0x00, 0x5e, 0, 0, 1]] {
        let mut frame = build_request(PAYLOAD);
        frame[6..12].copy_from_slice(&source);
        assert_eq!(
            refused(&frame),
            EchoRefusal::UnusableSourceHardware,
            "MAC {source:02x?}"
        );
    }

    for source in [[0u8; 4], [0xff; 4], [224, 0, 0, 1]] {
        let mut frame = build_request(PAYLOAD);
        frame[IP + 12..IP + 16].copy_from_slice(&source);
        sign(&mut frame);
        assert_eq!(
            refused(&frame),
            EchoRefusal::UnusableSourceAddress,
            "IPv4 {source:?}"
        );
    }

    let mut frame = build_request(PAYLOAD);
    frame[IP + 16..IP + 20].copy_from_slice(&[192, 0, 2, 11]);
    sign(&mut frame);
    assert_eq!(refused(&frame), EchoRefusal::ForeignProtocolDestination);
}

#[test]
fn vlan_and_non_ipv4_ethertypes_are_refused() {
    for tpid in [0x8100u16, 0x88a8, 0x9100] {
        let mut frame = build_request(PAYLOAD);
        frame[12..14].copy_from_slice(&tpid.to_be_bytes());
        assert_eq!(refused(&frame), EchoRefusal::VlanTagged, "TPID {tpid:#06x}");
    }

    for ethertype in [0x0806u16, 0x86dd, 0x8035] {
        let mut frame = build_request(PAYLOAD);
        frame[12..14].copy_from_slice(&ethertype.to_be_bytes());
        assert_eq!(
            refused(&frame),
            EchoRefusal::NotIpv4,
            "EtherType {ethertype:#06x}"
        );
    }
}

#[test]
fn echo_reply_uses_the_configured_identity_as_a_value() {
    let other_mac = [0x02, 0, 0, 0, 0, 0xaa];
    let other_ipv4 = [198, 51, 100, 7];
    let other = LocalEndpoint::new(MacAddress::new(other_mac), Ipv4Address::new(other_ipv4))
        .expect("the alternate identity is usable");

    let mut frame = build_request(PAYLOAD);
    frame[0..6].copy_from_slice(&other_mac);
    frame[IP + 16..IP + 20].copy_from_slice(&other_ipv4);
    sign(&mut frame);
    assert_eq!(refused(&frame), EchoRefusal::ForeignLinkDestination);

    let reply = echo_reply(other, &frame).expect("request for the alternate identity is answered");
    let bytes = reply.as_bytes();
    assert_eq!(&bytes[0..6], &PEER_MAC);
    assert_eq!(&bytes[6..12], &other_mac);
    assert_eq!(&bytes[IP + 12..IP + 16], &other_ipv4);
    assert_eq!(&bytes[IP + 16..IP + 20], &PEER_IP);
    assert!(verifies(&bytes[IP..IP + 20]));
    assert!(verifies(&bytes[ICMP..]));
}

#[test]
fn every_icmp_input_byte_is_handled_without_panic_or_partial_output() {
    // 49 x 256 calls over a valid 49-byte frame: every call must return a
    // complete frame whose checksums verify, or a closed refusal. None may
    // panic or return a different length.
    let request = build_request(PAYLOAD);
    let local = local();
    let mut accepted = 0usize;
    let mut refused_count = 0usize;
    for offset in 0..request.len() {
        for value in 0..=255u8 {
            let mut frame = request.clone();
            frame[offset] = value;
            match echo_reply(local, &frame) {
                Ok(reply) => {
                    assert_eq!(
                        reply.frame_len(),
                        request.len(),
                        "offset {offset} value {value}"
                    );
                    let bytes = reply.as_bytes();
                    assert!(verifies(&bytes[IP..IP + 20]));
                    assert!(verifies(&bytes[ICMP..]));
                    assert_eq!(&bytes[PAYLOAD_START..], PAYLOAD);
                    accepted += 1;
                }
                Err(_) => refused_count += 1,
            }
        }
    }
    assert!(accepted > 0);
    assert!(refused_count > 0);
}
