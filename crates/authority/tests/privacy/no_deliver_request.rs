//! Negative compile probe: public dispatch has no completion arm, so no fixture
//! caller can report an effect as ended. The script expects E0599 (no variant).

extern crate authority;

fn main() {
    let _r = authority::Request::DeliverDone;
}
