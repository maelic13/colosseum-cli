//! CPU placement policy: chooses the logical CPUs the games may use and divides
//! them between game slots. The affinity adapter applies the result.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use colosseum_application::CpuAllocation;

use crate::allowed_cpus::AllowedCpuSet;
use crate::characteristics::{CacheDomainId, CoreClass, CpuCharacteristics, NumaNodeId};
use crate::core_types::{CoreTypes, UnknownCoreTypes};
use crate::topology::{CpuTopology, LogicalCpuId, PhysicalCore, cpu_list_text};

/// Physical cores `auto` leaves free for the harness and the operating system.
/// One, with all its SMT siblings, is enough; a second costs a game slot for no
/// measured benefit.
pub const DEFAULT_AUTO_HEADROOM_PHYSICAL_CORES: usize = 1;

/// Which SMT siblings of a core `auto` placement keeps. With both, the
/// operating system may put two threads of one engine on one core, so an engine
/// with several threads gets one logical CPU per core.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SiblingPolicy {
    /// Every allowed SMT sibling of each selected core.
    #[default]
    AllSiblings,
    /// The lowest-numbered allowed logical CPU of each selected core.
    OneLogicalCpuPerCore,
}

impl SiblingPolicy {
    /// Leaves the default out of a resolved configuration, so that one without
    /// this field keeps its hash.
    #[must_use]
    pub fn is_all_siblings(&self) -> bool {
        *self == Self::AllSiblings
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum CpuPlacementPolicy {
    /// All but `headroom_physical_cores` physical cores, each with the logical
    /// CPUs that `siblings` keeps.
    Auto {
        #[serde(default = "default_auto_headroom_physical_cores")]
        headroom_physical_cores: usize,
        #[serde(default, skip_serializing_if = "SiblingPolicy::is_all_siblings")]
        siblings: SiblingPolicy,
    },
    /// Leaves scheduling to the operating system.
    Off,
    /// Exactly these logical CPUs.
    Explicit { cpus: Vec<LogicalCpuId> },
}

impl Default for CpuPlacementPolicy {
    fn default() -> Self {
        Self::auto(DEFAULT_AUTO_HEADROOM_PHYSICAL_CORES)
    }
}

impl CpuPlacementPolicy {
    /// Keeps every sibling of its cores.
    #[must_use]
    pub fn auto(headroom_physical_cores: usize) -> Self {
        Self::Auto {
            headroom_physical_cores,
            siblings: SiblingPolicy::AllSiblings,
        }
    }

    /// `auto` with one logical CPU per core, for engines that run several
    /// threads. Off and an explicit list are the user's own choice and stay
    /// unchanged.
    #[must_use]
    pub fn for_multi_threaded_engines(self) -> Self {
        match self {
            Self::Auto {
                headroom_physical_cores,
                ..
            } => Self::Auto {
                headroom_physical_cores,
                siblings: SiblingPolicy::OneLogicalCpuPerCore,
            },
            other => other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CpuPlacementPlan {
    Unrestricted,
    /// From `auto`: each core holds the logical CPUs the sibling policy kept.
    WholePhysicalCores {
        cores: Vec<PhysicalCore>,
        headroom_physical_cores: usize,
    },
    ExplicitLogicalCpus {
        cpus: Vec<LogicalCpuId>,
        physical_cores: Vec<PhysicalCore>,
    },
}

impl CpuPlacementPlan {
    /// `None` when unrestricted. `auto` lists them core by core, an explicit
    /// list in ascending order.
    #[must_use]
    pub fn logical_cpus(&self) -> Option<Vec<LogicalCpuId>> {
        match self {
            Self::Unrestricted => None,
            Self::WholePhysicalCores { cores, .. } => Some(
                cores
                    .iter()
                    .flat_map(|core| core.logical_cpus.iter().copied())
                    .collect(),
            ),
            Self::ExplicitLogicalCpus { cpus, .. } => Some(cpus.clone()),
        }
    }

    fn physical_cores(&self) -> Option<&[PhysicalCore]> {
        match self {
            Self::Unrestricted => None,
            Self::WholePhysicalCores { cores, .. } => Some(cores),
            Self::ExplicitLogicalCpus { physical_cores, .. } => Some(physical_cores),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineCpuPlacement {
    pub allocation: CpuAllocation,
    pub physical_core_count: usize,
    pub core_classes: Vec<CoreClass>,
    pub numa_nodes: Vec<NumaNodeId>,
    #[serde(default)]
    pub cache_domains: Vec<CacheDomainId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlacementAsymmetry {
    EngineASpansCoreClasses,
    EngineBSpansCoreClasses,
    EngineASpansNumaNodes,
    EngineBSpansNumaNodes,
    EngineASpansCacheDomains,
    EngineBSpansCacheDomains,
    CoreClassMismatch,
    NumaNodeMismatch,
    CacheDomainMismatch,
}

/// The CPUs of the two engines on one game slot, and how the two placements
/// differ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameSlotCpuAllocation {
    pub slot_index: usize,
    pub engine_a: EngineCpuPlacement,
    pub engine_b: EngineCpuPlacement,
    pub asymmetries: Vec<PlacementAsymmetry>,
}

/// How a game slot's cores are divided between its two engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum SlotAllocation {
    /// Both engines use the same cores. Without pondering only one of them
    /// searches at a time, so separate cores would leave half the pool idle.
    Shared { cores_per_game: usize },
    /// Each engine has its own cores. Needed with pondering, when both search
    /// at the same time.
    PerEngine { cores_per_engine: usize },
}

impl SlotAllocation {
    #[must_use]
    pub fn cores_per_slot(self) -> usize {
        match self {
            Self::Shared { cores_per_game } => cores_per_game,
            Self::PerEngine { cores_per_engine } => cores_per_engine * 2,
        }
    }

    #[must_use]
    pub fn cores_per_engine(self) -> usize {
        match self {
            Self::Shared { cores_per_game } => cores_per_game,
            Self::PerEngine { cores_per_engine } => cores_per_engine,
        }
    }

    /// Shown in refusals and run records.
    #[must_use]
    pub fn pool_formula(self) -> &'static str {
        match self {
            Self::Shared { .. } => "game-slots x cores-per-game",
            Self::PerEngine { .. } => "game-slots x 2 x cores-per-engine",
        }
    }

    fn is_zero(self) -> bool {
        self.cores_per_engine() == 0
    }
}

#[derive(Debug, Clone)]
struct LocatedCore {
    core: PhysicalCore,
    core_class: CoreClass,
    numa_node: Option<NumaNodeId>,
    cache_domain: Option<CacheDomainId>,
}

type LocationKey = (CoreClass, Option<NumaNodeId>, Option<CacheDomainId>);

/// Divides the selected cores between the game slots. Slots never share a core,
/// and a core's selected siblings stay together. An unrestricted plan leaves
/// every engine unrestricted.
pub fn allocate_game_slots(
    plan: &CpuPlacementPlan,
    characteristics: &CpuCharacteristics,
    game_slots: usize,
    allocation: SlotAllocation,
) -> Result<Vec<GameSlotCpuAllocation>, CpuPlacementError> {
    if game_slots == 0 {
        return Err(CpuPlacementError::ZeroGameSlots);
    }
    if allocation.is_zero() {
        return Err(CpuPlacementError::ZeroCoresPerEngine);
    }
    let Some(cores) = plan.physical_cores() else {
        return Ok((0..game_slots)
            .map(|slot_index| GameSlotCpuAllocation {
                slot_index,
                engine_a: unrestricted_engine_placement(),
                engine_b: unrestricted_engine_placement(),
                asymmetries: Vec::new(),
            })
            .collect());
    };
    let required = game_slots
        .checked_mul(allocation.cores_per_slot())
        .ok_or(CpuPlacementError::AllocationSizeOverflow)?;
    if required > cores.len() {
        return Err(CpuPlacementError::InsufficientPhysicalCores {
            required,
            available: cores.len(),
            game_slots,
            formula: allocation.pool_formula(),
        });
    }

    let mut remaining = locate_cores(cores, characteristics)?;
    let mut slots = Vec::with_capacity(game_slots);
    for slot_index in 0..game_slots {
        let (engine_a_cores, engine_b_cores) = match allocation {
            SlotAllocation::Shared { cores_per_game } => {
                let shared = take_shared_slot(&mut remaining, cores_per_game);
                (shared.clone(), shared)
            }
            SlotAllocation::PerEngine { cores_per_engine } => {
                take_symmetric_slot(&mut remaining, cores_per_engine)
            }
        };
        let engine_a = engine_placement(&engine_a_cores);
        let engine_b = engine_placement(&engine_b_cores);
        let asymmetries = placement_asymmetries(&engine_a, &engine_b);
        slots.push(GameSlotCpuAllocation {
            slot_index,
            engine_a,
            engine_b,
            asymmetries,
        });
    }
    Ok(slots)
}

/// Takes a slot's cores from one core class, NUMA node and cache domain when
/// the pool allows it.
fn take_shared_slot(remaining: &mut Vec<LocatedCore>, cores_per_game: usize) -> Vec<LocatedCore> {
    let groups = location_groups(remaining);
    if let Some(indices) = groups
        .values()
        .find(|indices| indices.len() >= cores_per_game)
    {
        let selected = indices[..cores_per_game].to_vec();
        return take_indices(remaining, &selected);
    }
    take_indices(remaining, &(0..cores_per_game).collect::<Vec<_>>())
}

fn unrestricted_engine_placement() -> EngineCpuPlacement {
    EngineCpuPlacement {
        allocation: CpuAllocation::Unrestricted,
        physical_core_count: 0,
        core_classes: Vec::new(),
        numa_nodes: Vec::new(),
        cache_domains: Vec::new(),
    }
}

fn locate_cores(
    cores: &[PhysicalCore],
    characteristics: &CpuCharacteristics,
) -> Result<Vec<LocatedCore>, CpuPlacementError> {
    let mut by_cpu = BTreeMap::new();
    for characteristic in &characteristics.cores {
        for cpu in &characteristic.logical_cpus {
            if by_cpu.insert(*cpu, characteristic).is_some() {
                return Err(CpuPlacementError::DuplicateCoreCharacteristics(*cpu));
            }
        }
    }
    cores
        .iter()
        .map(|core| {
            let identity = core.logical_cpus[0];
            let characteristic = core
                .logical_cpus
                .first()
                .and_then(|cpu| by_cpu.get(cpu))
                .ok_or(CpuPlacementError::MissingCoreCharacteristics(identity))?;
            if !core
                .logical_cpus
                .iter()
                .all(|cpu| characteristic.logical_cpus.contains(cpu))
            {
                return Err(CpuPlacementError::InconsistentCoreCharacteristics);
            }
            Ok(LocatedCore {
                core: core.clone(),
                core_class: characteristic.core_class,
                numa_node: characteristic.numa_node,
                cache_domain: characteristic.last_level_cache,
            })
        })
        .collect()
}

fn take_symmetric_slot(
    remaining: &mut Vec<LocatedCore>,
    cores_per_engine: usize,
) -> (Vec<LocatedCore>, Vec<LocatedCore>) {
    let groups = location_groups(remaining);
    if let Some(indices) = groups
        .values()
        .find(|indices| indices.len() >= cores_per_engine * 2)
    {
        let selected = take_indices(remaining, &indices[..cores_per_engine * 2]);
        return (
            selected[..cores_per_engine].to_vec(),
            selected[cores_per_engine..].to_vec(),
        );
    }

    let keys = groups.keys().copied().collect::<Vec<_>>();
    for require_same_class in [true, false] {
        for (left_index, left) in keys.iter().enumerate() {
            if groups[left].len() < cores_per_engine {
                continue;
            }
            for right in keys.iter().skip(left_index + 1) {
                if groups[right].len() < cores_per_engine
                    || (require_same_class && left.0 != right.0)
                {
                    continue;
                }
                let a = groups[left][..cores_per_engine].to_vec();
                let b = groups[right][..cores_per_engine].to_vec();
                let engine_a = take_indices(remaining, &a);
                let adjusted_b = b
                    .into_iter()
                    .map(|index| index - a.iter().filter(|removed| **removed < index).count())
                    .collect::<Vec<_>>();
                let engine_b = take_indices(remaining, &adjusted_b);
                return (engine_a, engine_b);
            }
        }
    }

    let selected = take_indices(remaining, &(0..cores_per_engine * 2).collect::<Vec<_>>());
    (
        selected[..cores_per_engine].to_vec(),
        selected[cores_per_engine..].to_vec(),
    )
}

fn location_groups(cores: &[LocatedCore]) -> BTreeMap<LocationKey, Vec<usize>> {
    let mut groups = BTreeMap::new();
    for (index, core) in cores.iter().enumerate() {
        groups
            .entry((core.core_class, core.numa_node, core.cache_domain))
            .or_insert_with(Vec::new)
            .push(index);
    }
    groups
}

fn take_indices(cores: &mut Vec<LocatedCore>, indices: &[usize]) -> Vec<LocatedCore> {
    let mut selected = indices
        .iter()
        .map(|index| cores[*index].clone())
        .collect::<Vec<_>>();
    for index in indices.iter().rev() {
        cores.remove(*index);
    }
    selected.sort_by_key(|core| core.core.logical_cpus[0]);
    selected
}

fn engine_placement(cores: &[LocatedCore]) -> EngineCpuPlacement {
    EngineCpuPlacement {
        allocation: CpuAllocation::Enforced(
            cores
                .iter()
                .flat_map(|core| core.core.logical_cpus.iter().copied())
                .collect(),
        ),
        physical_core_count: cores.len(),
        core_classes: cores
            .iter()
            .map(|core| core.core_class)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        numa_nodes: cores
            .iter()
            .filter_map(|core| core.numa_node)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        cache_domains: cores
            .iter()
            .filter_map(|core| core.cache_domain)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
    }
}

fn placement_asymmetries(
    engine_a: &EngineCpuPlacement,
    engine_b: &EngineCpuPlacement,
) -> Vec<PlacementAsymmetry> {
    let mut output = Vec::new();
    if engine_a.core_classes.len() > 1 {
        output.push(PlacementAsymmetry::EngineASpansCoreClasses);
    }
    if engine_b.core_classes.len() > 1 {
        output.push(PlacementAsymmetry::EngineBSpansCoreClasses);
    }
    if engine_a.numa_nodes.len() > 1 {
        output.push(PlacementAsymmetry::EngineASpansNumaNodes);
    }
    if engine_b.numa_nodes.len() > 1 {
        output.push(PlacementAsymmetry::EngineBSpansNumaNodes);
    }
    if engine_a.cache_domains.len() > 1 {
        output.push(PlacementAsymmetry::EngineASpansCacheDomains);
    }
    if engine_b.cache_domains.len() > 1 {
        output.push(PlacementAsymmetry::EngineBSpansCacheDomains);
    }
    if engine_a.core_classes != engine_b.core_classes {
        output.push(PlacementAsymmetry::CoreClassMismatch);
    }
    if engine_a.numa_nodes != engine_b.numa_nodes {
        output.push(PlacementAsymmetry::NumaNodeMismatch);
    }
    if engine_a.cache_domains != engine_b.cache_domains {
        output.push(PlacementAsymmetry::CacheDomainMismatch);
    }
    output
}

/// Applies the policy to the CPUs this process may use. An explicit list may
/// name part of a core, but each of its CPUs must exist and be allowed.
pub fn plan_cpu_placement(
    topology: &CpuTopology,
    allowed: &AllowedCpuSet,
    characteristics: &CpuCharacteristics,
    core_types: &Result<CoreTypes, UnknownCoreTypes>,
    policy: &CpuPlacementPolicy,
) -> Result<CpuPlacementPlan, CpuPlacementError> {
    match policy {
        CpuPlacementPolicy::Off => Ok(CpuPlacementPlan::Unrestricted),
        CpuPlacementPolicy::Auto {
            headroom_physical_cores,
            siblings,
        } => {
            let cores = available_cores(topology, allowed)?;
            one_core_type(&cores, core_types)?;
            let mut cores = known_cache_domains(locate_cores(&cores, characteristics)?)?;
            if *headroom_physical_cores >= cores.len() {
                return Err(CpuPlacementError::HeadroomExhaustsTopology {
                    headroom_physical_cores: *headroom_physical_cores,
                    physical_core_count: cores.len(),
                });
            }
            // Headroom is the lowest-numbered cores: Windows services most
            // interrupts on CPU 0, and the harness and the operating system are
            // most likely to run there.
            cores.sort_by_key(|core| core.core.logical_cpus.iter().min().copied());
            Ok(CpuPlacementPlan::WholePhysicalCores {
                cores: cores[*headroom_physical_cores..]
                    .iter()
                    .map(|core| match siblings {
                        SiblingPolicy::AllSiblings => core.core.clone(),
                        SiblingPolicy::OneLogicalCpuPerCore => PhysicalCore {
                            logical_cpus: core
                                .core
                                .logical_cpus
                                .iter()
                                .min()
                                .into_iter()
                                .copied()
                                .collect(),
                        },
                    })
                    .collect(),
                headroom_physical_cores: *headroom_physical_cores,
            })
        }
        CpuPlacementPolicy::Explicit { cpus } => {
            if cpus.is_empty() {
                return Err(CpuPlacementError::EmptyExplicitList);
            }
            let known = known_cores(topology)?
                .iter()
                .flat_map(|core| core.logical_cpus.iter().copied())
                .collect::<BTreeSet<_>>();
            let allowed = known_allowed_cpus(allowed)?;
            let mut selected = BTreeSet::new();
            for cpu in cpus {
                if !selected.insert(*cpu) {
                    return Err(CpuPlacementError::DuplicateExplicitCpu(*cpu));
                }
                if !known.contains(cpu) {
                    return Err(CpuPlacementError::UnknownExplicitCpu(*cpu));
                }
                if !allowed.contains(cpu) {
                    return Err(CpuPlacementError::ExplicitCpuNotAllowed(*cpu));
                }
            }
            let cpus = selected.into_iter().collect::<Vec<_>>();
            let physical_cores = known_cores(topology)?
                .iter()
                .filter_map(|core| {
                    let logical_cpus = core
                        .logical_cpus
                        .iter()
                        .filter(|cpu| cpus.binary_search(cpu).is_ok())
                        .copied()
                        .collect::<Vec<_>>();
                    (!logical_cpus.is_empty()).then_some(PhysicalCore { logical_cpus })
                })
                .collect();
            Ok(CpuPlacementPlan::ExplicitLogicalCpus {
                cpus,
                physical_cores,
            })
        }
    }
}

/// `auto` counts cores and does not choose between core types of different
/// speed: where the cores it may use are of several, it refuses and lists each
/// type's CPUs, so that the user can name them. A host whose types are not
/// known is taken as it is.
fn one_core_type(
    cores: &[PhysicalCore],
    core_types: &Result<CoreTypes, UnknownCoreTypes>,
) -> Result<(), CpuPlacementError> {
    let types = match core_types {
        Ok(types) => types,
        Err(unknown) if unknown.mixed => {
            return Err(CpuPlacementError::MixedCoreTypesUnlisted {
                reason: unknown.reason.clone(),
            });
        }
        Err(_) => return Ok(()),
    };
    let usable = cores
        .iter()
        .flat_map(|core| core.logical_cpus.iter().copied())
        .collect::<BTreeSet<_>>();
    let mut present = Vec::new();
    for kind in &types.types {
        let Some(cpus) = &kind.logical_cpus else {
            if types.types.len() > 1 {
                return Err(CpuPlacementError::MixedCoreTypesUnlisted {
                    reason: "the system gives the number of each core type, not its CPUs".into(),
                });
            }
            continue;
        };
        let here = cpus
            .iter()
            .filter(|cpu| usable.contains(cpu))
            .copied()
            .collect::<Vec<_>>();
        if !here.is_empty() {
            present.push(format!("{} {}", kind.name, cpu_list_text(&here)));
        }
    }
    if present.len() > 1 {
        return Err(CpuPlacementError::MixedCoreTypes {
            types: present.join("; "),
            all: cpu_list_text(&usable.into_iter().collect::<Vec<_>>()),
        });
    }
    Ok(())
}

/// Cache domains known for only some cores are refused: a slot could span two
/// unnoticed, and the user can name the CPUs instead.
fn known_cache_domains(selected: Vec<LocatedCore>) -> Result<Vec<LocatedCore>, CpuPlacementError> {
    let domains = selected
        .iter()
        .map(|core| core.cache_domain)
        .collect::<BTreeSet<_>>();
    if domains.len() > 1 && domains.contains(&None) {
        return Err(CpuPlacementError::PartialCacheTopology {
            detected: describe_topology(&selected),
        });
    }
    if domains == BTreeSet::from([None]) {
        // Without cache reports, several NUMA nodes still mean several cache
        // domains, and a slot could span two of them unnoticed. With no such
        // sign placement proceeds.
        let nodes = selected
            .iter()
            .filter_map(|core| core.numa_node)
            .collect::<BTreeSet<_>>();
        if nodes.len() > 1 {
            return Err(CpuPlacementError::CacheTopologyUnavailable {
                detected: describe_topology(&selected),
            });
        }
    }
    Ok(selected)
}

fn describe_topology(cores: &[LocatedCore]) -> String {
    let classes = cores
        .iter()
        .map(|core| core.core_class)
        .collect::<BTreeSet<_>>();
    let nodes = cores
        .iter()
        .map(|core| core.numa_node)
        .collect::<BTreeSet<_>>();
    let domains = cores
        .iter()
        .map(|core| core.cache_domain)
        .collect::<BTreeSet<_>>();
    format!(
        "{} physical cores; core classes [{}]; NUMA nodes [{}]; last-level cache domains [{}]",
        cores.len(),
        classes
            .iter()
            .map(describe_class)
            .collect::<Vec<_>>()
            .join(", "),
        nodes
            .iter()
            .map(|node| match node {
                Some(node) => format!("{}:{}", node.group, node.number),
                None => "unknown".into(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        domains
            .iter()
            .map(|domain| match domain {
                Some(domain) => format!("L{} #{}", domain.level, domain.index),
                None => "unreported".into(),
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

fn describe_class(class: &CoreClass) -> String {
    match class {
        CoreClass::Unknown => "unknown".into(),
        CoreClass::WindowsEfficiencyClass(value) => format!("windows-efficiency-class {value}"),
        CoreClass::LinuxCapacity(value) => format!("linux-cpu-capacity {value}"),
    }
}

fn default_auto_headroom_physical_cores() -> usize {
    DEFAULT_AUTO_HEADROOM_PHYSICAL_CORES
}

fn known_cores(topology: &CpuTopology) -> Result<&[PhysicalCore], CpuPlacementError> {
    topology
        .cores()
        .ok_or(CpuPlacementError::SiblingMappingUnavailable)
}

fn known_allowed_cpus(
    allowed: &AllowedCpuSet,
) -> Result<BTreeSet<LogicalCpuId>, CpuPlacementError> {
    match allowed {
        AllowedCpuSet::Known { cpus, .. } => {
            if cpus.is_empty() {
                return Err(CpuPlacementError::NoAllowedLogicalCpus);
            }
            Ok(cpus.iter().copied().collect())
        }
        AllowedCpuSet::Unavailable { reason } => Err(CpuPlacementError::AllowedCpuSetUnavailable {
            reason: reason.clone(),
        }),
    }
}

fn available_cores(
    topology: &CpuTopology,
    allowed: &AllowedCpuSet,
) -> Result<Vec<PhysicalCore>, CpuPlacementError> {
    let cores = known_cores(topology)?;
    let known = cores
        .iter()
        .flat_map(|core| core.logical_cpus.iter().copied())
        .collect::<BTreeSet<_>>();
    let allowed = known_allowed_cpus(allowed)?;
    if let Some(cpu) = allowed.iter().find(|cpu| !known.contains(cpu)) {
        return Err(CpuPlacementError::AllowedCpuMissingFromTopology(*cpu));
    }
    let cores = cores
        .iter()
        .filter_map(|core| {
            let logical_cpus = core
                .logical_cpus
                .iter()
                .filter(|cpu| allowed.contains(cpu))
                .copied()
                .collect::<Vec<_>>();
            (!logical_cpus.is_empty()).then_some(PhysicalCore { logical_cpus })
        })
        .collect::<Vec<_>>();
    if cores.is_empty() {
        return Err(CpuPlacementError::NoAllowedLogicalCpus);
    }
    Ok(cores)
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CpuPlacementError {
    #[error("CPU placement requires an exact logical-CPU sibling map, but it is unavailable")]
    SiblingMappingUnavailable,
    #[error("the allowed CPU set is unavailable: {reason}")]
    AllowedCpuSetUnavailable { reason: String },
    #[error("the operating system reports no allowed logical CPUs")]
    NoAllowedLogicalCpus,
    #[error("allowed logical CPU {0:?} is absent from the detected topology")]
    AllowedCpuMissingFromTopology(LogicalCpuId),
    #[error(
        "automatic headroom of {headroom_physical_cores} physical cores leaves no core to allocate from {physical_core_count}"
    )]
    HeadroomExhaustsTopology {
        headroom_physical_cores: usize,
        physical_core_count: usize,
    },
    #[error("explicit CPU placement requires at least one logical CPU")]
    EmptyExplicitList,
    #[error("explicit CPU list contains logical CPU {0:?} more than once")]
    DuplicateExplicitCpu(LogicalCpuId),
    #[error("explicit CPU list contains logical CPU {0:?}, which is not in the detected topology")]
    UnknownExplicitCpu(LogicalCpuId),
    #[error("explicit CPU list contains logical CPU {0:?}, which is not allowed to this process")]
    ExplicitCpuNotAllowed(LogicalCpuId),
    #[error("game-slot count must be at least one")]
    ZeroGameSlots,
    #[error("cores-per-engine must be at least one")]
    ZeroCoresPerEngine,
    #[error("CPU allocation size overflow")]
    AllocationSizeOverflow,
    #[error(
        "{game_slots} game slots need {required} physical cores ({formula}), but placement provides {available}"
    )]
    InsufficientPhysicalCores {
        required: usize,
        available: usize,
        game_slots: usize,
        formula: &'static str,
    },
    #[error("core characteristics contain logical CPU {0:?} more than once")]
    DuplicateCoreCharacteristics(LogicalCpuId),
    #[error("core characteristics are missing for logical CPU {0:?}")]
    MissingCoreCharacteristics(LogicalCpuId),
    #[error("core characteristics do not describe the selected sibling set consistently")]
    InconsistentCoreCharacteristics,
    #[error(
        "automatic CPU placement does not choose between core types, and the CPUs it may use are of several: {types}; give a CPU list instead, of one type or all of them ({all})"
    )]
    MixedCoreTypes { types: String, all: String },
    #[error(
        "automatic CPU placement does not choose between core types, and this host mixes them: {reason}; give a CPU list instead"
    )]
    MixedCoreTypesUnlisted { reason: String },
    #[error(
        "automatic CPU placement cannot keep a game slot inside one last-level cache domain because the host reports cache topology for only some cores ({detected}); supply an explicit CPU list with --placement"
    )]
    PartialCacheTopology { detected: String },
    #[error(
        "automatic CPU placement cannot keep a game slot inside one last-level cache domain because the host reports no cache topology for a part that spans several nodes ({detected}); supply an explicit CPU list with --placement"
    )]
    CacheTopologyUnavailable { detected: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allowed_cpus::AllowedCpuSource;
    use crate::topology::{SiblingMapping, TopologySource};

    fn cpu(number: u32) -> LogicalCpuId {
        LogicalCpuId { group: 0, number }
    }

    fn smt_topology() -> CpuTopology {
        CpuTopology {
            source: TopologySource::LinuxThreadSiblingsList,
            physical_core_count: 4,
            logical_cpu_count: 8,
            sibling_mapping: SiblingMapping::Known {
                cores: vec![
                    PhysicalCore {
                        logical_cpus: vec![cpu(0), cpu(4)],
                    },
                    PhysicalCore {
                        logical_cpus: vec![cpu(1), cpu(5)],
                    },
                    PhysicalCore {
                        logical_cpus: vec![cpu(2), cpu(6)],
                    },
                    PhysicalCore {
                        logical_cpus: vec![cpu(3), cpu(7)],
                    },
                ],
            },
        }
    }

    fn all_allowed(topology: &CpuTopology) -> AllowedCpuSet {
        AllowedCpuSet::Known {
            source: AllowedCpuSource::LinuxSchedulerAffinity,
            cpus: topology
                .cores()
                .unwrap()
                .iter()
                .flat_map(|core| core.logical_cpus.iter().copied())
                .collect(),
        }
    }

    fn plan(
        topology: &CpuTopology,
        policy: &CpuPlacementPolicy,
    ) -> Result<CpuPlacementPlan, CpuPlacementError> {
        plan_with(topology, &characteristics(topology), policy)
    }

    fn plan_with(
        topology: &CpuTopology,
        characteristics: &CpuCharacteristics,
        policy: &CpuPlacementPolicy,
    ) -> Result<CpuPlacementPlan, CpuPlacementError> {
        plan_cpu_placement(
            topology,
            &all_allowed(topology),
            characteristics,
            &types_of(characteristics),
            policy,
        )
    }

    fn types_of(characteristics: &CpuCharacteristics) -> Result<CoreTypes, UnknownCoreTypes> {
        crate::core_types::core_types_from_classes(
            characteristics,
            crate::core_types::CoreTypeSource::WindowsEfficiencyClass,
        )
    }

    fn unknown_types() -> Result<CoreTypes, UnknownCoreTypes> {
        Err(UnknownCoreTypes::unknown("not reported"))
    }

    fn characteristics(topology: &CpuTopology) -> CpuCharacteristics {
        CpuCharacteristics::unknown(topology).unwrap()
    }

    fn characterized(
        topology: &CpuTopology,
        metadata: &[(CoreClass, Option<NumaNodeId>)],
    ) -> CpuCharacteristics {
        located(
            topology,
            &metadata
                .iter()
                .map(|(class, node)| (*class, *node, None))
                .collect::<Vec<_>>(),
        )
    }

    fn located(
        topology: &CpuTopology,
        metadata: &[(CoreClass, Option<NumaNodeId>, Option<CacheDomainId>)],
    ) -> CpuCharacteristics {
        let cores = topology.cores().unwrap();
        assert_eq!(cores.len(), metadata.len());
        CpuCharacteristics {
            source: crate::characteristics::CharacteristicsSource::WindowsCpuSets,
            cores: cores
                .iter()
                .zip(metadata)
                .map(|(core, (core_class, numa_node, last_level_cache))| {
                    crate::characteristics::PhysicalCoreCharacteristics {
                        logical_cpus: core.logical_cpus.clone(),
                        core_class: *core_class,
                        numa_node: *numa_node,
                        last_level_cache: *last_level_cache,
                    }
                })
                .collect(),
        }
    }

    fn node(number: u32) -> Option<NumaNodeId> {
        Some(NumaNodeId { group: 0, number })
    }

    fn cache(index: u32) -> Option<CacheDomainId> {
        Some(CacheDomainId { level: 3, index })
    }

    /// `cores` physical cores without SMT, CPUs 0..cores.
    fn no_smt_topology(cores: u32) -> CpuTopology {
        CpuTopology {
            source: TopologySource::LinuxThreadSiblingsList,
            physical_core_count: cores as usize,
            logical_cpu_count: cores as usize,
            sibling_mapping: SiblingMapping::Known {
                cores: (0..cores)
                    .map(|number| PhysicalCore {
                        logical_cpus: vec![cpu(number)],
                    })
                    .collect(),
            },
        }
    }

    /// Core `i` owns CPUs `i` and `i + cores`, so siblings are not numbered
    /// next to each other.
    fn smt_topology_of(cores: u32) -> CpuTopology {
        CpuTopology {
            source: TopologySource::LinuxThreadSiblingsList,
            physical_core_count: cores as usize,
            logical_cpu_count: (cores * 2) as usize,
            sibling_mapping: SiblingMapping::Known {
                cores: (0..cores)
                    .map(|number| PhysicalCore {
                        logical_cpus: vec![cpu(number), cpu(number + cores)],
                    })
                    .collect(),
            },
        }
    }

    #[test]
    fn auto_default_keeps_one_whole_physical_core_free_with_all_its_siblings() {
        let plan = plan(&smt_topology(), &CpuPlacementPolicy::default()).unwrap();
        // The free core is the lowest-numbered one.
        assert_eq!(
            plan,
            CpuPlacementPlan::WholePhysicalCores {
                cores: vec![
                    PhysicalCore {
                        logical_cpus: vec![cpu(1), cpu(5)],
                    },
                    PhysicalCore {
                        logical_cpus: vec![cpu(2), cpu(6)],
                    },
                    PhysicalCore {
                        logical_cpus: vec![cpu(3), cpu(7)],
                    },
                ],
                headroom_physical_cores: 1,
            }
        );
        // Neither sibling of the free core, CPUs 0 and 4, is used.
        assert_eq!(
            plan.logical_cpus(),
            Some(vec![cpu(1), cpu(5), cpu(2), cpu(6), cpu(3), cpu(7)])
        );
    }

    /// The refusal lists each type's CPUs and all of them, in the syntax of
    /// a CPU list. Where only one type is allowed, `auto` counts its cores.
    #[test]
    fn auto_refuses_to_choose_between_core_types_it_may_use() {
        let topology = no_smt_topology(8);
        let metadata = (0..8)
            .map(|index| {
                (
                    CoreClass::WindowsEfficiencyClass(u8::from(index < 4)),
                    node(0),
                    cache(0),
                )
            })
            .collect::<Vec<_>>();
        let hybrid = located(&topology, &metadata);
        let refused = plan_with(&topology, &hybrid, &CpuPlacementPolicy::auto(0)).unwrap_err();
        assert_eq!(
            refused,
            CpuPlacementError::MixedCoreTypes {
                types: "efficiency class 1 0-3; efficiency class 0 4-7".into(),
                all: "0-7".into(),
            }
        );
        let fast = AllowedCpuSet::Known {
            source: AllowedCpuSource::WindowsProcessAffinity,
            cpus: (0..4).map(cpu).collect(),
        };
        let plan = plan_cpu_placement(
            &topology,
            &fast,
            &hybrid,
            &types_of(&hybrid),
            &CpuPlacementPolicy::auto(1),
        )
        .unwrap();
        assert_eq!(plan.logical_cpus(), Some(vec![cpu(1), cpu(2), cpu(3)]));
        // A list of the user's own is theirs to choose.
        let mixed = CpuPlacementPolicy::Explicit {
            cpus: vec![cpu(2), cpu(5)],
        };
        assert!(plan_with(&topology, &hybrid, &mixed).is_ok());
    }

    #[test]
    fn auto_refuses_a_mixed_class_host_whose_class_is_partly_unknown() {
        let topology = no_smt_topology(4);
        let metadata = vec![
            (CoreClass::LinuxCapacity(1024), node(0), cache(0)),
            (CoreClass::LinuxCapacity(1024), node(0), cache(0)),
            (CoreClass::Unknown, node(0), cache(0)),
            (CoreClass::Unknown, node(0), cache(0)),
        ];
        let error = plan_with(
            &topology,
            &located(&topology, &metadata),
            &CpuPlacementPolicy::auto(0),
        )
        .unwrap_err();
        assert!(
            matches!(error, CpuPlacementError::MixedCoreTypesUnlisted { .. }),
            "{error}"
        );
        assert!(error.to_string().contains("some cores only"), "{error}");
    }

    #[test]
    fn auto_refuses_a_multi_node_host_that_reports_no_cache_topology() {
        let topology = no_smt_topology(4);
        let metadata = vec![
            (CoreClass::Unknown, node(0), None),
            (CoreClass::Unknown, node(0), None),
            (CoreClass::Unknown, node(1), None),
            (CoreClass::Unknown, node(1), None),
        ];
        let error = plan_with(
            &topology,
            &located(&topology, &metadata),
            &CpuPlacementPolicy::auto(0),
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("last-level cache domain"), "{message}");
        assert!(message.contains("unreported"), "{message}");
        assert!(message.contains("--placement"), "{message}");
    }

    #[test]
    fn auto_refuses_a_host_that_reports_cache_topology_for_only_some_cores() {
        let topology = no_smt_topology(4);
        let metadata = vec![
            (CoreClass::Unknown, node(0), cache(0)),
            (CoreClass::Unknown, node(0), cache(0)),
            (CoreClass::Unknown, node(0), None),
            (CoreClass::Unknown, node(0), None),
        ];
        let error = plan_with(
            &topology,
            &located(&topology, &metadata),
            &CpuPlacementPolicy::auto(0),
        )
        .unwrap_err();
        assert!(error.to_string().contains("only some cores"), "{error}");
    }

    #[test]
    fn auto_accepts_a_host_reporting_neither_class_nor_node_nor_cache() {
        // Nothing says this host has several cache domains, so placement
        // proceeds.
        let topology = smt_topology_of(4);
        let plan = plan_with(
            &topology,
            &characteristics(&topology),
            &CpuPlacementPolicy::auto(1),
        )
        .unwrap();
        assert_eq!(
            plan.logical_cpus(),
            Some(vec![cpu(1), cpu(5), cpu(2), cpu(6), cpu(3), cpu(7)])
        );
    }

    /// One logical CPU per core, so that the operating system cannot put two of
    /// an engine's threads on one core.
    #[test]
    fn auto_for_multi_threaded_engines_keeps_one_logical_cpu_per_core() {
        let topology = smt_topology_of(8);
        let policy = CpuPlacementPolicy::auto(1).for_multi_threaded_engines();
        let plan = plan(&topology, &policy).unwrap();
        // Core 0 stays free with both siblings; each game core keeps its
        // lowest-numbered one.
        assert_eq!(
            plan.logical_cpus(),
            Some((1..8).map(cpu).collect::<Vec<_>>())
        );
        let slots = allocate_game_slots(
            &plan,
            &characteristics(&topology),
            1,
            SlotAllocation::Shared { cores_per_game: 4 },
        )
        .unwrap();
        assert_eq!(
            slots[0].engine_a.allocation,
            CpuAllocation::Enforced(vec![cpu(1), cpu(2), cpu(3), cpu(4)])
        );
        assert_eq!(slots[0].engine_a.physical_core_count, 4);
        assert_eq!(slots[0].engine_a, slots[0].engine_b);

        // The same cores, divided between the two engines.
        let slots = allocate_game_slots(
            &plan,
            &characteristics(&topology),
            1,
            SlotAllocation::PerEngine {
                cores_per_engine: 2,
            },
        )
        .unwrap();
        assert_eq!(
            slots[0].engine_a.allocation,
            CpuAllocation::Enforced(vec![cpu(1), cpu(2)])
        );
        assert_eq!(
            slots[0].engine_b.allocation,
            CpuAllocation::Enforced(vec![cpu(3), cpu(4)])
        );

        // One-thread engines keep both siblings.
        let whole = plan_with(
            &topology,
            &characteristics(&topology),
            &CpuPlacementPolicy::auto(1),
        )
        .unwrap();
        let slots = allocate_game_slots(
            &whole,
            &characteristics(&topology),
            1,
            SlotAllocation::Shared { cores_per_game: 4 },
        )
        .unwrap();
        assert_eq!(
            slots[0].engine_a.allocation,
            CpuAllocation::Enforced(vec![
                cpu(1),
                cpu(9),
                cpu(2),
                cpu(10),
                cpu(3),
                cpu(11),
                cpu(4),
                cpu(12)
            ])
        );
    }

    #[test]
    fn one_logical_cpu_per_core_keeps_the_allowed_sibling_and_changes_nothing_without_smt() {
        // Only the upper sibling of core 1 is allowed, so that one is kept.
        let topology = smt_topology_of(4);
        let allowed = AllowedCpuSet::Known {
            source: AllowedCpuSource::LinuxSchedulerAffinity,
            cpus: vec![cpu(0), cpu(4), cpu(5), cpu(2), cpu(6), cpu(3), cpu(7)],
        };
        let restricted = plan_cpu_placement(
            &topology,
            &allowed,
            &characteristics(&topology),
            &unknown_types(),
            &CpuPlacementPolicy::auto(1).for_multi_threaded_engines(),
        )
        .unwrap();
        // Cores are ordered by their lowest allowed CPU, so core 1 is last.
        assert_eq!(
            restricted.logical_cpus(),
            Some(vec![cpu(2), cpu(3), cpu(5)])
        );

        // Without SMT there is no sibling to drop.
        let topology = no_smt_topology(4);
        for policy in [
            CpuPlacementPolicy::auto(1),
            CpuPlacementPolicy::auto(1).for_multi_threaded_engines(),
        ] {
            assert_eq!(
                plan(&topology, &policy).unwrap().logical_cpus(),
                Some(vec![cpu(1), cpu(2), cpu(3)])
            );
        }
    }

    #[test]
    fn only_auto_changes_for_multi_threaded_engines_and_only_then_names_its_siblings() {
        let explicit = CpuPlacementPolicy::Explicit {
            cpus: vec![cpu(0), cpu(4)],
        };
        assert_eq!(
            explicit.clone().for_multi_threaded_engines(),
            explicit,
            "an explicit list is the user's statement"
        );
        assert_eq!(
            CpuPlacementPolicy::Off.for_multi_threaded_engines(),
            CpuPlacementPolicy::Off
        );

        // The default sibling policy is not written, so a configuration without
        // the field keeps its hash.
        let default = serde_json::to_value(CpuPlacementPolicy::auto(1)).unwrap();
        assert_eq!(
            default,
            serde_json::json!({"mode": "auto", "headroom_physical_cores": 1})
        );
        assert_eq!(
            serde_json::from_value::<CpuPlacementPolicy>(default).unwrap(),
            CpuPlacementPolicy::auto(1)
        );
        let threaded = CpuPlacementPolicy::auto(1).for_multi_threaded_engines();
        let named = serde_json::to_value(&threaded).unwrap();
        assert_eq!(
            named,
            serde_json::json!({
                "mode": "auto",
                "headroom_physical_cores": 1,
                "siblings": "one-logical-cpu-per-core"
            })
        );
        assert_eq!(
            serde_json::from_value::<CpuPlacementPolicy>(named).unwrap(),
            threaded
        );
    }

    #[test]
    fn slots_stay_inside_one_cache_domain_when_the_pool_allows_it() {
        let topology = no_smt_topology(8);
        let metadata = (0..8)
            .map(|index| {
                (
                    CoreClass::WindowsEfficiencyClass(0),
                    node(0),
                    cache(u32::from(index >= 4)),
                )
            })
            .collect::<Vec<_>>();
        let characteristics = located(&topology, &metadata);
        let plan = plan_with(&topology, &characteristics, &CpuPlacementPolicy::auto(0)).unwrap();
        let slots = allocate_game_slots(
            &plan,
            &characteristics,
            2,
            SlotAllocation::PerEngine {
                cores_per_engine: 2,
            },
        )
        .unwrap();
        for slot in &slots {
            assert_eq!(slot.engine_a.cache_domains.len(), 1, "{slot:?}");
            assert_eq!(slot.engine_a.cache_domains, slot.engine_b.cache_domains);
            assert!(slot.asymmetries.is_empty(), "{slot:?}");
        }
        assert_eq!(slots[0].engine_a.cache_domains[0].index, 0);
        assert_eq!(slots[1].engine_a.cache_domains[0].index, 1);
    }

    #[test]
    fn a_slot_forced_across_cache_domains_records_the_asymmetry() {
        let topology = no_smt_topology(4);
        let metadata = (0..4)
            .map(|index| {
                (
                    CoreClass::WindowsEfficiencyClass(0),
                    node(0),
                    cache(u32::from(index >= 2)),
                )
            })
            .collect::<Vec<_>>();
        let characteristics = located(&topology, &metadata);
        let plan = plan_with(&topology, &characteristics, &CpuPlacementPolicy::auto(0)).unwrap();
        let slots = allocate_game_slots(
            &plan,
            &characteristics,
            1,
            SlotAllocation::PerEngine {
                cores_per_engine: 2,
            },
        )
        .unwrap();
        // Each engine fits one domain, but not the same one.
        assert_eq!(slots[0].engine_a.cache_domains.len(), 1);
        assert_eq!(slots[0].engine_b.cache_domains.len(), 1);
        assert_eq!(
            slots[0].asymmetries,
            vec![PlacementAsymmetry::CacheDomainMismatch]
        );
    }

    #[test]
    fn an_engine_forced_to_span_cache_domains_records_that_too() {
        let topology = no_smt_topology(4);
        let metadata = (0..4)
            .map(|index| {
                (
                    CoreClass::WindowsEfficiencyClass(0),
                    node(0),
                    cache(u32::from(index >= 3)),
                )
            })
            .collect::<Vec<_>>();
        let characteristics = located(&topology, &metadata);
        let plan = plan_with(&topology, &characteristics, &CpuPlacementPolicy::auto(0)).unwrap();
        let slots = allocate_game_slots(
            &plan,
            &characteristics,
            1,
            SlotAllocation::PerEngine {
                cores_per_engine: 2,
            },
        )
        .unwrap();
        assert!(
            slots[0]
                .asymmetries
                .contains(&PlacementAsymmetry::EngineBSpansCacheDomains),
            "{:?}",
            slots[0]
        );
    }

    #[test]
    fn auto_with_custom_headroom_selects_complete_non_smt_cores() {
        let topology = CpuTopology {
            source: TopologySource::LinuxThreadSiblingsList,
            physical_core_count: 3,
            logical_cpu_count: 3,
            sibling_mapping: SiblingMapping::Known {
                cores: vec![
                    PhysicalCore {
                        logical_cpus: vec![cpu(0)],
                    },
                    PhysicalCore {
                        logical_cpus: vec![cpu(1)],
                    },
                    PhysicalCore {
                        logical_cpus: vec![cpu(2)],
                    },
                ],
            },
        };
        let plan = plan(&topology, &CpuPlacementPolicy::auto(1)).unwrap();
        assert_eq!(plan.logical_cpus(), Some(vec![cpu(1), cpu(2)]));
    }

    #[test]
    fn headroom_is_taken_from_the_bottom_whatever_order_the_host_lists_cores() {
        // A host may list its cores in any order.
        let topology = CpuTopology {
            source: TopologySource::LinuxThreadSiblingsList,
            physical_core_count: 4,
            logical_cpu_count: 4,
            sibling_mapping: SiblingMapping::Known {
                cores: [3, 0, 2, 1]
                    .into_iter()
                    .map(|number| PhysicalCore {
                        logical_cpus: vec![cpu(number)],
                    })
                    .collect(),
            },
        };
        let plan = plan(&topology, &CpuPlacementPolicy::auto(2)).unwrap();
        assert_eq!(plan.logical_cpus(), Some(vec![cpu(2), cpu(3)]));
    }

    #[test]
    fn auto_rejects_headroom_that_leaves_no_usable_core() {
        let error = plan(&smt_topology(), &CpuPlacementPolicy::auto(4)).unwrap_err();
        assert_eq!(
            error,
            CpuPlacementError::HeadroomExhaustsTopology {
                headroom_physical_cores: 4,
                physical_core_count: 4,
            }
        );
    }

    #[test]
    fn off_needs_no_sibling_mapping_and_selects_nothing() {
        let topology = CpuTopology {
            source: TopologySource::MacOsSysctlCounts,
            physical_core_count: 8,
            logical_cpu_count: 8,
            sibling_mapping: SiblingMapping::Unavailable {
                reason: "counts only".into(),
            },
        };
        let plan = plan_cpu_placement(
            &topology,
            &AllowedCpuSet::Unavailable {
                reason: "no logical IDs".into(),
            },
            &CpuCharacteristics {
                source: crate::characteristics::CharacteristicsSource::LinuxSysfs,
                cores: Vec::new(),
            },
            &unknown_types(),
            &CpuPlacementPolicy::Off,
        )
        .unwrap();
        assert_eq!(plan, CpuPlacementPlan::Unrestricted);
        assert_eq!(plan.logical_cpus(), None);
    }

    #[test]
    fn explicit_list_is_validated_and_canonicalized_by_group_qualified_identity() {
        let topology = CpuTopology {
            source: TopologySource::WindowsLogicalProcessorInformation,
            physical_core_count: 2,
            logical_cpu_count: 4,
            sibling_mapping: SiblingMapping::Known {
                cores: vec![
                    PhysicalCore {
                        logical_cpus: vec![
                            LogicalCpuId {
                                group: 0,
                                number: 0,
                            },
                            LogicalCpuId {
                                group: 0,
                                number: 1,
                            },
                        ],
                    },
                    PhysicalCore {
                        logical_cpus: vec![
                            LogicalCpuId {
                                group: 1,
                                number: 0,
                            },
                            LogicalCpuId {
                                group: 1,
                                number: 1,
                            },
                        ],
                    },
                ],
            },
        };
        let plan = plan(
            &topology,
            &CpuPlacementPolicy::Explicit {
                cpus: vec![
                    LogicalCpuId {
                        group: 1,
                        number: 0,
                    },
                    LogicalCpuId {
                        group: 0,
                        number: 1,
                    },
                ],
            },
        )
        .unwrap();
        assert_eq!(
            plan.logical_cpus(),
            Some(vec![
                LogicalCpuId {
                    group: 0,
                    number: 1
                },
                LogicalCpuId {
                    group: 1,
                    number: 0
                },
            ])
        );
    }

    #[test]
    fn explicit_list_rejects_empty_duplicate_and_unknown_cpus() {
        let empty = plan(
            &smt_topology(),
            &CpuPlacementPolicy::Explicit { cpus: vec![] },
        )
        .unwrap_err();
        assert_eq!(empty, CpuPlacementError::EmptyExplicitList);

        let duplicate = plan(
            &smt_topology(),
            &CpuPlacementPolicy::Explicit {
                cpus: vec![cpu(1), cpu(1)],
            },
        )
        .unwrap_err();
        assert_eq!(duplicate, CpuPlacementError::DuplicateExplicitCpu(cpu(1)));

        let unknown = plan(
            &smt_topology(),
            &CpuPlacementPolicy::Explicit {
                cpus: vec![cpu(99)],
            },
        )
        .unwrap_err();
        assert_eq!(unknown, CpuPlacementError::UnknownExplicitCpu(cpu(99)));
    }

    #[test]
    fn auto_and_explicit_require_an_exact_sibling_map() {
        let topology = CpuTopology {
            source: TopologySource::MacOsSysctlCounts,
            physical_core_count: 8,
            logical_cpu_count: 8,
            sibling_mapping: SiblingMapping::Unavailable {
                reason: "counts only".into(),
            },
        };
        for policy in [
            CpuPlacementPolicy::auto(2),
            CpuPlacementPolicy::Explicit { cpus: vec![cpu(0)] },
        ] {
            assert_eq!(
                plan_cpu_placement(
                    &topology,
                    &AllowedCpuSet::Unavailable {
                        reason: "no logical IDs".into(),
                    },
                    &CpuCharacteristics {
                        source: crate::characteristics::CharacteristicsSource::LinuxSysfs,
                        cores: Vec::new(),
                    },
                    &unknown_types(),
                    &policy,
                )
                .unwrap_err(),
                CpuPlacementError::SiblingMappingUnavailable
            );
        }
    }

    #[test]
    fn restricted_set_filters_smt_siblings_before_headroom_is_counted() {
        let topology = smt_topology();
        let allowed = AllowedCpuSet::Known {
            source: AllowedCpuSource::LinuxSchedulerAffinity,
            cpus: vec![cpu(1), cpu(2), cpu(5), cpu(7)],
        };
        let plan = plan_cpu_placement(
            &topology,
            &allowed,
            &characteristics(&topology),
            &unknown_types(),
            &CpuPlacementPolicy::auto(1),
        )
        .unwrap();
        // Allowed: core 1 (CPUs 1 and 5), core 2 (CPU 2) and core 3 (CPU 7).
        // Core 1 is left free.
        assert_eq!(plan.logical_cpus(), Some(vec![cpu(2), cpu(7)]));
    }

    #[test]
    fn explicit_cpu_must_be_in_the_process_allowed_set() {
        let topology = smt_topology();
        let allowed = AllowedCpuSet::Known {
            source: AllowedCpuSource::LinuxSchedulerAffinity,
            cpus: vec![cpu(0), cpu(4)],
        };
        assert_eq!(
            plan_cpu_placement(
                &topology,
                &allowed,
                &characteristics(&topology),
                &unknown_types(),
                &CpuPlacementPolicy::Explicit { cpus: vec![cpu(1)] },
            )
            .unwrap_err(),
            CpuPlacementError::ExplicitCpuNotAllowed(cpu(1))
        );
    }

    #[test]
    fn slot_allocation_assigns_configured_physical_cores_to_each_engine() {
        let topology = smt_topology();
        let placement = plan(&topology, &CpuPlacementPolicy::auto(0)).unwrap();
        let slots = allocate_game_slots(
            &placement,
            &characteristics(&topology),
            1,
            SlotAllocation::PerEngine {
                cores_per_engine: 2,
            },
        )
        .unwrap();
        assert_eq!(slots.len(), 1);
        assert_eq!(
            slots[0].engine_a.allocation,
            CpuAllocation::Enforced(vec![cpu(0), cpu(4), cpu(1), cpu(5)])
        );
        assert_eq!(
            slots[0].engine_b.allocation,
            CpuAllocation::Enforced(vec![cpu(2), cpu(6), cpu(3), cpu(7)])
        );
    }

    #[test]
    fn concurrent_slots_are_disjoint_and_capacity_is_physical_core_based() {
        let topology = smt_topology();
        let placement = plan(&topology, &CpuPlacementPolicy::auto(0)).unwrap();
        let slots = allocate_game_slots(
            &placement,
            &characteristics(&topology),
            2,
            SlotAllocation::PerEngine {
                cores_per_engine: 1,
            },
        )
        .unwrap();
        let allocations = slots
            .iter()
            .flat_map(|slot| [&slot.engine_a.allocation, &slot.engine_b.allocation])
            .map(|allocation| match allocation {
                CpuAllocation::Enforced(cpus) => cpus.clone(),
                _ => panic!("placement-on allocation must be enforced"),
            })
            .collect::<Vec<_>>();
        assert_eq!(allocations.len(), 4);
        assert_eq!(allocations[0], [cpu(0), cpu(4)]);
        assert_eq!(allocations[1], [cpu(1), cpu(5)]);
        assert_eq!(allocations[2], [cpu(2), cpu(6)]);
        assert_eq!(allocations[3], [cpu(3), cpu(7)]);

        assert_eq!(
            allocate_game_slots(
                &placement,
                &characteristics(&topology),
                2,
                SlotAllocation::PerEngine {
                    cores_per_engine: 2
                }
            )
            .unwrap_err(),
            CpuPlacementError::InsufficientPhysicalCores {
                required: 8,
                available: 4,
                game_slots: 2,
                formula: "game-slots x 2 x cores-per-engine",
            }
        );
    }

    #[test]
    fn hybrid_slots_keep_both_engines_on_the_same_core_class() {
        let topology = smt_topology();
        let placement = plan(&topology, &CpuPlacementPolicy::auto(0)).unwrap();
        let characteristics = characterized(
            &topology,
            &[
                (CoreClass::WindowsEfficiencyClass(1), node(0)),
                (CoreClass::WindowsEfficiencyClass(1), node(0)),
                (CoreClass::WindowsEfficiencyClass(0), node(0)),
                (CoreClass::WindowsEfficiencyClass(0), node(0)),
            ],
        );

        let slots = allocate_game_slots(
            &placement,
            &characteristics,
            2,
            SlotAllocation::PerEngine {
                cores_per_engine: 1,
            },
        )
        .unwrap();

        assert_eq!(
            slots[0].engine_a.core_classes,
            slots[0].engine_b.core_classes
        );
        assert_eq!(
            slots[1].engine_a.core_classes,
            slots[1].engine_b.core_classes
        );
        assert_ne!(
            slots[0].engine_a.core_classes,
            slots[1].engine_a.core_classes
        );
        assert!(slots.iter().all(|slot| slot.asymmetries.is_empty()));
    }

    #[test]
    fn dual_numa_allocation_keeps_each_engine_local_and_records_node_asymmetry() {
        let topology = smt_topology();
        let placement = plan(&topology, &CpuPlacementPolicy::auto(0)).unwrap();
        let characteristics = characterized(
            &topology,
            &[
                (CoreClass::WindowsEfficiencyClass(0), node(0)),
                (CoreClass::WindowsEfficiencyClass(0), node(0)),
                (CoreClass::WindowsEfficiencyClass(0), node(1)),
                (CoreClass::WindowsEfficiencyClass(0), node(1)),
            ],
        );

        let slots = allocate_game_slots(
            &placement,
            &characteristics,
            1,
            SlotAllocation::PerEngine {
                cores_per_engine: 2,
            },
        )
        .unwrap();
        let slot = &slots[0];

        assert_eq!(slot.engine_a.numa_nodes.len(), 1);
        assert_eq!(slot.engine_b.numa_nodes.len(), 1);
        assert_ne!(slot.engine_a.numa_nodes, slot.engine_b.numa_nodes);
        assert_eq!(slot.asymmetries, vec![PlacementAsymmetry::NumaNodeMismatch]);
    }

    #[test]
    fn unavoidable_hybrid_asymmetry_is_visible_in_the_allocation_record() {
        let topology = smt_topology();
        let placement = plan(
            &topology,
            &CpuPlacementPolicy::Explicit {
                cpus: vec![cpu(0), cpu(1)],
            },
        )
        .unwrap();
        let characteristics = characterized(
            &topology,
            &[
                (CoreClass::WindowsEfficiencyClass(1), node(0)),
                (CoreClass::WindowsEfficiencyClass(0), node(0)),
                (CoreClass::WindowsEfficiencyClass(0), node(0)),
                (CoreClass::WindowsEfficiencyClass(0), node(0)),
            ],
        );

        let slots = allocate_game_slots(
            &placement,
            &characteristics,
            1,
            SlotAllocation::PerEngine {
                cores_per_engine: 1,
            },
        )
        .unwrap();

        assert_eq!(
            slots[0].asymmetries,
            vec![PlacementAsymmetry::CoreClassMismatch]
        );
    }

    #[test]
    fn explicit_partial_siblings_still_count_as_one_physical_core() {
        let topology = smt_topology();
        let placement = plan(
            &topology,
            &CpuPlacementPolicy::Explicit {
                cpus: vec![cpu(0), cpu(1)],
            },
        )
        .unwrap();
        let slots = allocate_game_slots(
            &placement,
            &characteristics(&topology),
            1,
            SlotAllocation::PerEngine {
                cores_per_engine: 1,
            },
        )
        .unwrap();
        assert_eq!(
            slots[0].engine_a.allocation,
            CpuAllocation::Enforced(vec![cpu(0)])
        );
        assert_eq!(
            slots[0].engine_b.allocation,
            CpuAllocation::Enforced(vec![cpu(1)])
        );
    }

    #[test]
    fn a_shared_slot_pins_both_engines_to_the_same_cores() {
        let topology = smt_topology_of(4);
        let plan = plan_with(
            &topology,
            &characteristics(&topology),
            &CpuPlacementPolicy::auto(0),
        )
        .unwrap();
        let slots = allocate_game_slots(
            &plan,
            &characteristics(&topology),
            4,
            SlotAllocation::Shared { cores_per_game: 1 },
        )
        .unwrap();
        // Four cores run four games; with separate cores for each engine, two.
        assert_eq!(slots.len(), 4);
        for slot in &slots {
            assert_eq!(slot.engine_a.allocation, slot.engine_b.allocation);
            assert_eq!(slot.engine_a.physical_core_count, 1);
            assert!(slot.asymmetries.is_empty(), "{slot:?}");
        }
        // Slots do not overlap, and siblings stay together.
        assert_eq!(
            slots[0].engine_a.allocation,
            CpuAllocation::Enforced(vec![cpu(0), cpu(4)])
        );
        assert_eq!(
            slots[3].engine_b.allocation,
            CpuAllocation::Enforced(vec![cpu(3), cpu(7)])
        );
    }

    #[test]
    fn a_shared_slot_stays_inside_one_cache_domain() {
        let topology = no_smt_topology(8);
        let metadata = (0..8)
            .map(|index| {
                (
                    CoreClass::WindowsEfficiencyClass(0),
                    node(0),
                    cache(u32::from(index >= 4)),
                )
            })
            .collect::<Vec<_>>();
        let characteristics = located(&topology, &metadata);
        let plan = plan_with(&topology, &characteristics, &CpuPlacementPolicy::auto(0)).unwrap();
        let slots = allocate_game_slots(
            &plan,
            &characteristics,
            4,
            SlotAllocation::Shared { cores_per_game: 2 },
        )
        .unwrap();
        for slot in &slots {
            assert_eq!(slot.engine_a.cache_domains.len(), 1, "{slot:?}");
            assert!(slot.asymmetries.is_empty(), "{slot:?}");
        }
    }

    #[test]
    fn the_two_modes_size_the_pool_differently() {
        let shared = SlotAllocation::Shared { cores_per_game: 1 };
        let disjoint = SlotAllocation::PerEngine {
            cores_per_engine: 1,
        };
        assert_eq!(shared.cores_per_slot(), 1);
        assert_eq!(disjoint.cores_per_slot(), 2);
        assert_eq!(shared.cores_per_engine(), 1);
        assert_eq!(disjoint.cores_per_engine(), 1);

        // Fifteen usable cores: fifteen shared games, or seven with separate
        // cores.
        let topology = no_smt_topology(16);
        let characteristics = characteristics(&topology);
        let plan = plan_with(&topology, &characteristics, &CpuPlacementPolicy::default()).unwrap();
        assert_eq!(
            allocate_game_slots(&plan, &characteristics, 15, shared)
                .unwrap()
                .len(),
            15
        );
        assert!(allocate_game_slots(&plan, &characteristics, 16, shared).is_err());
        assert_eq!(
            allocate_game_slots(&plan, &characteristics, 7, disjoint)
                .unwrap()
                .len(),
            7
        );
        let refusal = allocate_game_slots(&plan, &characteristics, 8, disjoint).unwrap_err();
        assert!(
            refusal
                .to_string()
                .contains("game-slots x 2 x cores-per-engine"),
            "{refusal}"
        );
    }

    #[test]
    fn placement_off_keeps_every_slot_unrestricted() {
        let topology = smt_topology();
        let slots = allocate_game_slots(
            &CpuPlacementPlan::Unrestricted,
            &characteristics(&topology),
            3,
            SlotAllocation::PerEngine {
                cores_per_engine: 8,
            },
        )
        .unwrap();
        assert_eq!(slots.len(), 3);
        assert!(slots.iter().all(|slot| {
            slot.engine_a.allocation == CpuAllocation::Unrestricted
                && slot.engine_b.allocation == CpuAllocation::Unrestricted
                && slot.asymmetries.is_empty()
        }));
    }

    #[test]
    fn slot_allocation_rejects_zero_dimensions() {
        assert_eq!(
            allocate_game_slots(
                &CpuPlacementPlan::Unrestricted,
                &characteristics(&smt_topology()),
                0,
                SlotAllocation::PerEngine {
                    cores_per_engine: 1
                },
            )
            .unwrap_err(),
            CpuPlacementError::ZeroGameSlots
        );
        assert_eq!(
            allocate_game_slots(
                &CpuPlacementPlan::Unrestricted,
                &characteristics(&smt_topology()),
                1,
                SlotAllocation::PerEngine {
                    cores_per_engine: 0
                },
            )
            .unwrap_err(),
            CpuPlacementError::ZeroCoresPerEngine
        );
    }
}
