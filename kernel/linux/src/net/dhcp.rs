//! DHCP lease management for physical Xavier Ethernet.

use super::{Network, Result};
use smoltcp::{
    iface::SocketHandle,
    socket::dhcpv4::{Event, Socket},
    wire::{Ipv4Address, Ipv4Cidr},
};

impl Network<'_> {
    /// Start DHCP on an explicitly selected physical Ethernet device.
    /// The normal network poll drives discovery and renewal.
    pub fn start_dhcp(&mut self) -> Result<()> {
        if let Some(handle) = self.dhcp {
            self.set_dhcp_up(handle, true);
            return Ok(());
        }
        if self.addr != [0; 4] && self.entries.iter().any(|entry| entry.local.port != 0) {
            return Err(16); // EBUSY, as for a manual address change.
        }
        self.iface.routes_mut().remove_default_ipv4_route();
        self.set_ipv4([0; 4], 0, true);
        // Storage reserves one slot in this profile for the DHCP socket.
        self.dhcp = Some(self.sockets.add(Socket::new()));
        Ok(())
    }

    pub(super) fn set_dhcp_up(&mut self, handle: SocketHandle, up: bool) {
        if self.up != up {
            self.sockets.get_mut::<Socket>(handle).reset();
            self.iface.routes_mut().remove_default_ipv4_route();
            self.set_ipv4([0; 4], 0, up);
        }
    }

    pub(super) fn stop_dhcp(&mut self) {
        if let Some(handle) = self.dhcp.take() {
            self.sockets.remove(handle);
            self.iface.routes_mut().remove_default_ipv4_route();
        }
    }

    pub(super) fn poll_dhcp(&mut self) {
        let Some(handle) = self.dhcp else {
            return;
        };
        let (addr, prefix, gateway) = match self.sockets.get_mut::<Socket>(handle).poll() {
            Some(Event::Configured(config)) => (
                config.address.address().octets(),
                config.address.prefix_len(),
                config
                    .router
                    .filter(|&router| usable_gateway(config.address, router)),
            ),
            Some(Event::Deconfigured) => ([0; 4], 0, None),
            None => return,
        };
        if addr != self.addr || prefix != self.prefix {
            self.set_ipv4(addr, prefix, true);
        }
        let routes = self.iface.routes_mut();
        if let Some(router) = gateway {
            if routes
                .get_default_ipv4_route()
                .map(|route| route.via_router)
                != Some(router.into())
            {
                routes
                    .add_default_ipv4_route(router)
                    .expect("single default route");
            }
        } else {
            routes.remove_default_ipv4_route();
        }
    }
}

fn usable_gateway(address: Ipv4Cidr, router: Ipv4Address) -> bool {
    let first = router.octets()[0];
    first != 0
        && first != 127
        && first < 224
        && address.contains_addr(&router)
        && router != address.address()
        && Some(router) != address.broadcast()
}
