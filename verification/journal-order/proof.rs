//! Conditional barriers for the executable tail of one JBD2 publication.
#![no_std]
#![allow(dead_code)]

#[path = "../../kernel/linux/src/ext4/journal/commit/order.rs"]
mod production;

use production::publish_tail;
use vstd::prelude::*;

macro_rules! model_operation {
    ($name:ident, $operation:ident) => {
        verus! {
            impl Model {
                fn $name(&mut self) -> (out: Result<(), i32>)
                    requires can_attempt(*old(self), Operation::$operation),
                    ensures
                        *final(self) == after_attempt(*old(self), Operation::$operation),
                        out == attempt_result(*old(self)),
                {
                    self.perform(Operation::$operation)
                }
            }
        }
    };
}

verus! {

#[derive(Clone, Copy)]
struct Model {
    attempts: u8,
    fail_at: u8,
    error: i32,
    stopped: bool,
    log_durable: bool,
    active_header_durable: bool,
    marker_written: bool,
    marker_durable: bool,
    homes_written: bool,
    homes_durable: bool,
    finished: bool,
}

#[derive(Clone, Copy)]
enum Operation {
    Flush,
    ActiveHeader,
    Marker,
    HomeBlocks,
    EmptyHeader,
}

spec fn can_attempt(state: Model, operation: Operation) -> bool {
    &&& !state.stopped && state.attempts < 7
    &&& match operation {
        Operation::Flush => true,
        Operation::ActiveHeader => state.log_durable && !state.active_header_durable,
        Operation::Marker => state.active_header_durable && !state.marker_written,
        Operation::HomeBlocks => state.marker_durable && !state.homes_written,
        Operation::EmptyHeader => state.homes_durable && !state.finished,
    }
}

spec fn attempt_result(before: Model) -> Result<(), i32> {
    if before.attempts == before.fail_at { Err(before.error) } else { Ok(()) }
}

spec fn after_attempt(before: Model, operation: Operation) -> Model {
    let counted = Model { attempts: (before.attempts + 1) as u8, ..before };
    if attempt_result(before).is_err() {
        Model { stopped: true, ..counted }
    } else {
        match operation {
            Operation::Flush => Model {
                log_durable: true,
                marker_durable: before.marker_written,
                homes_durable: before.homes_written,
                ..counted
            },
            Operation::ActiveHeader => Model { active_header_durable: true, ..counted },
            Operation::Marker => Model { marker_written: true, ..counted },
            Operation::HomeBlocks => Model { homes_written: true, ..counted },
            Operation::EmptyHeader => Model { finished: true, ..counted },
        }
    }
}

impl Model {
    fn perform(&mut self, operation: Operation) -> (out: Result<(), i32>)
        requires can_attempt(*old(self), operation),
        ensures *final(self) == after_attempt(*old(self), operation),
            out == attempt_result(*old(self)),
    {
        let fails = self.attempts == self.fail_at;
        self.attempts += 1;
        if fails {
            self.stopped = true;
            return Err(self.error);
        }
        match operation {
            Operation::Flush => {
                self.log_durable = true;
                self.marker_durable = self.marker_written;
                self.homes_durable = self.homes_written;
            }
            Operation::ActiveHeader => self.active_header_durable = true,
            Operation::Marker => self.marker_written = true,
            Operation::HomeBlocks => self.homes_written = true,
            Operation::EmptyHeader => self.finished = true,
        }
        Ok(())
    }
}

} // verus!

model_operation!(flush, Flush);
model_operation!(write_active_header, ActiveHeader);
model_operation!(write_commit_marker, Marker);
model_operation!(write_home_blocks, HomeBlocks);
model_operation!(write_empty_header, EmptyHeader);

verus! {

fn finish_publication(io: &mut Model) -> (result: Result<(), i32>)
    requires old(io).attempts == 0, !old(io).stopped,
        !old(io).log_durable, !old(io).active_header_durable,
        !old(io).marker_written, !old(io).marker_durable,
        !old(io).homes_written, !old(io).homes_durable, !old(io).finished,
    ensures
        if old(io).fail_at < 7 {
            &&& result == Err(old(io).error)
            &&& final(io).attempts as int == old(io).fail_at as int + 1
            &&& final(io).stopped
            &&& !final(io).finished
        } else {
            &&& result == Ok(())
            &&& final(io).attempts == 7
            &&& final(io).log_durable
            &&& final(io).active_header_durable
            &&& final(io).marker_durable
            &&& final(io).homes_durable
            &&& final(io).finished
        },
{
    publish_tail!(io)
}

} // verus!
