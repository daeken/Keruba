//! Negative compile probe: public dispatch has no finalization arm, so no
//! fixture caller can release retired grants. The script expects E0599 (no
//! variant).

extern crate authority;

fn main() {
    let _r = authority::Request::Finalize;
}
