use super::*;
use crate::test_support::{USER, kernel};
use keruba_linux::layout::PAGE;

const GETTIME: (usize, usize) = (113, 228);
const GETRES: (usize, usize) = (114, 229);

fn syscall(k: &mut Kernel<'_>, nr: (usize, usize), clock: i32, arg: usize) -> Result<usize, i32> {
    crate::test_support::syscall(k, nr, [clock as usize, arg, 0, 0, 0, 0])
}

fn query(kernel: &mut Kernel<'_>, nr: (usize, usize), clock: i32) -> u64 {
    assert_eq!(syscall(kernel, nr, clock, USER), Ok(0));
    let mut bytes = [0; 16];
    kernel.copyin(USER, &mut bytes).unwrap();
    decode_time(&bytes, 1).unwrap()
}

#[test]
fn clock_queries_use_the_correct_time_base_and_report_coarse_quantization() {
    let mut ram = [0; PAGE];
    let mut kernel = kernel(&mut ram);
    kernel.realtime_offset = 37 * NS_PER_SEC + 123_456;
    let monotonic = memory::nanos();
    let realtime = monotonic + kernel.realtime_offset;
    let tick = NS_PER_SEC.div_ceil(memory::counter_hz());

    for (clock, time) in [
        (CLOCK_REALTIME, realtime),
        (CLOCK_REALTIME_ALARM, realtime),
        (CLOCK_MONOTONIC, monotonic),
        (CLOCK_MONOTONIC_RAW, monotonic),
        (CLOCK_BOOTTIME, monotonic),
        (CLOCK_BOOTTIME_ALARM, monotonic),
    ] {
        assert_eq!(query(&mut kernel, GETTIME, clock), time);
        assert_eq!(query(&mut kernel, GETRES, clock), tick);
    }

    for (clock, time) in [
        (CLOCK_REALTIME_COARSE, realtime),
        (CLOCK_MONOTONIC_COARSE, monotonic),
    ] {
        let resolution = query(&mut kernel, GETRES, clock);
        assert_eq!(resolution, COARSE_QUANTUM_NS);
        let sample = query(&mut kernel, GETTIME, clock);
        assert_eq!(sample % resolution, 0);
        assert!(sample <= time && time - sample < resolution);
    }
}

#[test]
fn clock_cpu_queries_include_only_the_callers_user_and_kernel_time() {
    let mut ram = [0; PAGE];
    let mut kernel = kernel(&mut ram);
    kernel.task_mut().usage.charge_user(100, 356);
    kernel.task_mut().usage.charge_kernel(memory::nanos() - 513);
    kernel.tasks[1].state = State::Live;
    kernel.tasks[1].tid = 2;
    kernel.tasks[1].group = kernel.processes.insert(1, crate::Process::new(2, 1));
    kernel.tasks[1].usage.charge_user(0, 10_000);

    for clock in [CLOCK_PROCESS_CPUTIME_ID, CLOCK_THREAD_CPUTIME_ID] {
        assert_eq!(query(&mut kernel, GETTIME, clock), 256 + 513);
        assert_eq!(query(&mut kernel, GETRES, clock), 1);
    }
}

#[test]
fn clock_query_support_does_not_admit_alarm_timers_or_unsupported_writes() {
    let mut ram = [0; PAGE];
    let mut kernel = kernel(&mut ram);
    for clock in [
        CLOCK_PROCESS_CPUTIME_ID,
        CLOCK_THREAD_CPUTIME_ID,
        CLOCK_REALTIME_COARSE,
        CLOCK_MONOTONIC_COARSE,
        CLOCK_REALTIME_ALARM,
        CLOCK_BOOTTIME_ALARM,
    ] {
        assert_eq!(syscall(&mut kernel, GETRES, clock, 0), Ok(0));
        assert_eq!(syscall(&mut kernel, GETTIME, clock, 0), Err(14));
        assert_eq!(syscall(&mut kernel, (112, 227), clock, 0), Err(EINVAL));
        assert_eq!(syscall(&mut kernel, (115, 230), clock, 0), Err(EINVAL));
        let timer_error = if matches!(clock, CLOCK_REALTIME_ALARM | CLOCK_BOOTTIME_ALARM) {
            EPERM
        } else {
            EINVAL
        };
        assert_eq!(syscall(&mut kernel, (85, 283), clock, 0), Err(timer_error));
    }
    for clock in [-1, 10, i32::MAX] {
        assert_eq!(syscall(&mut kernel, GETRES, clock, 0), Err(EINVAL));
        assert_eq!(syscall(&mut kernel, GETTIME, clock, USER), Err(EINVAL));
    }
}

fn cpu_clock(id: i32, mode: i32) -> i32 {
    (!id << 3) | mode
}

fn absent(k: &mut Kernel<'_>, clock: i32) {
    for op in [GETTIME, GETRES] {
        for out in [0, USER] {
            assert_eq!(syscall(k, op, clock, out), Err(EINVAL));
        }
    }
}

#[test]
fn negative_clocks_select_user_or_total_time_and_validate_even_without_output() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    k.task_mut().usage.charge_user(10, 270);
    k.task_mut().usage.charge_kernel(memory::nanos() - 101);
    for owner in [0, 1] {
        for scope in [0, 4] {
            for (mode, time, res) in [(0, 361, 4_000_000), (1, 260, 4_000_000), (2, 361, 1)] {
                let id = cpu_clock(owner, mode | scope);
                assert_eq!(query(&mut k, GETTIME, id), time);
                assert_eq!(query(&mut k, GETRES, id), res);
                assert_eq!(syscall(&mut k, GETRES, id, 0), Ok(0));
                assert_eq!(syscall(&mut k, GETTIME, id, 0), Err(14));
                assert_eq!(syscall(&mut k, GETRES, id, USER + PAGE - 15), Err(14));
            }
            absent(&mut k, cpu_clock(owner, scope | 3));
        }
    }
    absent(&mut k, i32::MIN);
    absent(&mut k, cpu_clock(57, 6));
}

#[test]
fn sibling_clocks_follow_live_tids_and_the_process_retains_each_departure_once() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let clone = [0x3d0f00, USER + PAGE, USER + 64, USER + 128, USER + 68, 0];
    k.task_mut().usage.charge_user(0, 100);
    assert_eq!(k.process_call(220, clone), Ok(2));
    k.tasks[1].usage.charge_user(0, 200);
    k.tasks[1].usage.charge_kernel(memory::nanos() - 300);
    assert_eq!(query(&mut k, GETTIME, cpu_clock(2, 5)), 200);
    assert_eq!(query(&mut k, GETTIME, cpu_clock(2, 6)), 500);
    assert_eq!(query(&mut k, GETTIME, CLOCK_THREAD_CPUTIME_ID), 100);
    assert_eq!(query(&mut k, GETTIME, CLOCK_PROCESS_CPUTIME_ID), 600);
    absent(&mut k, cpu_clock(2, 2));

    k.current = 1;
    assert_eq!(query(&mut k, GETTIME, cpu_clock(1, 6)), 100);
    assert_eq!(query(&mut k, GETTIME, cpu_clock(0, 6)), 500);
    assert_eq!(query(&mut k, GETTIME, cpu_clock(2, 2)), 600);
    assert_eq!(syscall(&mut k, GETRES, cpu_clock(2, 2), 0), Err(EINVAL));
    assert_eq!(k.process_call(93, [0; 6]), Err(crate::RESUME));
    k.current = 0;
    absent(&mut k, cpu_clock(2, 6));
    assert_eq!(k.process_call(220, clone), Ok(3));
    assert_eq!(k.find_tid(3), Some(1));
    absent(&mut k, cpu_clock(2, 6));
    assert_eq!(query(&mut k, GETTIME, cpu_clock(3, 6)), 0);
    assert_eq!(query(&mut k, GETTIME, cpu_clock(1, 1)), 300);
    assert_eq!(query(&mut k, GETTIME, cpu_clock(1, 2)), 600);
    k.current = 1;
    assert_eq!(k.process_call(93, [0; 6]), Err(crate::RESUME));
    k.current = 0;
    absent(&mut k, cpu_clock(3, 6));
    assert_eq!(query(&mut k, GETTIME, cpu_clock(1, 2)), 600);
}

#[test]
fn child_process_clock_is_readable_through_exit_until_parent_reaps_it() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    assert_eq!(k.process_call(220, [17, 0, 0, 0, 0, 0]), Ok(2));
    k.tasks[1].usage.charge_user(0, 500);
    absent(&mut k, cpu_clock(2, 6));
    assert_eq!(query(&mut k, GETTIME, cpu_clock(2, 2)), 500);
    k.current = 1;
    k.memory.activate(k.spaces[k.task().mm].space());
    k.exit_current(0);
    k.current = 0;
    k.memory.activate(k.spaces[k.task().mm].space());
    assert_eq!(query(&mut k, GETTIME, cpu_clock(2, 2)), 500);
    assert_eq!(k.process_call(260, [2, 0, 0, 0, 0, 0]), Ok(2));
    absent(&mut k, cpu_clock(2, 2));
    assert_eq!(query(&mut k, GETTIME, CLOCK_PROCESS_CPUTIME_ID), 0);
}
