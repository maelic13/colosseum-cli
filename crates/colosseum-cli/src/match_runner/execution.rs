//! The execution plan: concurrency, each slot's CPUs, and the Hash memory it implies.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HashMemoryReport {
    pub engine_a_hash_mb: Option<u64>,
    pub engine_b_hash_mb: Option<u64>,
    pub lower_bound_mb: Option<u64>,
    pub formula: String,
    pub trusted_budget_mb: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MatchExecutionPlan {
    pub concurrency: usize,
    /// How each slot's cores are divided between its two engine processes.
    pub allocation: SlotAllocation,
    pub placement_policy: CpuPlacementPolicy,
    pub slots: Vec<GameSlotCpuAllocation>,
    pub hash_memory: HashMemoryReport,
    /// The hosted engines `auto` placement gives fewer logical CPUs than
    /// they have threads. Said beside the plan, never inside it: a resolved
    /// configuration holds the plan, and its hash must not change.
    #[serde(skip)]
    pub threads_over_cpus: Vec<ThreadsOverCpus>,
}

/// One engine whose configured threads outnumber the logical CPUs of its
/// slot. A warning, never a refusal: it can be the user's choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThreadsOverCpus {
    pub engine: String,
    pub threads: u64,
    pub logical_cpus: usize,
}

impl ThreadsOverCpus {
    /// The code of the anomaly a run record keeps it under.
    pub const ANOMALY_CODE: &'static str = "threads-over-cpus";

    #[must_use]
    pub fn message(&self) -> String {
        let cpus = match self.logical_cpus {
            1 => "1 logical CPU".to_owned(),
            count => format!("{count} logical CPUs"),
        };
        format!(
            "{} has {} threads but its game slot gives it {cpus}; --cores-per-game or --cores-per-engine gives it more",
            self.engine, self.threads
        )
    }
}

impl MatchExecutionPlan {
    /// Note which of the engines these slots host have more threads than
    /// logical CPUs. Only `auto` placement is judged: `off` confines nothing,
    /// and an explicit CPU list is the user's own statement.
    #[must_use]
    pub fn hosting(mut self, engines: &[&EngineLaunchSpec]) -> Self {
        self.threads_over_cpus.clear();
        if !matches!(self.placement_policy, CpuPlacementPolicy::Auto { .. }) {
            return self;
        }
        let Some(logical_cpus) = self
            .slots
            .iter()
            .flat_map(|slot| [&slot.engine_a, &slot.engine_b])
            .filter_map(|placement| match &placement.allocation {
                CpuAllocation::Unrestricted => None,
                CpuAllocation::Advisory(cpus) | CpuAllocation::Enforced(cpus) => Some(cpus.len()),
            })
            .min()
        else {
            return self;
        };
        for engine in engines {
            let Some(threads) = configured_threads(engine) else {
                continue;
            };
            let warning = ThreadsOverCpus {
                engine: engine.display_name(),
                threads,
                logical_cpus,
            };
            // An SPSA tune hosts one engine on both sides.
            if threads > logical_cpus as u64 && !self.threads_over_cpus.contains(&warning) {
                self.threads_over_cpus.push(warning);
            }
        }
        self
    }

    /// The free-slot pool of one run of this plan. A plan whose slots do not
    /// match its concurrency is refused: sharing a slot is the defect the
    /// pool exists to prevent.
    pub fn slot_pool(&self) -> Result<SlotPool, MatchError> {
        if self.slots.len() != self.concurrency {
            return Err(MatchError::SlotCountMismatch {
                slots: self.slots.len(),
                concurrency: self.concurrency,
            });
        }
        Ok(SlotPool::new(self.slots.len()))
    }
}

/// The host's CPUs as the operating system reports them: what a placement
/// policy other than `off` divides between game slots.
#[derive(Debug, Clone)]
pub struct HostCpus {
    pub topology: CpuTopology,
    pub allowed: AllowedCpuSet,
    pub characteristics: CpuCharacteristics,
}

impl HostCpus {
    /// Read the host's topology, the CPUs this process may use and what the
    /// operating system says about each core.
    pub fn detect() -> Result<Self, MatchError> {
        let topology =
            detect_cpu_topology().map_err(|error| MatchError::Placement(error.to_string()))?;
        let allowed = detect_allowed_cpu_set(&topology)
            .map_err(|error| MatchError::Placement(error.to_string()))?;
        let characteristics = detect_cpu_characteristics(&topology)
            .map_err(|error| MatchError::Placement(error.to_string()))?;
        Ok(Self {
            topology,
            allowed,
            characteristics,
        })
    }
}

pub fn plan_execution(
    engine_a: &EngineLaunchSpec,
    engine_b: &EngineLaunchSpec,
    concurrency: usize,
    allocation: SlotAllocation,
    placement_policy: CpuPlacementPolicy,
    trusted_memory_budget_mb: Option<u64>,
) -> Result<MatchExecutionPlan, MatchError> {
    plan_execution_on(
        HostCpus::detect,
        engine_a,
        engine_b,
        concurrency,
        allocation,
        placement_policy,
        trusted_memory_budget_mb,
    )
}

/// [`plan_execution`] against the CPUs `host` reports. The host is read only
/// when the placement policy needs it, so `off` and direct CPU requests plan
/// the same on every machine.
pub fn plan_execution_on(
    host: impl FnOnce() -> Result<HostCpus, MatchError>,
    engine_a: &EngineLaunchSpec,
    engine_b: &EngineLaunchSpec,
    concurrency: usize,
    allocation: SlotAllocation,
    placement_policy: CpuPlacementPolicy,
    trusted_memory_budget_mb: Option<u64>,
) -> Result<MatchExecutionPlan, MatchError> {
    if concurrency == 0 {
        return Err(MatchError::ZeroConcurrency);
    }
    let placement_policy = placement_for_engines(placement_policy, [engine_a, engine_b]);
    if allocation.cores_per_engine() == 0 {
        return Err(MatchError::ZeroCoresPerEngine);
    }
    let direct = !matches!(engine_a.allocated_cpus, CpuAllocation::Unrestricted)
        || !matches!(engine_b.allocated_cpus, CpuAllocation::Unrestricted);
    let slots = if direct {
        if !matches!(placement_policy, CpuPlacementPolicy::Off) {
            return Err(MatchError::DirectAndGlobalCpuPlacement);
        }
        if concurrency != 1 {
            return Err(MatchError::DirectCpuConcurrency);
        }
        vec![GameSlotCpuAllocation {
            slot_index: 0,
            engine_a: direct_engine_placement(engine_a.allocated_cpus.clone()),
            engine_b: direct_engine_placement(engine_b.allocated_cpus.clone()),
            asymmetries: Vec::new(),
        }]
    } else if matches!(placement_policy, CpuPlacementPolicy::Off) {
        (0..concurrency)
            .map(|slot_index| GameSlotCpuAllocation {
                slot_index,
                engine_a: direct_engine_placement(CpuAllocation::Unrestricted),
                engine_b: direct_engine_placement(CpuAllocation::Unrestricted),
                asymmetries: Vec::new(),
            })
            .collect()
    } else {
        let host = host()?;
        let plan = plan_cpu_placement(
            &host.topology,
            &host.allowed,
            &host.characteristics,
            &placement_policy,
        )
        .map_err(|error| MatchError::Placement(error.to_string()))?;
        allocate_game_slots(&plan, &host.characteristics, concurrency, allocation)
            .map_err(|error| MatchError::Placement(error.to_string()))?
    };
    if slots.len() != concurrency {
        return Err(MatchError::SlotCountMismatch {
            slots: slots.len(),
            concurrency,
        });
    }
    let engine_a_hash_mb = configured_hash_mb(engine_a);
    let engine_b_hash_mb = configured_hash_mb(engine_b);
    let lower_bound_mb = engine_a_hash_mb
        .zip(engine_b_hash_mb)
        .and_then(|(a, b)| a.checked_add(b))
        .and_then(|per_slot| per_slot.checked_mul(concurrency as u64));
    if let Some(budget_mb) = trusted_memory_budget_mb {
        let required_mb = lower_bound_mb.ok_or(MatchError::UnknownHashForBudget)?;
        if required_mb > budget_mb {
            return Err(MatchError::MemoryBudgetExceeded {
                required_mb,
                budget_mb,
            });
        }
    }
    Ok(MatchExecutionPlan {
        concurrency,
        allocation,
        placement_policy,
        slots,
        hash_memory: HashMemoryReport {
            engine_a_hash_mb,
            engine_b_hash_mb,
            lower_bound_mb,
            formula: "concurrency x (engine-a Hash + engine-b Hash)".into(),
            trusted_budget_mb: trusted_memory_budget_mb,
        },
        threads_over_cpus: Vec::new(),
    })
}

pub(super) fn direct_engine_placement(allocation: CpuAllocation) -> EngineCpuPlacement {
    let unrestricted = matches!(allocation, CpuAllocation::Unrestricted);
    EngineCpuPlacement {
        allocation,
        physical_core_count: 0,
        core_classes: if unrestricted {
            Vec::new()
        } else {
            vec![CoreClass::Unknown]
        },
        numa_nodes: Vec::new(),
        cache_domains: Vec::new(),
    }
}

/// The placement policy for slots that host these engines: `auto` keeps one
/// logical CPU per physical core when any of them runs more than one thread,
/// and every policy is otherwise returned as it was given.
pub fn placement_for_engines<'a>(
    policy: CpuPlacementPolicy,
    engines: impl IntoIterator<Item = &'a EngineLaunchSpec>,
) -> CpuPlacementPolicy {
    if engines.into_iter().any(runs_several_threads) {
        policy.for_multi_threaded_engines()
    } else {
        policy
    }
}

/// Whether an engine is configured to search with more than one thread. An
/// engine whose thread option is left unset counts as one thread.
pub(crate) fn runs_several_threads(engine: &EngineLaunchSpec) -> bool {
    configured_threads(engine).is_some_and(|threads| threads > 1)
}

/// The threads an engine is configured to search with: its thread-count
/// option, recognised by name. `None` when that is left unset, since the
/// engine then runs at its own default, which the harness cannot know.
fn configured_threads(engine: &EngineLaunchSpec) -> Option<u64> {
    engine
        .options
        .iter()
        .filter(|(name, _)| is_thread_option(name))
        .filter_map(|(_, value)| value.command_value())
        .filter_map(|value| value.trim().parse::<u64>().ok())
        .max()
}

pub(super) fn configured_hash_mb(engine: &EngineLaunchSpec) -> Option<u64> {
    engine
        .options
        .iter()
        .find(|(name, _)| is_hash_option(name))
        .and_then(|(_, value)| value.command_value())
        .and_then(|value| value.parse().ok())
}
