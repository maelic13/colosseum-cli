//! macOS: `proc_pid_rusage` for CPU time, in total and on performance cores,
//! and `proc_pidinfo` for page faults.

use std::sync::OnceLock;

use super::{CpuTimeSource, ProcessSample};

pub(super) fn source() -> Result<CpuTimeSource, String> {
    ProcessCpu::open(std::process::id())
        .and_then(|own| own.sample())
        .map(|own| CpuTimeSource::MacOsProcessUsage {
            tells_efficiency_cores: own.efficiency_ns.is_some(),
        })
        .ok_or_else(|| "this system gives no usage of a process".into())
}

/// `struct rusage_info_v6` of `<sys/resource.h>`, macOS 13 and later. Its times
/// are in Mach units.
#[repr(C)]
struct UsageV6 {
    uuid: [u8; 16],
    user_time: u64,
    system_time: u64,
    /// From `ri_pkg_idle_wkups` to `ri_flags`.
    unused: [u64; 34],
    /// On performance cores.
    user_ptime: u64,
    system_ptime: u64,
    /// From `ri_pinstructions` on, the reserved fields included.
    unused_end: [u64; 18],
}

const RUSAGE_INFO_V6: libc::c_int = 6;

// `libc` deprecates the Mach calls, so this one is declared here.
#[repr(C)]
struct TimebaseInfo {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut TimebaseInfo) -> libc::c_int;
}

/// Nanoseconds of a time in Mach units.
fn nanoseconds(mach: u64) -> u64 {
    static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
    let (numer, denom) = *TIMEBASE.get_or_init(|| {
        let mut info = TimebaseInfo { numer: 0, denom: 0 };
        // SAFETY: a live out-pointer.
        unsafe { mach_timebase_info(&mut info) };
        (u64::from(info.numer.max(1)), u64::from(info.denom.max(1)))
    });
    (u128::from(mach) * u128::from(numer) / u128::from(denom)) as u64
}

/// Whether the host mixes core types; an Intel Mac has no levels.
fn has_efficiency_cores() -> bool {
    static LEVELS: OnceLock<u32> = OnceLock::new();
    *LEVELS.get_or_init(|| {
        let mut levels = 0_u32;
        let mut length = size_of::<u32>();
        // SAFETY: a live buffer with its length, and a terminated name.
        let status = unsafe {
            libc::sysctlbyname(
                c"hw.nperflevels".as_ptr(),
                std::ptr::addr_of_mut!(levels).cast(),
                &mut length,
                std::ptr::null_mut(),
                0,
            )
        };
        if status == 0 { levels } else { 0 }
    }) > 1
}

pub(crate) struct ProcessCpu {
    process_id: libc::pid_t,
}

impl ProcessCpu {
    pub(crate) fn open(process_id: u32) -> Option<Self> {
        let process_id = libc::pid_t::try_from(process_id).ok()?;
        Some(Self { process_id })
    }

    pub(crate) fn sample(&self) -> Option<ProcessSample> {
        let (user, system, performance) = self.usage_v6().or_else(|| self.usage_v4())?;
        let total = nanoseconds(user.saturating_add(system));
        let efficiency_ns = if has_efficiency_cores() {
            performance.map(|time| total.saturating_sub(nanoseconds(time)))
        } else {
            Some(0)
        };
        Some(ProcessSample {
            cpu_ns: total,
            kernel_ns: nanoseconds(system),
            page_faults: self.page_faults()?,
            efficiency_ns,
        })
    }

    /// User, system and performance-core time in Mach units.
    fn usage_v6(&self) -> Option<(u64, u64, Option<u64>)> {
        // SAFETY: zeroed integers are a valid out-value.
        let mut usage: UsageV6 = unsafe { std::mem::zeroed() };
        // SAFETY: the flavour matches the buffer's type.
        let status = unsafe {
            libc::proc_pid_rusage(
                self.process_id,
                RUSAGE_INFO_V6,
                std::ptr::addr_of_mut!(usage).cast(),
            )
        };
        (status == 0).then(|| {
            (
                usage.user_time,
                usage.system_time,
                Some(usage.user_ptime.saturating_add(usage.system_ptime)),
            )
        })
    }

    /// Before macOS 13, which does not tell the core types apart.
    fn usage_v4(&self) -> Option<(u64, u64, Option<u64>)> {
        // SAFETY: zeroed integers are a valid out-value.
        let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        // SAFETY: the flavour matches the buffer's type.
        let status = unsafe {
            libc::proc_pid_rusage(
                self.process_id,
                libc::RUSAGE_INFO_V4,
                std::ptr::addr_of_mut!(usage).cast(),
            )
        };
        (status == 0).then_some((usage.ri_user_time, usage.ri_system_time, None))
    }

    fn page_faults(&self) -> Option<u64> {
        // SAFETY: zeroed integers are a valid out-value.
        let mut task: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_taskinfo>() as libc::c_int;
        // SAFETY: the flavour matches the buffer's type, and its size is given.
        let written = unsafe {
            libc::proc_pidinfo(
                self.process_id,
                libc::PROC_PIDTASKINFO,
                0,
                std::ptr::addr_of_mut!(task).cast(),
                size,
            )
        };
        (written == size).then_some(task.pti_faults as u32 as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::UsageV6;

    /// The layout of Apple's header: 16 bytes and 56 64-bit fields, the
    /// performance-core times at the 37th and 38th.
    #[test]
    fn the_usage_structure_has_the_systems_layout() {
        assert_eq!(size_of::<UsageV6>(), 16 + 56 * 8);
        assert_eq!(std::mem::offset_of!(UsageV6, user_ptime), 16 + 36 * 8);
        assert_eq!(std::mem::offset_of!(UsageV6, system_ptime), 16 + 37 * 8);
    }

    /// The total holds both parts, and the split of an ordinary process is not
    /// beyond it.
    #[test]
    fn time_on_efficiency_cores_is_part_of_the_total() {
        let own = super::ProcessCpu::open(std::process::id()).unwrap();
        let sample = own.sample().unwrap();
        assert!(sample.kernel_ns <= sample.cpu_ns, "{sample:?}");
        assert!(
            sample.efficiency_ns.unwrap_or(0) <= sample.cpu_ns,
            "{sample:?}"
        );
    }
}
