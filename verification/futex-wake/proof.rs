//! Verify the executable wake step on the task fields it observes.
#![no_std]
#![allow(dead_code)]
use vstd::prelude::*;
use vstd::set_lib::set_int_range;

#[macro_use]
#[path = "../../kernel/linux/src/futex/wake_op.rs"]
mod arithmetic;

#[macro_use]
#[path = "../../kernel/linux/src/futex/typed_map.rs"]
mod typed_mapping;

#[macro_use]
#[path = "../../kernel/linux/src/futex/arguments.rs"]
mod syscall;

#[macro_use]
#[path = "../../kernel/linux/src/futex/entry.rs"]
mod entry;

#[macro_use]
#[path = "../../kernel/linux/src/futex/owner.rs"]
mod owner;

#[macro_use]
#[path = "../../kernel/linux/src/futex/enrollment.rs"]
mod registration;

#[macro_use]
#[path = "../../kernel/linux/src/blocking/restart.rs"]
mod signals;

#[macro_use]
#[path = "../../kernel/linux/src/futex/transfer.rs"]
mod movement;

#[macro_use]
#[path = "../../kernel/linux/src/futex/selection.rs"]
mod selection;

macro_rules! checked_step {
    ($vis:vis fn $name:ident $(<$t:ident : $bound:ident>)? ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name $(<$t: $bound>)? ($($args)*) -> ($out: $ret) $($contract)* $body }
    };
}

macro_rules! checked_scan {
    ($vis:vis fn $name:ident $(<$t:ident : $bound:ident>)? ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] { $($start:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($end:tt)* }) => {
        verus! {
            fn $name $(<$t: $bound>)? ($($args)*) -> ($out: $ret) $($contract)* {
                $($start)*
                while $($condition)* $($invariants)* $body
                $($end)*
            }
        }
    };
}

macro_rules! facts {
    (snapshot $name:ident, $state:expr) => {
        let $name = ::vstd::prelude::verus_exec_expr!(Ghost::<Seq<Task>>($state@));
    };
    ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
}

macro_rules! checked_data {
    ($name:ident { $($field:ident: $ty:ty,)* }) => {
        verus! {
            #[derive(Clone, Copy)]
            struct $name { $($field: $ty,)* }
        }
    };
}

macro_rules! checked_items {
    ($($tokens:tt)*) => { verus! { $($tokens)* } };
}

macro_rules! checked_entry {
    (fn $name:ident ($k:ident: &mut Kernel, $($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! {
            fn $name<O: Inputs>($k: &mut Kernel<O>, $($args)*) -> ($out: $ret)
                $($contract)* $body
        }
    };
}

macro_rules! reader {
    ($k:ident) => { &mut $k.input };
}

entry_source!(checked_entry, reader);
argument_source!(checked_items, checked_step, facts);
wake_op_source!(checked_step, facts);
include!("operation.rs");
typed_source!(checked_items, checked_step, facts);
include!("typed.rs");
owner_source!(checked_items, checked_step, facts);
list_source!(checked_items, checked_step, checked_scan, facts);
wait_source!(checked_data, checked_step);
restart_source!(checked_step, facts);
wake_source!(checked_step, checked_scan, facts);
transfer_source!(checked_step, checked_scan, facts);

verus! {

#[cfg(not(any(server_root, xavier_root)))]
const TASKS: usize = 16;
#[cfg(all(server_root, not(xavier_root)))]
const TASKS: usize = 32;
#[cfg(xavier_root)]
const TASKS: usize = 64;

// Tokens stand for the equality classes of the production identities.
type Identity = u64;

const AGAIN: i32 = 11;
const RETRY: i32 = -1;
const TIMEOUT: i32 = 110;
const SA_RESTART: u64 = 0x1000_0000;

// File/record locks, read/write/sendfile, waitid/wait4, accept/connect
// and the send/receive family use the common decoded syscall numbers.
// A non-Linux operation (e.g. x86 poll) supplies None.
spec fn restart_spec(number: Option<usize>, flags: u64, untimed: bool) -> bool {
    let n = number.unwrap();
    number.is_some() && flags & 0x1000_0000u64 != 0 && (
        (n == 98 && untimed) || n == 455 ||
        n == 25 || n == 32 || 63 <= n <= 71 || n == 95 || n == 260 ||
        202 <= n <= 203 || 206 <= n <= 207 || 211 <= n <= 212 || n == 242 || n == 269
    )
}

// Both ABIs store a negative errno as one machine word. Prove the
// wrap for either usize width without assuming a target size.
proof fn negated_word(error: i32)
    ensures (-(error as i64)) as usize as int ==
        (if error > 0 { usize::MAX as int + 1 - error } else { -(error as int) }),
{
    let max = usize::MAX;
    assert((!0usize) as u64 == 0xffff_ffffu64
        || (!0usize) as u64 == 0xffff_ffff_ffff_ffffu64) by (bit_vector);
    assert(!0usize == 0xffff_ffff_ffff_ffffu64 as usize) by (bit_vector);
    assert(max == !0usize);
    assert(error > 0 && max == !0usize ==>
        (-(error as i64)) as usize == (max - (error as usize - 1)) as usize) by (bit_vector);
}

// The two ABIs share slot zero for the return value. At a restart
// use the saved native number, before any common syscall decoding.
spec fn register_update(pc: usize, words: Seq<usize>, next_pc: usize, next: Seq<usize>,
                        x86: bool, number: usize, args: [usize; 6], errno: Option<i32>,
                        out: Result<(), i32>) -> bool {
    let width: int = if x86 { 2 } else { 4 };
    if let Some(error) = errno {
        &&& out == Ok(())
        &&& next_pc == pc
        &&& next[0] as int == (if error > 0 { usize::MAX as int + 1 - error } else { -(error as int) })
        &&& forall|i: int| 1 <= i < 31 ==> #[trigger] next[i] == words[i]
    } else if pc < width {
        &&& out == Err(14)
        &&& next_pc == pc
        &&& next == words
    } else {
        &&& out == Ok(())
        &&& next_pc as int + width == pc
        &&& forall|i: int| 0 <= i < 31 ==> #[trigger] next[i] == if x86 {
            if i == 0 { number } else if i <= 6 { args[i-1] } else { words[i] }
        } else {
            if i < 6 { args[i] } else if i == 8 { number } else { words[i] }
        }
    }
}

// A fixed input snapshot for this CPU 0 turn. Projection of user pages,
// timespec decoding and key construction are supplied by the VM adapter.
// Reads are observable even when they fail or their value is discarded.
enum Fetch {
    Descriptor(usize),
    Word(usize),
    Time(usize),
    Store(usize, u32),
}

struct UserInput {
    descriptors: spec_fn(usize) -> Result<Descriptor, i32>,
    words: spec_fn(usize) -> Result<u32, i32>,
    stores: spec_fn(usize, u32) -> Result<(), i32>,
    times: spec_fn(usize) -> Result<u64, i32>,
    keys: spec_fn(usize, bool) -> Identity,
}

trait Inputs {
    spec fn input(&self) -> UserInput;
    spec fn reads(&self) -> Seq<Fetch>;

    fn descriptor(&mut self, address: usize) -> (v: Result<Descriptor, i32>)
        ensures
            v == (old(self).input().descriptors)(address),
            final(self).input() == old(self).input(),
            final(self).reads() == old(self).reads().push(Fetch::Descriptor(address));

    fn word(&mut self, address: usize) -> (v: Result<u32, i32>)
        ensures
            v == (old(self).input().words)(address),
            final(self).input() == old(self).input(),
            final(self).reads() == old(self).reads().push(Fetch::Word(address));

    fn store(&mut self, address: usize, value: u32) -> (out: Result<(), i32>)
        ensures
            out == (old(self).input().stores)(address, value),
            final(self).input() == old(self).input(),
            final(self).reads() == old(self).reads().push(Fetch::Store(address, value));

    fn timespec(&mut self, address: usize) -> (v: Result<u64, i32>)
        ensures
            v == (old(self).input().times)(address),
            final(self).input() == old(self).input(),
            final(self).reads() == old(self).reads().push(Fetch::Time(address));

    fn key(&self, address: usize, private: bool) -> (id: Identity)
        ensures id == (self.input().keys)(address, private);
}

spec fn opcode(flags: u32) -> u32 {
    // Remove exactly bits 7 and 8. Preserve any unknown upper bits.
    ((flags / 512u32) * 512 + (flags % 128u32)) as u32
}

spec fn private_flag(flags: u32) -> bool {
    (flags / 128u32) % 2u32 == 1
}

spec fn realtime_flag(flags: u32) -> bool {
    (flags / 256u32) % 2u32 == 1
}

proof fn flag_parts(flags: u32)
    ensures
        flags & !(PRIVATE | REALTIME) == opcode(flags),
        (flags & PRIVATE != 0) == private_flag(flags),
        (flags & REALTIME != 0) == realtime_flag(flags),
{
    assert(flags & !(128u32 | 256u32)
        == (flags / 512u32) * 512u32 + (flags % 128u32)) by (bit_vector);
    assert((flags & 128u32 != 0) == ((flags / 128u32) % 2u32 == 1)) by (bit_vector);
    assert((flags & 256u32 != 0) == ((flags / 256u32) % 2u32 == 1)) by (bit_vector);
}

proof fn count_sign(raw: usize)
    ensures
        ((raw as i32) < 0) == (raw as u32 >= 0x8000_0000u32),
        raw as i32 >= 0 ==> raw as i32 as int == raw as u32 as int,
{
    assert(((raw as i32) < 0i32) == (raw as u32 >= 0x8000_0000u32)) by (bit_vector);
    assert(raw as i32 >= 0i32 ==> raw as i32 as u32 == raw as u32) by (bit_vector);
}

spec fn operation_spec(address: usize, flags: u32, mask: u32) -> Result<u32, i32> {
    let cmd = opcode(flags);
    if !(cmd == 0 || cmd == 1 || cmd == 3 || cmd == 4 || cmd == 5 || cmd == 9 || cmd == 10)
        || (realtime_flag(flags) && cmd != 9) {
        Err(38)
    } else if address % 4 != 0 || (cmd >= 9 && mask == 0) {
        Err(22)
    } else {
        Ok(cmd)
    }
}

type Preparation = (Result<Prepared, i32>, Seq<Fetch>);

spec fn requeue_spec(data: UserInput, log: Seq<Fetch>, a: [usize; 6], limit: usize,
                     private: bool, compare: bool) -> Preparation {
    let from = a[0];
    let to = a[4];
    let wake = a[2] as u32;
    let moves = a[3] as u32;
    let dst = (data.words)(to);
    let src = (data.words)(from);
    let checked_to = if private { log } else { log.push(Fetch::Word(to)) };
    let checked = if private && !compare { checked_to } else { checked_to.push(Fetch::Word(from)) };
    if wake >= 0x8000_0000 || moves >= 0x8000_0000 || to % 4 != 0 {
        (Err(22), log)
    } else if from >= limit || to >= limit {
        (Err(14), log)
    } else if !private && dst.is_err() {
        (Err(dst.unwrap_err()), checked_to)
    } else if (!private || compare) && src.is_err() {
        (Err(src.unwrap_err()), checked)
    } else if compare && src.unwrap() != a[5] as u32 {
        (Err(11), checked)
    } else {
        (Ok(Prepared::Requeue((data.keys)(from, private), (data.keys)(to, private),
                              wake as usize, moves as usize)), checked)
    }
}

spec fn prepare_spec(data: UserInput, log: Seq<Fetch>, a: [usize; 6], limit: usize) -> Preparation {
    let addr = a[0];
    let flags = a[1] as u32;
    let value = a[2] as u32;
    let mask = a[5] as u32;
    let cmd = opcode(flags);
    let private = private_flag(flags);
    let checked = operation_spec(addr, flags, mask);
    let timed = (cmd == 0 || cmd == 9) && a[3] != 0;
    let duration = (data.times)(a[3]);
    let after_time = if timed { log.push(Fetch::Time(a[3])) } else { log };
    let bits = if cmd == 9 || cmd == 10 { mask } else { 0xffff_ffffu32 };
    let key = (data.keys)(addr, private);
    let word = (data.words)(addr);
    let wake = cmd == 1 || cmd == 10;
    let fetch = !private || !wake;
    let reads = if fetch { after_time.push(Fetch::Word(addr)) } else { after_time };
    if timed && duration.is_err() {
        (Err(duration.unwrap_err()), after_time)
    } else if checked.is_err() {
        (Err(checked.unwrap_err()), after_time)
    } else if cmd == 3 || cmd == 4 {
        requeue_spec(data, log, a, limit, private, cmd == 4)
    } else if cmd == 5 {
        wake_op_spec(data, log, a, limit, private)
    } else if private && wake && addr >= limit {
        (Err(14), log)
    } else if fetch && word.is_err() {
        (Err(word.unwrap_err()), reads)
    } else if wake {
        let count = if 1 <= value < 0x8000_0000 { value as usize } else { 1usize };
        (Ok(Prepared::Wake(key, bits, count)), reads)
    } else {
        let request = Request { identity: key, bits, expected: value,
            timeout: if timed { Some(duration.unwrap()) } else { None },
            absolute: cmd == 9, realtime: realtime_flag(flags) };
        (Ok(Prepared::Wait(request, word.unwrap())), reads)
    }
}

// The VM adapter keeps one root resident. Its two access decisions are
// inputs to the proof. Record attempted stores, including failed writes.
enum TidEvent {
    Store(usize, u32),
    Wake(usize, bool, u32, usize),
}

trait TidOps {
    spec fn events(&self) -> Seq<TidEvent>;
    spec fn writable(&self, address: usize) -> bool;
    spec fn shared(&self, address: usize) -> bool;

    fn store_tid(&mut self, address: usize, value: u32) -> (written: bool)
        ensures
            written == old(self).writable(address),
            final(self).shared(address) == old(self).shared(address),
            final(self).events() == old(self).events().push(TidEvent::Store(address, value));

    fn readable_shared_tid(&self, address: usize) -> (ok: bool)
        ensures ok == self.shared(address);

    fn wake_tid(&mut self, address: usize, private: bool, bits: u32, count: usize)
        ensures final(self).events() == old(self).events().push(
            TidEvent::Wake(address, private, bits, count));
}

spec fn exit_events<O: TidOps>(ops: &O, address: usize, owners: usize) -> Seq<TidEvent> {
    if owners > 1 && address != 0 {
        let attempt = ops.events().push(TidEvent::Store(address, 0));
        if address % 4 == 0 && (ops.writable(address) || ops.shared(address)) {
            attempt.push(TidEvent::Wake(address, false, 0xffff_ffff, 1))
        } else {
            attempt
        }
    } else {
        ops.events()
    }
}

proof fn aligned_word(address: usize)
    ensures (address & 3usize == 0) == (address % 4 == 0),
{
    assert((address & 3usize) == address % 4usize) by (bit_vector);
}

// One arbitrary reply per position, slot and address. A later read of
// the same address can return a different word, even in a circular list.
// No assumptions about list shape or successful memory accesses.
type Responses = spec_fn(int, usize, usize) -> (Result<usize, i32>, Result<u32, i32>, Result<(), i32>);
enum LockEvent {
    Link(usize, usize),
    Load(usize, usize),
    Store(usize, usize, u32),
    Wake(usize, usize, bool, u32, usize),
}

trait LockOps {
    spec fn lock_events(&self) -> Seq<LockEvent>;
    spec fn responses(&self) -> Responses;

    fn read_link(&mut self, slot: usize, address: usize) -> (out: Result<usize, i32>)
        ensures
            out == old(self).responses()(old(self).lock_events().len() as int, slot, address).0,
            final(self).responses() == old(self).responses(),
            final(self).lock_events() ==
                old(self).lock_events().push(LockEvent::Link(slot, address));

    fn read_lock(&mut self, slot: usize, address: usize) -> (out: Result<u32, i32>)
        ensures
            out == old(self).responses()(old(self).lock_events().len() as int, slot, address).1,
            final(self).responses() == old(self).responses(),
            final(self).lock_events() ==
                old(self).lock_events().push(LockEvent::Load(slot, address));

    fn write_lock(&mut self, slot: usize, address: usize, value: u32) -> (out: Result<(), i32>)
        ensures
            out == old(self).responses()(old(self).lock_events().len() as int, slot, address).2,
            final(self).responses() == old(self).responses(),
            final(self).lock_events() ==
                old(self).lock_events().push(LockEvent::Store(slot, address, value));

    fn wake_lock(&mut self, slot: usize, address: usize, private: bool, bits: u32, count: usize)
        ensures
            final(self).responses() == old(self).responses(),
            final(self).lock_events() == old(self).lock_events().push(
                LockEvent::Wake(slot, address, private, bits, count));
}

proof fn link_parts(link: usize)
    ensures
        (link & !1usize) as int == link as int - link % 2,
        (link & 1usize != 0) == (link % 2 == 1),
{
    assert((link & !1usize) == sub(link, link % 2usize)) by (bit_vector);
    assert((link & 1usize) == link % 2usize) by (bit_vector);
}

// Interpret the low tag by parity and add the signed offset over
// mathematical integers. Each branch specifies the entire ordered log.
spec fn release_effect(
    responses: Responses, start: Seq<LockEvent>,
    slot: usize, tid: u32, link: usize, offset: isize, pending: bool,
) -> (Result<(), i32>, Seq<LockEvent>) {
    let dest = link as int - link % 2 + offset as int;
    if dest < 0 || dest > usize::MAX as int {
        (Err(14), start)
    } else if dest % 4 != 0 {
        (Err(22), start)
    } else {
        let addr = dest as usize;
        let loaded = start.push(LockEvent::Load(slot, addr));
        let wake = LockEvent::Wake(slot, addr, false, 0xffff_ffff, 1);
        match responses(start.len() as int, slot, addr).1 {
            Err(e) => (Err(e), loaded),
            Ok(word) => {
                let waiters = word >= 0x8000_0000;
                let owner = word % 0x4000_0000;
                if owner == tid {
                    let value = if waiters { 0xc000_0000u32 } else { 0x4000_0000u32 };
                    let attempted = loaded.push(LockEvent::Store(slot, addr, value));
                    let result = responses(loaded.len() as int, slot, addr).2;
                    if let Err(e) = result {
                        (Err(e), attempted)
                    } else if waiters && link % 2 == 0 {
                        (Ok(()), attempted.push(wake))
                    } else {
                        (Ok(()), attempted)
                    }
                } else if link % 2 == 0 && pending && (owner == 0 || !waiters) {
                    (Ok(()), loaded.push(wake))
                } else {
                    (Ok(()), loaded)
                }
            },
        }
    }
}

spec fn untag(link: usize) -> usize {
    (link as int - link % 2) as usize
}

// One successful step consumes one unit, even for a duplicate pending
// entry. A fault on the successor does not erase the current operation.
#[verifier::opaque]
spec fn remaining(
    responses: Responses, log: Seq<LockEvent>, list: List, link: usize, budget: int,
) -> (Result<(), i32>, Seq<LockEvent>)
    decreases budget,
{
    let node = untag(link);
    let pending = untag(list.pending);
    if budget <= 0 || node == list.head {
        if pending == 0 {
            (Ok(()), log)
        } else {
            release_effect(responses, log, list.slot, list.tid, list.pending, list.offset, true)
        }
    } else {
        let next = responses(log.len() as int, list.slot, node).0;
        let fetched = log.push(LockEvent::Link(list.slot, node));
        let action = if node == pending {
            (Ok(()), fetched)
        } else {
            release_effect(responses, fetched, list.slot, list.tid, link, list.offset, false)
        };
        match (action.0, next) {
            (Err(e), _) => (Err(e), action.1),
            (_, Err(e)) => (Err(e), action.1),
            (Ok(_), Ok(successor)) =>
                remaining(responses, action.1, list, successor, budget - 1),
        }
    }
}

// The ABI stores a signed displacement in a native unsigned word.
spec fn displacement(raw: usize) -> int {
    if raw as int <= isize::MAX as int {
        raw as int
    } else {
        raw as int - usize::MAX as int - 1
    }
}

proof fn signed_offset(raw: usize)
    ensures (raw as isize) as int == displacement(raw),
{
    assert(usize::MAX as int == 2 * (isize::MAX as int) + 1);
    if raw > isize::MAX as usize {
        let max = usize::MAX;
        assert(max <= !0usize) by (bit_vector);
        assert((raw as isize) == sub(-1isize, sub(max, raw) as isize)) by (bit_vector)
            requires max == !0usize;
    }
}

spec fn list_effect(
    responses: Responses, start: Seq<LockEvent>, slot: usize, tid: u32, head: usize,
) -> (Result<(), i32>, Seq<LockEvent>) {
    let first = responses(start.len() as int, slot, head).0;
    let a = start.push(LockEvent::Link(slot, head));
    let second = (head as int + 8) as usize;
    let raw = responses(a.len() as int, slot, second).0;
    let b = a.push(LockEvent::Link(slot, second));
    let third = (head as int + 16) as usize;
    let pending = responses(b.len() as int, slot, third).0;
    let c = b.push(LockEvent::Link(slot, third));
    if head == 0 {
        (Ok(()), start)
    } else if let Err(e) = first {
        (Err(e), a)
    } else if head as int + 8 > usize::MAX as int {
        (Err(14), a)
    } else if let Err(e) = raw {
        (Err(e), b)
    } else if head as int + 16 > usize::MAX as int {
        (Err(14), b)
    } else if let Err(e) = pending {
        (Err(e), c)
    } else {
        let list = List { slot, tid, head, offset: displacement(raw.unwrap()) as isize, pending: pending.unwrap() };
        remaining(responses, c, list, first.unwrap(), 2048)
    }
}

// The independent contract interprets the owner as a number modulo
// 2^30. Only the high waiter flag may survive marking the word abandoned.
proof fn word_parts(word: u32)
    ensures
        (word & 0x3fff_ffffu32) == word % 0x4000_0000u32,
        (word & 0x8000_0000u32 != 0) == (word >= 0x8000_0000),
        ((word & 0x8000_0000u32) | 0x4000_0000u32) ==
            if word >= 0x8000_0000 { 0xc000_0000u32 } else { 0x4000_0000u32 },
{
    assert((word & 0x3fff_ffffu32) == word % 0x4000_0000u32) by (bit_vector);
    assert((word & 0x8000_0000u32 != 0) == (word >= 0x8000_0000u32)) by (bit_vector);
    assert(((word & 0x8000_0000u32) | 0x4000_0000u32) ==
        (if word >= 0x8000_0000u32 { 0xc000_0000u32 } else { 0x4000_0000u32 })) by (bit_vector);
}

spec fn capped(a: u64, b: u64) -> u64 {
    if a as int + b as int >= u64::MAX as int {
        u64::MAX
    } else {
        (a as int + b as int) as u64
    }
}

spec fn expired(d: Option<Deadline>, now: Clock) -> bool {
    match d {
        None => false,
        Some(bound) => bound.nanos as int <= now.monotonic as int
            + if bound.realtime { now.offset as int } else { 0int },
    }
}

spec fn at_time(wait: Wait, now: Clock) -> Wait {
    if wait.result.is_some() || !expired(wait.deadline, now) {
        wait
    } else {
        Wait { result: Some(Err(TIMEOUT)), ..wait }
    }
}

spec fn deadline_for(request: Request, now: Clock) -> Option<Deadline> {
    match request.timeout {
        None => None,
        Some(value) => Some(Deadline {
            nanos: if request.absolute { value } else { capped(value, now.monotonic) },
            realtime: request.realtime,
        }),
    }
}

spec fn enrollment(last: u64, request: Request, observed: u32, now: Clock)
    -> (Option<Wait>, u64, Result<usize, i32>)
{
    let end = deadline_for(request, now);
    if observed != request.expected || last == u64::MAX {
        (None, last, Err(AGAIN))
    } else if expired(end, now) {
        (None, last, Err(TIMEOUT))
    } else {
        let next = (last + 1) as u64;
        (Some(Wait {
            identity: request.identity,
            bits: request.bits,
            sequence: next,
            deadline: end,
            result: None,
        }), next, Err(RETRY))
    }
}

spec fn resumed(wait: Wait, now: Clock) -> (Option<Wait>, Result<usize, i32>) {
    match wait.result {
        Some(status) => (None, status),
        None => if expired(wait.deadline, now) {
            (None, Err(TIMEOUT))
        } else {
            (Some(wait), Err(RETRY))
        },
    }
}

struct Pending {
    futex: Option<Wait>,
    other: int,
}

struct Task {
    pending: Pending,
    other: int,
}

// The VM reader is a separate projection of the production Kernel.
// Record the user-read log at every sample, including on failing calls.
struct Kernel<O: Inputs> {
    current: usize,
    tasks: [Task; TASKS],
    futex_seq: u64,
    input: O,
    clock: Clock,
    samples: Ghost<Seq<Seq<Fetch>>>,
}

impl<O: Inputs> Kernel<O> {
    fn futex_clock(&mut self) -> (now: Clock)
        ensures
            now == old(self).clock,
            final(self).samples@ == old(self).samples@.push(old(self).input.reads()),
            *final(self) == (Kernel { samples: final(self).samples, ..*old(self) }),
    {
        self.samples = Ghost(self.samples@.push(self.input.reads()));
        self.clock
    }
}

spec fn turn<O: Inputs>(before: &Kernel<O>, after: &Kernel<O>, a: [usize; 6],
                        limit: usize, out: Result<usize, i32>) -> bool {
    let i = before.current;
    let original = before.tasks[i as int];
    let data = before.input.input();
    let log = before.input.reads();
    let now = before.clock;
    &&& after.current == i
    &&& after.clock == now
    &&& after.input.input() == data
    &&& after.samples@ == before.samples@.push(after.input.reads())
    &&& match original.pending.futex {
        Some(wait) => {
            let (saved, status) = resumed(wait, now);
            let pending = Pending { futex: saved, ..original.pending };
            &&& after.input == before.input
            &&& after.tasks@ == before.tasks@.update(i as int, Task { pending, ..original })
            &&& after.futex_seq == before.futex_seq
            &&& out == status
        },
        None => {
            let (request, reads) = prepare_spec(data, log, a, limit);
            &&& after.input.reads() == reads
            &&& applied(before.tasks@, after.tasks@, before.futex_seq, after.futex_seq,
                        i, request, now, out)
        },
    }
}

spec fn applied(before: Seq<Task>, after: Seq<Task>, base: u64, last: u64, slot: usize,
                prepared: Result<Prepared, i32>, now: Clock, result: Result<usize, i32>) -> bool {
    match prepared {
        Err(error) => result == Err(error) && before == after && base == last,
        Ok(Prepared::Wait(request, observed)) => {
            let (wait, next, status) = enrollment(base, request, observed, now);
            let task = before[slot as int];
            let saved = Pending { futex: wait, ..task.pending };
            result == status && last == next &&
                after == before.update(slot as int, Task { pending: saved, ..task })
        },
        Ok(Prepared::Wake(key, mask, count)) => {
            let fresh = sampled(before, now);
            result.is_ok() && last == base &&
                result.unwrap() as int == exact_count(fresh, key, mask, count) &&
                batch(fresh, after, key, mask, result.unwrap() as int)
        },
        Ok(Prepared::WakeOp(one, two, first, second)) =>
            result.is_ok() && last == base &&
            paired_wakes(sampled(before, now), after, one, two, first, second, result.unwrap()),
        Ok(Prepared::Requeue(source, destination, count, moves)) =>
            transferred(sampled(before, now), after, source, destination,
                        base, last, count, moves, result),
    }
}

proof fn symmetric_overlap(enrolled: u32, wake: u32)
    ensures (enrolled & wake != 0) == (wake & enrolled > 0),
{
    assert((enrolled & wake != 0) == (wake & enrolled > 0)) by (bit_vector);
}

spec fn eligible_sequence(wait: Option<Wait>, identity: Identity, bits: u32) -> Option<u64> {
    match wait {
        None => None,
        Some(w) => if w.result == None && w.identity == identity && (bits & w.bits) > 0 {
            Some(w.sequence)
        } else {
            None
        },
    }
}

spec fn score(tasks: Seq<Task>, slot: int, identity: Identity, bits: u32) -> Option<u64> {
    eligible_sequence(tasks[slot].pending.futex, identity, bits)
}

spec fn oldest(tasks: Seq<Task>, end: int, identity: Identity, bits: u32,
               winner: Option<(usize, u64)>) -> bool {
    match winner {
        None => forall |i: int| 0 <= i < end ==> #[trigger] score(tasks, i, identity, bits) == None,
        Some((slot, sequence)) => {
            &&& 0 <= slot < end
            &&& score(tasks, slot as int, identity, bits) == Some(sequence)
            &&& forall |i: int| 0 <= i < end && #[trigger] score(tasks, i, identity, bits).is_some() ==> {
                let next = score(tasks, i, identity, bits).unwrap();
                sequence < next || sequence == next && slot <= i
            }
        },
    }
}

proof fn advance(tasks: Seq<Task>, slot: usize, identity: Identity, bits: u32,
                 before: Option<(usize, u64)>, after: Option<(usize, u64)>)
    requires
        oldest(tasks, slot as int, identity, bits, before),
        after == match score(tasks, slot as int, identity, bits) {
            Some(sequence) if before.is_none() || sequence < before.unwrap().1 => Some((slot, sequence)),
            _ => before,
        },
    ensures oldest(tasks, slot as int + 1, identity, bits, after),
{
    let current = score(tasks, slot as int, identity, bits);
    match after {
        None => {
            assert(before.is_none() && current.is_none());
            assert forall |i: int| 0 <= i < slot as int + 1 implies
                #[trigger] score(tasks, i, identity, bits) == None by {
                if i != slot { assert(i < slot); }
            }
        },
        Some((winner, sequence)) => {
            assert(0 <= winner < slot as int + 1);
            assert(score(tasks, winner as int, identity, bits) == Some(sequence));
            assert forall |i: int| 0 <= i < slot as int + 1
                && #[trigger] score(tasks, i, identity, bits).is_some() implies {
                    let next = score(tasks, i, identity, bits).unwrap();
                    sequence < next || sequence == next && winner <= i
                } by {
                if winner == slot {
                    if i < slot {
                        assert(before.is_some());
                        let old = before.unwrap();
                        assert(old.1 < score(tasks, i, identity, bits).unwrap()
                               || old.1 == score(tasks, i, identity, bits).unwrap() && old.0 <= i);
                        assert(sequence < old.1);
                    } else {
                        assert(i == slot);
                    }
                } else {
                    assert(after == before);
                    if i == slot {
                        assert(sequence <= current.unwrap());
                    } else {
                        assert(i < slot);
                    }
                }
            }
        },
    }
}

spec fn sample_task(task: Task, now: Clock) -> Task {
    match task.pending.futex {
        None => task,
        Some(wait) => Task {
            pending: Pending { futex: Some(at_time(wait, now)), ..task.pending },
            ..task
        },
    }
}

spec fn sampled(tasks: Seq<Task>, now: Clock) -> Seq<Task> {
    Seq::new(tasks.len(), |i: int| sample_task(tasks[i], now))
}

spec fn candidates(tasks: Seq<Task>, identity: Identity, bits: u32) -> Set<int> {
    set_int_range(0, tasks.len() as int).filter(|i: int| ready(tasks, i, identity, bits))
}

spec fn exact_count(tasks: Seq<Task>, identity: Identity, bits: u32, limit: usize) -> int {
    let available = candidates(tasks, identity, bits).len() as int;
    if limit <= available { limit as int } else { available }
}

proof fn subset_count(a: Set<int>, b: Set<int>)
    requires a.subset_of(b),
    ensures a.len() <= b.len(),
    decreases a.len(),
{
    if a.len() != 0 {
        let i = a.choose();
        assert(b.contains(i));
        subset_count(a.remove(i), b.remove(i));
    }
}

proof fn batch_count(start: Seq<Task>, end: Seq<Task>, identity: Identity, bits: u32,
                    limit: usize, delivered: usize)
    requires
        batch(start, end, identity, bits, delivered as int),
        delivered <= limit,
        delivered < limit ==> oldest(end, TASKS as int, identity, bits, None),
    ensures delivered == exact_count(start, identity, bits, limit),
{
    let slots = changed(start, end);
    let active = candidates(start, identity, bits);
    subset_count(slots, active);
    if delivered < limit {
        assert forall |i: int| #[trigger] active.contains(i) implies slots.contains(i) by {
            if !slots.contains(i) {
                assert(start[i] == end[i]);
                assert(score(end, i, identity, bits).is_none());
            }
        }
        assert(slots =~= active);
    }
}

spec fn completed(task: Task) -> Task {
    let wait = task.pending.futex.unwrap();
    Task {
        pending: Pending { futex: Some(Wait { result: Some(Ok(0)), ..wait }), ..task.pending },
        ..task
    }
}

spec fn published(before: Seq<Task>, after: Seq<Task>, winner: Option<(usize, u64)>) -> bool {
    match winner {
        None => after == before,
        Some((slot, _)) => after == before.update(slot as int, completed(before[slot as int])),
    }
}

spec fn changed(before: Seq<Task>, after: Seq<Task>) -> Set<int> {
    set_int_range(0, before.len() as int).filter(|i: int| before[i] != after[i])
}

spec fn ready(tasks: Seq<Task>, i: int, identity: Identity, bits: u32) -> bool {
    score(tasks, i, identity, bits).is_some()
}

spec fn precedes(tasks: Seq<Task>, i: int, j: int, identity: Identity, bits: u32) -> bool {
    let a = score(tasks, i, identity, bits).unwrap();
    let b = score(tasks, j, identity, bits).unwrap();
    a < b || a == b && i < j
}

spec fn batch(start: Seq<Task>, now: Seq<Task>, identity: Identity, bits: u32, n: int) -> bool {
    let slots = changed(start, now);
    &&& start.len() == TASKS
    &&& now.len() == start.len()
    &&& n == slots.len()
    &&& forall |i: int| #[trigger] slots.contains(i) ==> {
        &&& 0 <= i < TASKS
        &&& ready(start, i, identity, bits)
        &&& now[i] == completed(start[i])
    }
    &&& forall |i: int, j: int| #![trigger slots.contains(i), ready(now, j, identity, bits)]
        slots.contains(i) && 0 <= j < TASKS && ready(now, j, identity, bits)
        ==> precedes(start, i, j, identity, bits)
}

proof fn empty_batch(tasks: Seq<Task>, identity: Identity, bits: u32)
    requires tasks.len() == TASKS,
    ensures batch(tasks, tasks, identity, bits, 0),
{
    assert(changed(tasks, tasks) =~= Set::<int>::empty());
}

proof fn extend_batch(start: Seq<Task>, before: Seq<Task>, after: Seq<Task>,
                      identity: Identity, bits: u32, n: usize, winner: Option<(usize, u64)>)
    requires
        batch(start, before, identity, bits, n as int),
        oldest(before, TASKS as int, identity, bits, winner),
        published(before, after, winner),
        winner.is_some(),
    ensures batch(start, after, identity, bits, n as int + 1),
{
    let k = winner.unwrap().0 as int;
    let prior = changed(start, before);
    let next = changed(start, after);
    assert(0 <= k < TASKS);
    assert(ready(before, k, identity, bits));
    if prior.contains(k) {
        assert(before[k] == completed(start[k]));
        assert(!ready(before, k, identity, bits));
    }
    assert(!prior.contains(k));
    assert(start[k] == before[k]);
    assert(after[k] != before[k]);
    assert(next =~= prior.insert(k));
    assert(next.len() == prior.len() + 1);
    assert forall |i: int| #[trigger] next.contains(i) implies {
        &&& 0 <= i < TASKS
        &&& ready(start, i, identity, bits)
        &&& after[i] == completed(start[i])
    } by {
        if i != k {
            assert(prior.contains(i));
            assert(after[i] == before[i]);
        }
    }
    assert forall |i: int, j: int| #![trigger next.contains(i), ready(after, j, identity, bits)]
        next.contains(i) && 0 <= j < TASKS && ready(after, j, identity, bits)
        implies precedes(start, i, j, identity, bits) by {
        assert(!ready(after, k, identity, bits));
        assert(j != k);
        assert(ready(before, j, identity, bits));
        if i != k {
            assert(prior.contains(i));
            assert(precedes(start, i, j, identity, bits));
        } else {
            if prior.contains(j) {
                assert(before[j] == completed(start[j]));
                assert(!ready(before, j, identity, bits));
            }
            assert(start[j] == before[j]);
            assert(score(before, j, identity, bits).is_some());
            assert(precedes(before, k, j, identity, bits));
        }
    }
}


// Requeue counts the eligible source slots after the same expiration
// sweep as a wake. The prefix count is independent of enrollment order.
spec fn prefix(tasks: Seq<Task>, source: Identity, end: int) -> Set<int> {
    set_int_range(0, end).filter(|i: int| ready(tasks, i, source, u32::MAX))
}

proof fn empty_prefix(tasks: Seq<Task>, source: Identity)
    ensures prefix(tasks, source, 0).len() == 0,
{
    assert(prefix(tasks, source, 0) =~= Set::<int>::empty());
}

proof fn count_next(tasks: Seq<Task>, source: Identity, slot: usize, found: bool)
    requires slot < tasks.len(), found == ready(tasks, slot as int, source, u32::MAX),
    ensures prefix(tasks, source, slot as int + 1).len()
        == prefix(tasks, source, slot as int).len() + if found { 1int } else { 0int },
{
    let old = prefix(tasks, source, slot as int);
    let next = prefix(tasks, source, slot as int + 1);
    if found {
        assert(!old.contains(slot as int));
        assert(next =~= old.insert(slot as int));
    } else {
        assert(next =~= old);
    }
}

proof fn has_winner(tasks: Seq<Task>, source: Identity, selected: Option<(usize, u64)>)
    requires
        tasks.len() == TASKS,
        candidates(tasks, source, u32::MAX).len() > 0,
        oldest(tasks, TASKS as int, source, u32::MAX, selected),
    ensures
        selected.is_some(),
        selected.unwrap().0 < TASKS,
        tasks[selected.unwrap().0 as int].pending.futex.is_some(),
{
    if selected.is_none() {
        let slots = candidates(tasks, source, u32::MAX);
        let i = slots.choose();
        assert(slots.contains(i));
        assert(score(tasks, i, source, u32::MAX).is_none());
    }
}

proof fn disjoint_count(a: Set<int>, b: Set<int>)
    requires a.disjoint(b),
    ensures a.union(b).len() == a.len() + b.len(),
    decreases a.len(),
{
    if a.len() == 0 {
        assert(a.union(b) =~= b);
    } else {
        let k = a.choose();
        assert(a.contains(k));
        let rest = a.remove(k);
        assert(rest.disjoint(b));
        disjoint_count(rest, b);
        assert(!rest.union(b).contains(k));
        assert(a.union(b) =~= rest.union(b).insert(k));
    }
}

proof fn after_wake(start: Seq<Task>, after: Seq<Task>, source: Identity, woken: usize)
    requires batch(start, after, source, u32::MAX, woken as int),
    ensures candidates(after, source, u32::MAX).len() + woken
        == candidates(start, source, u32::MAX).len(),
{
    let prior = candidates(start, source, u32::MAX);
    let done = changed(start, after);
    let remaining = candidates(after, source, u32::MAX);
    assert forall |i: int| #[trigger] done.contains(i) implies
        prior.contains(i) && !remaining.contains(i) by {
        assert(after[i] == completed(start[i]));
    }
    // A slot absent from the change set retains its exact wait state.
    assert forall |i: int| #[trigger] prior.contains(i)
        == (done.contains(i) || remaining.contains(i)) by {
        if 0 <= i < TASKS && !done.contains(i) {
            assert(start[i] == after[i]);
            assert(ready(start, i, source, u32::MAX) == ready(after, i, source, u32::MAX));
        }
    }
    assert(prior =~= done.union(remaining));
    assert(done.disjoint(remaining));
    disjoint_count(done, remaining);
}

spec fn moved_task(task: Task, destination: Identity, sequence: u64) -> Task {
    let wait = task.pending.futex.unwrap();
    Task {
        pending: Pending {
            futex: Some(Wait { identity: destination, sequence, ..wait }),
            ..task.pending
        },
        ..task
    }
}

spec fn stamp(t: Task) -> u64 {
    t.pending.futex.unwrap().sequence
}

// Exactly last-base slots changed. Each selected slot now has the new
// key and an increasing sequence from the reserved interval. The entire
// remaining task record, including the deadline and mask, is unchanged.
spec fn relocated(start: Seq<Task>, now: Seq<Task>, source: Identity, dest: Identity,
                  base: u64, last: u64) -> bool {
    let slots = changed(start, now);
    &&& start.len() == TASKS
    &&& now.len() == TASKS
    &&& base <= last
    &&& last as int - base as int == slots.len()
    &&& forall |i: int| #[trigger] slots.contains(i) ==> {
        &&& 0 <= i < TASKS
        &&& ready(start, i, source, u32::MAX)
        &&& base < stamp(now[i]) <= last
        &&& now[i] == moved_task(start[i], dest, stamp(now[i]))
    }
    &&& forall |i: int, j: int| #![trigger slots.contains(i), ready(now, j, source, u32::MAX)]
        slots.contains(i) && 0 <= j < TASKS && ready(now, j, source, u32::MAX)
        ==> precedes(start, i, j, source, u32::MAX)
    &&& forall |i: int, j: int| #![trigger slots.contains(i), slots.contains(j)]
        slots.contains(i) && slots.contains(j) && i != j ==>
        (precedes(start, i, j, source, u32::MAX) <==> stamp(now[i]) < stamp(now[j]))
}

proof fn empty_moves(tasks: Seq<Task>, source: Identity, dest: Identity, base: u64)
    requires tasks.len() == TASKS,
    ensures relocated(tasks, tasks, source, dest, base, base),
{
    assert(changed(tasks, tasks) =~= Set::<int>::empty());
}

proof fn extend_moves(start: Seq<Task>, before: Seq<Task>, after: Seq<Task>,
                      source: Identity, dest: Identity, base: u64, last: u64,
                      index: usize, selected: Option<(usize, u64)>)
    requires
        source != dest,
        base < last,
        relocated(start, before, source, dest, base, (last - 1) as u64),
        oldest(before, TASKS as int, source, u32::MAX, selected),
        selected.is_some(), selected.unwrap().0 == index,
        index < TASKS,
        after == before.update(index as int, moved_task(before[index as int], dest, last)),
    ensures
        relocated(start, after, source, dest, base, last),
        candidates(after, source, u32::MAX).len() + 1 == candidates(before, source, u32::MAX).len(),
{
    let k = index as int;
    let prior = changed(start, before);
    let next = changed(start, after);
    let active = candidates(before, source, u32::MAX);
    assert(ready(before, k, source, u32::MAX));
    if prior.contains(k) {
        assert(before[k] == moved_task(start[k], dest, stamp(before[k])));
        assert(!ready(before, k, source, u32::MAX));
    }
    assert(start[k] == before[k]);
    assert(!ready(after, k, source, u32::MAX));
    assert(active.contains(k));
    assert(candidates(after, source, u32::MAX) =~= active.remove(k));
    assert(next =~= prior.insert(k));
    assert(next.len() == prior.len() + 1);
    assert forall |i: int| #[trigger] next.contains(i) implies {
        &&& 0 <= i < TASKS
        &&& ready(start, i, source, u32::MAX)
        &&& base < stamp(after[i]) <= last
        &&& after[i] == moved_task(start[i], dest, stamp(after[i]))
    } by {
        if i != k {
            assert(prior.contains(i));
            assert(after[i] == before[i]);
        }
    }
    assert forall |i: int, j: int| #![trigger next.contains(i), ready(after, j, source, u32::MAX)]
        next.contains(i) && 0 <= j < TASKS && ready(after, j, source, u32::MAX)
        implies precedes(start, i, j, source, u32::MAX) by {
        assert(j != k);
        assert(ready(before, j, source, u32::MAX));
        if i != k {
            assert(prior.contains(i));
            assert(precedes(start, i, j, source, u32::MAX));
        } else {
            if prior.contains(j) {
                assert(before[j] == moved_task(start[j], dest, stamp(before[j])));
            }
            assert(start[j] == before[j]);
            assert(score(before, j, source, u32::MAX).is_some());
            assert(precedes(before, k, j, source, u32::MAX));
        }
    }
    assert forall |i: int, j: int| #![trigger next.contains(i), next.contains(j)]
        next.contains(i) && next.contains(j) && i != j implies
        (precedes(start, i, j, source, u32::MAX) <==> stamp(after[i]) < stamp(after[j])) by {
        if i == k {
            assert(prior.contains(j));
            assert(precedes(start, j, k, source, u32::MAX));
        } else if j == k {
            assert(prior.contains(i));
            assert(precedes(start, i, k, source, u32::MAX));
        } else {
            assert(prior.contains(i) && prior.contains(j));
        }
    }
}

spec fn nmove(start: Seq<Task>, source: Identity, wake: usize, limit: usize) -> int {
    let waiting = candidates(start, source, u32::MAX).len() as int;
    let remaining = waiting - exact_count(start, source, u32::MAX, wake);
    if remaining < limit { remaining } else { limit as int }
}

spec fn transferred(start: Seq<Task>, after: Seq<Task>, source: Identity, dest: Identity,
                    base: u64, last: u64, wake: usize, limit: usize, result: Result<usize, i32>) -> bool {
    let woken = exact_count(start, source, u32::MAX, wake);
    let moved = nmove(start, source, wake, limit);
    let end = base as int + if source == dest { 0int } else { moved };
    if end > u64::MAX {
        result == Err(AGAIN) && after == start && last == base
    } else {
        &&& result == Ok((woken + moved) as usize)
        &&& 0 <= woken + moved <= TASKS
        &&& last == end
        &&& exists |intermediate: Seq<Task>|
            #[trigger] batch(start, intermediate, source, u32::MAX, woken)
            && relocated(intermediate, after, source, dest, base, last)
    }
}

proof fn finish_transfer(start: Seq<Task>, middle: Seq<Task>, after: Seq<Task>,
                         source: Identity, dest: Identity, base: u64, last: u64,
                         wake: usize, limit: usize, woken: usize, moved: usize)
    requires
        woken == exact_count(start, source, u32::MAX, wake),
        moved == nmove(start, source, wake, limit),
        woken as int + moved as int <= TASKS,
        last == base as int + if source == dest { 0int } else { moved as int },
        batch(start, middle, source, u32::MAX, woken as int),
        relocated(middle, after, source, dest, base, last),
    ensures
        transferred(start, after, source, dest, base, last, wake, limit,
                    Ok((woken + moved) as usize)),
{
    assert(batch(start, middle, source, u32::MAX, exact_count(start, source, u32::MAX, wake)));
}

// Two successful enrollments sharing one counter never acquire the same
// sequence, even if all their other fields and clock samples are equal.
fn enroll_twice(last: &mut u64, first: Request, second: Request, observed: u32, now: Clock)
    -> (out: (Option<Wait>, Option<Wait>))
    ensures
        out.0.is_some() && out.1.is_some() ==> out.0.unwrap().sequence < out.1.unwrap().sequence,
        out.1.is_some() ==> out.1.unwrap().sequence == *final(last),
        *final(last) >= *old(last),
{
    let mut a = None;
    let mut b = None;
    let _ = enroll(&mut a, last, first, observed, now);
    let _ = enroll(&mut b, last, second, observed, now);
    (a, b)
}

// Once a wake has selected a task, even an arbitrarily later clock
// observation returns that success and consumes the enrollment.
fn consume_winner(tasks: &mut [Task; TASKS], identity: Identity, bits: u32, later: Clock)
    -> (out: Option<Result<usize, i32>>)
    ensures out.is_some() ==> out == Some(Ok(0)),
{
    let winner = wake_one(tasks, identity, bits);
    if let Some((slot, _)) = winner {
        let mut wait = tasks[slot].pending.futex;
        let done = resume(&mut wait, later);
        assert(wait.is_none());
        tasks[slot].pending.futex = wait;
        Some(done)
    } else {
        None
    }
}

fn wake_twice(tasks: &mut [Task; TASKS], identity: Identity, bits: u32,
              next_identity: Identity, next_bits: u32)
    -> (out: (Option<(usize, u64)>, Option<(usize, u64)>))
    ensures match out {
        (Some((first, _)), Some((second, _))) => first != second,
        _ => true,
    },
{
    let first = wake_one(tasks, identity, bits);
    let ghost after_first = tasks@;
    if let Some((slot, _)) = first {
        assert(score(after_first, slot as int, next_identity, next_bits).is_none());
    }
    let second = wake_one(tasks, next_identity, next_bits);
    (first, second)
}

} // verus!
