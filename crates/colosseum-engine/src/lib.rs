//! The one-game UCI runner with PGN, openings and incident reports (feature
//! `runner`), and the operating-system adapters for CPU topology, placement,
//! affinity and host load.

pub mod affinity;
pub mod allowed_cpus;
pub mod characteristics;
pub mod core_types;
pub mod host_load;
#[cfg(feature = "runner")]
pub mod incidents;
#[cfg(feature = "runner")]
pub mod live;
#[cfg(feature = "runner")]
pub mod openings;
#[cfg(feature = "runner")]
pub mod pgn;
pub mod placement;
#[cfg(feature = "runner")]
pub mod round_trip;
#[cfg(feature = "runner")]
pub mod runner;
#[cfg(feature = "runner")]
pub mod suite_input;
pub mod topology;

pub use affinity::{
    AffinityCapability, AffinityError, AffinityOutcome, AffinitySupportLevel, AppliedAffinity,
    affinity_capability, apply_process_affinity, process_affinity_groups,
};
pub use allowed_cpus::{AllowedCpuError, AllowedCpuSet, AllowedCpuSource, detect_allowed_cpu_set};
pub use characteristics::{
    CacheDomainId, CharacteristicsError, CharacteristicsSource, CoreClass, CpuCharacteristics,
    NumaNodeId, PhysicalCoreCharacteristics, detect_cpu_characteristics,
};
#[cfg(feature = "runner")]
pub use colosseum_uci::Score;
pub use core_types::{
    CoreType, CoreTypeSource, CoreTypes, UnknownCoreTypes, core_types_from_classes,
    detect_core_types,
};
#[cfg(feature = "runner")]
pub use live::{EvalPoint, LiveGameHandle, LiveGameState, LiveSearch};
#[cfg(feature = "runner")]
pub use openings::{
    MoveCounterSources, OpeningAudit, OpeningError, OpeningList, ResolvedOpening,
    audit_opening_book, fen_after, is_chess960_fen, load_openings, load_openings_named,
};
#[cfg(feature = "runner")]
pub use pgn::GamePairIdentity;
pub use placement::{
    CpuPlacementError, CpuPlacementPlan, CpuPlacementPolicy, DEFAULT_AUTO_HEADROOM_PHYSICAL_CORES,
    EngineCpuPlacement, GameSlotCpuAllocation, PlacementAsymmetry, SiblingPolicy, SlotAllocation,
    allocate_game_slots, plan_cpu_placement,
};
#[cfg(feature = "runner")]
pub use round_trip::RoundTripMaxima;
#[cfg(feature = "runner")]
pub use runner::{
    CLOCK_MODEL_ID, CLOCK_MODEL_VERSION, ChargedElapsedSummary, ClockAccountingReport,
    EngineFaultKind, EngineGameSpec, GameFault, GamePhases, GameReport, GameSide, GameSpec,
    KeptEngine, PonderReport, run_game, run_game_keeping,
};
#[cfg(feature = "runner")]
pub use suite_input::{SuiteInputFormat, parse_suite_input};
pub use topology::{
    CpuTopology, LogicalCpuId, PhysicalCore, SiblingMapping, TopologyError, TopologySource,
    cpu_list_text, detect_cpu_topology,
};
