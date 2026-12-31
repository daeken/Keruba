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
        assert_eq!(
            query(&mut kernel, GETRES, clock),
            NS_PER_SEC.div_ceil(memory::counter_hz())
        );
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
