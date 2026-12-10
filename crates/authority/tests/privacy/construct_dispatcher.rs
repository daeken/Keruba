//! Negative compile probe: the dispatcher's core state is private, so the only
//! way to make one is `Dispatcher::bootstrap`. The script expects E0451.

extern crate authority;

fn main() {
    let _direct = authority::Dispatcher { core: unimplemented!(), provider: unimplemented!() };
}
