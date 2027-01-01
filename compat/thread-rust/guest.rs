// SPDX-License-Identifier: MIT
//! Shared start, bounded work queues, a reusable barrier and per-thread cleanup.

use std::cell::Cell;
use std::env;
use std::panic::{self, AssertUnwindSafe};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Barrier, OnceLock};
use std::thread;

const BATCHES: usize = 3;
const WORKERS: usize = 3;
const ROUNDS: usize = 4;
const ITEMS: usize = 64;
const STACK_BYTES: usize = 128 * 1024;
const EXPECTED_CHECKSUM: u64 = 12_595_410_752;

type Job = [u16; ITEMS];
type Reply = (Option<[u32; ITEMS]>, bool);

static TLS_DROPS: [AtomicUsize; BATCHES * WORKERS] =
    [const { AtomicUsize::new(0) }; BATCHES * WORKERS];

struct WorkerTls(Cell<Option<(usize, usize)>>);

impl Drop for WorkerTls {
    fn drop(&mut self) {
        if let Some((slot, _)) = self.0.get() {
            TLS_DROPS[slot].fetch_add(1, Ordering::Relaxed);
        }
    }
}

thread_local! {
    static WORKER_TLS: WorkerTls = const { WorkerTls(Cell::new(None)) };
}

fn job(batch: usize, worker: usize, round: usize) -> Job {
    std::array::from_fn(|item| {
        ((batch * 977 + worker * 179 + round * 31 + item * 67) % 4093) as u16
    })
}

fn work(
    start: &OnceLock<bool>,
    barrier: &Barrier,
    slot: usize,
    jobs: Receiver<Job>,
    replies: SyncSender<Reply>,
) {
    // A failed startup releases every spawned worker before any enters the barrier.
    if !*start.wait() {
        return;
    }

    for round in 0..ROUNDS {
        // Even a failed round must reach the barrier and report its result.
        let reply = panic::catch_unwind(AssertUnwindSafe(|| {
            let input = jobs.recv().ok()?;
            WORKER_TLS.with(|local| {
                let previous = local.0.replace(Some((slot, round)));
                let expected = round.checked_sub(1).map(|prior| (slot, prior));
                if previous != expected {
                    return None;
                }

                Some(input.map(|value| {
                    let value = u32::from(value);
                    value * value + 17 * value + 31
                }))
            })
        }))
        .ok()
        .flatten();

        let leader = barrier.wait().is_leader();
        let _ = replies.send((reply, leader));
    }
}

fn check_reply(input: Job, output: [u32; ITEMS]) -> Option<u64> {
    input
        .into_iter()
        .zip(output)
        .try_fold(0, |sum, (value, result)| {
            let value = u32::from(value);
            (result.checked_sub(31) == Some(value * (value + 17)))
                .then_some(sum + u64::from(result))
        })
}

fn batch(batch: usize) -> Result<u64, &'static str> {
    let start = OnceLock::new();
    let barrier = Barrier::new(WORKERS);
    thread::scope(|scope| {
        let mut workers = Vec::with_capacity(WORKERS);
        let startup = (|| {
            for worker in 0..WORKERS {
                let (send, jobs) = mpsc::sync_channel(1);
                let (replies, receive) = mpsc::sync_channel(1);

                send.try_send(job(batch, worker, 0))
                    .map_err(|_| "prefill failed")?;
                if !matches!(
                    send.try_send(job(batch, worker, 1)),
                    Err(TrySendError::Full(_))
                ) {
                    return Err("job channel did not apply backpressure");
                }

                let start = &start;
                let barrier = &barrier;
                let slot = batch * WORKERS + worker;
                let handle = thread::Builder::new()
                    .stack_size(STACK_BYTES)
                    .spawn_scoped(scope, move || work(start, barrier, slot, jobs, replies))
                    .map_err(|_| "worker spawn failed")?;
                workers.push((send, receive, handle));
            }
            Ok(())
        })();

        start.get_or_init(|| startup.is_ok());
        startup?;

        let mut checksum = 0;
        let mut valid = true;
        for round in 0..ROUNDS {
            if round != 0 {
                for (worker, (send, _, _)) in workers.iter().enumerate() {
                    valid &= send.send(job(batch, worker, round)).is_ok();
                }
            }

            // Drain all replies and join all workers even when a check fails.
            let mut leaders = 0;
            for (worker, (_, receive, _)) in workers.iter().enumerate() {
                if let Ok((output, leader)) = receive.recv() {
                    leaders += usize::from(leader);
                    if let Some(sum) =
                        output.and_then(|data| check_reply(job(batch, worker, round), data))
                    {
                        checksum += sum;
                        continue;
                    }
                }
                valid = false;
            }
            valid &= leaders == 1;
        }

        for (_, _, handle) in workers {
            valid &= handle.join().is_ok();
        }
        valid
            .then_some(checksum)
            .ok_or("worker output or barrier check failed")
    })
}

fn run() -> Result<(), &'static str> {
    let mut checksum = 0;
    let mut tls = 0;
    for index in 0..BATCHES {
        checksum += batch(index)?;
        for slot in &TLS_DROPS[index * WORKERS..(index + 1) * WORKERS] {
            let drops = slot.load(Ordering::Relaxed);
            if drops != 1 {
                return Err("worker TLS destructor count was not one");
            }
            tls += drops;
        }
    }
    if checksum != EXPECTED_CHECKSUM {
        return Err("workload checksum mismatch");
    }

    let full = BATCHES * WORKERS;
    println!(
        "KERUBA-PTHREAD 01 STEP 01 rust-scoped batches={BATCHES} workers={WORKERS} rounds={ROUNDS} full={full} tls={tls} checksum={checksum}"
    );
    Ok(())
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("01")) || args.next().is_some() {
        eprintln!("usage: guest 01");
        return ExitCode::FAILURE;
    }

    println!("KERUBA-PTHREAD 01 BEGIN rust-scoped");
    match run() {
        Ok(()) => {
            println!("KERUBA-PTHREAD 01 PASS rust-scoped");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("rust-scoped: {error}");
            ExitCode::FAILURE
        }
    }
}
