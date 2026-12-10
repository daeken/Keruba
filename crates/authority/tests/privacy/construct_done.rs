//! Negative compile probe: provider completion evidence is private, so no
//! external caller can mint an end-of-activity event. `scripts/authority-verify.sh`
//! expects E0603 (private type).

extern crate authority;

fn main() {
    let _forged = authority::SyntheticDone { key: unimplemented!() };
}
