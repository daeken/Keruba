//! Bounded, side-effect-free RFC 826 ARP endpoint reply encoding.
//!
//! This crate is one small wire-format step. [`answer`] reads an immutable
//! Ethernet II frame and, when it is an untagged IPv4-over-Ethernet ARP request
//! for one configured local identity, returns the exact RFC 826 reply frame as
//! owned bytes. Everything else is a closed [`Refusal`] with no output.
//!
//! The crate does not open, own, configure or transmit on a network interface.
//! It performs no I/O, allocates nothing, keeps no state, and uses no `unsafe`.
//! The caller owns every device, queue, buffer and transmit authority. See
//! `README.md` for the exact accepted frame subset, the refusal set, the cost
//! bound and the deliberately separate adjacent increments.
//!
//! ```
//! use m6_net_wire::{answer, Ipv4Address, LocalEndpoint, MacAddress, Refusal};
//!
//! let local = LocalEndpoint::new(
//!     MacAddress::new([0x02, 0, 0, 0, 0, 1]),
//!     Ipv4Address::new([192, 0, 2, 10]),
//! )
//! .expect("valid configured identity");
//! assert!(matches!(answer(local, &[]), Err(Refusal::ShortFrame)));
//! ```

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// Length of the Ethernet II header: destination, source, EtherType.
pub const ETHERNET_HEADER_LEN: usize = 14;
/// Length of the RFC 826 ARP payload for Ethernet/IPv4 addresses.
pub const ARP_PAYLOAD_LEN: usize = 28;
/// Exact length of every emitted reply frame, without padding or FCS.
pub const REPLY_FRAME_LEN: usize = ETHERNET_HEADER_LEN + ARP_PAYLOAD_LEN;
/// Largest input frame accepted: the 60-byte Ethernet minimum without its FCS.
///
/// A 42-byte frame is the bare header plus ARP payload. An adapter that keeps
/// the medium's zero padding may present up to 18 more bytes. The 4-byte FCS is
/// outside this interface: the adapter must strip it, and a trailing FCS is
/// never detected or validated.
pub const MAX_PADDED_FRAME_LEN: usize = 60;

/// EtherType for ARP on Ethernet II.
pub const ETHERTYPE_ARP: u16 = 0x0806;

const ETHERTYPE_IPV4: u16 = 0x0800;
const VLAN_TPID_8021Q: u16 = 0x8100;
const VLAN_TPID_8021AD: u16 = 0x88a8;
const VLAN_TPID_LEGACY: u16 = 0x9100;

const ARP_HTYPE_ETHERNET: u16 = 1;
const ARP_PTYPE_IPV4: u16 = ETHERTYPE_IPV4;
const ARP_HLEN_ETHERNET: u8 = 6;
const ARP_PLEN_IPV4: u8 = 4;
const ARP_OPER_REQUEST: u16 = 1;
const ARP_OPER_REPLY: u16 = 2;

/// A 48-bit Ethernet MAC address in wire order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MacAddress([u8; 6]);

impl MacAddress {
    /// Creates an address from its six octets in wire order.
    pub const fn new(octets: [u8; 6]) -> Self {
        Self(octets)
    }

    /// Returns the six octets in wire order.
    pub const fn octets(self) -> [u8; 6] {
        self.0
    }

    /// True when the group (multicast/broadcast) bit is set in the first octet.
    pub fn is_group(self) -> bool {
        self.0[0] & 0x01 != 0
    }

    /// True for the all-zero address, which is not a usable source address.
    pub fn is_unspecified(self) -> bool {
        self.0 == [0; 6]
    }

    /// True for the broadcast address `ff:ff:ff:ff:ff:ff`.
    pub fn is_broadcast(self) -> bool {
        self.0 == [0xff; 6]
    }
}

/// A 32-bit IPv4 address in wire order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ipv4Address([u8; 4]);

impl Ipv4Address {
    /// Creates an address from its four octets in wire order.
    pub const fn new(octets: [u8; 4]) -> Self {
        Self(octets)
    }

    /// Returns the four octets in wire order.
    pub const fn octets(self) -> [u8; 4] {
        self.0
    }

    /// True for `0.0.0.0`.
    pub fn is_unspecified(self) -> bool {
        self.0 == [0; 4]
    }

    /// True for `255.255.255.255`.
    pub fn is_limited_broadcast(self) -> bool {
        self.0 == [0xff; 4]
    }

    /// True for the multicast range `224.0.0.0/4`.
    pub fn is_multicast(self) -> bool {
        self.0[0] & 0xf0 == 0xe0
    }
}

/// Reason a configured local identity was rejected.
///
/// The set is closed and has no other meaning: it is a value-level check, not a
/// claim about an interface, route, subnet or link.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConfigError {
    /// The MAC is the all-zero address, has the group bit set, or is broadcast.
    UnusableMac,
    /// The IPv4 address is `0.0.0.0`, `255.255.255.255`, or multicast.
    UnusableIpv4,
}

/// The configured local Ethernet/IPv4 identity used to answer ARP requests.
///
/// This is a value, not a network interface and not authority to transmit. It
/// carries no queue, device handle, link state, address lease or route. Two
/// values with the same octets are interchangeable and produce the same reply;
/// the caller decides which one, if any, is currently speaking.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LocalEndpoint {
    mac: MacAddress,
    ipv4: Ipv4Address,
}

impl LocalEndpoint {
    /// Configures one local identity, or rejects a value that cannot be a
    /// source/destination unicast endpoint.
    pub fn new(mac: MacAddress, ipv4: Ipv4Address) -> Result<Self, ConfigError> {
        if mac.is_group() || mac.is_unspecified() {
            return Err(ConfigError::UnusableMac);
        }
        if ipv4.is_unspecified() || ipv4.is_limited_broadcast() || ipv4.is_multicast() {
            return Err(ConfigError::UnusableIpv4);
        }
        Ok(Self { mac, ipv4 })
    }

    /// Returns the configured MAC address.
    pub const fn mac(self) -> MacAddress {
        self.mac
    }

    /// Returns the configured IPv4 address.
    pub const fn ipv4(self) -> Ipv4Address {
        self.ipv4
    }
}

/// Why an input frame produced no reply.
///
/// The set is closed. Checks run in the documented order and the first
/// applicable variant is returned, so a multiply malformed frame reports only
/// one reason. A refusal never carries partial bytes and never mutates
/// anything.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// Shorter than the 42-byte Ethernet II + ARP frame.
    ShortFrame,
    /// Longer than the 60-byte Ethernet minimum without FCS.
    LongFrame,
    /// EtherType is a VLAN tag (`0x8100`, `0x88a8`, or legacy `0x9100`).
    VlanTagged,
    /// EtherType is not ARP (`0x0806`).
    NotArp,
    /// ARP hardware type is not Ethernet (`1`).
    UnsupportedHardwareType,
    /// ARP protocol type is not IPv4 (`0x0800`).
    UnsupportedProtocolType,
    /// ARP hardware address length is not 6.
    UnsupportedHardwareLength,
    /// ARP protocol address length is not 4.
    UnsupportedProtocolLength,
    /// ARP operation is not a request (`1`), including replies.
    UnsupportedOperation,
    /// Ethernet destination is neither the configured MAC nor broadcast.
    ForeignLinkDestination,
    /// Ethernet source differs from the ARP sender hardware address.
    SenderLinkMismatch,
    /// ARP sender hardware is all-zero or has the group bit set.
    UnusableSenderHardware,
    /// ARP target protocol address is not the configured IPv4 address.
    ForeignProtocolDestination,
    /// Bytes after the 42-byte frame are not all zero padding.
    NonZeroTrailer,
}

/// One exact reply frame, owned and fixed at [`REPLY_FRAME_LEN`] bytes.
///
/// It contains no padding and no FCS. Handing it to a medium that requires the
/// 60-byte minimum, or appending an FCS, belongs to the link adapter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Reply {
    bytes: [u8; REPLY_FRAME_LEN],
}

impl Reply {
    /// Borrows the complete frame bytes in wire order.
    pub const fn as_bytes(&self) -> &[u8; REPLY_FRAME_LEN] {
        &self.bytes
    }

    /// Takes the complete frame bytes in wire order.
    pub const fn into_bytes(self) -> [u8; REPLY_FRAME_LEN] {
        self.bytes
    }
}

/// Answers one immutable Ethernet frame for the configured local identity.
///
/// On success the returned [`Reply`] is exactly 42 bytes with the RFC 826
/// sender/target fields swapped. On any refusal nothing is written, allocated
/// or returned beyond the closed [`Refusal`] value.
///
/// # Accepted input
///
/// The complete accepted subset is documented in `README.md`; in brief: an
/// untagged Ethernet II ARP request (`0x0806`) for Ethernet/IPv4 (`1`,
/// `0x0800`, `6`, `4`, operation `1`) that is addressed to the configured MAC
/// or broadcast, has an Ethernet source equal to a nonzero unicast ARP sender
/// hardware address, targets the configured IPv4 address, and is 42 to 60
/// bytes with only zero trailer bytes. The ARP target hardware address is
/// ignored. No ARP cache is read or written and no duplicate-address detection
/// is performed.
///
/// # Cost
///
/// Constant work over at most 60 input bytes (including at most 18 trailer
/// bytes) and exactly 42 output bytes on success. No allocation, I/O, locking,
/// time, randomness or retry, so there is no progress or concurrency question.
pub fn answer(local: LocalEndpoint, frame: &[u8]) -> Result<Reply, Refusal> {
    let request = Request::parse(local, frame)?;
    Ok(request.encode_reply(local))
}

struct Request {
    sender_hardware: MacAddress,
    sender_protocol: Ipv4Address,
}

impl Request {
    fn parse(local: LocalEndpoint, frame: &[u8]) -> Result<Self, Refusal> {
        let len = frame.len();
        if len < REPLY_FRAME_LEN {
            return Err(Refusal::ShortFrame);
        }
        if len > MAX_PADDED_FRAME_LEN {
            return Err(Refusal::LongFrame);
        }

        // Classify encapsulation before treating the bytes after the ARP
        // payload as padding: in a tagged frame those bytes are inner header,
        // not padding, and must not be diagnosed as a bad trailer.
        let ethertype = be16(frame, 12);
        match ethertype {
            VLAN_TPID_8021Q | VLAN_TPID_8021AD | VLAN_TPID_LEGACY => {
                return Err(Refusal::VlanTagged);
            }
            ETHERTYPE_ARP => {}
            _ => return Err(Refusal::NotArp),
        }

        if frame[REPLY_FRAME_LEN..].iter().any(|byte| *byte != 0) {
            return Err(Refusal::NonZeroTrailer);
        }

        if be16(frame, 14) != ARP_HTYPE_ETHERNET {
            return Err(Refusal::UnsupportedHardwareType);
        }
        if be16(frame, 16) != ARP_PTYPE_IPV4 {
            return Err(Refusal::UnsupportedProtocolType);
        }
        if frame[18] != ARP_HLEN_ETHERNET {
            return Err(Refusal::UnsupportedHardwareLength);
        }
        if frame[19] != ARP_PLEN_IPV4 {
            return Err(Refusal::UnsupportedProtocolLength);
        }
        if be16(frame, 20) != ARP_OPER_REQUEST {
            return Err(Refusal::UnsupportedOperation);
        }

        let destination = mac_at(frame, 0);
        if destination != local.mac() && !destination.is_broadcast() {
            return Err(Refusal::ForeignLinkDestination);
        }

        let source = mac_at(frame, 6);
        let sender_hardware = mac_at(frame, 22);
        if source != sender_hardware {
            return Err(Refusal::SenderLinkMismatch);
        }
        if sender_hardware.is_group() || sender_hardware.is_unspecified() {
            return Err(Refusal::UnusableSenderHardware);
        }

        if ipv4_at(frame, 38) != local.ipv4() {
            return Err(Refusal::ForeignProtocolDestination);
        }

        Ok(Self {
            sender_hardware,
            sender_protocol: ipv4_at(frame, 28),
        })
    }

    fn encode_reply(self, local: LocalEndpoint) -> Reply {
        let local_mac = local.mac().octets();
        let local_ipv4 = local.ipv4().octets();
        let mut bytes = [0u8; REPLY_FRAME_LEN];

        // Ethernet II header: reply to the requester, from the configured MAC.
        bytes[0..6].copy_from_slice(&self.sender_hardware.octets());
        bytes[6..12].copy_from_slice(&local_mac);
        bytes[12..14].copy_from_slice(&ETHERTYPE_ARP.to_be_bytes());

        // RFC 826 reply payload: the local address pair goes in the sender
        // fields and the requester's pair goes in the target fields.
        bytes[14..16].copy_from_slice(&ARP_HTYPE_ETHERNET.to_be_bytes());
        bytes[16..18].copy_from_slice(&ARP_PTYPE_IPV4.to_be_bytes());
        bytes[18] = ARP_HLEN_ETHERNET;
        bytes[19] = ARP_PLEN_IPV4;
        bytes[20..22].copy_from_slice(&ARP_OPER_REPLY.to_be_bytes());
        bytes[22..28].copy_from_slice(&local_mac);
        bytes[28..32].copy_from_slice(&local_ipv4);
        bytes[32..38].copy_from_slice(&self.sender_hardware.octets());
        bytes[38..42].copy_from_slice(&self.sender_protocol.octets());

        Reply { bytes }
    }
}

fn be16(frame: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([frame[offset], frame[offset + 1]])
}

fn mac_at(frame: &[u8], offset: usize) -> MacAddress {
    let mut octets = [0u8; 6];
    octets.copy_from_slice(&frame[offset..offset + 6]);
    MacAddress(octets)
}

fn ipv4_at(frame: &[u8], offset: usize) -> Ipv4Address {
    let mut octets = [0u8; 4];
    octets.copy_from_slice(&frame[offset..offset + 4]);
    Ipv4Address(octets)
}
