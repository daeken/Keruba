use smoltcp::{
    phy::{self, Device, DeviceCapabilities, Medium},
    time::Instant,
};

#[cfg(test)]
use super::tests::{Nic, Rng};
#[cfg(not(test))]
use crate::virtio::{Nic, Rng};

pub(super) const VIRTIO_MAC: [u8; 6] = [0x52, 0x54, 0, 0x12, 0x34, 0x56];
const FRAME_BYTES: usize = 1536;
const HEADER_BYTES: usize = 14;

/// A polled Ethernet endpoint owned and serviced only by the boot CPU.
#[cfg(feature = "xavier-ethernet")]
pub(crate) trait Ethernet {
    /// The unicast address programmed into the controller.
    fn mac(&self) -> [u8; 6];
    /// Copy one completed Ethernet frame, without its FCS, if available.
    fn receive(&mut self, out: &mut [u8; FRAME_BYTES]) -> Option<usize>;
    /// A true result guarantees the next transmit call can accept one frame.
    fn can_transmit(&mut self) -> bool;
    /// Copy the supplied frame before returning. The driver owns DMA buffers.
    fn transmit(&mut self, frame: &[u8]);
    /// Quiesce the controller and its DMA before the platform powers off.
    fn stop(&mut self);
}

pub(crate) enum Link {
    Virtio(Nic),
    #[cfg(feature = "xavier-ethernet")]
    Xavier(&'static mut dyn Ethernet),
    #[cfg(feature = "xavier-ethernet")]
    Offline,
}

impl Link {
    pub(super) fn mac(&self) -> Option<[u8; 6]> {
        match self {
            Self::Virtio(_) => Some(VIRTIO_MAC),
            #[cfg(feature = "xavier-ethernet")]
            Self::Xavier(nic) => Some(nic.mac()),
            #[cfg(feature = "xavier-ethernet")]
            Self::Offline => None,
        }
    }

    pub(super) fn interface_mac(&self) -> [u8; 6] {
        // smoltcp requires a unicast address even for an unavailable link.
        self.mac().unwrap_or([0x02, 0, 0, 0, 0, 0])
    }

    fn receive_frame(&mut self, out: &mut [u8; FRAME_BYTES]) -> Option<usize> {
        match self {
            Self::Virtio(nic) => nic.receive(out),
            #[cfg(feature = "xavier-ethernet")]
            Self::Xavier(nic) => nic.receive(out),
            #[cfg(feature = "xavier-ethernet")]
            Self::Offline => None,
        }
    }

    fn can_transmit(&mut self) -> bool {
        match self {
            Self::Virtio(_) => true,
            #[cfg(feature = "xavier-ethernet")]
            Self::Xavier(nic) => nic.can_transmit(),
            #[cfg(feature = "xavier-ethernet")]
            Self::Offline => false,
        }
    }

    fn transmit_frame(&mut self, frame: &[u8]) {
        match self {
            Self::Virtio(nic) => nic.transmit(frame),
            #[cfg(feature = "xavier-ethernet")]
            Self::Xavier(nic) => nic.transmit(frame),
            #[cfg(feature = "xavier-ethernet")]
            Self::Offline => unreachable!("offline link cannot issue a TX token"),
        }
    }

    fn stop(&mut self) {
        match self {
            Self::Virtio(nic) => nic.stop(),
            #[cfg(feature = "xavier-ethernet")]
            Self::Xavier(nic) => {
                nic.stop();
                *self = Self::Offline;
            }
            #[cfg(feature = "xavier-ethernet")]
            Self::Offline => (),
        }
    }
}

pub(crate) struct Devices {
    pub(super) link: Link,
    pub(super) rng: Option<Rng>,
}

impl From<(Nic, Rng)> for Devices {
    fn from((nic, rng): (Nic, Rng)) -> Self {
        Self {
            link: Link::Virtio(nic),
            rng: Some(rng),
        }
    }
}

impl Devices {
    #[cfg(feature = "xavier-ethernet")]
    pub(crate) fn xavier(nic: &'static mut dyn Ethernet) -> Self {
        Self {
            link: Link::Xavier(nic),
            rng: None,
        }
    }

    #[cfg(feature = "xavier-ethernet")]
    pub(crate) fn offline() -> Self {
        Self {
            link: Link::Offline,
            rng: None,
        }
    }

    pub(crate) fn stop(&mut self) {
        self.link.stop();
        if let Some(rng) = &mut self.rng {
            rng.stop();
        }
    }
}

pub(crate) struct Rx([u8; FRAME_BYTES], usize);
pub(crate) struct Tx<'a>(&'a mut Link);

impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0[..self.1])
    }
}

impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = [0; FRAME_BYTES];
        let result = f(&mut frame[..len]);
        self.0.transmit_frame(&frame[..len]);
        result
    }
}

impl Device for Link {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        if !self.can_transmit() {
            return None;
        }
        let mut frame = [0; FRAME_BYTES];
        let len = self.receive_frame(&mut frame)?;
        (HEADER_BYTES..=FRAME_BYTES)
            .contains(&len)
            .then_some((Rx(frame, len), Tx(self)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        self.can_transmit().then_some(Tx(self))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1514;
        caps.max_burst_size = Some(8);
        caps
    }
}
