//! Bounded external cross-instance probe: dispatchers booted independently
//! through the public API have separate instance identities, so a selector from
//! one is refused as `Stale` by another at every entry point and for both
//! derive parents. The probe runs the same transitions on each dispatcher, so
//! the refused selectors name the same slot and serial the receiving dispatcher
//! really uses -- the collision case, not a dangling reference. Compiled and
//! run by `scripts/authority-verify.sh`.

extern crate authority;

use authority::{
    Dispatcher, Disposition, DomainId, Effect, Error, Handle, Progress, Request, Response, Rights,
    Scope, Ticket, DELEGATION_DESTINATION,
};

fn boot() -> Dispatcher {
    Dispatcher::bootstrap().expect("the fixed fixture must bootstrap")
}

fn attenuate(d: &mut Dispatcher, parent: Handle) -> Handle {
    match d.root(Request::Attenuate {
        parent,
        rights: Rights::USE_ONLY,
        scope: Scope::READ_ONLY,
    }) {
        Ok(Response::Attenuated(child)) => child,
        _ => panic!("attenuation must be admitted"),
    }
}

fn delegate_to_service(d: &mut Dispatcher, parent: Handle) -> Handle {
    match d.root(Request::Delegate {
        parent,
        target: DomainId::SERVICE,
        destination: DELEGATION_DESTINATION,
        rights: Rights::USE_ONLY,
        scope: Scope::READ_ONLY,
    }) {
        Ok(Response::Delegated(child)) => child,
        _ => panic!("delegation must be admitted"),
    }
}

fn stale(label: &str, r: Result<Response, Error>) {
    if !matches!(r, Err(Error::Stale)) {
        panic!("{label}: foreign selector must be stale");
    }
}

fn admitted(label: &str, r: Result<Response, Error>) {
    if r.is_err() {
        panic!("{label}: own selector must work");
    }
}

fn started(r: Result<Response, Error>) -> Ticket {
    match r {
        Ok(Response::Started(t)) => t,
        _ => panic!("the cut must be admitted"),
    }
}

fn main() {
    let mut a = boot();
    let mut b = boot();
    let a_root = a.root_handle();
    let b_root = b.root_handle();

    // A foreign root is refused at every entry point, before any grant lookup,
    // even though both dispatchers use the same slots and serials.
    stale("use", b.root(Request::Use { handle: a_root, effect: Effect::Read }));
    stale("attenuate", b.root(Request::Attenuate {
        parent: a_root,
        rights: Rights::USE_ONLY,
        scope: Scope::READ_ONLY,
    }));
    stale("delegate", b.root(Request::Delegate {
        parent: a_root,
        target: DomainId::SERVICE,
        destination: DELEGATION_DESTINATION,
        rights: Rights::USE_ONLY,
        scope: Scope::READ_ONLY,
    }));
    stale("reverse use", a.root(Request::Use { handle: b_root, effect: Effect::Read }));

    // The same attenuation on both sides lands in the same slot with the same
    // serial; the foreign child is still stale in both directions.
    let a_child = attenuate(&mut a, a_root);
    let b_child = attenuate(&mut b, b_root);
    stale("foreign child use", b.root(Request::Use { handle: a_child, effect: Effect::Read }));
    stale("foreign child reverse", a.root(Request::Use { handle: b_child, effect: Effect::Read }));

    // A foreign handle as the parent of either derive entry point is stale even
    // where the receiving entry would otherwise deny on domain grounds, so the
    // instance check runs first.
    stale("foreign child attenuate", b.service(Request::Attenuate {
        parent: a_child,
        rights: Rights::USE_ONLY,
        scope: Scope::READ_ONLY,
    }));
    stale("foreign child delegate", b.service(Request::Delegate {
        parent: a_child,
        target: DomainId::SERVICE,
        destination: DELEGATION_DESTINATION,
        rights: Rights::USE_ONLY,
        scope: Scope::READ_ONLY,
    }));

    // Both dispatchers now hold a delegated grant in the identical destination
    // slot; the foreign delegated handle is still stale there.
    let a_delegated = delegate_to_service(&mut a, a_root);
    let b_delegated = delegate_to_service(&mut b, b_root);
    stale("foreign delegated use", b.service(Request::Use {
        handle: a_delegated,
        effect: Effect::Read,
    }));
    stale("foreign delegated reverse", a.service(Request::Use {
        handle: b_delegated,
        effect: Effect::Read,
    }));

    // Both dispatchers now hold a live retirement record over the same target
    // key and revision: each cuts its own Root child. A ticket one returns is
    // refused by the other, and each dispatcher's own ticket still polls.
    let a_ticket = started(a.root(Request::BeginRevoke {
        revoker: a_root,
        target: a_child,
        disposition: Disposition::Proceed,
    }));
    let b_ticket = started(b.root(Request::BeginRevoke {
        revoker: b_root,
        target: b_child,
        disposition: Disposition::Proceed,
    }));
    stale("foreign ticket poll", b.root(Request::Poll { ticket: a_ticket }));
    stale("foreign ticket poll reverse", a.root(Request::Poll { ticket: b_ticket }));
    match a.root(Request::Poll { ticket: a_ticket }) {
        Ok(Response::Progress(Progress::Ready)) => {}
        _ => panic!("own ticket must poll as ready"),
    }
    match b.root(Request::Poll { ticket: b_ticket }) {
        Ok(Response::Progress(Progress::Ready)) => {}
        _ => panic!("own ticket must poll as ready"),
    }

    // A dispatcher booted later refuses selectors issued by the earlier ones.
    let mut c = boot();
    let c_root = c.root_handle();
    stale("later dispatcher", c.root(Request::Use { handle: a_root, effect: Effect::Read }));
    stale("later dispatcher 2", c.root(Request::Use { handle: b_delegated, effect: Effect::Read }));

    // None of the refused selectors disturbed the owners' own authority.
    admitted("own root a", a.root(Request::Use { handle: a_root, effect: Effect::Read }));
    admitted("own root b", b.root(Request::Use { handle: b_root, effect: Effect::Read }));
    admitted("own delegated b", b.service(Request::Use { handle: b_delegated, effect: Effect::Read }));
    admitted("own root c", c.root(Request::Use { handle: c_root, effect: Effect::Read }));

    println!("cross-instance selectors are stale at every entry; own selectors still work");
}
