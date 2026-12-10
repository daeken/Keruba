// SPDX-License-Identifier: MIT
// External callers must not be able to supply a dispatcher instance ID.

fn main() {
    let _ = authority::boot_with_instance(37);
}
