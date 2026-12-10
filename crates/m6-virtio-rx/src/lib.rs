//! Offline, single-use VirtIO-net RX witness. No device, address mapping or C7 evidence.
#![no_std]
#![forbid(unsafe_code)]

const HEADER_LEN: usize = 12;
const FRAME_LEN: usize = 60;
const RX_LEN: usize = 1526;
const USED_LEN: u32 = (HEADER_LEN + FRAME_LEN) as u32;
const INERT_IOVA: u64 = 0x0000_0001_2345_6000;
const OFFLOAD_FLAGS: u8 = 0x01 | 0x02 | 0x04; // NEEDS_CSUM, DATA_VALID, RSC_INFO

/// Local split-ring bytes only, sized for eight slots (including event fields).
pub struct Post {
    pub descriptors: [u8; 128],
    pub available: [u8; 22],
}

/// Owned, inert test input, not a live mapping or proof of device withdrawal.
pub struct Snapshot {
    pub used: [u8; 70],
    pub rx: [u8; RX_LEN],
}

#[derive(Debug, Eq, PartialEq)]
pub enum Observation {
    Pending,
    Latched,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Fault {
    Sequence,
    Index,
    Id,
    Length,
    Header,
    Stopped,
}

#[derive(Default)]
enum State {
    #[default]
    Fresh,
    Posted,
    Latched,
    Complete,
    Faulted,
}

/// One local encoding and observation per instance; no reset or repost API.
#[derive(Default)]
pub struct RxWitness {
    state: State,
}

impl RxWitness {
    fn fail<T>(&mut self, fault: Fault) -> Result<T, Fault> {
        self.state = State::Faulted;
        Err(fault)
    }

    pub fn post(&mut self) -> Result<Post, Fault> {
        match self.state {
            State::Fresh => {}
            State::Complete | State::Faulted => return Err(Fault::Stopped),
            _ => return self.fail(Fault::Sequence),
        }
        let mut descriptors = [0; 128];
        descriptors[0..8].copy_from_slice(&INERT_IOVA.to_le_bytes());
        descriptors[8..12].copy_from_slice(&(RX_LEN as u32).to_le_bytes());
        descriptors[12..14].copy_from_slice(&2u16.to_le_bytes()); // WRITE, no NEXT
        let mut available = [0; 22]; // head 0, no event fields in use
        available[0..2].copy_from_slice(&1u16.to_le_bytes()); // NO_INTERRUPT
        available[2..4].copy_from_slice(&1u16.to_le_bytes()); // idx
        self.state = State::Posted;
        Ok(Post {
            descriptors,
            available,
        })
    }

    /// Latch progress, never return payload from the observation phase.
    pub fn observe(&mut self, used_idx_le: [u8; 2]) -> Result<Observation, Fault> {
        match self.state {
            State::Posted => match u16::from_le_bytes(used_idx_le) {
                0 => Ok(Observation::Pending),
                1 => {
                    self.state = State::Latched;
                    Ok(Observation::Latched)
                }
                _ => self.fail(Fault::Index),
            },
            State::Latched if u16::from_le_bytes(used_idx_le) != 1 => self.fail(Fault::Index),
            State::Complete | State::Faulted => Err(Fault::Stopped),
            _ => self.fail(Fault::Sequence),
        }
    }

    /// Validate the final owned snapshot; return only the reported frame by value.
    pub fn finish(&mut self, snapshot: Snapshot) -> Result<[u8; FRAME_LEN], Fault> {
        match self.state {
            State::Latched => {}
            State::Complete | State::Faulted => return Err(Fault::Stopped),
            _ => return self.fail(Fault::Sequence),
        }
        let Snapshot { used, rx } = snapshot;
        if u16::from_le_bytes([used[2], used[3]]) != 1 {
            return self.fail(Fault::Index);
        }
        if u32::from_le_bytes([used[4], used[5], used[6], used[7]]) != 0 {
            return self.fail(Fault::Id);
        }
        let len = u32::from_le_bytes([used[8], used[9], used[10], used[11]]);
        if len != USED_LEN {
            return self.fail(Fault::Length);
        }
        // VirtIO 1.2 §5.1.6.4.2: ignore unrecognized flags and unused words.
        if rx[0] & OFFLOAD_FLAGS != 0 || rx[1] != 0 || u16::from_le_bytes([rx[10], rx[11]]) != 1 {
            return self.fail(Fault::Header);
        }
        let mut frame = [0; FRAME_LEN];
        frame.copy_from_slice(&rx[HEADER_LEN..len as usize]);
        self.state = State::Complete;
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Opaque fixture bytes, with local experimental EtherType 0x88b5.
    const FRAME: [u8; 60] = [
        0x02, 0, 0, 0, 0, 1, 0x02, 0, 0, 0, 0, 2, 0x88, 0xb5, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11,
        12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34,
        35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46,
    ];

    fn snapshot() -> Snapshot {
        let mut used = [0; 70];
        used[..12].copy_from_slice(&[0, 0, 1, 0, 0, 0, 0, 0, 72, 0, 0, 0]);
        let mut rx = [0; 1526];
        rx[..12].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0]);
        rx[12..72].copy_from_slice(&FRAME);
        rx[72] = 0xa5;
        Snapshot { used, rx }
    }

    fn posted() -> RxWitness {
        let mut rx = RxWitness::default();
        assert!(rx.post().is_ok());
        rx
    }

    fn latched() -> RxWitness {
        let mut rx = posted();
        assert_eq!(rx.observe([1, 0]), Ok(Observation::Latched));
        rx
    }

    fn assert_stopped(rx: &mut RxWitness) {
        assert_eq!(rx.post().err(), Some(Fault::Stopped));
        assert_eq!(rx.observe([0, 0]), Err(Fault::Stopped));
        assert_eq!(rx.observe([1, 0]), Err(Fault::Stopped));
        assert_eq!(rx.finish(snapshot()), Err(Fault::Stopped));
    }

    #[test]
    fn encodes_one_rx_head_and_returns_exact_owned_frame_once() {
        let mut rx = RxWitness::default();
        let post = rx.post().unwrap();
        let mut desc = [0; 128];
        desc[..16].copy_from_slice(&[
            0x00, 0x60, 0x45, 0x23, 0x01, 0x00, 0x00, 0x00, 0xf6, 0x05, 0x00, 0x00, 0x02, 0x00,
            0x00, 0x00,
        ]);
        assert_eq!(post.descriptors, desc);
        assert_eq!(
            post.available,
            [
                1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        assert_eq!(rx.observe([0, 0]), Ok(Observation::Pending));
        assert_eq!(rx.observe([0, 0]), Ok(Observation::Pending));
        assert_eq!(rx.observe([1, 0]), Ok(Observation::Latched));
        let Snapshot {
            used,
            rx: mut input,
        } = snapshot();
        assert_eq!(input[72], 0xa5);
        let frame = rx.finish(Snapshot { used, rx: input }).unwrap();
        input.fill(0);
        assert_eq!(frame, FRAME);
        assert_stopped(&mut rx);
    }

    #[test]
    fn invalid_sequence_and_unlatched_snapshot_are_terminal() {
        let mut rx = RxWitness::default();
        assert_eq!(rx.observe([1, 0]), Err(Fault::Sequence));
        assert_stopped(&mut rx);
        let mut rx = posted();
        assert_eq!(rx.finish(snapshot()), Err(Fault::Sequence));
        assert_stopped(&mut rx);
        let mut rx = posted();
        assert_eq!(rx.post().err(), Some(Fault::Sequence));
        assert_stopped(&mut rx);
    }

    #[test]
    fn bad_indices_and_duplicate_latch_are_terminal() {
        for idx in [[2, 0], [0, 1], [0xff, 0xff]] {
            let mut rx = posted();
            assert_eq!(rx.observe(idx), Err(Fault::Index));
            assert_stopped(&mut rx);
        }
        for (idx, fault) in [([0, 0], Fault::Index), ([1, 0], Fault::Sequence)] {
            let mut rx = latched();
            assert_eq!(rx.observe(idx), Err(fault));
            assert_stopped(&mut rx);
        }
    }

    #[test]
    fn rechecks_stable_idx_and_full_width_id_and_len() {
        for (offset, value, fault) in [
            (2, 0, Fault::Index), // rollback after latched progress
            (2, 2, Fault::Index), // jump after latched progress
            (3, 1, Fault::Index), // low byte alone looks valid
            (4, 1, Fault::Id),
            (6, 1, Fault::Id),      // low half alone looks valid
            (8, 11, Fault::Length), // even the header would not fit
            (8, 71, Fault::Length),
            (8, 73, Fault::Length),
            (9, 6, Fault::Length),  // exceeds posted buffer
            (10, 1, Fault::Length), // low half alone looks valid
        ] {
            let mut rx = latched();
            let mut bad = snapshot();
            bad.used[offset] = value;
            assert_eq!(rx.finish(bad), Err(fault));
            assert_stopped(&mut rx);
        }
    }

    #[test]
    fn rejects_recognized_offload_metadata_and_nonunit_buffer_count() {
        for (offset, value) in [(0, 1), (0, 2), (0, 4), (1, 0x80), (10, 0), (10, 2), (11, 1)] {
            let mut rx = latched();
            let mut bad = snapshot();
            bad.rx[offset] = value;
            assert_eq!(rx.finish(bad), Err(Fault::Header));
            assert_stopped(&mut rx);
        }
    }

    #[test]
    fn ignores_unrecognized_flags_and_unused_header_words() {
        let mut input = snapshot();
        input.rx[0] = 0xf8;
        input.rx[2..10].fill(0xa5);
        assert_eq!(latched().finish(input), Ok(FRAME));
    }
}
