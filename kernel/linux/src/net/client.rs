//! Active IPv4 streams use the same bounded socket pool as incoming streams.

use super::{
    AGAIN, Address, Entry, INVALID, IpEndpoint, NO_BUFFER, NOT_CONNECTED, Network, POLLERR,
    POLLHUP, POLLIN, POLLOUT, POLLRDHUP, Result, Role, STREAMS, tcp,
};
#[cfg(feature = "bootstrap")]
use smoltcp::wire::Ipv4Address;

#[cfg(feature = "bootstrap")]
const QEMU_GATEWAY: [u8; 4] = [10, 0, 2, 2];
const BAD_FD: i32 = 9;
const ADDRESS_IN_USE: i32 = 98;
const NETWORK_UNREACHABLE: i32 = 101;
const CONNECTION_ABORTED: i32 = 103;
const CONNECTION_RESET: i32 = 104;
const IS_CONNECTED: i32 = 106;
const TIMED_OUT: i32 = 110;
const CONNECTION_REFUSED: i32 = 111;
const ALREADY: i32 = 114;
const IN_PROGRESS: i32 = 115;
const CONNECT_NS: u64 = 127_000_000_000;
const CLOSE_NS: u64 = 60_000_000_000;

#[derive(Clone, Copy)]
enum Phase {
    Connecting { deadline: u64 },
    Established { reported: bool, state: tcp::State },
    Failed,
    Closing { deadline: u64 },
}

#[derive(Clone, Copy)]
pub(super) struct Connection {
    phase: Phase,
    generation: u64,
    bound: Address,
    remote: Address,
    error: Option<i32>,
}

/// Identifies one connection attempt through the descriptor lookup on retry.
#[derive(Clone, Copy)]
pub(crate) struct ConnectWait {
    slot: usize,
    generation: u64,
}

impl Network<'_> {
    #[cfg(feature = "bootstrap")]
    pub(super) fn configure_route(&mut self) {
        let install = self.up && self.addr[..3] == QEMU_GATEWAY[..3] && self.prefix == 24;
        let routes = self.iface.routes_mut();
        if install {
            routes
                .add_default_ipv4_route(Ipv4Address::from(QEMU_GATEWAY))
                .expect("single default route");
        } else {
            routes.remove_default_ipv4_route();
        }
    }

    // The guest resolver uses connect(2) for datagrams to its local
    // nameserver. Keep the same on-link limit as sendto(2). UDP chooses
    // a default destination immediately and never owns a TCP wait ticket.
    #[cfg(feature = "bootstrap")]
    fn connect_datagram(&mut self, i: usize, remote: Address) -> Result<()> {
        if remote.port == 0 || remote.ip == [0; 4] || remote.ip[0] >= 224 {
            return Err(INVALID);
        }
        if !self.up
            || self.addr == [0; 4]
            || !self.on_link(remote.ip)
            || self.iface.get_source_address(&remote.ip()).is_none()
        {
            return Err(NETWORK_UNREACHABLE);
        }
        self.autobind(i)?;
        self.entries[i].peer = Some(remote);
        self.filter_datagrams(i);
        Ok(())
    }

    // smoltcp binds a UDP socket to its local endpoint only. Keep its
    // head packet eligible for reads, poll and FIONREAD. Each removal
    // consumes one of at most eight queued packets, including empty ones.
    #[cfg(feature = "bootstrap")]
    pub(super) fn filter_datagrams(&mut self, i: usize) {
        let Some(peer) = self.entries[i].peer else {
            return;
        };
        let socket = self.udp_mut(i);
        while let Ok((_, meta)) = socket.peek() {
            if Address::from(meta.endpoint) == peer {
                break;
            }
            let _ = socket.recv();
        }
    }

    pub(crate) fn connect(
        &mut self,
        i: usize,
        remote: Address,
        nonblock: bool,
        ns: u64,
    ) -> Result<()> {
        match self.entries[i].role {
            Role::Client => return self.finish_connect(i, nonblock, false),
            Role::Accepted | Role::Listening => return Err(IS_CONNECTED),
            #[cfg(feature = "bootstrap")]
            Role::Datagram => return self.connect_datagram(i, remote),
            #[cfg(not(feature = "bootstrap"))]
            Role::Datagram => return Err(super::NOT_SUPPORTED),
            Role::Stream => (),
            _ => unreachable!("closed socket has no descriptor"),
        }

        if remote.port == 0 || remote.ip == [0; 4] || remote.ip[0] >= 224 {
            return Err(INVALID);
        }
        if !self.up
            || self.addr == [0; 4]
            || (!self.on_link(remote.ip) && self.iface.routes().get_default_ipv4_route().is_none())
        {
            return Err(NETWORK_UNREACHABLE);
        }

        let generation = self.next_connect;
        let next = generation.checked_add(1).ok_or(NO_BUFFER)?;
        let bound = self.entries[i].local;
        self.autobind(i)?;
        let local = Address {
            ip: self.addr,
            port: self.entries[i].local.port,
        };
        if self.entries[..STREAMS]
            .iter()
            .enumerate()
            .any(|(j, entry)| {
                j != i
                    && entry.local == local
                    && (entry.peer == Some(remote)
                        || entry.client.is_some_and(|client| client.remote == remote))
            })
        {
            self.entries[i].local = bound;
            return Err(ADDRESS_IN_USE);
        }
        let socket = self.sockets.get_mut::<tcp::Socket>(self.handles[i]);
        socket
            .connect(
                self.iface.context(),
                IpEndpoint::new(remote.ip(), remote.port),
                local.listen(),
            )
            .expect("validated active open on an unused TCP socket");
        self.entries[i].local = socket.local_endpoint().expect("bound client").into();
        self.next_connect = next;
        self.entries[i].role = Role::Client;
        self.entries[i].client = Some(Connection {
            phase: Phase::Connecting {
                deadline: ns.saturating_add(CONNECT_NS),
            },
            generation,
            bound,
            remote,
            error: None,
        });
        Err(if nonblock { IN_PROGRESS } else { AGAIN })
    }

    pub(crate) fn connect_wait(&self, i: usize) -> ConnectWait {
        ConnectWait {
            slot: i,
            generation: self.entries[i].client.expect("active client").generation,
        }
    }

    pub(crate) fn resume_connect(&mut self, i: usize, wait: ConnectWait) -> Result<()> {
        if i != wait.slot {
            return Err(BAD_FD);
        }
        let client = self.entries[i].client.ok_or(CONNECTION_ABORTED)?;
        if client.generation != wait.generation {
            return Err(CONNECTION_ABORTED);
        }
        self.finish_connect(i, false, true)
    }

    fn finish_connect(&mut self, i: usize, nonblock: bool, resumed: bool) -> Result<()> {
        let entry = &mut self.entries[i];
        let client = entry.client.as_mut().expect("active client");
        match &mut client.phase {
            Phase::Connecting { .. } => Err(if nonblock { ALREADY } else { AGAIN }),
            Phase::Established { reported, state } if resumed || !*reported => {
                *reported = true;
                if *state == tcp::State::Closed {
                    return Err(client.error.take().unwrap_or(CONNECTION_ABORTED));
                }
                Ok(())
            }
            Phase::Established { .. } => Err(IS_CONNECTED),
            Phase::Failed => {
                let error = client.error.unwrap_or(CONNECTION_ABORTED);
                entry.local = client.bound;
                entry.role = Role::Stream;
                entry.client = None;
                Err(error)
            }
            Phase::Closing { .. } => Err(CONNECTION_ABORTED),
        }
    }

    pub(super) fn update_clients(&mut self, ns: u64) {
        for i in 0..STREAMS {
            let Some(mut client) = self.entries[i].client else {
                continue;
            };
            let state = self.tcp(i).state();
            match client.phase {
                Phase::Connecting { .. } if self.connected(i) => {
                    self.entries[i].peer = Some(client.remote);
                    client.phase = Phase::Established {
                        reported: false,
                        state,
                    };
                }
                Phase::Connecting { .. } if state == tcp::State::Closed => {
                    client.phase = Phase::Failed;
                    client.error = Some(CONNECTION_REFUSED);
                }
                Phase::Connecting { deadline } if ns >= deadline => {
                    self.tcp_mut(i).abort();
                    client.phase = Phase::Failed;
                    client.error = Some(TIMED_OUT);
                }
                Phase::Established {
                    reported,
                    state: previous,
                } if state != previous => {
                    if state == tcp::State::Closed
                        && !matches!(previous, tcp::State::LastAck | tcp::State::TimeWait)
                    {
                        client.error = Some(CONNECTION_RESET);
                    }
                    client.phase = Phase::Established { reported, state };
                }
                Phase::Closing { deadline } if ns >= deadline && state != tcp::State::Closed => {
                    self.tcp_mut(i).abort();
                }
                _ => continue,
            }
            self.entries[i].client = Some(client);
        }
    }

    pub(super) fn close_client(&mut self, i: usize, ns: u64) {
        if self.tcp(i).state() == tcp::State::Closed {
            self.entries[i] = Entry::default();
            return;
        }
        let client = self.entries[i].client.as_mut().expect("active client");
        client.phase = Phase::Closing {
            deadline: ns.saturating_add(CLOSE_NS),
        };
        self.entries[i].role = Role::Closing;
        let socket = self.tcp_mut(i);
        if socket.recv_queue() == 0 {
            socket.close();
        } else {
            socket.abort();
        }
    }

    pub(super) fn client_ready(&self, i: usize) -> u16 {
        let entry = self.entries[i];
        let client = entry.client.expect("active client");
        let mut readiness = match client.phase {
            Phase::Connecting { .. } => 0,
            Phase::Established { .. } => self.stream_ready(i),
            Phase::Failed => POLLIN | POLLOUT | POLLHUP,
            Phase::Closing { .. } => return POLLERR,
        };
        if client.error.is_some() {
            readiness |= POLLERR;
        }
        let receive_closed = entry.read_closed
            || matches!(
                self.tcp(i).state(),
                tcp::State::Closed
                    | tcp::State::CloseWait
                    | tcp::State::LastAck
                    | tcp::State::Closing
                    | tcp::State::TimeWait
            );
        if receive_closed {
            readiness |= POLLRDHUP;
            if entry.write_closed || !self.tcp(i).may_send() {
                readiness |= POLLHUP;
            }
        }
        readiness
    }

    pub(super) fn check_client_transfer(&mut self, i: usize, sending: bool) -> Result<()> {
        let phase = self.entries[i].client.expect("active client").phase;
        match phase {
            Phase::Connecting { .. } => return Err(AGAIN),
            Phase::Established { .. } => {
                // A reset following data does not discard bytes already queued.
                if !sending && self.tcp(i).can_recv() {
                    return Ok(());
                }
            }
            Phase::Failed | Phase::Closing { .. } => {
                let error = self.socket_error(i);
                self.clear_socket_error(i);
                return Err(if error != 0 { error } else { NOT_CONNECTED });
            }
        }
        let error = self.socket_error(i);
        if error != 0 {
            self.clear_socket_error(i);
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn socket_error(&self, i: usize) -> i32 {
        let entry = self.entries[i];
        #[cfg(feature = "bootstrap")]
        if let Some(error) = entry.pending_error {
            return error;
        }
        entry.client.and_then(|c| c.error).unwrap_or(0)
    }

    pub(crate) fn clear_socket_error(&mut self, i: usize) {
        let entry = &mut self.entries[i];
        #[cfg(feature = "bootstrap")]
        {
            entry.pending_error = None;
        }
        if let Some(client) = &mut entry.client {
            client.error = None;
        }
    }
}
