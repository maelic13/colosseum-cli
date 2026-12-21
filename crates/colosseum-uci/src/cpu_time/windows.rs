//! Windows: a process's cycles over their rate, which is constant on x64 and Arm64.
//! `GetProcessTimes` moves in 15.6 ms steps and cannot resolve one search, so it
//! gives only the kernel share.

#[cfg(target_arch = "aarch64")]
#[path = "windows_arm64.rs"]
mod arm64;

use super::{CpuTimeSource, ProcessSample};
#[cfg(target_arch = "aarch64")]
use arm64::cycles_per_second;

pub(super) fn source() -> Result<CpuTimeSource, String> {
    cycles_per_second()
        .map(|_| CpuTimeSource::WindowsProcessCycles)
        .ok_or_else(|| "a process's cycles have no steady rate on this host".into())
}

pub(crate) struct ProcessCpu {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

// SAFETY: a read-only process handle, used by one owner at a time and closed
// once by Drop.
unsafe impl Send for ProcessCpu {}

impl ProcessCpu {
    /// `None` where cycles cannot be read or the process cannot be opened.
    pub(crate) fn open(process_id: u32) -> Option<Self> {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
        };
        cycles_per_second()?;
        // SAFETY: a plain query-access open; the handle is checked.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                0,
                process_id,
            )
        };
        (!handle.is_null()).then_some(Self { handle })
    }

    pub(crate) fn sample(&self) -> Option<ProcessSample> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetProcessTimes;
        use windows_sys::Win32::System::WindowsProgramming::QueryProcessCycleTime;
        let mut cycles = 0_u64;
        // SAFETY: the handle is open with query access; `cycles` is live.
        if unsafe { QueryProcessCycleTime(self.handle, &mut cycles) } == 0 {
            return None;
        }
        let mut times = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut times;
        // SAFETY: four live FILETIME out-pointers and an open handle.
        if unsafe { GetProcessTimes(self.handle, created, exited, kernel, user) } == 0 {
            return None;
        }
        let kernel_100ns =
            u64::from(times[2].dwHighDateTime) << 32 | u64::from(times[2].dwLowDateTime);
        // SAFETY: zeroed plain-data counters sized for the call.
        let mut memory: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        memory.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: the handle has query and VM-read access; `memory` is live and
        // its size is given.
        if unsafe { K32GetProcessMemoryInfo(self.handle, &mut memory, memory.cb) } == 0 {
            return None;
        }
        let rate = cycles_per_second()?;
        Some(ProcessSample {
            cpu_ns: (cycles as f64 / rate * 1e9) as u64,
            kernel_ns: kernel_100ns.saturating_mul(100),
            page_faults: u64::from(memory.PageFaultCount),
            efficiency_ns: None,
        })
    }
}

impl Drop for ProcessCpu {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by `open` and is closed once.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

/// Rate of the time-stamp counter, the unit of Windows thread cycles, measured
/// once against the monotonic clock over 20 ms. Each end is the tightest of
/// several pairs of readings, so an interrupted one cannot shift the rate: the
/// error stays below one part in 100,000.
#[cfg(target_arch = "x86_64")]
fn cycles_per_second() -> Option<f64> {
    static RATE: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    *RATE.get_or_init(|| {
        use std::time::{Duration, Instant};
        // SAFETY: `_rdtsc` has no preconditions on x86_64.
        let read = || unsafe { core::arch::x86_64::_rdtsc() };
        let end = || {
            (0..50)
                .map(|_| {
                    let (before, at, after) = (read(), Instant::now(), read());
                    (after.wrapping_sub(before), at, before)
                })
                .min_by_key(|(width, ..)| *width)
        };
        let (first_width, start, first) = end()?;
        while start.elapsed() < Duration::from_millis(20) {
            std::hint::spin_loop();
        }
        let (last_width, stop, last) = end()?;
        // Each instant lies in the middle of its pair.
        let ticks =
            last.wrapping_sub(first) as f64 + (last_width as f64 - first_width as f64) / 2.0;
        let rate = ticks / stop.duration_since(start).as_secs_f64();
        (rate.is_finite() && rate > 1e8).then_some(rate)
    })
}
