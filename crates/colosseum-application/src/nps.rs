//! Fixed-node speed (NPS): one search, an interleaved A/B read in cycles, and a
//! thread-scaling sweep.
//!
//! The rate is the requested nodes over the time from sending `go` to receiving
//! `bestmove`. An engine's own node count is recorded but does not enter the
//! rate: many engines report only completed iterations.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    ApplicationError, EngineSessionFactory, PortFuture, ProcessCpuTime, RuntimeParticipant,
    SearchLimit, SearchObservation, SearchRequest,
};

mod loaded;
mod run;
mod schedule;
mod summary;

pub use loaded::{NpsEngineCycle, NpsEngineFigures, NpsLoad};
pub use run::{CompareNps, NpsProgress, NpsRunOutcome, RunNps};
pub use schedule::{NPS_LOADED_SCHEDULE_VERSION, NPS_SCHEDULE_VERSION, nps_pass_schedule};
pub use summary::{
    NpsArmCycle, NpsArmDivergence, NpsArmSummary, NpsBuildCycle, NpsBuildSummary, NpsContrast,
    NpsCycleRow, NpsDivergence, NpsEstimate, NpsExperimentReport, NpsInterval, NpsNodeCounts,
    summarize_nps,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpsRequest {
    pub nodes: u64,
    pub position: String,
    pub moves: Vec<String>,
    pub deadline_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsReport {
    pub requested_nodes: u64,
    /// The last `info nodes` before `bestmove`.
    pub reported_nodes: Option<u64>,
    #[serde(default)]
    pub reported_depth: Option<u32>,
    pub harness_elapsed_ns: u64,
    /// `requested_nodes` over `harness_elapsed_ns`, per second.
    pub authoritative_nps: f64,
    pub engine_reported_time_ms: Option<u64>,
    pub engine_reported_nps: Option<u64>,
    pub best_move: String,
    /// Not written with the search: a scaling sweep sums it.
    #[serde(skip)]
    pub cpu_time: Option<ProcessCpuTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NodeReport {
    Reached,
    /// Below the budget, as in engines that report only completed iterations.
    Short,
    Missing,
}

impl NpsReport {
    #[must_use]
    pub fn node_report(&self) -> NodeReport {
        match self.reported_nodes {
            None => NodeReport::Missing,
            Some(nodes) if nodes >= self.requested_nodes => NodeReport::Reached,
            Some(_) => NodeReport::Short,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NpsStatePolicy {
    /// A fresh process for every search.
    Cold,
    /// One process per build for the whole session, `ucinewgame` before every
    /// search.
    Warm,
    /// A fresh process per build per cycle and one `ucinewgame`, then every
    /// position in file order, so the hash table carries over as it does in a
    /// game.
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpsExperimentParticipant {
    pub arm: String,
    pub build: String,
    /// The executable's SHA-256; tells whether two arms hold the same bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub participant: RuntimeParticipant,
}

/// Everything that changes a search. The cycle and bootstrap counts are left
/// out, so a read can be extended or summarised again under the same design.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpsExperimentDesign {
    pub nodes: u64,
    pub positions: Vec<String>,
    /// Unmeasured passes before the first cycle.
    pub warmup_repetitions: u32,
    pub deadline_ms: u64,
    pub state_policy: NpsStatePolicy,
    pub seed: u64,
    /// Under `cold`, a `go depth D` between two `ucinewgame`s before the timed
    /// search, so lazily built tables are not charged to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_init_depth: Option<u32>,
    /// [`NPS_SCHEDULE_VERSION`] of the read, or [`NPS_LOADED_SCHEDULE_VERSION`].
    #[serde(default = "schedule::default_version")]
    pub schedule: String,
    /// Set when all engines search at once; see [`NpsLoad`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded: Option<NpsLoad>,
}

/// One search of a warm-up pass or measured cycle. All counts start at zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpsScheduleEntry {
    pub warmup: bool,
    pub cycle: u32,
    /// The search's place in its pass.
    pub order: u32,
    pub position_index: usize,
    pub participant_index: usize,
    pub arm: String,
    pub build: String,
    /// The pair within the position; `None` for a surplus search of the larger
    /// arm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair: Option<u32>,
    /// The engine that runs it, in a loaded read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsMeasuredSample {
    pub schedule: NpsScheduleEntry,
    pub measurement: NpsReport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NpsHashPolicy {
    FixedTotal,
    PerThread,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsScalingInput {
    pub threads: u32,
    /// Zero when the engine was not pinned.
    pub pinned_physical_cores: u32,
    pub hash_mb: u64,
    pub median_nps: f64,
    pub core_classes: Vec<String>,
    pub numa_nodes: Vec<String>,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub pinned: bool,
    /// The share of the engine's CPU time that efficiency cores gave it, where
    /// the system tells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efficiency_core_share: Option<f64>,
}

/// The default of a `pinned` field, which is written only when it is false.
fn yes() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

/// The efficiency cores' share of these CPU times together; `None` unless
/// every one tells its part.
#[must_use]
pub fn efficiency_core_share(
    times: impl IntoIterator<Item = Option<ProcessCpuTime>>,
) -> Option<f64> {
    let (mut total, mut efficiency) = (0_u64, 0_u64);
    for time in times {
        let time = time?;
        total += time.total_ns;
        efficiency += time.efficiency_ns?;
    }
    (total > 0).then(|| efficiency as f64 / total as f64)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsScalingPoint {
    #[serde(flatten)]
    pub input: NpsScalingInput,
    pub speedup: f64,
    pub parallel_efficiency: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsScalingReport {
    pub hash_policy: NpsHashPolicy,
    pub points: Vec<NpsScalingPoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NpsError {
    #[error("fixed-node workload must contain at least one node")]
    ZeroNodes,
    #[error("fixed-node deadline must be at least one millisecond")]
    ZeroDeadline,
    #[error("the monotonic harness interval had zero duration")]
    ZeroElapsed,
    #[error("NPS comparison requires exactly two non-empty arms")]
    InvalidArms,
    #[error("NPS comparison requires at least one position")]
    EmptyExperiment,
    #[error("bootstrap sample count must be at least one")]
    ZeroBootstrapSamples,
    #[error("--cold-init-depth applies to --state cold only")]
    ColdInitOutsideCold,
    #[error("the read's schedule is {found}; this version runs {expected}")]
    ScheduleVersion { found: String, expected: String },
    #[error("a loaded read runs in --state session")]
    LoadedOutsideSession,
    #[error("a loaded read needs an even number of engines, half for each arm, not {0}")]
    LoadedEngines(usize),
    #[error(
        "a loaded read counts at least one and at most all {positions} positions, not {counted}"
    )]
    LoadedPositions { counted: usize, positions: usize },
    #[error(
        "arm {arm} holds {builds} builds, but only {places} engines: every build must run in every cycle"
    )]
    LoadedBuilds {
        arm: String,
        builds: usize,
        places: usize,
    },
    #[error("a loaded read times one-thread engines; an option sets more than one thread")]
    LoadedThreads,
    #[error("the engines of a loaded read's cycle {0} have no CPU time")]
    LoadedWithoutCpuTime(u32),
    #[error("scaling sweep requires a one-thread baseline and positive unique thread counts")]
    InvalidScalingThreads,
    #[error("scaling point for {threads} threads is not pinned to {threads} physical cores")]
    ScalingCoreMismatch { threads: u32 },
    #[error("scaling NPS values must be finite and positive")]
    InvalidScalingNps,
    #[error("scaling Hash requires positive base MiB and thread count without overflow")]
    InvalidScalingHash,
}

pub fn scaling_hash_mb(policy: NpsHashPolicy, base_mb: u64, threads: u32) -> Result<u64, NpsError> {
    if base_mb == 0 || threads == 0 {
        return Err(NpsError::InvalidScalingHash);
    }
    match policy {
        NpsHashPolicy::FixedTotal => Ok(base_mb),
        NpsHashPolicy::PerThread => base_mb
            .checked_mul(u64::from(threads))
            .ok_or(NpsError::InvalidScalingHash),
    }
}

pub fn summarize_nps_scaling(
    hash_policy: NpsHashPolicy,
    mut inputs: Vec<NpsScalingInput>,
) -> Result<NpsScalingReport, NpsError> {
    inputs.sort_by_key(|input| input.threads);
    if inputs.first().map(|input| input.threads) != Some(1)
        || inputs.iter().any(|input| input.threads == 0)
        || inputs
            .windows(2)
            .any(|pair| pair[0].threads == pair[1].threads)
    {
        return Err(NpsError::InvalidScalingThreads);
    }
    for input in &inputs {
        let expected = if input.pinned { input.threads } else { 0 };
        if input.pinned_physical_cores != expected {
            return Err(NpsError::ScalingCoreMismatch {
                threads: input.threads,
            });
        }
        if !input.median_nps.is_finite() || input.median_nps <= 0.0 {
            return Err(NpsError::InvalidScalingNps);
        }
    }
    let baseline = inputs[0].median_nps;
    let points = inputs
        .into_iter()
        .map(|input| {
            let speedup = input.median_nps / baseline;
            let parallel_efficiency = speedup / f64::from(input.threads);
            NpsScalingPoint {
                input,
                speedup,
                parallel_efficiency,
            }
        })
        .collect();
    Ok(NpsScalingReport {
        hash_policy,
        points,
    })
}

pub struct MeasureNps;

impl MeasureNps {
    pub fn execute<'a>(
        sessions: &'a dyn EngineSessionFactory,
        participant: &'a RuntimeParticipant,
        request: NpsRequest,
    ) -> PortFuture<'a, Result<NpsReport, ApplicationError>> {
        Box::pin(async move {
            validate_request(&request).map_err(domain_error)?;
            let mut session = sessions.open(participant).await?;
            let measured = async {
                session.inspect().await?;
                for (name, value) in &participant.launch.options {
                    let value = value.command_value();
                    session.set_option(name, value.as_deref()).await?;
                }
                session.is_ready().await?;
                session.new_game().await?;
                session.is_ready().await?;
                let requested_nodes = request.nodes;
                let observation = session
                    .search(SearchRequest {
                        position: request.position,
                        moves: request.moves,
                        limit: SearchLimit::Nodes(requested_nodes),
                        deadline_ms: request.deadline_ms,
                    })
                    .await?;
                report(requested_nodes, observation).map_err(domain_error)
            }
            .await;
            let shutdown = session.shutdown().await;
            match (measured, shutdown) {
                (Err(error), _) | (Ok(_), Err(error)) => Err(error),
                (Ok(report), Ok(())) => Ok(report),
            }
        })
    }
}

fn validate_request(request: &NpsRequest) -> Result<(), NpsError> {
    if request.nodes == 0 {
        return Err(NpsError::ZeroNodes);
    }
    if request.deadline_ms == 0 {
        return Err(NpsError::ZeroDeadline);
    }
    Ok(())
}

/// One search's measurement; refused only when no time elapsed.
fn report(requested_nodes: u64, observation: SearchObservation) -> Result<NpsReport, NpsError> {
    if observation.harness_elapsed_ns == 0 {
        return Err(NpsError::ZeroElapsed);
    }
    let authoritative_nps =
        requested_nodes as f64 * 1_000_000_000.0 / observation.harness_elapsed_ns as f64;
    Ok(NpsReport {
        requested_nodes,
        reported_nodes: observation.reported_nodes,
        reported_depth: observation.reported_depth,
        harness_elapsed_ns: observation.harness_elapsed_ns,
        authoritative_nps,
        engine_reported_time_ms: observation.reported_time_ms,
        engine_reported_nps: observation.reported_nps,
        best_move: observation.best_move,
        cpu_time: observation.cpu_time,
    })
}

fn domain_error(error: NpsError) -> ApplicationError {
    ApplicationError::DomainError(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(reported_nps: u64) -> SearchObservation {
        SearchObservation {
            best_move: "e2e4".into(),
            ponder: None,
            reported_nodes: Some(1_000_010),
            reported_depth: Some(9),
            reported_time_ms: Some(1),
            reported_nps: Some(reported_nps),
            harness_elapsed_ns: 500_000_000,
            diagnostics: Vec::new(),
            cpu_time: None,
        }
    }

    #[test]
    fn the_efficiency_share_is_of_all_the_cpu_time_or_not_given() {
        let time = |total_ns, efficiency_ns| {
            Some(ProcessCpuTime {
                total_ns,
                efficiency_ns,
            })
        };
        let long = time(900, Some(90));
        // A mean of the two shares would give 0.3.
        assert_eq!(
            efficiency_core_share([long, time(100, Some(50))]),
            Some(0.14)
        );
        assert_eq!(efficiency_core_share([long, time(100, None)]), None);
        assert_eq!(efficiency_core_share([long, None]), None);
        assert_eq!(efficiency_core_share([]), None);
    }

    #[test]
    fn authoritative_speed_uses_requested_work_and_harness_time_only() {
        let low_claim = report(1_000_000, observation(1)).unwrap();
        let high_claim = report(1_000_000, observation(u64::MAX)).unwrap();
        assert_eq!(low_claim.authoritative_nps, 2_000_000.0);
        assert_eq!(low_claim.authoritative_nps, high_claim.authoritative_nps);
        assert_ne!(
            low_claim.engine_reported_nps,
            high_claim.engine_reported_nps
        );
        assert_eq!(low_claim.reported_depth, Some(9));
    }

    #[test]
    fn a_short_or_missing_node_report_is_recorded_not_refused() {
        let reached = report(1_000_000, observation(10)).unwrap();
        assert_eq!(reached.node_report(), NodeReport::Reached);

        let mut short = observation(10);
        short.reported_nodes = Some(750_000);
        let short = report(1_000_000, short).unwrap();
        assert_eq!(short.node_report(), NodeReport::Short);
        assert_eq!(short.reported_nodes, Some(750_000));
        assert_eq!(short.authoritative_nps, reached.authoritative_nps);

        let mut missing = observation(10);
        missing.reported_nodes = None;
        let missing = report(1_000_000, missing).unwrap();
        assert_eq!(missing.node_report(), NodeReport::Missing);
        assert_eq!(missing.authoritative_nps, reached.authoritative_nps);

        let mut instant = observation(10);
        instant.harness_elapsed_ns = 0;
        assert_eq!(report(1, instant), Err(NpsError::ZeroElapsed));
    }

    #[test]
    fn scaling_speedup_and_efficiency_match_hand_arithmetic() {
        let input = |threads, median_nps| NpsScalingInput {
            threads,
            pinned_physical_cores: threads,
            hash_mb: 128,
            median_nps,
            core_classes: vec!["performance".into()],
            numa_nodes: vec!["0:0".into()],
            pinned: true,
            efficiency_core_share: None,
        };
        let report = summarize_nps_scaling(
            NpsHashPolicy::FixedTotal,
            vec![input(4, 300.0), input(1, 100.0), input(2, 180.0)],
        )
        .unwrap();
        assert_eq!(report.points[0].speedup, 1.0);
        assert_eq!(report.points[1].speedup, 1.8);
        assert_eq!(report.points[1].parallel_efficiency, 0.9);
        assert_eq!(report.points[2].speedup, 3.0);
        assert_eq!(report.points[2].parallel_efficiency, 0.75);

        // A sweep without pinning has the same arithmetic, and cannot claim
        // cores.
        let mut free = input(1, 100.0);
        free.pinned = false;
        let claimed = summarize_nps_scaling(NpsHashPolicy::FixedTotal, vec![free.clone()]);
        assert_eq!(claimed, Err(NpsError::ScalingCoreMismatch { threads: 1 }));
        free.pinned_physical_cores = 0;
        assert!(summarize_nps_scaling(NpsHashPolicy::FixedTotal, vec![free]).is_ok());
        assert_eq!(scaling_hash_mb(NpsHashPolicy::FixedTotal, 128, 4), Ok(128));
        assert_eq!(scaling_hash_mb(NpsHashPolicy::PerThread, 128, 4), Ok(512));
        assert_eq!(
            scaling_hash_mb(NpsHashPolicy::PerThread, u64::MAX, 2),
            Err(NpsError::InvalidScalingHash)
        );
    }
}
