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
    &&& !state.stopped && !state.finished && state.attempts < 7
    &&& state.active_header_durable ==> state.log_durable
    &&& state.marker_written ==> state.active_header_durable
    &&& state.marker_durable ==> state.marker_written
    &&& state.homes_written ==> state.marker_durable
    &&& state.homes_durable ==> state.homes_written
    &&& match operation {
        Operation::Flush => true,
        Operation::ActiveHeader => state.log_durable && !state.active_header_durable,
        Operation::Marker => state.active_header_durable && !state.marker_written,
        Operation::HomeBlocks => state.marker_durable && !state.homes_written,
        Operation::EmptyHeader => state.homes_durable && !state.finished,
    }
}

// The transaction starts with an empty header. Pick *any* one of its
// journaled home blocks. Another home may have persisted independently.
// The commit slot can contain stale bytes until the initial log flush.
struct Cut {
    records: bool,
    active: bool,
    marker: bool,
    new_home: bool,
}

// A successful flush supplies a lower bound on durable writes. Submission
// (including the current attempt) supplies the upper bound. In particular
// even a failed operation may already have had an effect on the medium.
spec fn possible(s: Model, op: Operation, c: Cut) -> bool {
    &&& s.log_durable ==> c.records
    &&& c.active ==> s.active_header_durable || op == Operation::ActiveHeader
    &&& s.active_header_durable && op != Operation::EmptyHeader ==> c.active
    &&& s.marker_durable ==> c.marker
    &&& s.log_durable && c.marker ==> s.marker_written || op == Operation::Marker
    &&& s.homes_durable ==> c.new_home
    &&& c.new_home ==> s.homes_written || op == Operation::HomeBlocks
}

// Abstract replay uses only media state. An active, committed log replaces
// this block with its redo payload. Otherwise the home value survives.
spec fn recovered_new(c: Cut) -> bool {
    if c.active && c.marker { true } else { c.new_home }
}

// The answer is independent of this particular home's checkpoint progress.
// Only a marker for THIS transaction counts. Before the first flush the
// header must be empty and any stale record must be ignored.
proof fn crash_cut(s: Model, op: Operation)
    requires can_attempt(s, op),
    ensures
        possible(s, op, Cut {
            records: s.log_durable, active: s.active_header_durable,
            marker: s.marker_durable, new_home: s.homes_durable,
        }),
        // In particular this permits a marker before its flush and an
        // arbitrary subset of the home blocks during checkpoint.
        op == Operation::Marker ==> possible(s, op, Cut {
            records: true, active: true, marker: true, new_home: false,
        }),
        op == Operation::HomeBlocks ==> possible(s, op, Cut {
            records: true, active: true, marker: true, new_home: true,
        }),
        op == Operation::EmptyHeader ==> possible(s, op, Cut {
            records: true, active: false, marker: true, new_home: true,
        }),
        forall |c: Cut| #[trigger] possible(s, op, c) ==> {
            &&& c.active ==> c.records
            &&& recovered_new(c) == (s.log_durable && c.marker)
        },
{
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
        proof { crash_cut(*self, operation); }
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
