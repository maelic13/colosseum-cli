//! Which of the host's cores are fast. A processor may mix core types of
//! different speed. This reports each type with its cores, the fastest first,
//! and `--placement auto` refuses to choose between them.

#[cfg(any(target_os = "linux", test))]
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::characteristics::{CoreClass, CpuCharacteristics};
use crate::topology::{CpuTopology, LogicalCpuId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CoreTypeSource {
    /// The efficiency class of each CPU set.
    WindowsEfficiencyClass,
    /// The kernel's CPU list for each core type of a hybrid processor.
    LinuxHybridCpuLists,
    /// One counter unit serves every core, so there is one core type.
    LinuxSingleCounterUnit,
    /// The kernel's relative capacity of each CPU.
    LinuxCapacity,
    /// The processor says whether it mixes core types.
    ProcessorTopologyLeaf,
    /// Core counts for each performance level.
    MacOsPerformanceLevels,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreType {
    /// As the source names it.
    pub name: String,
    pub physical_cores: usize,
    /// `None` where the system gives counts only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_cpus: Option<Vec<LogicalCpuId>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreTypes {
    pub source: CoreTypeSource,
    /// The fastest first.
    pub types: Vec<CoreType>,
}

/// Why the core types are not known, and whether the host is known to mix
/// them all the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCoreTypes {
    pub reason: String,
    pub mixed: bool,
}

impl UnknownCoreTypes {
    #[must_use]
    pub fn unknown(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            mixed: false,
        }
    }

    #[must_use]
    pub fn mixed(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            mixed: true,
        }
    }
}

impl std::fmt::Display for UnknownCoreTypes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.reason)
    }
}

/// The host's core types, or why they are not known.
pub fn detect_core_types(
    topology: &CpuTopology,
    characteristics: Option<&CpuCharacteristics>,
) -> Result<CoreTypes, UnknownCoreTypes> {
    #[cfg(windows)]
    {
        let _ = topology;
        core_types_from_classes(
            characteristics.ok_or_else(|| {
                UnknownCoreTypes::unknown("the CPU sets' efficiency classes are not known")
            })?,
            CoreTypeSource::WindowsEfficiencyClass,
        )
    }
    #[cfg(target_os = "linux")]
    {
        linux::evidence(std::path::Path::new("/"))
            .map_err(UnknownCoreTypes::unknown)?
            .core_types(topology, characteristics)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = characteristics;
        macos::detect(topology).map_err(UnknownCoreTypes::unknown)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (topology, characteristics);
        Err(UnknownCoreTypes::unknown(format!(
            "no core-type source for {}",
            std::env::consts::OS
        )))
    }
}

/// Cores grouped by their class, the highest first. A class known for some
/// cores only is a host whose types differ in a way it does not tell.
pub fn core_types_from_classes(
    characteristics: &CpuCharacteristics,
    source: CoreTypeSource,
) -> Result<CoreTypes, UnknownCoreTypes> {
    let mut groups = std::collections::BTreeMap::<CoreClass, (usize, Vec<LogicalCpuId>)>::new();
    for core in &characteristics.cores {
        let (cores, cpus) = groups.entry(core.core_class).or_default();
        *cores += 1;
        cpus.extend(&core.logical_cpus);
    }
    match (groups.contains_key(&CoreClass::Unknown), groups.len()) {
        (_, 0) => return Err(UnknownCoreTypes::unknown("no core is reported")),
        (true, 1) => return Err(UnknownCoreTypes::unknown("no core class is reported")),
        (true, _) => {
            return Err(UnknownCoreTypes::mixed(
                "a core class is reported for some cores only",
            ));
        }
        (false, _) => {}
    }
    let types = groups
        .into_iter()
        .rev()
        .map(|(class, (physical_cores, cpus))| CoreType {
            name: match class {
                CoreClass::Unknown => "unknown".into(),
                CoreClass::WindowsEfficiencyClass(value) => format!("efficiency class {value}"),
                CoreClass::LinuxCapacity(value) => format!("capacity {value}"),
            },
            physical_cores,
            logical_cpus: Some(cpus),
        })
        .collect::<Vec<_>>();
    Ok(CoreTypes { source, types })
}

/// What a Linux host shows about its core types.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Default)]
struct LinuxEvidence {
    virtual_machine: bool,
    /// The kernel's CPU list of each counter unit that has one: one unit for
    /// each core type of a hybrid processor.
    hybrid: BTreeMap<String, BTreeSet<u32>>,
    /// A processor whose core types would each have a counter unit has one.
    single_counter_unit: bool,
    /// Whether the processor says that it mixes core types.
    mixed: Option<bool>,
}

/// The kernel's names for the counter units of an Intel hybrid processor's core
/// types, the fastest first, and what to call them. Another unit keeps its own
/// name and comes after them.
#[cfg(any(target_os = "linux", test))]
const KNOWN_UNITS: [(&str, &str); 3] = [
    ("cpu_core", "performance"),
    ("cpu_atom", "efficiency"),
    ("cpu_lowpower", "low-power efficiency"),
];

#[cfg(any(target_os = "linux", test))]
impl LinuxEvidence {
    /// The CPU capacity comes after the hybrid lists: a kernel may give every
    /// CPU of a hybrid processor the same one.
    fn core_types(
        &self,
        topology: &CpuTopology,
        characteristics: Option<&CpuCharacteristics>,
    ) -> Result<CoreTypes, UnknownCoreTypes> {
        if self.virtual_machine {
            return Err(UnknownCoreTypes::unknown(
                "in a virtual machine the outer system decides which real core runs a CPU",
            ));
        }
        let cores = topology.cores().ok_or_else(|| {
            UnknownCoreTypes::unknown("the logical CPUs of each core are not known")
        })?;
        if !self.hybrid.is_empty() {
            return self.split_by_hybrid_lists(cores);
        }
        if let Some(known) = characteristics {
            match core_types_from_classes(known, CoreTypeSource::LinuxCapacity) {
                // On x86 a kernel may give every CPU the same capacity, whatever
                // the core types.
                Ok(found) if found.types.len() > 1 || !cfg!(target_arch = "x86_64") => {
                    return Ok(found);
                }
                Err(error) if error.mixed => return Err(error),
                _ => {}
            }
        }
        let source = match self.mixed {
            Some(true) => {
                return Err(UnknownCoreTypes::mixed(
                    "the processor mixes core types, and the kernel does not say which CPU has which",
                ));
            }
            Some(false) => CoreTypeSource::ProcessorTopologyLeaf,
            None if self.single_counter_unit => CoreTypeSource::LinuxSingleCounterUnit,
            None => {
                return Err(UnknownCoreTypes::unknown(
                    "neither the kernel nor the processor tells the core types",
                ));
            }
        };
        Ok(CoreTypes {
            source,
            types: vec![CoreType {
                name: "all cores alike".into(),
                physical_cores: cores.len(),
                logical_cpus: Some(
                    cores
                        .iter()
                        .flat_map(|core| core.logical_cpus.iter().copied())
                        .collect(),
                ),
            }],
        })
    }

    fn split_by_hybrid_lists(
        &self,
        cores: &[crate::topology::PhysicalCore],
    ) -> Result<CoreTypes, UnknownCoreTypes> {
        let known = |unit: &str| KNOWN_UNITS.iter().position(|(name, _)| *name == unit);
        let mut units = self.hybrid.iter().collect::<Vec<_>>();
        units.sort_by_key(|(unit, _)| (known(unit).unwrap_or(usize::MAX), unit.as_str()));
        let mut types = Vec::new();
        let mut placed = 0;
        for (unit, listed) in units {
            let name = known(unit).map_or(unit.as_str(), |index| KNOWN_UNITS[index].1);
            let members = cores
                .iter()
                .filter(|core| {
                    core.logical_cpus
                        .iter()
                        .all(|cpu| listed.contains(&cpu.number))
                })
                .collect::<Vec<_>>();
            placed += members.len();
            if !members.is_empty() {
                types.push(CoreType {
                    name: name.into(),
                    physical_cores: members.len(),
                    logical_cpus: Some(
                        members
                            .iter()
                            .flat_map(|core| core.logical_cpus.iter().copied())
                            .collect(),
                    ),
                });
            }
        }
        if placed != cores.len() {
            let reason = format!(
                "the kernel's core-type lists cover {placed} of {} cores",
                cores.len()
            );
            return Err(if self.hybrid.len() > 1 {
                UnknownCoreTypes::mixed(reason)
            } else {
                UnknownCoreTypes::unknown(reason)
            });
        }
        Ok(CoreTypes {
            source: CoreTypeSource::LinuxHybridCpuLists,
            types,
        })
    }
}

#[cfg(any(target_os = "linux", test))]
mod linux {
    use std::path::Path;

    use super::LinuxEvidence;
    use crate::characteristics::parse_cpu_list;

    /// Reads the host's evidence below `root`, which is `/` outside tests.
    pub(super) fn evidence(root: &Path) -> Result<LinuxEvidence, String> {
        let cpuinfo = std::fs::read_to_string(root.join("proc/cpuinfo")).unwrap_or_default();
        let field = |name: &str| {
            cpuinfo.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                (key.trim() == name).then_some(value.trim())
            })
        };
        let mut found = LinuxEvidence {
            virtual_machine: field("flags")
                .is_some_and(|flags| flags.split_ascii_whitespace().any(|f| f == "hypervisor")),
            ..LinuxEvidence::default()
        };
        let devices = root.join("sys/devices");
        // A counter unit that serves only some CPUs lists them in `cpus`.
        for unit in std::fs::read_dir(&devices).into_iter().flatten().flatten() {
            let path = unit.path().join("cpus");
            let Ok(list) = std::fs::read_to_string(&path) else {
                continue;
            };
            let cpus = parse_cpu_list(&path, &list).map_err(|error| error.to_string())?;
            found.hybrid.insert(
                unit.file_name().to_string_lossy().into_owned(),
                cpus.into_iter().map(|cpu| cpu.number).collect(),
            );
        }
        match field("vendor_id") {
            Some("GenuineIntel") => found.single_counter_unit = devices.join("cpu").is_dir(),
            Some("AuthenticAMD") => found.mixed = processor_mixes_core_types(),
            _ => {}
        }
        Ok(found)
    }

    /// The extended topology leaf of an AMD processor, bit 30 of EAX. The first
    /// processors with two core types have the leaf, so one without it has one
    /// type.
    #[cfg(target_arch = "x86_64")]
    fn processor_mixes_core_types() -> Option<bool> {
        use core::arch::x86_64::{__cpuid, __cpuid_count};
        const TOPOLOGY: u32 = 0x8000_0026;
        // `cpuid` exists on every x86-64 processor.
        if __cpuid(0x8000_0000).eax < TOPOLOGY {
            return Some(false);
        }
        Some(__cpuid_count(TOPOLOGY, 0).eax & (1 << 30) != 0)
    }

    #[cfg(not(target_arch = "x86_64"))]
    fn processor_mixes_core_types() -> Option<bool> {
        None
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::CString;

    use super::{CoreType, CoreTypeSource, CoreTypes};
    use crate::topology::CpuTopology;

    /// Level 0 is the fastest. A Mac without levels, as Intel ones are, has one
    /// core type.
    pub(super) fn detect(topology: &CpuTopology) -> Result<CoreTypes, String> {
        let source = CoreTypeSource::MacOsPerformanceLevels;
        let levels = number("hw.nperflevels").unwrap_or(0);
        if levels == 0 {
            return Ok(CoreTypes {
                source,
                types: vec![CoreType {
                    name: "all cores alike".into(),
                    physical_cores: topology.physical_core_count,
                    logical_cpus: None,
                }],
            });
        }
        let types = (0..levels)
            .map(|level| {
                let count = format!("hw.perflevel{level}.physicalcpu");
                Ok(CoreType {
                    name: text(&format!("hw.perflevel{level}.name"))
                        .map_or_else(|| format!("level {level}"), |name| name.to_lowercase()),
                    physical_cores: number(&count).ok_or(format!("sysctl {count} failed"))?
                        as usize,
                    logical_cpus: None,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(CoreTypes { source, types })
    }

    fn read(name: &str, buffer: &mut [u8]) -> Option<usize> {
        let name = CString::new(name).ok()?;
        let mut length = buffer.len();
        // SAFETY: the buffer is live and its length is passed; the call writes
        // at most that and sets `length` to what it wrote.
        let status = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                &mut length,
                std::ptr::null_mut(),
                0,
            )
        };
        (status == 0).then_some(length)
    }

    fn number(name: &str) -> Option<u32> {
        let mut buffer = [0_u8; 4];
        (read(name, &mut buffer)? == 4).then(|| u32::from_ne_bytes(buffer))
    }

    fn text(name: &str) -> Option<String> {
        let mut buffer = [0_u8; 64];
        let length = read(name, &mut buffer)?;
        let text = std::str::from_utf8(&buffer[..length]).ok()?;
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::characteristics::{CharacteristicsSource, PhysicalCoreCharacteristics};
    use crate::topology::{PhysicalCore, SiblingMapping, TopologySource};

    /// Two cores with two CPUs each, 0-1 and 2-3, then four single ones, 4-7.
    fn hybrid_topology() -> CpuTopology {
        let cores = [&[0, 1][..], &[2, 3], &[4], &[5], &[6], &[7]]
            .iter()
            .map(|cpus| PhysicalCore {
                logical_cpus: cpus.iter().copied().map(LogicalCpuId::from).collect(),
            })
            .collect::<Vec<_>>();
        CpuTopology {
            source: TopologySource::LinuxThreadSiblingsList,
            physical_core_count: cores.len(),
            logical_cpu_count: 8,
            sibling_mapping: SiblingMapping::Known { cores },
        }
    }

    fn with_classes(
        topology: &CpuTopology,
        class: impl Fn(usize) -> CoreClass,
    ) -> CpuCharacteristics {
        CpuCharacteristics {
            source: CharacteristicsSource::LinuxSysfs,
            cores: topology
                .cores()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(index, core)| PhysicalCoreCharacteristics {
                    logical_cpus: core.logical_cpus.clone(),
                    core_class: class(index),
                    numa_node: None,
                    last_level_cache: None,
                })
                .collect(),
        }
    }

    /// Each type as its name, its cores and its CPU numbers.
    fn shape(types: &CoreTypes) -> Vec<(String, usize, Vec<u32>)> {
        types
            .types
            .iter()
            .map(|kind| {
                let cpus = kind.logical_cpus.as_ref().unwrap();
                let numbers = cpus.iter().map(|cpu| cpu.number).collect();
                (kind.name.clone(), kind.physical_cores, numbers)
            })
            .collect()
    }

    /// The host's files below a directory: its processor, and the CPU list of
    /// each counter unit, `None` for a unit without one.
    fn host(cpuinfo: &str, units: &[(&str, Option<&str>)]) -> LinuxEvidence {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("proc")).unwrap();
        std::fs::write(root.path().join("proc/cpuinfo"), cpuinfo).unwrap();
        for (unit, cpus) in units {
            let unit = root.path().join("sys/devices").join(unit);
            std::fs::create_dir_all(&unit).unwrap();
            if let Some(cpus) = cpus {
                std::fs::write(unit.join("cpus"), format!("{cpus}\n")).unwrap();
            }
        }
        linux::evidence(root.path()).unwrap()
    }

    const INTEL: &str = "processor\t: 0\nvendor_id\t: GenuineIntel\nflags\t\t: fpu sse2\n";

    /// The kernel gives all CPUs the same capacity, and its lists still tell
    /// the types apart.
    #[test]
    fn a_hybrid_processor_is_split_by_the_kernels_lists() {
        let topology = hybrid_topology();
        let alike = with_classes(&topology, |_| CoreClass::LinuxCapacity(1024));
        let found = host(
            INTEL,
            &[
                ("cpu_atom", Some("4-5")),
                ("cpu_core", Some("0-3")),
                ("cpu_lowpower", Some("6,7")),
            ],
        )
        .core_types(&topology, Some(&alike))
        .unwrap();
        assert_eq!(found.source, CoreTypeSource::LinuxHybridCpuLists);
        assert_eq!(
            shape(&found),
            [
                ("performance".into(), 2, vec![0, 1, 2, 3]),
                ("efficiency".into(), 2, vec![4, 5]),
                ("low-power efficiency".into(), 2, vec![6, 7]),
            ]
        );
        let partial = host(INTEL, &[("cpu_core", Some("0-3")), ("cpu_atom", Some("4"))])
            .core_types(&topology, Some(&alike));
        let partial = partial.unwrap_err();
        assert!(
            partial.reason.contains("cover 3 of 6") && partial.mixed,
            "{partial:?}"
        );
    }

    /// A unit whose name the code does not know still splits the cores: what
    /// counts is that the kernel lists them apart.
    #[test]
    fn counter_units_of_any_name_split_the_cores() {
        let topology = hybrid_topology();
        let found = host(
            "processor\t: 0\nCPU implementer\t: 0x41\n",
            &[
                ("armv8_cortex_a55", Some("4-7")),
                ("armv8_cortex_a78", Some("0-3")),
            ],
        )
        .core_types(&topology, None)
        .unwrap();
        let names = found.types.iter().map(|kind| kind.name.as_str());
        assert_eq!(
            names.collect::<Vec<_>>(),
            ["armv8_cortex_a55", "armv8_cortex_a78"]
        );
        // One unit for all cores is one type.
        let one = host(INTEL, &[("armv8_pmuv3_0", Some("0-7"))]);
        assert_eq!(one.core_types(&topology, None).unwrap().types.len(), 1);
    }

    #[test]
    fn differing_capacities_split_the_cores_and_the_largest_comes_first() {
        let topology = hybrid_topology();
        let known = with_classes(&topology, |core| {
            CoreClass::LinuxCapacity(if core < 2 { 446 } else { 1024 })
        });
        let found = LinuxEvidence::default()
            .core_types(&topology, Some(&known))
            .unwrap();
        assert_eq!(found.source, CoreTypeSource::LinuxCapacity);
        assert_eq!(
            shape(&found),
            [
                ("capacity 1024".into(), 4, vec![4, 5, 6, 7]),
                ("capacity 446".into(), 2, vec![0, 1, 2, 3]),
            ]
        );
    }

    #[test]
    fn a_processor_with_one_core_type_needs_evidence_for_it() {
        let topology = hybrid_topology();
        let unknown = with_classes(&topology, |_| CoreClass::Unknown);
        let types = |evidence: LinuxEvidence| evidence.core_types(&topology, Some(&unknown));
        let one = types(host(INTEL, &[("cpu", None)])).unwrap();
        assert_eq!(one.source, CoreTypeSource::LinuxSingleCounterUnit);
        assert_eq!((one.types.len(), one.types[0].physical_cores), (1, 6));
        let reported = types(LinuxEvidence {
            mixed: Some(false),
            ..LinuxEvidence::default()
        });
        assert_eq!(
            reported.unwrap().source,
            CoreTypeSource::ProcessorTopologyLeaf
        );

        // Neither a counter unit, as in a kernel without them, nor a word from
        // the processor.
        let silent = types(host(INTEL, &[])).unwrap_err();
        assert!(!silent.mixed, "{silent:?}");
        let mixed = types(LinuxEvidence {
            mixed: Some(true),
            single_counter_unit: true,
            ..LinuxEvidence::default()
        });
        let mixed = mixed.unwrap_err();
        assert!(mixed.reason.contains("mixes core types") && mixed.mixed);
        let partly = with_classes(&topology, |core| {
            if core < 2 {
                CoreClass::LinuxCapacity(1024)
            } else {
                CoreClass::Unknown
            }
        });
        let partly = LinuxEvidence::default().core_types(&topology, Some(&partly));
        assert!(partly.unwrap_err().mixed);
        let guest = INTEL.replace("sse2", "sse2 hypervisor");
        let guest = types(host(&guest, &[("cpu", None)]));
        let guest = guest.unwrap_err();
        assert!(guest.reason.contains("virtual machine") && !guest.mixed);
    }

    #[test]
    fn this_host_reports_every_core_once_or_says_why_not() {
        let topology = crate::topology::detect_cpu_topology().unwrap();
        let known = crate::characteristics::detect_cpu_characteristics(&topology).ok();
        let found = detect_core_types(&topology, known.as_ref());
        // Only Linux has hosts, virtual machines among them, that do not tell.
        if cfg!(target_os = "linux") && found.is_err() {
            return;
        }
        let cores = found.unwrap().types.into_iter();
        let cores = cores.map(|kind| kind.physical_cores).sum::<usize>();
        assert_eq!(cores, topology.physical_core_count);
    }
}
