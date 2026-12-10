//! Negative compile probe: a `Handle` cannot be constructed or altered outside
//! the crate. `scripts/authority-verify.sh` expects E0451 (private fields).

extern crate authority;

use authority::{Dispatcher, Handle};

fn main() {
    let mut dispatcher = Dispatcher::bootstrap().expect("bootstrap");
    let root = dispatcher.root_handle();
    let _forged = Handle { serial: 1, ..root };
}
