//! Negative compile probe: `UseReceipt` needs a `GrantKey`, and `GrantKey` is
//! private, so a receipt cannot be fabricated outside the crate. The script
//! expects E0603.

extern crate authority;

fn main() {
    let _key = authority::GrantKey;
}
