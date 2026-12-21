//! What this host offers a speed read: pinning, a CPU clock for an engine's
//! process, its cores and which of them are fast. A platform supplies these
//! readings, and the reads decide from them alone.

use colosseum_engine::{
    AffinityCapability, AffinitySupportLevel, CoreType, CoreTypeSource, CoreTypes, CpuTopology,
    UnknownCoreTypes, affinity_capability, detect_core_types, detect_cpu_characteristics,
    detect_cpu_topology,
};

pub(crate) struct ReadHost {
    pub(crate) affinity: AffinityCapability,
    /// Why an engine's CPU time cannot be read, if it cannot.
    pub(crate) cpu_time: Result<(), String>,
    pub(crate) topology: Result<CpuTopology, String>,
    pub(crate) core_types: Result<CoreTypes, UnknownCoreTypes>,
}

impl ReadHost {
    pub(crate) fn detect() -> Self {
        let topology = detect_cpu_topology().map_err(|error| error.to_string());
        let core_types = topology
            .as_ref()
            .map_err(UnknownCoreTypes::unknown)
            .and_then(|topology| {
                let characteristics = detect_cpu_characteristics(topology).ok();
                detect_core_types(topology, characteristics.as_ref())
            });
        Self {
            affinity: affinity_capability(),
            cpu_time: colosseum_uci::cpu_time_support().map(|_| ()),
            topology,
            core_types,
        }
    }

    /// This host as one that cannot pin and counts all its cores as fast, so
    /// that a test covers such reads on every platform.
    pub(crate) fn without_pinning(mut self) -> Self {
        self.affinity = AffinityCapability {
            level: AffinitySupportLevel::Unavailable,
            mechanism: None,
            constraints: Vec::new(),
            reason: Some("a test turned pinning off".into()),
        };
        self.core_types = self
            .topology
            .as_ref()
            .map_err(UnknownCoreTypes::unknown)
            .map(|topology| CoreTypes {
                source: CoreTypeSource::MacOsPerformanceLevels,
                types: vec![CoreType {
                    name: "performance".into(),
                    physical_cores: topology.physical_core_count,
                    logical_cpus: None,
                }],
            });
        self
    }

    /// Why no engine can be pinned here; `None` where it can.
    pub(crate) fn pinning_unavailable(&self) -> Option<&str> {
        (self.affinity.level == AffinitySupportLevel::Unavailable).then(|| {
            self.affinity
                .reason
                .as_deref()
                .unwrap_or("this system does not pin processes")
        })
    }

    /// How many engines or threads an unpinned read may run at once. The system
    /// moves the ones above the fast cores to slow ones, so there are no more.
    pub(crate) fn fast_cores(&self) -> Result<&CoreType, String> {
        self.core_types
            .as_ref()
            .map_err(|reason| format!("the number of fast cores is not known: {reason}"))?
            .types
            .first()
            .ok_or_else(|| "the host reports no cores".into())
    }
}
