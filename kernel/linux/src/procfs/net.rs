//! Read-only IPv4 configuration views for ordinary Linux tools.
use super::Text;
use crate::net::Ipv4Config;
use core::{
    fmt::{self, Write},
    net::Ipv4Addr,
};

const ROUTE_WIDTH: usize = 127;
const ROUTE_HEADER: &str =
    "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT";
const RTF_UP: u8 = 0x1;
const RTF_GATEWAY: u8 = 0x2;

pub(super) fn route(text: &mut Text, config: Option<Ipv4Config>) -> fmt::Result {
    writeln!(text, "{ROUTE_HEADER:<ROUTE_WIDTH$}")?;
    let Some(config) = config.filter(|config| config.prefix <= 32) else {
        return Ok(());
    };

    // With /0, smoltcp sends to all addresses on-link and never selects a router.
    if config.prefix != 0
        && let Some(gateway) = config.gateway
    {
        route_row(
            text,
            0,
            u32::from_le_bytes(gateway),
            RTF_UP | RTF_GATEWAY,
            0,
        )?;
    }

    // A /32 address is local, with no connected network in the main table.
    if config.prefix < 32 {
        let mask = u32::MAX
            .checked_shl(u32::from(32 - config.prefix))
            .unwrap_or(0);
        // Linux prints the network bytes as a little-endian number here.
        let mask = mask.swap_bytes();
        let network = u32::from_le_bytes(config.address) & mask;
        route_row(text, network, 0, RTF_UP, mask)?;
    }
    Ok(())
}

fn route_row(text: &mut Text, network: u32, gateway: u32, flags: u8, mask: u32) -> fmt::Result {
    let start = text.len;
    write!(
        text,
        "eth0\t{network:08X}\t{gateway:08X}\t{flags:04X}\t0\t0\t0\t{mask:08X}\t0\t0\t0"
    )?;
    let padding = ROUTE_WIDTH - (text.len - start);
    writeln!(text, "{:padding$}", "")
}

pub(super) fn pnp(text: &mut Text, config: Option<Ipv4Config>) -> fmt::Result {
    if config.as_ref().is_some_and(|config| config.dhcp) {
        text.push(b"#PROTO: DHCP\n")?;
    } else {
        text.push(b"#MANUAL\n")?;
    }
    if let Some(config) = config {
        for server in config.dns.into_iter().filter(|server| *server != [0; 4]) {
            writeln!(text, "nameserver {}", Ipv4Addr::from(server))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configuration(prefix: u8) -> Ipv4Config {
        Ipv4Config {
            address: [192, 0, 2, 129],
            prefix,
            gateway: Some([192, 0, 2, 130]),
            dns: [[203, 0, 113, 1], [0; 4], [203, 0, 113, 2]],
            dhcp: true,
        }
    }

    fn routes(config: Option<Ipv4Config>, rows: &[&str]) {
        let mut text = Text::new();
        route(&mut text, config).unwrap();
        let output = str::from_utf8(&text.bytes[..text.len]).unwrap();
        assert!(output.lines().all(|line| line.len() == ROUTE_WIDTH));
        assert!(output.ends_with('\n'));
        let mut lines = output.lines().map(str::trim_end);
        assert_eq!(lines.next(), Some(ROUTE_HEADER));
        assert!(lines.eq(rows.iter().copied()));
    }

    #[test]
    fn proc_net_route_formats_direct_and_gateway_in_linux_byte_order() {
        routes(None, &[]);
        routes(
            Some(configuration(25)),
            &[
                "eth0\t00000000\t820200C0\t0003\t0\t0\t0\t00000000\t0\t0\t0",
                "eth0\t800200C0\t00000000\t0001\t0\t0\t0\t80FFFFFF\t0\t0\t0",
            ],
        );

        let mut config = configuration(25);
        config.gateway = None;
        routes(
            Some(config),
            &["eth0\t800200C0\t00000000\t0001\t0\t0\t0\t80FFFFFF\t0\t0\t0"],
        );
    }

    #[test]
    fn proc_net_route_handles_zero_point_to_point_and_host_prefixes() {
        routes(
            Some(configuration(0)),
            &["eth0\t00000000\t00000000\t0001\t0\t0\t0\t00000000\t0\t0\t0"],
        );
        routes(
            Some(configuration(31)),
            &[
                "eth0\t00000000\t820200C0\t0003\t0\t0\t0\t00000000\t0\t0\t0",
                "eth0\t800200C0\t00000000\t0001\t0\t0\t0\tFEFFFFFF\t0\t0\t0",
            ],
        );
        routes(
            Some(configuration(32)),
            &["eth0\t00000000\t820200C0\t0003\t0\t0\t0\t00000000\t0\t0\t0"],
        );
        let mut config = configuration(32);
        config.gateway = None;
        routes(Some(config), &[]);
        routes(Some(configuration(33)), &[]);
    }

    #[test]
    fn proc_net_pnp_uses_linux_labels_and_skips_empty_dns_slots() {
        let mut text = Text::new();
        pnp(&mut text, Some(configuration(24))).unwrap();
        assert_eq!(
            &text.bytes[..text.len],
            b"#PROTO: DHCP\nnameserver 203.0.113.1\nnameserver 203.0.113.2\n",
        );
        for config in [
            None,
            Some(Ipv4Config {
                dhcp: false,
                dns: [[0; 4]; 3],
                ..configuration(24)
            }),
        ] {
            let mut text = Text::new();
            pnp(&mut text, config).unwrap();
            assert_eq!(&text.bytes[..text.len], b"#MANUAL\n");
        }
    }
}
