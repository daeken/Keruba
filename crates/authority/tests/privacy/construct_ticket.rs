//! Negative compile probe: a retirement ticket has no public constructor, so a
//! caller cannot pick the recorded target, revision or observer. The script
//! expects E0451 (private fields).

extern crate authority;

fn main() {
    let _forged = authority::Ticket {
        instance: unimplemented!(),
        target: unimplemented!(),
        object: unimplemented!(),
        revision: 1,
        observer: unimplemented!(),
    };
}
