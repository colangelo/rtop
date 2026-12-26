// rtop, Apache-2.0; original, not ported.

//! The kernel's performance counters, written from the manual of perf_event_open(2): only what a pmu outside of the cpus
//! needs, whose counters belong to no process.

use std::ffi::{c_int, c_long, c_void};

use super::intel::{Perf, Place};

#[cfg(target_arch = "x86_64")]
const SYS_PERF_EVENT_OPEN: c_long = 298;
#[cfg(not(target_arch = "x86_64"))]
const SYS_PERF_EVENT_OPEN: c_long = 241;

const PERF_FORMAT_TOTAL_TIME_ENABLED: u64 = 1 << 0;
const PERF_FORMAT_GROUP: u64 = 1 << 3;
/// The 26th of the one-bit fields: `clockid` counts
const USE_CLOCKID: u64 = 1 << 25;
const CLOCK_MONOTONIC: i32 = 1;
const EINVAL: i32 = 22;
const SC_NPROCESSORS_CONF: c_int = 83;

/// `perf_event_attr` in its fourth version, of 96 bytes, the first with a clock. The kernel takes the rest as 0
#[repr(C)]
#[derive(Default)]
struct Attributes {
    kind: u32,
    size: u32,
    config: u64,
    sample_period: u64,
    sample_type: u64,
    read_format: u64,
    flags: u64,
    wakeup_events: u32,
    bp_type: u32,
    config1: u64,
    config2: u64,
    branch_sample_type: u64,
    sample_regs_user: u64,
    sample_stack_user: u32,
    clockid: i32,
}

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn read(fd: c_int, buffer: *mut c_void, size: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn sysconf(name: c_int) -> c_long;
}

pub struct Kernel;

impl Perf for Kernel {
    /// Such a counter belongs to a cpu, and the pmu says EINVAL to all but its own. Each argument is as in btop, which
    /// the row 11-calls of the Linux rig compares
    fn open(&self, kind: u64, config: u64, place: Place) -> Result<i32, i32> {
        let attributes = Attributes {
            kind: kind as u32,
            size: size_of::<Attributes>() as u32,
            config,
            read_format: if place == Place::Leader {
                PERF_FORMAT_TOTAL_TIME_ENABLED | PERF_FORMAT_GROUP
            } else {
                PERF_FORMAT_TOTAL_TIME_ENABLED
            },
            flags: USE_CLOCKID,
            clockid: CLOCK_MONOTONIC,
            ..Attributes::default()
        };
        // all of the machine's, not only those that rtop may run on
        // SAFETY: only reads a number
        let cpus = unsafe { sysconf(SC_NPROCESSORS_CONF) }.max(1);
        let mut error = EINVAL;
        for cpu in 0..cpus {
            let every_process: c_long = -1;
            let leader = match place {
                Place::After(leader) => leader.into(),
                _ => -1 as c_long,
            };
            // SAFETY: the kernel reads the 96 bytes that <size> names
            let fd = unsafe {
                syscall(
                    SYS_PERF_EVENT_OPEN,
                    &raw const attributes,
                    every_process,
                    cpu,
                    leader,
                    0 as c_long,
                )
            };
            if fd >= 0 {
                return Ok(fd as i32);
            }
            error = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if error != EINVAL {
                break;
            }
        }
        Err(error)
    }

    /// The group's answer: how many values, the time enabled, the values
    fn read(&self, leader: i32, values: &mut [u64]) -> Option<u64> {
        let mut buffer = [0u64; 66];
        let answer = buffer.get_mut(..values.len() + 2)?;
        let size = size_of_val(answer);
        // SAFETY: the kernel writes at most <size> bytes into the buffer
        let got = unsafe { read(leader, answer.as_mut_ptr().cast(), size) };
        (got == size as isize).then(|| {
            values.copy_from_slice(&answer[2..]);
            answer[1]
        })
    }

    fn close(&self, fd: i32) {
        // SAFETY: a counter of ours that nobody reads after this
        unsafe { close(fd) };
    }
}
