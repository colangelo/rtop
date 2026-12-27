// rtop's own (not ported). Copyright 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! What rtop itself uses: CPU time, memory, threads and the cost of an update, for the panel behind its version.

use std::ffi::c_int;
use std::time::{Duration, Instant};

#[repr(C)]
struct Timespec {
    seconds: i64,
    nanos: i64,
}

#[cfg(target_os = "macos")]
const CLOCK_PROCESS_CPUTIME_ID: c_int = 12;
#[cfg(not(target_os = "macos"))]
const CLOCK_PROCESS_CPUTIME_ID: c_int = 2;
const RUSAGE_SELF: c_int = 0;
/// `ru_maxrss` is in bytes on macOS and in kilobytes on Linux
const PEAK_UNIT: u64 = if cfg!(target_os = "macos") { 1 } else { 1024 };

unsafe extern "C" {
    fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
    fn getrusage(who: c_int, usage: *mut [i64; 18]) -> c_int;
}

/// CPU time of all of rtop's threads, those that have ended too
pub fn cpu_time() -> Duration {
    clock(CLOCK_PROCESS_CPUTIME_ID)
}

/// What the system's clock of this number says; 0 where there is no such clock
pub fn clock(number: c_int) -> Duration {
    let mut time = Timespec {
        seconds: 0,
        nanos: 0,
    };
    // SAFETY: the call fills <time>, whose layout is that of struct timespec on 64-bit macOS and Linux.
    unsafe { clock_gettime(number, &mut time) };
    Duration::new(time.seconds as u64, time.nanos as u32)
}

/// The most memory that rtop ever had, in bytes
fn peak_memory() -> u64 {
    let mut usage = [0; 18];
    // SAFETY: struct rusage has 144 bytes on 64-bit macOS and Linux: two timevals of 16, then 14 longs, ru_maxrss first.
    unsafe { getrusage(RUSAGE_SELF, &mut usage) };
    usage[4] as u64 * PEAK_UNIT
}

/// Memory in bytes, as the process box counts it, and the number of threads
#[cfg(target_os = "macos")]
fn memory_and_threads() -> (u64, usize) {
    crate::collect::macos_proc::own_memory_and_threads()
}
#[cfg(not(target_os = "macos"))]
fn memory_and_threads() -> (u64, usize) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let value = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
    };
    (value("VmRSS:") * 1024, value("Threads:") as usize)
}

/// Counted while rtop runs; the clock of the CPU is read twice an update, which costs less than a microsecond
pub struct Usage {
    started: Instant,
    updates: u64,
    in_updates: Duration,
    /// When the share of a core was last worked out, with the CPU time of then
    since: (Instant, Duration),
    share: Option<f64>,
}

impl Default for Usage {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            updates: 0,
            in_updates: Duration::ZERO,
            since: (now, cpu_time()),
            share: None,
        }
    }
}

/// What the panel shows
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    /// Seconds since the start, those that the computer slept too
    pub seconds: u64,
    /// Percent of a core, over the last second or the last update, whichever is longer
    pub share: Option<f64>,
    /// The same since the start
    pub average: f64,
    pub cpu_time: Duration,
    pub memory: u64,
    pub peak: u64,
    pub updates: u64,
    /// CPU time of one update
    pub update: Duration,
    pub pid: u32,
    pub threads: usize,
}

fn percent(part: Duration, whole: Duration) -> f64 {
    100.0 * part.as_secs_f64() / whole.as_secs_f64().max(0.001)
}

impl Usage {
    /// An update has ended that began when the CPU time was <begin>
    pub fn updated(&mut self, begin: Duration) {
        let (now, cpu) = (Instant::now(), cpu_time());
        self.updates += 1;
        self.in_updates += cpu.saturating_sub(begin);
        let passed = now - self.since.0;
        // from update to update: between two of them rtop does next to nothing
        if passed >= Duration::from_secs(1) {
            self.share = Some(percent(cpu.saturating_sub(self.since.1), passed));
            self.since = (now, cpu);
        }
    }

    pub fn facts(&self) -> Facts {
        let cpu_time = cpu_time();
        let (memory, threads) = memory_and_threads();
        Facts {
            seconds: crate::ending::ran_for(),
            share: self.share,
            average: percent(cpu_time, self.started.elapsed()),
            cpu_time,
            memory,
            peak: peak_memory().max(memory),
            updates: self.updates,
            update: self.in_updates / self.updates.clamp(1, u64::from(u32::MAX)) as u32,
            pid: std::process::id(),
            threads,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_says_what_this_process_uses() {
        let begin = cpu_time();
        let mut usage = Usage::default();
        // CPU time that the clock must see, and memory that must count
        let block = vec![1_u8; 32 << 20];
        while cpu_time() - begin < Duration::from_millis(50) {
            std::hint::black_box(block.iter().map(|&b| u64::from(b)).sum::<u64>());
        }
        usage.since.0 = Instant::now(); // a slow machine may have taken more than a second for that
        usage.updated(begin);
        let facts = usage.facts();
        assert!(facts.update >= Duration::from_millis(50), "{facts:?}");
        assert!(facts.cpu_time >= facts.update, "{facts:?}");
        assert!(facts.memory > 32 << 20, "{facts:?}");
        assert!(
            facts.peak >= facts.memory && facts.peak < 64 << 30,
            "{facts:?}"
        );
        assert!(facts.threads >= 1 && facts.updates == 1 && facts.average > 0.0);
        assert_eq!(facts.pid, std::process::id());
        // less than a second old: no share yet
        assert_eq!(facts.share, None);
        usage.since.0 -= Duration::from_secs(2);
        usage.updated(cpu_time());
        let share = usage.facts().share.unwrap();
        assert!(share > 0.0 && share < 100.0 * 1000.0, "{share}");
    }
}
