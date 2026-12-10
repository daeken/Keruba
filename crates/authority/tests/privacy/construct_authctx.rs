//! Negative compile probe: the authenticated context has no public name or
//! constructor; only the fixed entries build it. The script expects E0603.

extern crate authority;

fn main() {
    let _ctx = authority::AuthCtx;
}
