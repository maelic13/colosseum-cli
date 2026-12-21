//! Linux: the process's CPU clock, exact to the nanosecond, and the kernel time
//! and page faults of `/proc/<pid>/stat`.

use std::fs::File;
use std::os::unix::fs::FileExt;

use super::{CpuTimeSource, ProcessSample};

pub(super) fn source() -> Result<CpuTimeSource, String> {
    ProcessCpu::open(std::process::id())
        .and_then(|own| own.sample())
        .map(|_| CpuTimeSource::LinuxProcessCpuClock)
        .ok_or_else(|| "this system gives no process CPU clock or no /proc/<pid>/stat".into())
}

pub(crate) struct ProcessCpu {
    clock: libc::clockid_t,
    /// Kept open: it belongs to this process alone, whoever gets its identifier
    /// next.
    stat: File,
}

impl ProcessCpu {
    pub(crate) fn open(process_id: u32) -> Option<Self> {
        let mut clock = 0;
        // SAFETY: a live out-pointer.
        let status = unsafe {
            libc::clock_getcpuclockid(libc::pid_t::try_from(process_id).ok()?, &mut clock)
        };
        let stat = File::open(format!("/proc/{process_id}/stat")).ok()?;
        (status == 0).then_some(Self { clock, stat })
    }

    pub(crate) fn sample(&self) -> Option<ProcessSample> {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: a live out-pointer.
        if unsafe { libc::clock_gettime(self.clock, &mut time) } != 0 {
            return None;
        }
        let mut buffer = [0_u8; 1024];
        let length = self.stat.read_at(&mut buffer, 0).ok()?;
        let (kernel_ticks, page_faults) = kernel_ticks_and_faults(&buffer[..length])?;
        // SAFETY: sysconf has no preconditions.
        let ticks_per_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
        Some(ProcessSample {
            cpu_ns: u64::try_from(time.tv_sec).ok()? * 1_000_000_000
                + u64::try_from(time.tv_nsec).ok()?,
            kernel_ns: kernel_ticks.saturating_mul(1_000_000_000 / ticks_per_second.max(1)),
            page_faults,
            efficiency_ns: None,
        })
    }
}

/// Kernel time in clock ticks, and minor and major faults together. The
/// executable's name comes second, in brackets, and may hold spaces and
/// brackets of its own, so the fields are counted from the last bracket.
fn kernel_ticks_and_faults(stat: &[u8]) -> Option<(u64, u64)> {
    let text = String::from_utf8_lossy(stat);
    let fields = text
        .get(text.rfind(')')? + 1..)?
        .split_ascii_whitespace()
        .collect::<Vec<_>>();
    // The first field after the name is number 3.
    let field = |number: usize| fields.get(number - 3)?.parse::<u64>().ok();
    Some((field(15)?, field(10)?.saturating_add(field(12)?)))
}

#[cfg(test)]
mod tests {
    use super::kernel_ticks_and_faults;

    #[test]
    fn the_fields_are_counted_after_a_name_with_brackets_and_spaces() {
        let stat = b"4242 (an (odd) name) S 1 2 3 4 5 6 70 8 9 10 11 12 13 14 20 0 1 0 99 0\n";
        assert_eq!(kernel_ticks_and_faults(stat), Some((12, 79)));
        assert_eq!(kernel_ticks_and_faults(b"4242 (cut) S 1 2"), None);
        assert_eq!(kernel_ticks_and_faults(b""), None);
    }
}
