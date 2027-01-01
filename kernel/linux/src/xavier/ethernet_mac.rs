//! Firmware-supplied address for the Xavier Ethernet controller.

use super::board::{self, Board, Visitor};

#[derive(Default)]
struct ChosenMac<'a> {
    chosen: bool,
    property: Option<&'a [u8]>,
}

impl<'a> Visitor<'a> for ChosenMac<'a> {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        if depth == 2 {
            self.chosen = name == b"chosen";
        }
        Some(())
    }

    fn property(&mut self, depth: usize, name: &[u8], data: &'a [u8]) -> Option<()> {
        if depth == 2 && self.chosen && name == b"nvidia,ether-mac" {
            self.property.replace(data).is_none().then_some(())?;
        }
        Some(())
    }
}

/// Read the CBoot MAC address from the physical board's chosen node.
pub fn ethernet_mac(tree: &[u8]) -> Option<[u8; 6]> {
    let mut chosen = ChosenMac::default();
    if board::inspect(tree, &mut chosen)? != Board::Xavier {
        return None;
    }
    parse_mac(chosen.property?)
}

fn parse_mac(data: &[u8]) -> Option<[u8; 6]> {
    if data.len() != 18 || data[17] != 0 {
        return None;
    }
    let mut mac = [0; 6];
    for (i, byte) in mac.iter_mut().enumerate() {
        let offset = i * 3;
        if i != 0 && data[offset - 1] != b':' {
            return None;
        }
        let high = char::from(data[offset]).to_digit(16)? as u8;
        let low = char::from(data[offset + 1]).to_digit(16)? as u8;
        *byte = high << 4 | low;
    }
    (mac != [0; 6] && mac[0] & 1 == 0).then_some(mac)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_firmware_mac_as_a_nonzero_unicast_address() {
        assert_eq!(
            parse_mac(b"48:b0:2D:0A:ff:C1\0"),
            Some([0x48, 0xb0, 0x2d, 0x0a, 0xff, 0xc1])
        );
        for invalid in [
            b"00:00:00:00:00:00\0".as_slice(),
            b"ff:ff:ff:ff:ff:ff\0",
            b"01:00:5e:00:00:01\0",
            b"48:b0:2d:0g:ff:c1\0",
            b"48-b0-2d-0a-ff-c1\0",
            b"48:b0:2d:0a:ff:c1",
            b"48:b0:2d:0a:ff:c1\0\0",
        ] {
            assert_eq!(parse_mac(invalid), None);
        }
    }
}
