//! Negative compile probe: the process-wide instance-id source lives in a
//! private module, so an outside crate cannot allocate from it or choose a
//! value. `scripts/authority-verify.sh` expects E0603 (private module).

extern crate authority;

fn main() {
    let _ = authority::host_issuer::allocate();
}
