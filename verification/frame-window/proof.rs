//! Contracts for the frame pool's executable window state machine.
#![no_std]

macro_rules! frame_data {
    ($($item:tt)*) => { ::vstd::prelude::verus! { $($item)* } };
}

macro_rules! window_exec {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        ::vstd::prelude::verus! {
            $(#[$attr])* $vis fn $name($($args)*) -> ($result : $ret)
                $($contracts)*
                $body
        }
    };
}

#[path = "../../crates/frame-pool/src/identity.rs"]
mod identity;

mod window {
    use vstd::prelude::*;

    include!("../../crates/frame-pool/src/window.rs");

    ::vstd::prelude::verus! {

    pub(super) closed spec fn snapshot(window: Window) -> WindowState {
        window.0
    }

    pub(super) closed spec fn model_window(state: WindowState) -> Window {
        Window(state)
    }

    pub(super) open spec fn mapped_request(request: Request) -> Mapping {
        Mapping {
            grant: request.grant,
            effect: request.effect,
            revision: request.revision,
            va: request.va,
            perms: request.perms,
        }
    }

    pub(super) open spec fn withdrawn_mapping(mapping: Mapping, space: Space, pe: Pe, op: Op) -> Receipt {
        Receipt {
            effect: mapping.effect,
            grant: mapping.grant,
            revision: mapping.revision,
            va: mapping.va,
            perms: mapping.perms,
            space,
            pe,
            op,
        }
    }

    // Exercise both report paths and an independently eligible next
    // request. The same scrub admission applies to initial and old pages.
    fn two_withdrawals(first: Request, next: Request, pass: ScrubPass, space: Space, pe: Pe, certain: bool)
        -> (ok: bool)
        requires first.effect != next.effect,
        ensures ok,
    {
        let Ok(reserved) = enter(empty(), Start::Reserve(first)) else {
            return false;
        };
        let Ok((reported, _)) = publish(reserved, first, certain) else {
            return false;
        };
        if !certain {
            if !matches!(enter(reported, Start::Reserve(next)), Err(Refusal::Busy)) {
                return false;
            }
            if !matches!(enter(reported, Start::Scrub(pass)), Err(Refusal::Busy)) {
                return false;
            }
        }

        let Ok((waiting, receipt)) = withdraw(reported, space, pe) else {
            return false;
        };
        if !matches!(enter(waiting, Start::Reserve(next)), Err(Refusal::NotAcknowledged)) {
            return false;
        }
        if !matches!(enter(waiting, Start::Scrub(pass)), Err(Refusal::NotAcknowledged)) {
            return false;
        }

        let Ok(released) = acknowledge(waiting, receipt) else {
            return false;
        };
        if !matches!(enter(released, Start::Scrub(pass)), Ok(_)) {
            return false;
        }
        let Ok(reserved_next) = enter(released, Start::Reserve(next)) else {
            return false;
        };
        let Ok((reported_next, _)) = publish(reserved_next, next, true) else {
            return false;
        };
        let Ok((waiting_next, receipt_next)) = withdraw(reported_next, space, pe) else {
            return false;
        };
        if !matches!(acknowledge(waiting_next, receipt), Err(Refusal::UnknownReceipt)) {
            return false;
        }
        matches!(acknowledge(waiting_next, receipt_next), Ok(_))
    }

    } // verus!
}
