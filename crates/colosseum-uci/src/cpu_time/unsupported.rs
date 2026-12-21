//! A platform without a CPU clock that is known to resolve one search.

use super::{CpuTimeSource, ProcessSample};

pub(super) fn source() -> Result<CpuTimeSource, String> {
    Err(format!(
        "no CPU clock is known to resolve one search on {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ))
}

pub(crate) struct ProcessCpu;

impl ProcessCpu {
    pub(crate) fn open(_process_id: u32) -> Option<Self> {
        None
    }

    pub(crate) fn sample(&self) -> Option<ProcessSample> {
        None
    }
}
