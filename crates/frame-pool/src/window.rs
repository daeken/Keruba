// Exclusive state of the shared scratch window. A quarantined frame can
// leave this window occupied permanently. Only this module can change it.

use super::identity::*;

frame_data! {
    // Only the window transitions can construct a new Window. The ledger
    // can inspect a snapshot while it validates the affected frame.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) struct Window(WindowState);

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum WindowState {
        Idle,
        Reserved(Request),
        Published(Mapping),
        Uncertain(Request),
        AwaitingAck(Receipt),
        Scrubbing(ScrubPass),
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum Start {
        Reserve(Request),
        Scrub(ScrubPass),
    }
}

window_exec! {
    pub(super) fn empty() -> (out: Window)
    [ensures snapshot(out) == WindowState::Idle,]
    {
        Window(WindowState::Idle)
    }
}

window_exec! {
    pub(super) fn state(window: Window) -> (out: WindowState)
    [ensures out == snapshot(window),]
    {
        window.0
    }
}

window_exec! {
    pub(super) fn enter(window: Window, start: Start) -> (out: Result<Window, Refusal>)
    [
        ensures out == match snapshot(window) {
            WindowState::Idle => Ok(model_window(match start {
                Start::Reserve(request) => WindowState::Reserved(request),
                Start::Scrub(pass) => WindowState::Scrubbing(pass),
            })),
            WindowState::Published(_) => Err(Refusal::LeafValid),
            WindowState::AwaitingAck(_) => Err(Refusal::NotAcknowledged),
            _ => Err(Refusal::Busy),
        },
    ]
    {
        match window.0 {
            WindowState::Idle => Ok(Window(match start {
                Start::Reserve(request) => WindowState::Reserved(request),
                Start::Scrub(pass) => WindowState::Scrubbing(pass),
            })),
            WindowState::Published(_) => Err(Refusal::LeafValid),
            WindowState::AwaitingAck(_) => Err(Refusal::NotAcknowledged),
            _ => Err(Refusal::Busy),
        }
    }
}

window_exec! {
    fn same_frame(left: Frame, right: Frame) -> (out: bool)
    [ensures out == (left == right),]
    {
        matches!((left, right), (Frame::A, Frame::A) | (Frame::B, Frame::B))
    }
}

window_exec! {
    fn same_grant(left: Grant, right: Grant) -> (out: bool)
    [ensures out == (left == right),]
    {
        same_frame(left.frame, right.frame)
            && left.incarnation.0 == right.incarnation.0
            && left.lease.0 == right.lease.0
    }
}

window_exec! {
    fn same_perms(left: Perms, right: Perms) -> (out: bool)
    [ensures out == (left == right),]
    {
        matches!(
            (left, right),
            (Perms::ReadOnly, Perms::ReadOnly) | (Perms::ReadWrite, Perms::ReadWrite)
        )
    }
}

window_exec! {
    fn same_request(left: Request, right: Request) -> (out: bool)
    [ensures out == (left == right),]
    {
        same_grant(left.grant, right.grant)
            && left.effect.0 == right.effect.0
            && left.revision.0 == right.revision.0
            && left.va == right.va
            && same_perms(left.perms, right.perms)
    }
}

window_exec! {
    fn same_receipt(left: Receipt, right: Receipt) -> (out: bool)
    [ensures out == (left == right),]
    {
        let same_op = matches!(
            (left.op, right.op),
            (Op::Clear, Op::Clear) | (Op::ClearAfterUnknown, Op::ClearAfterUnknown)
        );
        same_grant(left.grant, right.grant)
            && left.effect.0 == right.effect.0
            && left.revision.0 == right.revision.0
            && left.va == right.va
            && same_perms(left.perms, right.perms)
            && left.space.0 == right.space.0
            && left.pe.0 == right.pe.0
            && same_op
    }
}

window_exec! {
    fn same_pass(left: ScrubPass, right: ScrubPass) -> (out: bool)
    [ensures out == (left == right),]
    {
        same_frame(left.frame, right.frame)
            && left.incarnation.0 == right.incarnation.0
            && left.effect.0 == right.effect.0
            && left.initial == right.initial
    }
}

window_exec! {
    fn mapping_of(request: Request) -> (out: Mapping)
    [ensures out == mapped_request(request),]
    {
        Mapping {
            grant: request.grant,
            effect: request.effect,
            revision: request.revision,
            va: request.va,
            perms: request.perms,
        }
    }
}

window_exec! {
    pub(super) fn publish(window: Window, request: Request, certain: bool)
        -> (out: Result<(Window, Mapping), Refusal>)
    [
        ensures out == match snapshot(window) {
            WindowState::Reserved(reserved) if reserved == request => {
                let mapping = mapped_request(request);
                let state = if certain {
                    WindowState::Published(mapping)
                } else {
                    WindowState::Uncertain(request)
                };
                Ok((model_window(state), mapping))
            },
            WindowState::Reserved(_) => Err(Refusal::WrongReservation),
            _ => Err(Refusal::NoReservation),
        },
    ]
    {
        let WindowState::Reserved(reserved) = window.0 else {
            return Err(Refusal::NoReservation);
        };
        if !same_request(reserved, request) {
            return Err(Refusal::WrongReservation);
        }
        let mapping = mapping_of(request);
        let state = if certain {
            WindowState::Published(mapping)
        } else {
            WindowState::Uncertain(request)
        };
        Ok((Window(state), mapping))
    }
}

window_exec! {
    pub(super) fn withdraw(window: Window, space: Space, pe: Pe)
        -> (out: Result<(Window, Receipt), Refusal>)
    [
        ensures out == match snapshot(window) {
            WindowState::Published(mapping) => {
                let receipt = withdrawn_mapping(mapping, space, pe, Op::Clear);
                Ok((model_window(WindowState::AwaitingAck(receipt)), receipt))
            },
            WindowState::Uncertain(request) => {
                let receipt = withdrawn_mapping(mapped_request(request), space, pe, Op::ClearAfterUnknown);
                Ok((model_window(WindowState::AwaitingAck(receipt)), receipt))
            },
            WindowState::Scrubbing(_) => Err(Refusal::Busy),
            WindowState::Reserved(_) => Err(Refusal::NoReservation),
            _ => Err(Refusal::NotMapped),
        },
    ]
    {
        let (mapping, op) = match window.0 {
            WindowState::Published(mapping) => (mapping, Op::Clear),
            WindowState::Uncertain(request) => (mapping_of(request), Op::ClearAfterUnknown),
            WindowState::Scrubbing(_) => return Err(Refusal::Busy),
            WindowState::Reserved(_) => return Err(Refusal::NoReservation),
            _ => return Err(Refusal::NotMapped),
        };
        let receipt = Receipt {
            effect: mapping.effect,
            grant: mapping.grant,
            revision: mapping.revision,
            va: mapping.va,
            perms: mapping.perms,
            space,
            pe,
            op,
        };
        Ok((Window(WindowState::AwaitingAck(receipt)), receipt))
    }
}

window_exec! {
    pub(super) fn acknowledge(window: Window, receipt: Receipt) -> (out: Result<Window, Refusal>)
    [
        ensures out == match snapshot(window) {
            WindowState::AwaitingAck(pending) if pending == receipt => Ok(model_window(WindowState::Idle)),
            _ => Err(Refusal::UnknownReceipt),
        },
    ]
    {
        match window.0 {
            WindowState::AwaitingAck(pending) if same_receipt(pending, receipt) => Ok(empty()),
            _ => Err(Refusal::UnknownReceipt),
        }
    }
}

window_exec! {
    pub(super) fn scrub_close(window: Window, pass: ScrubPass) -> (out: Result<Window, Refusal>)
    [
        ensures out == match snapshot(window) {
            WindowState::Scrubbing(current) if current == pass => Ok(model_window(WindowState::Idle)),
            _ => Err(Refusal::StalePass),
        },
    ]
    {
        match window.0 {
            WindowState::Scrubbing(current) if same_pass(current, pass) => Ok(empty()),
            _ => Err(Refusal::StalePass),
        }
    }
}

window_exec! {
    pub(super) fn advance_identity(current: u64) -> (out: Result<u64, Refusal>)
    [
        ensures
            current == u64::MAX ==> out == Err(Refusal::IdExhausted),
            current < u64::MAX ==> out == Ok((current + 1) as u64),
    ]
    {
        if current == u64::MAX {
            Err(Refusal::IdExhausted)
        } else {
            Ok(current + 1)
        }
    }
}
