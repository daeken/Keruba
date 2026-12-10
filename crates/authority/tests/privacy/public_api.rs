//! Positive compile-and-run probe: the documented public API is usable from a
//! separate crate. Compiled and run against the rlib the script builds.

extern crate authority;

use authority::{Dispatcher, DomainId, DomainKey, Effect, Handle, ObjectKey, Request};

fn main() {
    let mut dispatcher = Dispatcher::bootstrap().expect("bootstrap");
    let root = dispatcher.root_handle();
    match dispatcher.root(Request::Use { handle: root, effect: Effect::Read }) {
        Ok(_) => {}
        Err(_) => panic!("root use failed"),
    }
    // Public identity types stay constructible; they are not authority.
    let _ = DomainId::ROOT;
    let _ = DomainKey { id: DomainId::ROOT, inc: 1 };
    let _ = ObjectKey { id: 1, inc: 1 };
    let _copy: Handle = root;
}
