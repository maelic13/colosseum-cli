//! Counters of an engine process: CPU time, kernel time and page faults. A
//! search charged for more wall time than the CPU time it used was held off its
//! processors, or waited inside the system. Each platform supplies a source and
//! a `ProcessCpu`; one without a clock fine enough for a search has neither.

#[cfg(target_os = "linux")]
#[path = "cpu_time/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "cpu_time/macos.rs"]
mod platform;
#[cfg(not(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    target_os = "linux",
    target_os = "macos"
)))]
#[path = "cpu_time/unsupported.rs"]
mod platform;
#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
#[path = "cpu_time/windows.rs"]
mod platform;

use colosseum_application::ProcessCpuTime;

pub(crate) use platform::ProcessCpu;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessSample {
    /// User and kernel CPU time in nanoseconds, exact enough for one search.
    pub cpu_ns: u64,
    /// Kernel CPU time in nanoseconds, in steps of the clock tick on Windows and
    /// Linux.
    pub kernel_ns: u64,
    /// Soft and hard faults.
    pub page_faults: u64,
    /// The part of `cpu_ns` spent on efficiency cores, where the system tells.
    pub efficiency_ns: Option<u64>,
}

impl ProcessSample {
    #[must_use]
    pub fn cpu_time(self) -> ProcessCpuTime {
        ProcessCpuTime {
            total_ns: self.cpu_ns,
            efficiency_ns: self.efficiency_ns,
        }
    }
}

/// Where a process's CPU time comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuTimeSource {
    WindowsProcessCycles,
    LinuxProcessCpuClock,
    MacOsProcessUsage {
        /// Whether the part spent on efficiency cores is known.
        tells_efficiency_cores: bool,
    },
}

impl CpuTimeSource {
    /// The interface's name, for reports.
    #[must_use]
    pub fn mechanism(self) -> &'static str {
        match self {
            Self::WindowsProcessCycles => "QueryProcessCycleTime",
            Self::LinuxProcessCpuClock => "clock_getcpuclockid",
            Self::MacOsProcessUsage { .. } => "proc_pid_rusage",
        }
    }

    /// Whether [`ProcessSample::efficiency_ns`] is given.
    #[must_use]
    pub fn tells_efficiency_cores(self) -> bool {
        matches!(
            self,
            Self::MacOsProcessUsage {
                tells_efficiency_cores: true
            }
        )
    }
}

/// How a search's CPU time is read here, or why it cannot be.
pub fn cpu_time_support() -> Result<CpuTimeSource, String> {
    platform::source()
}

#[cfg(all(
    test,
    any(
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
        target_os = "linux",
        target_os = "macos"
    )
))]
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

    /// A process that waits for input uses next to nothing while this one works.
    #[cfg(unix)]
    #[test]
    fn another_process_is_read_by_its_own_counter() {
        let mut idle = std::process::Command::new("cat")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let other = ProcessCpu::open(idle.id()).expect("a child opens");
        let own = ProcessCpu::open(std::process::id()).expect("own process opens");
        let before = own.sample().unwrap().cpu_ns;
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while own.sample().unwrap().cpu_ns < before + 50_000_000 {
            assert!(
                std::time::Instant::now() < give_up,
                "the counter never moved"
            );
            std::hint::spin_loop();
        }
        let used = other.sample().unwrap().cpu_ns;
        drop(idle.stdin.take());
        idle.wait().unwrap();
        assert!(used < 50_000_000, "an idle process used {used} ns");
    }

    #[test]
    fn touching_fresh_memory_is_counted_in_page_faults() {
        let own = ProcessCpu::open(std::process::id()).expect("own process opens");
        let mut pages = FreshPages::new(4_096);
        let before = own.sample().unwrap().page_faults;
        pages.touch();
        let faults = own.sample().unwrap().page_faults - before;
        assert!(
            faults >= 2_000,
            "touching 4,096 fresh pages faulted {faults} times"
        );
    }

    /// Memory the system has not backed yet: a fault for each page touched.
    #[cfg(windows)]
    struct FreshPages(Vec<u8>);

    #[cfg(windows)]
    impl FreshPages {
        fn new(pages: usize) -> Self {
            Self(vec![0; pages * 4096])
        }

        fn touch(&mut self) {
            for page in self.0.chunks_mut(4096) {
                page[0] = 1;
            }
            std::hint::black_box(&self.0);
        }
    }

    /// Mapped without huge pages, of which one fault would back hundreds.
    #[cfg(unix)]
    struct FreshPages {
        start: *mut u8,
        pages: usize,
        size: usize,
    }

    #[cfg(unix)]
    impl FreshPages {
        fn new(pages: usize) -> Self {
            // SAFETY: a private anonymous mapping, unmapped once by Drop.
            unsafe {
                let size = usize::try_from(libc::sysconf(libc::_SC_PAGESIZE)).unwrap();
                let start = libc::mmap(
                    std::ptr::null_mut(),
                    pages * size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                );
                assert_ne!(start, libc::MAP_FAILED);
                #[cfg(target_os = "linux")]
                libc::madvise(start, pages * size, libc::MADV_NOHUGEPAGE);
                Self {
                    start: start.cast(),
                    pages,
                    size,
                }
            }
        }

        fn touch(&mut self) {
            for page in 0..self.pages {
                // SAFETY: inside the mapping, which is writable.
                unsafe { self.start.add(page * self.size).write_volatile(1) };
            }
        }
    }

    #[cfg(unix)]
    impl Drop for FreshPages {
        fn drop(&mut self) {
            // SAFETY: the mapping made by `new`.
            unsafe { libc::munmap(self.start.cast(), self.pages * self.size) };
        }
    }
}
