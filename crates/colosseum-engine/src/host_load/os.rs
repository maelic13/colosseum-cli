//! The operating system's CPU-time counters behind the host-load sampler.
//!
//! - Windows x64: idle and process cycles, against the time-stamp counter.
//!   Other Windows: 100 ns units, in steps of 15.6 ms.
//! - Linux: `/proc/stat` and `/proc/<pid>/stat`, in clock ticks.
//! - macOS: `host_processor_info` and `proc_pid_rusage`, in nanoseconds.

use super::{CounterSource, CpuCounter, HostLoadError, Reading, RegisteredProcess, TreeTime};
use colosseum_application::LogicalCpuId;

/// Tells a registered process from a later one that reuses its id: by start
/// time, or on Windows by an open handle, which also keeps an exited process's
/// times readable.
pub(crate) enum ProcessIdentity {
    /// A test's counter source accounts for it.
    Scripted,
    #[cfg(windows)]
    Windows {
        process: std::os::windows::io::OwnedHandle,
        job: Option<std::os::windows::io::OwnedHandle>,
    },
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Unix { start: u64 },
}

impl ProcessIdentity {
    pub(crate) fn open(
        pid: u32,
        #[cfg(windows)] job: Option<std::os::windows::io::BorrowedHandle<'_>>,
    ) -> Option<Self> {
        #[cfg(windows)]
        {
            let process = windows::open_process(pid)?;
            let job = job.and_then(|job| job.try_clone_to_owned().ok());
            Some(Self::Windows { process, job })
        }
        #[cfg(target_os = "linux")]
        {
            linux::process_stat(pid).map(|(start, _)| Self::Unix { start })
        }
        #[cfg(target_os = "macos")]
        {
            macos::process_usage(pid).map(|(start, _)| Self::Unix { start })
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            let _ = pid;
            None
        }
    }
}

pub struct OsCounters {
    #[cfg(windows)]
    inner: windows::Counters,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    inner: unix::Counters,
}

impl std::fmt::Debug for OsCounters {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("OsCounters").finish_non_exhaustive()
    }
}

impl OsCounters {
    /// `Unsupported` on a platform with no counters here.
    pub fn new() -> Result<Self, HostLoadError> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: windows::Counters::new(),
            })
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            Ok(Self {
                inner: unix::Counters::new()?,
            })
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            Err(HostLoadError::Unsupported)
        }
    }

    /// The counters of Windows on other architectures, so that a test on x64
    /// covers them.
    #[cfg(windows)]
    #[must_use]
    pub fn windows_ticks() -> Self {
        Self {
            inner: windows::Counters::ticks(),
        }
    }
}

impl CounterSource for OsCounters {
    fn track(&mut self, id: u64, process: RegisteredProcess) {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        self.inner.track(id, process);
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        let _ = (id, process);
    }

    fn read(&mut self, cpus: &[LogicalCpuId]) -> Result<Reading, HostLoadError> {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        {
            self.inner.read(cpus)
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            let _ = cpus;
            Err(HostLoadError::Unsupported)
        }
    }
}

/// Windows uses the one processor group with the most of `cpus`. macOS has no
/// affinity, so the thread stays where it is.
pub fn pin_current_thread(cpus: &[LogicalCpuId]) -> Result<(), HostLoadError> {
    if cpus.is_empty() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        windows::pin_current_thread(cpus)
    }
    #[cfg(target_os = "linux")]
    {
        linux::pin_current_thread(cpus)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Ok(())
    }
}

fn platform_error(operation: &'static str) -> HostLoadError {
    HostLoadError::Platform {
        operation,
        source: std::io::Error::last_os_error(),
    }
}

#[cfg(windows)]
mod windows {
    use std::collections::{BTreeMap, HashMap};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, FILETIME, GetLastError, WAIT_OBJECT_0};
    use windows_sys::Win32::System::JobObjects::{
        JOBOBJECT_BASIC_PROCESS_ID_LIST, JobObjectBasicProcessIdList, QueryInformationJobObject,
    };
    use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, SetThreadGroupAffinity, WaitForSingleObject,
    };
    use windows_sys::Win32::System::WindowsProgramming::{
        QueryIdleProcessorCycleTimeEx, QueryProcessCycleTime,
    };

    use super::*;

    pub(super) fn open_process(pid: u32) -> Option<OwnedHandle> {
        // SAFETY: a query-and-wait open; the handle is checked and owned.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        // SAFETY: a non-null handle just opened, owned from here on.
        (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mode {
        /// Time-stamp counter cycles.
        Cycles,
        /// 100 ns units, updated at each clock tick.
        Ticks,
    }

    struct Member {
        handle: OwnedHandle,
        last: u64,
    }

    struct Tree {
        root_pid: u32,
        job: Option<OwnedHandle>,
        members: HashMap<u32, Member>,
        counted: u64,
        scripted: bool,
    }

    pub(super) struct Counters {
        mode: Mode,
        trees: BTreeMap<u64, Tree>,
    }

    impl Counters {
        pub(super) fn new() -> Self {
            Self {
                mode: if cfg!(target_arch = "x86_64") {
                    Mode::Cycles
                } else {
                    Mode::Ticks
                },
                trees: BTreeMap::new(),
            }
        }

        pub(super) fn ticks() -> Self {
            Self {
                mode: Mode::Ticks,
                trees: BTreeMap::new(),
            }
        }

        pub(super) fn track(&mut self, id: u64, process: RegisteredProcess) {
            let mut members = HashMap::new();
            let (job, scripted) = match process.handle {
                ProcessIdentity::Windows {
                    process: handle,
                    job,
                } => {
                    members.insert(process.pid, Member { handle, last: 0 });
                    // Registered alone, a process does not own the rest of its
                    // job.
                    (job.filter(|_| process.descendants), false)
                }
                ProcessIdentity::Scripted => (None, true),
            };
            self.trees.insert(
                id,
                Tree {
                    root_pid: process.pid,
                    job,
                    members,
                    counted: 0,
                    scripted,
                },
            );
        }

        pub(super) fn read(&mut self, cpus: &[LogicalCpuId]) -> Result<Reading, HostLoadError> {
            let cpus = self.read_cpus(cpus)?;
            let mut trees = Vec::with_capacity(self.trees.len());
            let mode = self.mode;
            let mut ended = Vec::new();
            for (&id, tree) in &mut self.trees {
                if !tree.scripted {
                    if let Some(job) = &tree.job {
                        for pid in job_processes(job) {
                            if pid != tree.root_pid
                                && !tree.members.contains_key(&pid)
                                && let Some(handle) = open_process(pid)
                            {
                                tree.members.insert(pid, Member { handle, last: 0 });
                            }
                        }
                    }
                    tree.members.retain(|_, member| {
                        let exited = has_exited(&member.handle);
                        if let Some(time) = process_time(mode, &member.handle) {
                            tree.counted = tree
                                .counted
                                .saturating_add(time.saturating_sub(member.last));
                            member.last = member.last.max(time);
                        }
                        !exited
                    });
                }
                let done = tree.members.is_empty();
                if done {
                    ended.push(id);
                }
                trees.push(TreeTime {
                    id,
                    time: tree.counted,
                    ended: done,
                });
            }
            for id in ended {
                self.trees.remove(&id);
            }
            Ok(Reading { cpus, trees })
        }

        fn read_cpus(&self, cpus: &[LogicalCpuId]) -> Result<Vec<CpuCounter>, HostLoadError> {
            let mut groups = BTreeMap::<u16, Vec<CpuCounter>>::new();
            for cpu in cpus {
                if let std::collections::btree_map::Entry::Vacant(entry) = groups.entry(cpu.group) {
                    entry.insert(match self.mode {
                        Mode::Cycles => group_cycles(cpu.group)?,
                        Mode::Ticks => group_ticks(cpu.group)?,
                    });
                }
            }
            cpus.iter()
                .map(|cpu| {
                    groups
                        .get(&cpu.group)
                        .and_then(|counters| counters.get(cpu.number as usize))
                        .copied()
                        .ok_or_else(|| {
                            HostLoadError::Unreadable(format!(
                                "logical CPU {}:{} is not reported",
                                cpu.group, cpu.number
                            ))
                        })
                })
                .collect()
        }
    }

    /// A CPU's busy cycles are the time-stamp counter less its idle cycles.
    fn group_cycles(group: u16) -> Result<Vec<CpuCounter>, HostLoadError> {
        #[cfg(target_arch = "x86_64")]
        {
            let mut idle = vec![0_u64; 64];
            let mut size = (idle.len() * std::mem::size_of::<u64>()) as u32;
            // SAFETY: `_rdtsc` has no preconditions on x86_64.
            let now = unsafe { core::arch::x86_64::_rdtsc() };
            // SAFETY: the buffer holds `size` bytes; the call writes at most
            // that and sets `size` to what it wrote.
            if unsafe { QueryIdleProcessorCycleTimeEx(group, &mut size, idle.as_mut_ptr()) } == 0 {
                return Err(platform_error("QueryIdleProcessorCycleTimeEx"));
            }
            idle.truncate(size as usize / std::mem::size_of::<u64>());
            Ok(idle
                .into_iter()
                .map(|idle| CpuCounter {
                    busy: now.wrapping_sub(idle),
                    total: now,
                })
                .collect())
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = (group, QueryIdleProcessorCycleTimeEx);
            Err(HostLoadError::Unsupported)
        }
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct ProcessorPerformance {
        idle: i64,
        kernel: i64,
        user: i64,
        dpc: i64,
        interrupt: i64,
        interrupt_count: u32,
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformationEx(
            class: i32,
            input: *const core::ffi::c_void,
            input_length: u32,
            information: *mut core::ffi::c_void,
            information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    /// `SystemProcessorPerformanceInformation`, in 100 ns units. Kernel time
    /// includes idle time.
    fn group_ticks(group: u16) -> Result<Vec<CpuCounter>, HostLoadError> {
        const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: i32 = 8;
        let mut buffer = vec![ProcessorPerformance::default(); 64];
        let mut written = 0_u32;
        // SAFETY: the input is the group number; the output buffer holds the
        // length passed, and the call writes at most that.
        let status = unsafe {
            NtQuerySystemInformationEx(
                SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION,
                std::ptr::addr_of!(group).cast(),
                std::mem::size_of::<u16>() as u32,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * std::mem::size_of::<ProcessorPerformance>()) as u32,
                &mut written,
            )
        };
        if status < 0 {
            return Err(HostLoadError::Platform {
                operation: "NtQuerySystemInformationEx",
                source: std::io::Error::other(format!("status {status:#x}")),
            });
        }
        buffer.truncate(written as usize / std::mem::size_of::<ProcessorPerformance>());
        Ok(buffer
            .into_iter()
            .map(|cpu| {
                let total = (cpu.kernel.max(0) as u64).saturating_add(cpu.user.max(0) as u64);
                CpuCounter {
                    busy: total.saturating_sub(cpu.idle.max(0) as u64),
                    total,
                }
            })
            .collect())
    }

    fn process_time(mode: Mode, handle: &OwnedHandle) -> Option<u64> {
        match mode {
            Mode::Cycles => {
                let mut cycles = 0_u64;
                // SAFETY: a process handle with query access; a live
                // out-pointer.
                (unsafe { QueryProcessCycleTime(handle.as_raw_handle(), &mut cycles) } != 0)
                    .then_some(cycles)
            }
            Mode::Ticks => {
                let zero = FILETIME {
                    dwLowDateTime: 0,
                    dwHighDateTime: 0,
                };
                let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
                // SAFETY: a process handle with query access; four live
                // out-pointers.
                let ok = unsafe {
                    GetProcessTimes(
                        handle.as_raw_handle(),
                        &mut created,
                        &mut exited,
                        &mut kernel,
                        &mut user,
                    )
                };
                let ticks = |time: FILETIME| {
                    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
                };
                (ok != 0).then(|| ticks(kernel).saturating_add(ticks(user)))
            }
        }
    }

    fn has_exited(handle: &OwnedHandle) -> bool {
        // SAFETY: a process handle with synchronize access; a zero timeout.
        unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }

    fn job_processes(job: &OwnedHandle) -> Vec<u32> {
        let mut capacity = 16_usize;
        loop {
            let words = 2 + capacity;
            let mut buffer = vec![0_usize; words];
            let length = (words * std::mem::size_of::<usize>()) as u32;
            // SAFETY: the buffer is `length` bytes, aligned for the list
            // structure, whose header is two u32 counts and whose entries are
            // pointer-sized.
            let ok = unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    buffer.as_mut_ptr().cast(),
                    length,
                    std::ptr::null_mut(),
                )
            };
            // SAFETY: the buffer starts with the list structure's header.
            let list = unsafe { &*(buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>()) };
            // SAFETY: reading the last error has no preconditions.
            if ok == 0 && unsafe { GetLastError() } != ERROR_MORE_DATA {
                return Vec::new();
            }
            let assigned = list.NumberOfAssignedProcesses as usize;
            if ok == 0 || assigned > capacity {
                capacity = assigned.max(capacity * 2);
                continue;
            }
            let listed = list.NumberOfProcessIdsInList as usize;
            let offset = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList)
                / std::mem::size_of::<usize>();
            return buffer[offset..offset + listed.min(capacity)]
                .iter()
                .filter_map(|pid| u32::try_from(*pid).ok())
                .collect();
        }
    }

    pub(super) fn pin_current_thread(cpus: &[LogicalCpuId]) -> Result<(), HostLoadError> {
        let mut by_group = BTreeMap::<u16, usize>::new();
        for cpu in cpus {
            if cpu.number < usize::BITS {
                *by_group.entry(cpu.group).or_default() |= 1_usize << cpu.number;
            }
        }
        let Some((&group, &mask)) = by_group
            .iter()
            .max_by_key(|(group, mask)| (mask.count_ones(), std::cmp::Reverse(**group)))
        else {
            return Ok(());
        };
        let affinity = GROUP_AFFINITY {
            Mask: mask,
            Group: group,
            Reserved: [0; 3],
        };
        // SAFETY: the pseudo-handle of the calling thread and a live affinity.
        if unsafe { SetThreadGroupAffinity(GetCurrentThread(), &affinity, std::ptr::null_mut()) }
            == 0
        {
            return Err(platform_error("SetThreadGroupAffinity"));
        }
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use std::collections::{BTreeMap, HashMap};

    use super::*;

    #[cfg(target_os = "linux")]
    use super::linux as platform;
    #[cfg(target_os = "macos")]
    use super::macos as platform;

    struct Tree {
        root: u32,
        start: u64,
        /// Each live member's last time, by process id and start time.
        members: HashMap<(u32, u64), u64>,
        counted: u64,
        scripted: bool,
        descendants: bool,
    }

    pub(super) struct Counters {
        trees: BTreeMap<u64, Tree>,
        /// The CPU time of the CLI's reaped children so far.
        reaped: u64,
    }

    impl Counters {
        pub(super) fn new() -> Result<Self, HostLoadError> {
            Ok(Self {
                trees: BTreeMap::new(),
                reaped: platform::reaped_children_time()?,
            })
        }

        pub(super) fn track(&mut self, id: u64, process: RegisteredProcess) {
            let (start, scripted) = match process.handle {
                ProcessIdentity::Unix { start } => (start, false),
                ProcessIdentity::Scripted => (0, true),
            };
            self.trees.insert(
                id,
                Tree {
                    root: process.pid,
                    start,
                    members: HashMap::new(),
                    counted: 0,
                    scripted,
                    descendants: process.descendants,
                },
            );
        }

        pub(super) fn read(&mut self, cpus: &[LogicalCpuId]) -> Result<Reading, HostLoadError> {
            let cpus = platform::cpu_counters(cpus)?;
            let reaped = platform::reaped_children_time()?;
            let newly_reaped = reaped.saturating_sub(self.reaped);
            self.reaped = reaped;
            let mut vanished = Vec::new();
            for (&id, tree) in &mut self.trees {
                if tree.scripted {
                    vanished.push(id);
                    continue;
                }
                let root_alive =
                    platform::process_time(tree.root).is_some_and(|(start, _)| start == tree.start);
                let mut seen = HashMap::new();
                if root_alive {
                    let mut stack = vec![tree.root];
                    while let Some(pid) = stack.pop() {
                        let Some((start, time)) = platform::process_time(pid) else {
                            continue;
                        };
                        if pid == tree.root && start != tree.start {
                            continue;
                        }
                        let last = tree.members.get(&(pid, start)).copied().unwrap_or(0);
                        tree.counted = tree.counted.saturating_add(time.saturating_sub(last));
                        seen.insert((pid, start), last.max(time));
                        if tree.descendants {
                            stack.extend(platform::children(pid));
                        }
                    }
                } else {
                    vanished.push(id);
                }
                tree.members = seen;
            }
            // What a process used after its last reading is only in the
            // reaped-children total, so the part of it not yet counted is split
            // between the trees that ended.
            let real = vanished
                .iter()
                .filter(|id| self.trees.get(id).is_some_and(|tree| !tree.scripted))
                .copied()
                .collect::<Vec<_>>();
            if !real.is_empty() {
                let counted = real
                    .iter()
                    .filter_map(|id| self.trees.get(id))
                    .map(|tree| tree.counted)
                    .sum::<u64>();
                let share = newly_reaped.saturating_sub(counted) / real.len() as u64;
                for id in &real {
                    if let Some(tree) = self.trees.get_mut(id) {
                        tree.counted = tree.counted.saturating_add(share);
                    }
                }
            }
            let trees = self
                .trees
                .iter()
                .map(|(&id, tree)| TreeTime {
                    id,
                    time: tree.counted,
                    ended: vanished.contains(&id),
                })
                .collect();
            for id in vanished {
                self.trees.remove(&id);
            }
            Ok(Reading { cpus, trees })
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    fn clock_ticks_per_second() -> u64 {
        // SAFETY: sysconf has no preconditions.
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        u64::try_from(ticks)
            .ok()
            .filter(|ticks| *ticks > 0)
            .unwrap_or(100)
    }

    /// Start time and own CPU time (utime + stime), in clock ticks; `None` once
    /// the process is gone.
    pub(super) fn process_stat(pid: u32) -> Option<(u64, u64)> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let fields = text
            .get(text.rfind(')')? + 2..)?
            .split_whitespace()
            .collect::<Vec<_>>();
        let field = |number: usize| fields.get(number - 3)?.parse::<u64>().ok();
        Some((field(22)?, field(14)?.saturating_add(field(15)?)))
    }

    pub(super) use self::process_stat as process_time;

    /// Each thread lists its own children.
    pub(super) fn children(pid: u32) -> Vec<u32> {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            return Vec::new();
        };
        tasks
            .flatten()
            .filter_map(|task| std::fs::read_to_string(task.path().join("children")).ok())
            .flat_map(|text| {
                text.split_whitespace()
                    .filter_map(|pid| pid.parse().ok())
                    .collect::<Vec<u32>>()
            })
            .collect()
    }

    pub(super) fn cpu_counters(cpus: &[LogicalCpuId]) -> Result<Vec<CpuCounter>, HostLoadError> {
        let text =
            std::fs::read_to_string("/proc/stat").map_err(|source| HostLoadError::Platform {
                operation: "read /proc/stat",
                source,
            })?;
        let mut counters = std::collections::HashMap::new();
        for line in text.lines() {
            // Skips the aggregate `cpu` line.
            let Some(rest) = line
                .strip_prefix("cpu")
                .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
            else {
                continue;
            };
            let mut fields = rest.split_whitespace();
            let Some(Ok(number)) = fields.next().map(str::parse::<u32>) else {
                continue;
            };
            // user nice system idle iowait irq softirq steal. The guest fields
            // after them are already in user.
            let values = fields
                .take(8)
                .filter_map(|value| value.parse::<u64>().ok())
                .collect::<Vec<_>>();
            if values.len() < 5 {
                continue;
            }
            let total = values.iter().sum::<u64>();
            counters.insert(
                number,
                CpuCounter {
                    busy: total.saturating_sub(values[3] + values[4]),
                    total,
                },
            );
        }
        cpus.iter()
            .map(|cpu| {
                counters.get(&cpu.number).copied().ok_or_else(|| {
                    HostLoadError::Unreadable(format!(
                        "logical CPU {} is not in /proc/stat",
                        cpu.number
                    ))
                })
            })
            .collect()
    }

    /// The CPU time of the CLI's reaped children, in clock ticks.
    pub(super) fn reaped_children_time() -> Result<u64, HostLoadError> {
        // SAFETY: a zeroed rusage is a valid out-value.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: a live out-pointer.
        if unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage) } != 0 {
            return Err(platform_error("getrusage"));
        }
        let micros = |time: libc::timeval| {
            (time.tv_sec.max(0) as u64) * 1_000_000 + time.tv_usec.max(0) as u64
        };
        let total = micros(usage.ru_utime) + micros(usage.ru_stime);
        Ok(total * clock_ticks_per_second() / 1_000_000)
    }

    pub(super) fn pin_current_thread(cpus: &[LogicalCpuId]) -> Result<(), HostLoadError> {
        // SAFETY: a zeroed cpu_set_t is the empty set.
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        for cpu in cpus {
            // SAFETY: CPU_SET checks no bounds, so numbers beyond the set are
            // skipped.
            if (cpu.number as usize) < libc::CPU_SETSIZE as usize {
                unsafe { libc::CPU_SET(cpu.number as usize, &mut set) };
            }
        }
        // SAFETY: pid 0 is the calling thread; the set is live and sized.
        if unsafe { libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set) } != 0
        {
            return Err(platform_error("sched_setaffinity"));
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;

    // `libc` deprecates these Mach calls, so they are declared here.
    #[repr(C)]
    struct TimebaseInfo {
        numer: u32,
        denom: u32,
    }

    unsafe extern "C" {
        fn mach_timebase_info(info: *mut TimebaseInfo) -> libc::c_int;
        fn mach_host_self() -> libc::c_uint;
        static mach_task_self_: libc::c_uint;
    }

    /// Nanoseconds per Mach unit, as a fraction. An Intel build on Apple Silicon
    /// is told that a unit is 1 ns, while the kernel goes on counting the
    /// processor's own units, so there the rate comes from the hardware's clock.
    fn timebase() -> (u64, u64) {
        if number::<u32>(c"sysctl.proc_translated") == Some(1)
            && let Some(frequency) = number::<u64>(c"hw.tbfrequency").filter(|rate| *rate > 0)
        {
            return (1_000_000_000, frequency);
        }
        let mut info = TimebaseInfo { numer: 0, denom: 0 };
        // SAFETY: a live out-pointer.
        unsafe { mach_timebase_info(&mut info) };
        if info.numer == 0 || info.denom == 0 {
            (1, 1)
        } else {
            (u64::from(info.numer), u64::from(info.denom))
        }
    }

    /// A number the system publishes, in the size it has there.
    fn number<T: Copy + Default>(name: &std::ffi::CStr) -> Option<T> {
        let mut value = T::default();
        let mut length = std::mem::size_of::<T>();
        // SAFETY: a live buffer with its length, and a terminated name.
        let status = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                std::ptr::addr_of_mut!(value).cast(),
                &mut length,
                std::ptr::null_mut(),
                0,
            )
        };
        (status == 0 && length == std::mem::size_of::<T>()).then_some(value)
    }

    /// Start (Mach absolute time) and CPU time in nanoseconds; `None` once the
    /// process is gone.
    pub(super) fn process_usage(pid: u32) -> Option<(u64, u64)> {
        // SAFETY: a zeroed rusage_info_v2 is a valid out-value.
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        // SAFETY: the flavour matches the buffer's type.
        let status = unsafe {
            libc::proc_pid_rusage(
                pid as libc::c_int,
                libc::RUSAGE_INFO_V2,
                std::ptr::addr_of_mut!(info).cast(),
            )
        };
        if status != 0 {
            return None;
        }
        let (numer, denom) = timebase();
        let time = u128::from(info.ri_user_time + info.ri_system_time);
        let time = time * u128::from(numer) / u128::from(denom);
        Some((info.ri_proc_start_abstime, time as u64))
    }

    pub(super) use self::process_usage as process_time;

    pub(super) fn children(pid: u32) -> Vec<u32> {
        let mut pids = vec![0 as libc::pid_t; 64];
        // SAFETY: the buffer holds the byte count passed.
        let count = unsafe {
            libc::proc_listchildpids(
                pid as libc::pid_t,
                pids.as_mut_ptr().cast(),
                (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int,
            )
        };
        if count <= 0 {
            return Vec::new();
        }
        pids.truncate(count as usize);
        pids.into_iter()
            .filter_map(|pid| u32::try_from(pid).ok())
            .collect()
    }

    pub(super) fn cpu_counters(cpus: &[LogicalCpuId]) -> Result<Vec<CpuCounter>, HostLoadError> {
        let mut count: libc::natural_t = 0;
        let mut info: libc::processor_info_array_t = std::ptr::null_mut();
        let mut info_count: libc::mach_msg_type_number_t = 0;
        // SAFETY: the host port of this task and live out-pointers; the
        // kernel allocates the array, freed below.
        let status = unsafe {
            libc::host_processor_info(
                mach_host_self(),
                libc::PROCESSOR_CPU_LOAD_INFO,
                &mut count,
                &mut info,
                &mut info_count,
            )
        };
        if status != libc::KERN_SUCCESS {
            return Err(HostLoadError::Unreadable(format!(
                "host_processor_info returned {status}"
            )));
        }
        // SAFETY: the kernel returned `count` load records in `info`.
        let loads = unsafe {
            std::slice::from_raw_parts(info.cast::<libc::processor_cpu_load_info>(), count as usize)
        };
        // SAFETY: sysconf has no preconditions.
        let hz = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) })
            .ok()
            .filter(|hz| *hz > 0)
            .unwrap_or(100);
        let nanos = 1_000_000_000 / hz;
        let counters = loads
            .iter()
            .map(|load| {
                let ticks = load.cpu_ticks.map(u64::from);
                let total = ticks.iter().sum::<u64>();
                CpuCounter {
                    busy: total.saturating_sub(ticks[libc::CPU_STATE_IDLE as usize]) * nanos,
                    total: total * nanos,
                }
            })
            .collect::<Vec<_>>();
        // SAFETY: the array was allocated by the kernel for this task with
        // `info_count` integers.
        unsafe {
            libc::vm_deallocate(
                mach_task_self_,
                info as libc::vm_address_t,
                (info_count as usize * std::mem::size_of::<libc::integer_t>()) as libc::vm_size_t,
            );
        }
        cpus.iter()
            .map(|cpu| {
                counters.get(cpu.number as usize).copied().ok_or_else(|| {
                    HostLoadError::Unreadable(format!("logical CPU {} is not reported", cpu.number))
                })
            })
            .collect()
    }

    /// The CPU time of the CLI's reaped children, in nanoseconds.
    pub(super) fn reaped_children_time() -> Result<u64, HostLoadError> {
        // SAFETY: a zeroed rusage is a valid out-value.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: a live out-pointer.
        if unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage) } != 0 {
            return Err(platform_error("getrusage"));
        }
        let nanos = |time: libc::timeval| {
            (time.tv_sec.max(0) as u64) * 1_000_000_000 + (time.tv_usec.max(0) as u64) * 1_000
        };
        Ok(nanos(usage.ru_utime) + nanos(usage.ru_stime))
    }

    #[cfg(test)]
    mod tests {
        /// The kernel's other account of this process is in microseconds, so a
        /// missing or doubled conversion of Mach units is far outside it.
        #[test]
        fn a_processes_cpu_time_is_in_nanoseconds() {
            let accounted = || {
                // SAFETY: a zeroed rusage is a valid out-value, and the pointer
                // is live.
                let usage = unsafe {
                    let mut usage: libc::rusage = std::mem::zeroed();
                    assert_eq!(libc::getrusage(libc::RUSAGE_SELF, &mut usage), 0);
                    usage
                };
                [usage.ru_utime, usage.ru_stime]
                    .iter()
                    .map(|time| time.tv_sec as u64 * 1_000_000_000 + time.tv_usec as u64 * 1_000)
                    .sum::<u64>()
            };
            while accounted() < 20_000_000 {
                std::hint::spin_loop();
            }
            let before = accounted();
            let (_, read) = super::process_usage(std::process::id()).unwrap();
            let after = accounted();
            let slack = 2_000_000;
            assert!(
                (before - slack..=after + slack).contains(&read),
                "{read} ns, accounted {before} to {after} ns"
            );
        }
    }
}
