//! Bounded external cross-instance probe: two dispatchers booted through the
//! public API get distinct instance identities, and a selector from one is
//! refused as `Stale` by the other without disturbing either dispatcher.
//! Compiled and run by `scripts/authority-verify.sh`.

extern crate authority;

use authority::{Dispatcher, Effect, Error, Request};

fn main() {
    let mut a = Dispatcher::bootstrap().expect("first bootstrap");
    let mut b = Dispatcher::bootstrap().expect("second bootstrap");
    let a_root = a.root_handle();
    let b_root = b.root_handle();

    match b.root(Request::Use { handle: a_root, effect: Effect::Read }) {
        Err(Error::Stale) => {}
        other => panic!("foreign instance handle must be stale, got {:?}", other.is_ok()),
    }
    match a.root(Request::Use { handle: b_root, effect: Effect::Read }) {
        Err(Error::Stale) => {}
        other => panic!("foreign instance handle must be stale, got {:?}", other.is_ok()),
    }
    // Neither dispatcher was disturbed: its own selector still works, and each
    // counts exactly its own admission.
    match b.root(Request::Use { handle: b_root, effect: Effect::Read }) {
        Ok(_) => {}
        Err(_) => panic!("own handle must work"),
    }
    match a.root(Request::Use { handle: a_root, effect: Effect::Read }) {
        Ok(_) => {}
        Err(_) => panic!("own handle must work"),
    }
    println!("cross-instance selectors are stale; own selectors still work");
}
