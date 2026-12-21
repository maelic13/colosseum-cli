//! Windows Arm64: the rate of a thread's cycles, which Windows counts at one
//! constant rate on every core type and at every clock speed.

/// Rate of a thread's cycles, measured once on this thread against the monotonic clock over 20 windows of 1 ms.
/// An interruption lowers a window's rate, so only windows within 0.1% of the
/// best count, and their sum evens out the clock's 100 ns steps: the error stays
/// below three parts in 10,000.
pub(super) fn cycles_per_second() -> Option<f64> {
    static RATE: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    *RATE.get_or_init(measure)
}

fn measure() -> Option<f64> {
    use std::time::{Duration, Instant};
    let mut windows = Vec::with_capacity(20);
    let mut start = (Instant::now(), thread_cycles()?);
    for _ in 0..20 {
        while start.0.elapsed() < Duration::from_millis(1) {
            std::hint::spin_loop();
        }
        let end = (Instant::now(), thread_cycles()?);
        let seconds = end.0.duration_since(start.0).as_secs_f64();
        windows.push(((end.1 - start.1) as f64, seconds));
        start = end;
    }
    undisturbed_rate(&windows).filter(|rate| rate.is_finite() && *rate > 1e8)
}

/// The rate over the windows, of cycles and seconds each, that lost nothing.
fn undisturbed_rate(windows: &[(f64, f64)]) -> Option<f64> {
    let best = windows
        .iter()
        .map(|(cycles, seconds)| cycles / seconds)
        .max_by(f64::total_cmp)?;
    let (cycles, seconds) = windows
        .iter()
        .filter(|(cycles, seconds)| cycles / seconds >= best * 0.999)
        .fold((0.0, 0.0), |sum, window| {
            (sum.0 + window.0, sum.1 + window.1)
        });
    Some(cycles / seconds)
}

fn thread_cycles() -> Option<u64> {
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;
    let mut cycles = 0_u64;
    // SAFETY: this thread's pseudo handle is always valid; `cycles` is live.
    (unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) } != 0).then_some(cycles)
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::cpu_time::ProcessCpu;

    #[test]
    fn interrupted_windows_do_not_lower_the_rate() {
        let windows = [(2_000.4, 1.0), (900.0, 1.0), (1_999.6, 1.0), (1_990.0, 1.0)];
        assert_eq!(undisturbed_rate(&windows), Some(2_000.0));
        assert_eq!(undisturbed_rate(&[]), None);
    }

    #[test]
    #[ignore = "the busy process of the test below"]
    fn spin_helper() {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            std::hint::spin_loop();
        }
    }

    /// One busy thread's CPU time equals the wall time in a stretch without an
    /// interruption, of which a busy host needs only one.
    #[test]
    fn a_spinning_process_uses_as_much_cpu_time_as_wall_time() {
        let mut spinner = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "cpu_time::platform::arm64::tests::spin_helper"])
            .args(["--ignored", "--test-threads=1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let process = ProcessCpu::open(spinner.id()).expect("a child opens");
        let read = || {
            let before = Instant::now();
            let cpu = process.sample().unwrap().cpu_ns as f64;
            (before, cpu, Instant::now())
        };
        let mut best = 0.0_f64;
        let give_up = Instant::now() + Duration::from_secs(15);
        while best < 0.99 && Instant::now() < give_up {
            let first = read();
            std::thread::sleep(Duration::from_millis(20));
            let last = read();
            let longest = last.2.duration_since(first.0).as_nanos() as f64;
            best = best.max((last.1 - first.1) / longest);
        }
        spinner.kill().unwrap();
        spinner.wait().unwrap();
        assert!((0.99..1.01).contains(&best), "CPU over wall time {best}");
    }
}
