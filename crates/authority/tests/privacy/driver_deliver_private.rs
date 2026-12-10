//! Negative compile probe: delivery of completion evidence is a private
//! composition entry, not a caller operation. The script expects E0624 (private
//! method).

extern crate authority;

fn main() {
    let mut d = authority::Dispatcher::bootstrap().unwrap();
    let _ = d.deliver_done();
}
