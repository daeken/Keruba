//! Negative compile probe: an `InstanceId` cannot be constructed outside the
//! crate, so a caller cannot pick an instance identity. `scripts/authority-verify.sh`
//! expects E0451 (private fields).

extern crate authority;

fn main() {
    let _forged = authority::InstanceId { bits: 1 };
}
