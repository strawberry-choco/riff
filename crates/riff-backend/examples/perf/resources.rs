//! Process-wide resource capture for the benchmark record.
//!
//! The operating system keeps the peak counters, so each platform reads its
//! own peak instead of sampling from a helper thread.

// The platform snapshots below are raw OS counters (Win32 process times,
// `sysconf`/`getrusage`); each `unsafe` block carries its own SAFETY note.
#![allow(unsafe_code)]

use crate::model::ProcessResources;
use std::time::Instant;

/// Current peak working set of this process, in bytes, when the platform
/// reports it. Used by cases that record per-sample peak RSS in their notes
/// and measurement fields.
pub fn peak_working_set_bytes() -> Option<u64> {
    snapshot().peak_working_set_bytes
}

pub fn capture(start: Instant) -> ProcessResources {
    let wall_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let snapshot = snapshot();
    ProcessResources {
        wall_ns,
        ..snapshot
    }
}

#[cfg(windows)]
fn snapshot() -> ProcessResources {
    use std::mem::{size_of, zeroed};
    use std::ptr::addr_of_mut;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    fn filetime_ns(time: FILETIME) -> u64 {
        let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        ticks.saturating_mul(100)
    }

    // SAFETY: the handles and pointers are valid for this process, and every
    // output structure is zeroed before the call.
    unsafe {
        let process = GetCurrentProcess();
        let mut memory: PROCESS_MEMORY_COUNTERS = zeroed();
        memory.cb = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()).unwrap_or(0);
        let memory_ok = GetProcessMemoryInfo(process, addr_of_mut!(memory), memory.cb) != 0;

        let mut creation: FILETIME = zeroed();
        let mut exit: FILETIME = zeroed();
        let mut kernel: FILETIME = zeroed();
        let mut user: FILETIME = zeroed();
        let times_ok = GetProcessTimes(
            process,
            addr_of_mut!(creation),
            addr_of_mut!(exit),
            addr_of_mut!(kernel),
            addr_of_mut!(user),
        ) != 0;

        ProcessResources {
            wall_ns: 0,
            cpu_ns: if times_ok {
                filetime_ns(kernel).saturating_add(filetime_ns(user))
            } else {
                0
            },
            peak_working_set_bytes: memory_ok.then_some(memory.PeakWorkingSetSize as u64),
            peak_commit_bytes: memory_ok.then_some(memory.PeakPagefileUsage as u64),
        }
    }
}

#[cfg(target_os = "linux")]
fn snapshot() -> ProcessResources {
    fn status_kib(name: &str) -> Option<u64> {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        status.lines().find_map(|line| {
            let rest = line.strip_prefix(name)?;
            rest.split_whitespace().next()?.parse().ok()
        })
    }

    fn cpu_ns() -> Option<u64> {
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        let (_, rest) = stat.rsplit_once(')')?;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let user: u64 = fields.get(11)?.parse().ok()?;
        let system: u64 = fields.get(12)?.parse().ok()?;
        // SAFETY: sysconf is a thread-safe query with no pointer arguments.
        let hertz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let hertz = u64::try_from(hertz)
            .ok()
            .filter(|&hz| hz > 0)
            .unwrap_or(100);
        Some(user.saturating_add(system).saturating_mul(1_000_000_000) / hertz)
    }

    ProcessResources {
        wall_ns: 0,
        cpu_ns: cpu_ns().unwrap_or(0),
        peak_working_set_bytes: status_kib("VmHWM:").map(|kib| kib.saturating_mul(1024)),
        peak_commit_bytes: None,
    }
}

#[cfg(target_os = "macos")]
fn snapshot() -> ProcessResources {
    fn timeval_ns(time: libc::timeval) -> u64 {
        u64::try_from(time.tv_sec)
            .unwrap_or(0)
            .saturating_mul(1_000_000_000)
            .saturating_add(
                u64::try_from(time.tv_usec)
                    .unwrap_or(0)
                    .saturating_mul(1_000),
            )
    }

    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: getrusage writes into the provided structure on success.
    let ok = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0;
    if !ok {
        return ProcessResources::default();
    }
    ProcessResources {
        wall_ns: 0,
        cpu_ns: timeval_ns(usage.ru_utime).saturating_add(timeval_ns(usage.ru_stime)),
        peak_working_set_bytes: u64::try_from(usage.ru_maxrss).ok(),
        peak_commit_bytes: None,
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn snapshot() -> ProcessResources {
    ProcessResources::default()
}
