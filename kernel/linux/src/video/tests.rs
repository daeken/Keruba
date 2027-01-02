use super::*;

/// A different byte for every completion, including the one that was
/// pending before the first request. Partial writes must stay invisible.
struct Frames {
    generation: u8,
    armed: bool,
    partial: bool,
}

impl Source for Frames {
    fn start(&mut self, first: &mut [u8]) -> Result<()> {
        first.fill(0x55);
        Ok(())
    }
    fn next(&mut self, frame: Option<&mut [u8]>) -> Result<bool> {
        let Some(frame) = frame else {
            self.generation += 1;
            self.armed = true;
            self.partial = false;
            return Ok(false);
        };
        assert!(self.armed);
        if !self.partial {
            self.partial = true;
            frame[0] = 0xee;
            return Ok(false);
        }
        self.armed = false;
        frame.fill(self.generation);
        Ok(true)
    }
}

fn device() -> Device {
    Device::new(
        Frames {
            generation: 0,
            armed: false,
            partial: false,
        },
        4,
        2,
        b"header",
    )
    .unwrap()
}

#[test]
fn a_request_is_latched_until_a_whole_frame_can_be_consumed_once() {
    let mut dev = device();
    dev.poll(0);
    assert_eq!(dev.state.get(), State::Idle);
    assert_eq!(dev.consume(1), Err(EAGAIN));
    dev.poll(2);
    assert_eq!(dev.ready(2), 0);
    dev.poll(3);
    assert_eq!(dev.consume(3), Err(EAGAIN));
    dev.poll(4);
    assert_eq!(dev.ready(4), POLLIN);
    assert_eq!(dev.ready(5), POLLIN);
    assert_eq!(dev.consume(6), Ok([1; 12].as_slice()));
    assert_eq!(dev.consume(6), Err(EAGAIN));
    assert_eq!(&dev.image[..6], b"header");
}

#[test]
fn abandoned_completions_expire_and_old_events_do_not_satisfy_poll() {
    let mut dev = device();
    assert_eq!(dev.ready(0), 0);
    for t in 1..=3 {
        dev.poll(t);
    }
    assert_eq!(dev.ready(3 + MAX_AGE_NS), POLLIN);
    let now = MAX_AGE_NS + 4;
    assert_eq!(dev.ready(now), 0);
    assert_eq!(dev.consume(now), Err(EAGAIN));
    for t in now..=now + 2 {
        dev.poll(t);
    }
    assert_eq!(dev.consume(now + 2), Ok([2; 12].as_slice()));
}

#[test]
fn no_frame_reports_error_and_the_next_request_can_recover() {
    let mut dev = device();
    assert_eq!(dev.ready(0), 0);
    dev.poll(0);
    dev.poll(WAIT_NS);
    assert_eq!(dev.ready(WAIT_NS), POLLERR);
    assert_eq!(dev.consume(WAIT_NS), Err(EIO));
    assert_eq!(dev.consume(WAIT_NS), Err(EAGAIN));
    for t in WAIT_NS..=WAIT_NS + 2 {
        dev.poll(t);
    }
    assert_eq!(dev.consume(WAIT_NS + 2), Ok([2; 12].as_slice()));
}
