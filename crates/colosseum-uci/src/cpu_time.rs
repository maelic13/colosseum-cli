//! Counters of an engine process: CPU time, kernel time and page faults. A
//! search charged for more wall time than the CPU time it used was held off its
//! processors, or waited inside the system. Windows sums thread cycles
//! (`QueryProcessCycleTime`), as `GetProcessTimes` moves in 15.6 ms steps and
//! cannot resolve one search; it gives only the kernel share. Only x86-64
//! Windows is supported; elsewhere there are no readings.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessSample {
    /// User and kernel CPU time in nanoseconds, exact to the cycle.
    pub cpu_ns: u64,
    /// Kernel CPU time in nanoseconds, in steps of about 15.6 ms.
    pub kernel_ns: u64,
    /// Soft and hard faults.
    pub page_faults: u64,
}

/// Whether a search's CPU time can be read here, or why not.
pub fn cpu_time_support() -> Result<(), String> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    if cycles_per_second().is_some() {
        return Ok(());
    }
    Err("an engine's CPU time is read from its process's cycles, which needs x86-64 Windows".into())
}

pub(crate) struct ProcessCpu {
    #[cfg(all(windows, target_arch = "x86_64"))]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

// SAFETY: a read-only process handle, used by one owner at a time and closed
// once by Drop.
#[cfg(all(windows, target_arch = "x86_64"))]
unsafe impl Send for ProcessCpu {}

impl ProcessCpu {
    /// `None` where cycles cannot be read or the process cannot be opened.
    #[cfg(all(windows, target_arch = "x86_64"))]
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

    #[cfg(not(all(windows, target_arch = "x86_64")))]
    pub(crate) fn open(_process_id: u32) -> Option<Self> {
        None
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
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
        })
    }

    #[cfg(not(all(windows, target_arch = "x86_64")))]
    pub(crate) fn sample(&self) -> Option<ProcessSample> {
        None
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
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
#[cfg(all(windows, target_arch = "x86_64"))]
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

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests {
    use super::*;

    /// The counter never runs backwards, and work on this thread moves it. No
    /// ratio to wall time is asserted: other tests share the process.
    #[test]
    fn the_cpu_counter_is_monotonic_and_counts_work_done_by_this_process() {
        let own = ProcessCpu::open(std::process::id()).expect("own process opens");
        let before = own.sample().unwrap().cpu_ns;
        let mut latest = before;
        let mut work = 0_u64;
        // Only a broken counter gets here; the test then fails instead of
        // hanging.
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while latest == before {
            assert!(
                std::time::Instant::now() < give_up,
                "the counter never moved"
            );
            for _ in 0..1_000_000 {
                work = std::hint::black_box(work.wrapping_add(1));
            }
            let now = own.sample().unwrap().cpu_ns;
            assert!(
                now >= latest,
                "the counter ran backwards: {latest} then {now}"
            );
            latest = now;
        }
        assert!(latest > before);
    }

    #[test]
    fn touching_fresh_memory_is_counted_in_page_faults() {
        let own = ProcessCpu::open(std::process::id()).expect("own process opens");
        let before = own.sample().unwrap().page_faults;
        // 4,096 fresh pages, each touched once: a demand-zero fault each.
        let mut pages = vec![0_u8; 16 << 20];
        for page in pages.chunks_mut(4096) {
            page[0] = 1;
        }
        std::hint::black_box(&pages);
        let faults = own.sample().unwrap().page_faults - before;
        assert!(
            faults >= 2_000,
            "touching 4,096 fresh pages faulted {faults} times"
        );
    }
}
