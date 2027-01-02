//! Local netlink port ownership and queues. Route replies and passive
//! kobject monitors have independent port namespaces and capacities.
use super::{
    AGAIN, INVALID, NO_BUFFER, NOT_SUPPORTED, Network, POLLIN, POLLOUT, Result, UNIX_BASE,
    route_wire, uevent, unix,
};

pub(crate) const FAMILY: u16 = 16;
pub(crate) const REQUEST: usize = 128;
pub(crate) const REPLY: usize = 384;
const ROUTES: usize = 4;
const MONITORS: usize = 8;
const SOCKETS: usize = ROUTES + MONITORS;
pub(super) const BASE: usize = UNIX_BASE + unix::SOCKETS;
pub(super) const END: usize = BASE + SOCKETS;

pub(crate) fn slot(id: usize) -> Option<usize> {
    (BASE..END).contains(&id).then(|| id - BASE)
}

struct Port {
    kind: u32,
    id: u32,
    len: usize,
    monitor: uevent::Monitor,
    bytes: [u8; REPLY],
}

impl Port {
    const EMPTY: Self = Self {
        kind: 0,
        id: 0,
        len: 0,
        monitor: uevent::Monitor::EMPTY,
        bytes: [0; REPLY],
    };
}

pub(crate) struct Ports([Port; SOCKETS]);

impl Ports {
    pub(super) const fn empty() -> Self {
        Self([const { Port::EMPTY }; SOCKETS])
    }

    #[cfg(test)]
    pub(crate) fn open(&mut self, kind: u32) -> Result<usize> {
        self.open_protocol(kind, 0)
    }

    pub(crate) fn open_protocol(&mut self, kind: u32, protocol: u32) -> Result<usize> {
        let slots = match protocol {
            0 => 0..ROUTES,
            uevent::PROTOCOL => ROUTES..SOCKETS,
            _ => return Err(97),
        };
        if !matches!(kind, 2 | 3) {
            return Err(94);
        }
        let index = slots
            .into_iter()
            .find(|&i| self.0[i].kind == 0)
            .ok_or(NO_BUFFER)?;
        self.0[index].kind = kind;
        Ok(BASE + index)
    }

    pub(super) fn close(&mut self, index: usize) {
        self.0[index] = Port::EMPTY;
    }

    pub(crate) fn bind(&mut self, index: usize, requested: u32, pid: i32) -> Result<()> {
        let current = self.0[index].id;
        if current != 0 {
            return if current == requested || requested == 0 {
                Ok(())
            } else {
                Err(INVALID)
            };
        }
        let peers = if index < ROUTES {
            &self.0[..ROUTES]
        } else {
            &self.0[ROUTES..]
        };
        let free = |id: u32| !peers.iter().any(|p| p.id == id);
        let id = if requested != 0 {
            if !free(requested) {
                return Err(98);
            }
            requested
        } else if pid > 0 && free(pid as u32) {
            pid as u32
        } else {
            // A second socket in the same process needs its own port ID.
            (0..SOCKETS as u32)
                .map(|n| u32::MAX - 1024 - n)
                .find(|&id| free(id))
                .ok_or(NO_BUFFER)?
        };
        self.0[index].id = id;
        Ok(())
    }

    pub(crate) fn monitor(&self, index: usize) -> Option<&uevent::Monitor> {
        (index >= ROUTES).then(|| &self.0[index].monitor)
    }

    pub(crate) fn monitor_mut(&mut self, index: usize) -> Option<&mut uevent::Monitor> {
        (index >= ROUTES).then(|| &mut self.0[index].monitor)
    }

    pub(crate) fn bind_monitor(
        &mut self,
        index: usize,
        requested: u32,
        pid: i32,
        groups: u32,
    ) -> Result<()> {
        uevent::Monitor::validate(groups)?;
        let current = self.id(index);
        if current != 0 && current != requested {
            return Err(INVALID);
        }
        self.bind(index, requested, pid)?;
        self.monitor_mut(index).ok_or(INVALID)?.bind(groups);
        Ok(())
    }

    pub(crate) fn id(&self, index: usize) -> u32 {
        self.0[index].id
    }

    pub(crate) fn kind(&self, index: usize) -> u32 {
        self.0[index].kind
    }

    pub(super) fn ready(&self, index: usize) -> u16 {
        POLLOUT | if self.queued(index) == 0 { 0 } else { POLLIN }
    }

    pub(crate) fn queued(&self, index: usize) -> usize {
        self.0[index].len
    }

    pub(crate) fn read(&mut self, index: usize, out: &mut [u8], peek: bool) -> Result<usize> {
        let port = &mut self.0[index];
        if port.len == 0 {
            return Err(AGAIN);
        }
        let n = out.len().min(port.len);
        out[..n].copy_from_slice(&port.bytes[..n]);
        if !peek {
            port.len = 0;
        }
        Ok(n)
    }
}

impl Network<'_> {
    pub(crate) fn route_request(&mut self, index: usize, pid: i32, data: &[u8]) -> Result<usize> {
        if self.routes.monitor(index).is_some() {
            return Err(NOT_SUPPORTED);
        }
        if data.len() > REQUEST {
            return Err(90);
        }
        if self.routes.queued(index) != 0 {
            return Err(16);
        }
        self.routes.bind(index, 0, pid)?;
        let interface = self.mac().ok().map(|mac| route_wire::Interface {
            index: 1,
            mac,
            up: self.up(),
            config: self.ipv4_config(),
            stats: self.link_stats().unwrap_or_default(),
        });
        let port = &mut self.routes.0[index];
        port.len = route_wire::dump(data, port.id, interface, &mut port.bytes)?;
        Ok(data.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_and_explicit_port_ids_and_final_close() {
        let mut ports = Ports::empty();
        let a = slot(ports.open(2).unwrap()).unwrap();
        let b = slot(ports.open(3).unwrap()).unwrap();
        assert_eq!(ports.id(a), 0);
        ports.bind(a, 0, 42).unwrap();
        assert_eq!(ports.id(a), 42);
        assert_eq!(ports.bind(b, 42, 17), Err(98));
        ports.bind(b, 0, 42).unwrap();
        assert_ne!(ports.id(a), ports.id(b));
        assert_eq!(ports.bind(a, 17, 42), Err(INVALID));
        ports.close(a);
        assert_eq!(slot(ports.open(3).unwrap()), Some(a));
        assert_eq!(ports.id(a), 0);
        ports.bind(a, 42, 17).unwrap();
        assert_eq!(ports.ready(a), POLLOUT);
        assert_eq!(ports.read(a, &mut [0; 16], false), Err(AGAIN));
        assert_eq!(slot(BASE - 1), None);
        assert_eq!(slot(END), None);
        assert_eq!(slot(usize::MAX), None);
    }
}
