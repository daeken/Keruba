//! One bounded host `write`/`exit` session over the fixed RX page.
//!
//! This is the approved short sketch's "tiny proposed contract", nothing more:
//! the caller supplies the page and four raw register values as plain test
//! inputs. There is no trap decode, origin, identity, epoch, grant, mapping,
//! receipt or retirement model here, and nothing is public outside this binary.
//! The copy commits bytes and a length; `exit` stops the session.

use super::PAGE_LEN;

const SINK_LEN: usize = 11;
const PAGE_LO: u64 = 0x40_0000;
const PAGE_HI: u64 = 0x40_1000;
const WRITE: u64 = 64;
const EXIT: u64 = 93;

const EBADF: i64 = -9;
const EFAULT: i64 = -14;
const EINVAL: i64 = -22;
const ENOSPC: i64 = -28;
const ENOSYS: i64 = -38;

/// What one call produced. `Exited` is a stop: there is no return value for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Returned(i64),
    Exited(u8),
    NotLive,
}

/// The stopped reason is the masked exit status itself, retained after the
/// call that stopped the session; later calls cannot replace it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Live,
    Stopped(u8),
}

pub(super) struct Session {
    page: [u8; PAGE_LEN],
    sink: [u8; SINK_LEN],
    used: usize,
    state: State,
}

impl Session {
    pub(super) fn provision(page: [u8; PAGE_LEN]) -> Self {
        Self {
            page,
            sink: [0; SINK_LEN],
            used: 0,
            state: State::Live,
        }
    }

    pub(super) fn committed(&self) -> &[u8] {
        &self.sink[..self.used]
    }

    /// Dispatch raw `x8, x0, x1, x2` values. Every rejected call returns before
    /// touching the sink, so the record and length are preserved.
    pub(super) fn dispatch(&mut self, number: u64, arg0: u64, arg1: u64, arg2: u64) -> Outcome {
        if self.state != State::Live {
            return Outcome::NotLive;
        }
        match number {
            WRITE => self.write(arg0, arg1, arg2),
            EXIT => {
                let status = (arg0 & 0xff) as u8;
                self.state = State::Stopped(status);
                Outcome::Exited(status)
            }
            _ => Outcome::Returned(ENOSYS),
        }
    }

    fn write(&mut self, fd: u64, src: u64, count: u64) -> Outcome {
        if fd != 1 {
            return Outcome::Returned(EBADF);
        }
        if count > SINK_LEN as u64 {
            return Outcome::Returned(EINVAL);
        }
        if count == 0 {
            return Outcome::Returned(0);
        }
        let Some(end) = src.checked_add(count) else {
            return Outcome::Returned(EFAULT);
        };
        if src < PAGE_LO || end > PAGE_HI {
            return Outcome::Returned(EFAULT);
        }
        let count = count as usize;
        if self.used + count > SINK_LEN {
            return Outcome::Returned(ENOSPC);
        }
        let lo = (src - PAGE_LO) as usize;
        let hi = (end - PAGE_LO) as usize;
        // Stage the whole copy first, then commit it to the private record in
        // one step; the sink is never left partially updated.
        let mut stage = [0u8; SINK_LEN];
        stage[..count].copy_from_slice(&self.page[lo..hi]);
        self.sink[self.used..self.used + count].copy_from_slice(&stage[..count]);
        self.used += count;
        Outcome::Returned(count as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAYLOAD_AT: usize = 0xb0;
    const PAYLOAD_VA: u64 = 0x4000b0;
    const FIXTURE_PAYLOAD: &[u8; 11] = b"KERUBA M3\0\n";

    fn page_with(at: usize, payload: &[u8]) -> [u8; PAGE_LEN] {
        let mut page = [0u8; PAGE_LEN];
        page[at..at + payload.len()].copy_from_slice(payload);
        page
    }

    fn fixture_page() -> [u8; PAGE_LEN] {
        page_with(PAYLOAD_AT, FIXTURE_PAYLOAD)
    }

    fn write(session: &mut Session, fd: u64, src: u64, count: u64) -> Outcome {
        session.dispatch(WRITE, fd, src, count)
    }

    #[test]
    fn canonical_write_commits_the_nul_and_lf_then_exit_stops() {
        let mut session = Session::provision(fixture_page());
        assert_eq!(
            write(&mut session, 1, PAYLOAD_VA, 11),
            Outcome::Returned(11)
        );
        assert_eq!(session.committed(), FIXTURE_PAYLOAD);
        assert_eq!(session.committed()[9], 0x00);
        assert_eq!(session.committed()[10], 0x0a);
        assert_eq!(
            session.dispatch(EXIT, 42, 0, 0),
            Outcome::Exited(42),
            "exit stop is terminal"
        );
        assert_eq!(write(&mut session, 1, PAYLOAD_VA, 11), Outcome::NotLive);
        assert_eq!(session.dispatch(EXIT, 42, 0, 0), Outcome::NotLive);
        assert_eq!(session.committed(), FIXTURE_PAYLOAD);
        assert_eq!(session.state, State::Stopped(42));
    }

    #[test]
    fn a_stop_retains_its_masked_reason_through_later_calls() {
        let mut session = Session::provision(fixture_page());
        assert_eq!(
            write(&mut session, 1, PAYLOAD_VA, 11),
            Outcome::Returned(11)
        );
        assert_eq!(session.dispatch(EXIT, 0x142, 0, 0), Outcome::Exited(0x42));
        assert_eq!(session.state, State::Stopped(0x42));
        assert_eq!(write(&mut session, 1, PAYLOAD_VA, 11), Outcome::NotLive);
        assert_eq!(session.dispatch(EXIT, 7, 0, 0), Outcome::NotLive);
        assert_eq!(
            session.state,
            State::Stopped(0x42),
            "a later exit attempt must not replace the stopped reason"
        );
        assert_eq!(session.committed(), FIXTURE_PAYLOAD);
    }

    #[test]
    fn alternate_payload_is_copied_not_fixture_constants() {
        let payload = [
            0xde, 0xad, 0xbe, 0xef, 0x00, 0x0a, 0x42, 0x99, 0x11, 0x22, 0x33,
        ];
        let mut session = Session::provision(page_with(0, &payload));
        assert_eq!(write(&mut session, 1, 0x400000, 11), Outcome::Returned(11));
        assert_eq!(session.committed(), &payload);
        assert_ne!(session.committed(), FIXTURE_PAYLOAD);
    }

    #[test]
    fn split_appends_fill_the_capacity_then_report_enospc() {
        let first = *b"abcde\n";
        let second = *b"fghij";
        let mut session = Session::provision(page_with(0x100, &first));
        // Second chunk is staged at a different page offset; copy it in after.
        session.page[0x200..0x205].copy_from_slice(&second);
        assert_eq!(write(&mut session, 1, 0x400100, 6), Outcome::Returned(6));
        assert_eq!(write(&mut session, 1, 0x400200, 5), Outcome::Returned(5));
        assert_eq!(session.committed(), b"abcde\nfghij");
        assert_eq!(
            write(&mut session, 1, 0x400100, 1),
            Outcome::Returned(ENOSPC)
        );
        assert_eq!(session.committed(), b"abcde\nfghij");
    }

    #[test]
    fn a_copy_may_end_exactly_on_the_page_end() {
        let payload = *b"last\n";
        let mut session = Session::provision(page_with(PAGE_LEN - 5, &payload));
        assert_eq!(
            write(&mut session, 1, 0x401000 - 5, 5),
            Outcome::Returned(5)
        );
        assert_eq!(session.committed(), &payload);
        assert_eq!(
            write(&mut session, 1, 0x401000 - 5, 6),
            Outcome::Returned(EFAULT)
        );
        assert_eq!(
            write(&mut session, 1, PAGE_HI, 1),
            Outcome::Returned(EFAULT)
        );
    }

    #[test]
    fn committed_bytes_do_not_alias_the_source_page() {
        let mut session = Session::provision(fixture_page());
        assert_eq!(
            write(&mut session, 1, PAYLOAD_VA, 11),
            Outcome::Returned(11)
        );
        session.page[PAYLOAD_AT..PAYLOAD_AT + 11].fill(0x5a);
        assert_eq!(session.committed(), FIXTURE_PAYLOAD);
    }

    #[test]
    fn only_the_exact_full_register_stdout_fd_is_accepted() {
        let mut session = Session::provision(fixture_page());
        for fd in [0, 2, 0x1_0000_0001, u64::MAX] {
            assert_eq!(
                write(&mut session, fd, PAYLOAD_VA, 1),
                Outcome::Returned(EBADF)
            );
        }
        assert_eq!(session.committed(), b"");
        assert_eq!(write(&mut session, 1, PAYLOAD_VA, 1), Outcome::Returned(1));
        assert_eq!(session.committed(), b"K");
    }

    #[test]
    fn raw_numbers_outside_the_two_syscalls_are_enosys() {
        let mut session = Session::provision(fixture_page());
        for number in [0, 63, 65, 92, 0x3fff_ffff, (1 << 32) | WRITE] {
            assert_eq!(
                session.dispatch(number, 1, PAYLOAD_VA, 11),
                Outcome::Returned(ENOSYS)
            );
        }
        assert_eq!(session.committed(), b"");
    }

    #[test]
    fn counts_above_the_sink_or_with_high_bits_are_einval() {
        let mut session = Session::provision(fixture_page());
        for count in [12, 4096, 0x1_0000_0000_0000, u64::MAX] {
            assert_eq!(
                write(&mut session, 1, PAYLOAD_VA, count),
                Outcome::Returned(EINVAL)
            );
        }
        assert_eq!(session.committed(), b"");
    }

    #[test]
    fn zero_length_returns_zero_without_inspecting_the_pointer_even_when_full() {
        let mut session = Session::provision(fixture_page());
        assert_eq!(
            write(&mut session, 1, PAYLOAD_VA, 11),
            Outcome::Returned(11)
        );
        assert_eq!(write(&mut session, 1, 0, 0), Outcome::Returned(0));
        assert_eq!(write(&mut session, 1, u64::MAX, 0), Outcome::Returned(0));
        assert_eq!(session.committed(), FIXTURE_PAYLOAD);
    }

    #[test]
    fn low_guard_crossing_and_wrapping_ranges_are_efault() {
        let mut session = Session::provision(fixture_page());
        for (src, count) in [
            (0x3f_ffff, 1),
            (PAGE_LO - 1, 1),
            (PAGE_HI, 1),
            (PAGE_HI - 1, 2),
            (u64::MAX, 1),
            (u64::MAX - 4, 8),
        ] {
            assert_eq!(
                write(&mut session, 1, src, count),
                Outcome::Returned(EFAULT)
            );
        }
        assert_eq!(session.committed(), b"");
        assert_eq!(
            write(&mut session, 1, PAYLOAD_VA, 11),
            Outcome::Returned(11)
        );
        assert_eq!(session.committed(), FIXTURE_PAYLOAD);
    }

    #[test]
    fn exit_masks_the_status_to_its_low_byte() {
        for (status, want) in [(40, 40), (42, 42), (0x142, 0x42), (0x1ff, 255)] {
            let mut session = Session::provision(fixture_page());
            assert_eq!(session.dispatch(EXIT, status, 0, 0), Outcome::Exited(want));
            assert_eq!(write(&mut session, 1, PAYLOAD_VA, 11), Outcome::NotLive);
        }
    }

    #[test]
    fn rejected_calls_preserve_the_whole_session() {
        let mut session = Session::provision(fixture_page());
        assert_eq!(
            write(&mut session, 2, PAYLOAD_VA, 11),
            Outcome::Returned(EBADF)
        );
        assert_eq!(
            write(&mut session, 1, PAGE_HI, 1),
            Outcome::Returned(EFAULT)
        );
        assert_eq!(
            write(&mut session, 1, PAYLOAD_VA, 12),
            Outcome::Returned(EINVAL)
        );
        assert_eq!(session.committed(), b"");
        assert_eq!(
            write(&mut session, 1, PAYLOAD_VA, 11),
            Outcome::Returned(11)
        );
        assert_eq!(
            write(&mut session, 1, PAYLOAD_VA, 1),
            Outcome::Returned(ENOSPC)
        );
        assert_eq!(session.committed(), FIXTURE_PAYLOAD);
    }
}
