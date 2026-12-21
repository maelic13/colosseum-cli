//! A read's figures, computed from its measured searches alone, so a resumed
//! run gets the same ones from the journal.
//!
//! Build rate in a cycle: requested nodes over summed harness time, or in a
//! loaded read over its engines' summed CPU time. Arm level:
//! the mean over builds of each build's median cycle rate. The Student-t
//! intervals take one value per build, so they include the fixed speed offset
//! between builds of one source, which more cycles of one build cannot show.

use std::collections::{BTreeMap, BTreeSet};

use colosseum_core::options::is_thread_option;
use colosseum_core::student_t::student_t_quantile;
use colosseum_core::{NamedRng, rng::stream_names};
use serde::{Deserialize, Serialize};

use super::loaded::{NpsEngineCycle, NpsEngineFigures};
use super::schedule::arms;
use super::{
    NodeReport, NpsError, NpsExperimentDesign, NpsExperimentParticipant, NpsMeasuredSample,
};

/// Searches by what their last node report says of the budget, and the reported
/// nodes over the requested ones where a report came.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct NpsNodeCounts {
    pub reached: u64,
    pub short: u64,
    pub missing: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reported_over_requested: Option<f64>,
    #[serde(skip)]
    reported: u128,
    #[serde(skip)]
    requested: u128,
}

impl NpsNodeCounts {
    fn add(&mut self, sample: &NpsMeasuredSample) {
        let measurement = &sample.measurement;
        match measurement.node_report() {
            NodeReport::Reached => self.reached += 1,
            NodeReport::Short => self.short += 1,
            NodeReport::Missing => self.missing += 1,
        }
        if let Some(reported) = measurement.reported_nodes {
            self.reported += u128::from(reported);
            self.requested += u128::from(measurement.requested_nodes);
        }
        self.reported_over_requested =
            (self.requested > 0).then(|| self.reported as f64 / self.requested as f64);
    }

    /// Searches whose engine did not report reaching the budget.
    #[must_use]
    pub fn unconfirmed(&self) -> u64 {
        self.short + self.missing
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsBuildCycle {
    pub arm: String,
    pub build: String,
    pub searches: u64,
    pub nodes: u64,
    pub harness_ns: u64,
    /// The CPU time of the build's engines, in a loaded read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_ns: Option<u64>,
    /// `nodes` over `cpu_ns` where there is one, else over `harness_ns`.
    pub rate_nps: f64,
    pub node_reports: NpsNodeCounts,
}

/// One arm's rate in one cycle, the mean of its builds' rates. `deviation` is
/// relative to the median of the arm's cycle rates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsArmCycle {
    pub arm: String,
    pub rate_nps: f64,
    pub deviation: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsCycleRow {
    pub cycle: u32,
    pub builds: Vec<NpsBuildCycle>,
    pub arms: Vec<NpsArmCycle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsBuildSummary {
    pub build: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The rates behind `median_nps`: single searches, or in a loaded read
    /// each engine's CPU-time rate in each cycle.
    pub samples: usize,
    /// Median of those rates, all positions pooled.
    pub median_nps: f64,
    /// Median over cycles of the build's cycle rates.
    pub cycle_median_nps: f64,
    pub node_reports: NpsNodeCounts,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsArmSummary {
    pub arm: String,
    pub samples: usize,
    /// Median of the same rates over all builds.
    pub median_nps: f64,
    /// The highest `median_nps` of its builds.
    pub best_of_nps: f64,
    /// Seeded percentile bootstrap of `median_nps`.
    pub median_ci95: [f64; 2],
    /// Mean of the builds' `cycle_median_nps`.
    pub level_nps: f64,
    pub builds: Vec<NpsBuildSummary>,
    pub node_reports: NpsNodeCounts,
}

/// 95% Student-t interval for the difference of the levels. Percentages are of
/// the first arm's level.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsInterval {
    pub degrees_of_freedom: f64,
    pub t: f64,
    pub low_nps: f64,
    pub high_nps: f64,
    pub low_percent: f64,
    pub high_percent: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsEstimate {
    /// The second arm's level less the first's.
    pub difference_nps: f64,
    /// `difference_nps` as a percentage of the first arm's level.
    pub difference_percent: f64,
    /// Two-sample t with pooled variance, `nA + nB − 2` degrees of freedom.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pooled: Option<NpsInterval>,
    /// Welch t-interval, Welch–Satterthwaite degrees of freedom.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub welch: Option<NpsInterval>,
    /// Paired t, build `i` against build `i`, `n − 1` degrees of freedom. Only
    /// when the arms hold the same bytes in the same order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired: Option<NpsInterval>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_unavailable: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsContrast {
    pub first: String,
    pub second: String,
    pub estimate: NpsEstimate,
    /// Positions where the arms' first searches differ in best move or in last
    /// reported node count.
    pub positions_differing: usize,
    /// The second arm's `median_nps` against the first's when both run the same
    /// bytes with the same settings: the noise of the read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_pair_median_difference_percent: Option<f64>,
    /// SD over rounds of the B/A ratio of medians. A round is the paired
    /// searches of one position in one cycle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_round_ratio_sd: Option<f64>,
    /// The A/B pairs behind that SD.
    pub ratio_pairs: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsArmDivergence {
    pub arm: String,
    /// Searches of any build whose best move or last reported node count
    /// differs from the arm's first search of the position.
    pub repeats_differing: usize,
    pub positions_differing: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsDivergence {
    /// False when a build runs more than one thread: its tree then varies by
    /// design and the counts say nothing about the code.
    pub tree_check: bool,
    pub arms: Vec<NpsArmDivergence>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsExperimentReport {
    pub design: NpsExperimentDesign,
    pub cycles: usize,
    pub arms: Vec<NpsArmSummary>,
    pub contrasts: Vec<NpsContrast>,
    pub cycle_table: Vec<NpsCycleRow>,
    pub node_reports: NpsNodeCounts,
    pub divergence: NpsDivergence,
    /// Each engine in each cycle of a loaded read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub engines: Vec<NpsEngineFigures>,
    pub samples: Vec<NpsMeasuredSample>,
}

/// Warm-up searches in `samples` are ignored. `engines` are those of a loaded
/// read's cycles. Without a measured search there
/// are no arms and no contrast.
pub fn summarize_nps(
    design: &NpsExperimentDesign,
    participants: &[NpsExperimentParticipant],
    samples: &[NpsMeasuredSample],
    engines: &[NpsEngineCycle],
    bootstrap_samples: u32,
) -> Result<NpsExperimentReport, NpsError> {
    if bootstrap_samples == 0 {
        return Err(NpsError::ZeroBootstrapSamples);
    }
    let arm_members = arms(participants)?;
    let mut samples = samples
        .iter()
        .filter(|sample| !sample.schedule.warmup)
        .cloned()
        .collect::<Vec<_>>();
    samples.sort_by_key(|sample| (sample.schedule.cycle, sample.schedule.order));
    let cycles = samples
        .iter()
        .map(|sample| sample.schedule.cycle)
        .collect::<BTreeSet<_>>();

    let mut overall = NpsNodeCounts::default();
    let mut cells = BTreeMap::<(u32, usize), NpsBuildCycle>::new();
    for sample in &samples {
        overall.add(sample);
        let index = sample.schedule.participant_index;
        let cell = cells
            .entry((sample.schedule.cycle, index))
            .or_insert_with(|| NpsBuildCycle {
                arm: participants[index].arm.clone(),
                build: participants[index].build.clone(),
                searches: 0,
                nodes: 0,
                harness_ns: 0,
                cpu_ns: None,
                rate_nps: 0.0,
                node_reports: NpsNodeCounts::default(),
            });
        cell.searches += 1;
        cell.nodes += sample.measurement.requested_nodes;
        cell.harness_ns += sample.measurement.harness_elapsed_ns;
        cell.node_reports.add(sample);
    }
    for engine in engines {
        if let Some(cell) = cells.get_mut(&(engine.cycle, engine.participant_index)) {
            cell.cpu_ns = Some(cell.cpu_ns.unwrap_or(0) + engine.cpu_ns);
        }
    }
    for ((cycle, _), cell) in &mut cells {
        if design.loaded.is_some() && cell.cpu_ns.is_none() {
            return Err(NpsError::LoadedWithoutCpuTime(cycle + 1));
        }
        cell.rate_nps = rate(cell.nodes, cell.cpu_ns.unwrap_or(cell.harness_ns));
    }
    // What the pooled medians are over, by participant.
    let observed = if design.loaded.is_some() {
        engines
            .iter()
            .map(|engine| (engine.participant_index, rate(engine.nodes, engine.cpu_ns)))
            .collect::<Vec<_>>()
    } else {
        samples
            .iter()
            .map(|sample| {
                (
                    sample.schedule.participant_index,
                    sample.measurement.authoritative_nps,
                )
            })
            .collect()
    };

    let mut arm_rates = BTreeMap::<&str, Vec<(u32, f64)>>::new();
    for &cycle in &cycles {
        for (arm, members) in &arm_members {
            let rates = members
                .iter()
                .filter_map(|index| cells.get(&(cycle, *index)))
                .map(|cell| cell.rate_nps)
                .collect::<Vec<_>>();
            if !rates.is_empty() {
                arm_rates
                    .entry(arm)
                    .or_default()
                    .push((cycle, mean(&rates)));
            }
        }
    }
    let arm_medians = arm_rates
        .iter()
        .map(|(arm, rates)| {
            let values = rates.iter().map(|(_, rate)| *rate).collect::<Vec<_>>();
            (*arm, median(&values))
        })
        .collect::<BTreeMap<_, _>>();
    let cycle_table = cycles
        .iter()
        .map(|&cycle| NpsCycleRow {
            cycle,
            builds: (0..participants.len())
                .filter_map(|index| cells.get(&(cycle, index)).cloned())
                .collect(),
            arms: arm_rates
                .iter()
                .filter_map(|(arm, rates)| {
                    let (_, rate) = rates.iter().find(|(at, _)| *at == cycle)?;
                    Some(NpsArmCycle {
                        arm: (*arm).to_owned(),
                        rate_nps: *rate,
                        deviation: rate / arm_medians[arm] - 1.0,
                    })
                })
                .collect(),
        })
        .collect::<Vec<_>>();

    let mut bootstrap =
        NamedRng::new(design.seed, stream_names::BOOTSTRAP_RESAMPLING).expect("stable stream name");
    let mut arm_summaries = Vec::new();
    // Per arm, in build order.
    let mut build_medians = Vec::new();
    for (arm, members) in &arm_members {
        let arm_samples = samples
            .iter()
            .filter(|sample| sample.schedule.arm == *arm)
            .collect::<Vec<_>>();
        if arm_samples.is_empty() {
            continue;
        }
        let values = observed
            .iter()
            .filter(|(index, _)| members.contains(index))
            .map(|(_, rate)| *rate)
            .collect::<Vec<_>>();
        let mut node_reports = NpsNodeCounts::default();
        for sample in &arm_samples {
            node_reports.add(sample);
        }
        let mut builds = Vec::new();
        let mut medians = Vec::new();
        for &index in members {
            let build_samples = arm_samples
                .iter()
                .filter(|sample| sample.schedule.participant_index == index)
                .collect::<Vec<_>>();
            if build_samples.is_empty() {
                continue;
            }
            let mut counts = NpsNodeCounts::default();
            for sample in &build_samples {
                counts.add(sample);
            }
            let cycle_rates = cycles
                .iter()
                .filter_map(|cycle| cells.get(&(*cycle, index)))
                .map(|cell| cell.rate_nps)
                .collect::<Vec<_>>();
            let cycle_median_nps = median(&cycle_rates);
            medians.push(cycle_median_nps);
            let rates = observed
                .iter()
                .filter(|(participant, _)| *participant == index)
                .map(|(_, rate)| *rate)
                .collect::<Vec<_>>();
            builds.push(NpsBuildSummary {
                build: participants[index].build.clone(),
                sha256: participants[index].sha256.clone(),
                samples: rates.len(),
                median_nps: median(&rates),
                cycle_median_nps,
                node_reports: counts,
            });
        }
        let best_of_nps = builds
            .iter()
            .map(|build| build.median_nps)
            .max_by(f64::total_cmp)
            .expect("an arm with samples has a build with samples");
        let mut resampled = Vec::with_capacity(bootstrap_samples as usize);
        for _ in 0..bootstrap_samples {
            let indices = bootstrap
                .bootstrap_indices(values.len(), values.len())
                .expect("non-empty population");
            let resample = indices
                .into_iter()
                .map(|index| values[index])
                .collect::<Vec<_>>();
            resampled.push(median(&resample));
        }
        resampled.sort_by(f64::total_cmp);
        arm_summaries.push(NpsArmSummary {
            arm: arm.clone(),
            samples: values.len(),
            median_nps: median(&values),
            best_of_nps,
            median_ci95: percentile_interval(&resampled),
            level_nps: mean(&medians),
            builds,
            node_reports,
        });
        build_medians.push(medians);
    }

    let divergence = divergence(participants, &arm_members, &samples);
    let contrasts = if let ([first, second], [first_medians, second_medians]) =
        (arm_summaries.as_slice(), build_medians.as_slice())
    {
        let same_bytes = same_bytes_in_order(participants, &arm_members);
        vec![NpsContrast {
            first: first.arm.clone(),
            second: second.arm.clone(),
            estimate: estimate(first_medians, second_medians, same_bytes),
            positions_differing: positions_differing_between_arms(&samples, first, second),
            self_pair_median_difference_percent: (same_bytes
                && same_settings_in_order(participants, &arm_members))
            .then(|| (second.median_nps / first.median_nps - 1.0) * 100.0),
            per_round_ratio_sd: round_ratio_sd(&samples, &first.arm, &second.arm).0,
            ratio_pairs: round_ratio_sd(&samples, &first.arm, &second.arm).1,
        }]
    } else {
        Vec::new()
    };

    Ok(NpsExperimentReport {
        design: design.clone(),
        cycles: cycles.len(),
        arms: arm_summaries,
        contrasts,
        cycle_table,
        node_reports: overall,
        divergence,
        engines: engines.iter().map(NpsEngineCycle::figures).collect(),
        samples,
    })
}

pub(super) fn rate(nodes: u64, nanoseconds: u64) -> f64 {
    if nanoseconds == 0 {
        0.0
    } else {
        nodes as f64 * 1_000_000_000.0 / nanoseconds as f64
    }
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// Sample variance (`n − 1`); zero for a single value.
fn variance(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let centre = mean(values);
    values
        .iter()
        .map(|value| (value - centre).powi(2))
        .sum::<f64>()
        / (values.len() - 1) as f64
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    if sorted.len().is_multiple_of(2) {
        (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
    } else {
        sorted[sorted.len() / 2]
    }
}

fn percentile_interval(sorted: &[f64]) -> [f64; 2] {
    let last = sorted.len() - 1;
    [sorted[last * 25 / 1000], sorted[last * 975 / 1000]]
}

fn interval(difference: f64, se: f64, degrees_of_freedom: f64, level: f64) -> Option<NpsInterval> {
    let t = student_t_quantile(0.975, degrees_of_freedom)?;
    let (low, high) = (difference - t * se, difference + t * se);
    Some(NpsInterval {
        degrees_of_freedom,
        t,
        low_nps: low,
        high_nps: high,
        low_percent: 100.0 * low / level,
        high_percent: 100.0 * high / level,
    })
}

/// Difference of the arms' levels with its t-intervals, from the per-build
/// cycle medians.
fn estimate(first: &[f64], second: &[f64], same_bytes: bool) -> NpsEstimate {
    let (level_first, level_second) = (mean(first), mean(second));
    let difference = level_second - level_first;
    let mut estimate = NpsEstimate {
        difference_nps: difference,
        difference_percent: 100.0 * difference / level_first,
        pooled: None,
        welch: None,
        paired: None,
        interval_unavailable: None,
    };
    let (n1, n2) = (first.len() as f64, second.len() as f64);
    if first.len() < 2 || second.len() < 2 {
        estimate.interval_unavailable = Some(
            "needs at least two builds in each arm: one build cannot show the spread between builds"
                .into(),
        );
        return estimate;
    }
    let (v1, v2) = (variance(first), variance(second));
    let pooled_variance = ((n1 - 1.0) * v1 + (n2 - 1.0) * v2) / (n1 + n2 - 2.0);
    estimate.pooled = interval(
        difference,
        (pooled_variance * (1.0 / n1 + 1.0 / n2)).sqrt(),
        n1 + n2 - 2.0,
        level_first,
    );
    let (a, b) = (v1 / n1, v2 / n2);
    let welch_denominator = a * a / (n1 - 1.0) + b * b / (n2 - 1.0);
    // Neither arm has spread, so the Welch ratio is 0/0 and the pooled degrees
    // of freedom are used. The interval has zero width.
    let welch_df = if welch_denominator > 0.0 {
        (a + b).powi(2) / welch_denominator
    } else {
        n1 + n2 - 2.0
    };
    estimate.welch = interval(difference, (a + b).sqrt(), welch_df, level_first);
    if same_bytes && first.len() == second.len() {
        let differences = first
            .iter()
            .zip(second)
            .map(|(one, two)| two - one)
            .collect::<Vec<_>>();
        estimate.paired = interval(
            mean(&differences),
            (variance(&differences) / n1).sqrt(),
            n1 - 1.0,
            level_first,
        );
    }
    estimate
}

/// Equally many builds in both arms, build `i` of one with the same bytes as
/// build `i` of the other.
fn same_bytes_in_order(
    participants: &[NpsExperimentParticipant],
    arms: &[(String, Vec<usize>)],
) -> bool {
    let (first, second) = (&arms[0].1, &arms[1].1);
    first.len() == second.len()
        && first.iter().zip(second).all(|(one, two)| {
            match (&participants[*one].sha256, &participants[*two].sha256) {
                (Some(one), Some(two)) => one == two,
                _ => false,
            }
        })
}

fn same_settings_in_order(
    participants: &[NpsExperimentParticipant],
    arms: &[(String, Vec<usize>)],
) -> bool {
    arms[0].1.iter().zip(&arms[1].1).all(|(one, two)| {
        let (one, two) = (
            &participants[*one].participant.launch,
            &participants[*two].participant.launch,
        );
        one.options == two.options
            && one.arguments == two.arguments
            && one.environment == two.environment
    })
}

pub(super) fn sets_threads_above_one(participants: &[NpsExperimentParticipant]) -> bool {
    participants.iter().any(|participant| {
        participant
            .participant
            .launch
            .options
            .iter()
            .any(|(name, value)| {
                is_thread_option(name)
                    && value
                        .command_value()
                        .and_then(|value| value.trim().parse::<u64>().ok())
                        .is_some_and(|threads| threads > 1)
            })
    })
}

/// What standard UCI shows of a search tree: best move and node count.
fn tree(sample: &NpsMeasuredSample) -> (&str, Option<u64>) {
    (
        sample.measurement.best_move.as_str(),
        sample.measurement.reported_nodes,
    )
}

/// Each arm's first search of each position, in schedule order.
fn references<'a>(
    samples: &'a [NpsMeasuredSample],
    arm: &str,
) -> BTreeMap<usize, &'a NpsMeasuredSample> {
    let mut first = BTreeMap::new();
    for sample in samples.iter().filter(|sample| sample.schedule.arm == arm) {
        first
            .entry(sample.schedule.position_index)
            .or_insert(sample);
    }
    first
}

fn divergence(
    participants: &[NpsExperimentParticipant],
    arms: &[(String, Vec<usize>)],
    samples: &[NpsMeasuredSample],
) -> NpsDivergence {
    NpsDivergence {
        tree_check: !sets_threads_above_one(participants),
        arms: arms
            .iter()
            .map(|(arm, _)| {
                let first = references(samples, arm);
                let mut positions = BTreeSet::new();
                let mut repeats = 0;
                for sample in samples.iter().filter(|sample| sample.schedule.arm == *arm) {
                    let reference = first[&sample.schedule.position_index];
                    if tree(sample) != tree(reference) {
                        repeats += 1;
                        positions.insert(sample.schedule.position_index);
                    }
                }
                NpsArmDivergence {
                    arm: arm.clone(),
                    repeats_differing: repeats,
                    positions_differing: positions.len(),
                }
            })
            .collect(),
    }
}

fn positions_differing_between_arms(
    samples: &[NpsMeasuredSample],
    first: &NpsArmSummary,
    second: &NpsArmSummary,
) -> usize {
    let (one, two) = (
        references(samples, &first.arm),
        references(samples, &second.arm),
    );
    one.iter()
        .filter(|(position, sample)| {
            two.get(position)
                .is_some_and(|other| tree(sample) != tree(other))
        })
        .count()
}

/// SD of the per-round ratio of the second arm's median to the first's, and the
/// number of pairs. A round is one position of one cycle.
fn round_ratio_sd(
    samples: &[NpsMeasuredSample],
    first: &str,
    second: &str,
) -> (Option<f64>, usize) {
    let mut rounds = BTreeMap::<(u32, usize), (Vec<f64>, Vec<f64>)>::new();
    let mut paired = 0;
    for sample in samples
        .iter()
        .filter(|sample| sample.schedule.pair.is_some())
    {
        paired += 1;
        let round = rounds
            .entry((sample.schedule.cycle, sample.schedule.position_index))
            .or_default();
        if sample.schedule.arm == first {
            round.0.push(sample.measurement.authoritative_nps);
        } else if sample.schedule.arm == second {
            round.1.push(sample.measurement.authoritative_nps);
        }
    }
    let ratios = rounds
        .values()
        .filter(|(one, two)| !one.is_empty() && !two.is_empty())
        .map(|(one, two)| median(two) / median(one))
        .collect::<Vec<_>>();
    let pairs = paired / 2;
    if ratios.len() < 2 {
        return (None, pairs);
    }
    (Some(variance(&ratios).sqrt()), pairs)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::nps::{NPS_SCHEDULE_VERSION, NpsReport, NpsStatePolicy, nps_pass_schedule};
    use crate::{CpuAllocation, EngineLaunchSpec, RuntimeParticipant, UciOptionValue};
    use colosseum_core::ParticipantId;
    use std::path::PathBuf;

    /// Builds `A1…`, `B1…` with distinct bytes.
    pub(crate) fn participants(arms: &[(&str, usize)]) -> Vec<NpsExperimentParticipant> {
        let mut output = Vec::new();
        for (arm, count) in arms {
            for number in 1..=*count {
                let build = format!("{arm}{number}");
                output.push(NpsExperimentParticipant {
                    arm: (*arm).into(),
                    build: build.clone(),
                    sha256: Some(format!("sha-{build}")),
                    participant: RuntimeParticipant {
                        id: ParticipantId::from_u128(output.len() as u128 + 1),
                        launch: EngineLaunchSpec {
                            executable: PathBuf::from(&build),
                            arguments: Vec::new(),
                            working_directory: None,
                            environment: BTreeMap::new(),
                            label: Some(build),
                            options: BTreeMap::new(),
                            allocated_cpus: CpuAllocation::Unrestricted,
                        },
                    },
                });
            }
        }
        output
    }

    pub(crate) fn design(positions: usize) -> NpsExperimentDesign {
        NpsExperimentDesign {
            nodes: 1_000,
            positions: (0..positions).map(|index| format!("fen {index}")).collect(),
            warmup_repetitions: 0,
            deadline_ms: 1_000,
            state_policy: NpsStatePolicy::Warm,
            seed: 42,
            cold_init_depth: None,
            schedule: NPS_SCHEDULE_VERSION.into(),
            loaded: None,
        }
    }

    /// `cycles` of searches that take `time(entry)` nanoseconds and report the
    /// full budget.
    fn samples(
        participants: &[NpsExperimentParticipant],
        design: &NpsExperimentDesign,
        cycles: u32,
        time: impl Fn(&crate::NpsScheduleEntry) -> u64,
    ) -> Vec<NpsMeasuredSample> {
        (0..cycles)
            .flat_map(|cycle| nps_pass_schedule(participants, design, false, cycle).unwrap())
            .map(|entry| {
                let ns = time(&entry);
                NpsMeasuredSample {
                    measurement: NpsReport {
                        requested_nodes: design.nodes,
                        reported_nodes: Some(design.nodes),
                        reported_depth: Some(7),
                        harness_elapsed_ns: ns,
                        authoritative_nps: rate(design.nodes, ns),
                        engine_reported_time_ms: None,
                        engine_reported_nps: None,
                        cpu_time: None,
                        best_move: "e2e4".into(),
                    },
                    schedule: entry,
                }
            })
            .collect()
    }

    fn close(left: f64, right: f64) {
        assert!((left - right).abs() < 1e-9, "{left} against {right}");
    }

    #[test]
    fn cycle_rates_and_deviations_match_hand_arithmetic() {
        let participants = participants(&[("A", 1), ("B", 1)]);
        let design = design(2);
        // Position 0 takes 1 ms, position 1 takes 3 ms; arm B is twice as fast;
        // cycle 1 of arm A is 10% slower.
        let samples = samples(&participants, &design, 3, |entry| {
            let base = if entry.position_index == 0 {
                1_000_000
            } else {
                3_000_000
            };
            let arm = if entry.arm == "B" { 2 } else { 1 };
            let slow = if entry.arm == "A" && entry.cycle == 1 {
                1.1
            } else {
                1.0
            };
            (base as f64 * slow / f64::from(arm)) as u64
        });
        let report = summarize_nps(&design, &participants, &samples, &[], 10).unwrap();
        // 2,000 nodes over 4 ms.
        close(report.cycle_table[0].builds[0].rate_nps, 500_000.0);
        close(report.cycle_table[1].builds[0].rate_nps, 500_000.0 / 1.1);
        close(report.cycle_table[0].builds[1].rate_nps, 1_000_000.0);
        let arm_a = |cycle: usize| report.cycle_table[cycle].arms[0].deviation;
        close(arm_a(0), 0.0);
        close(arm_a(1), 1.0 / 1.1 - 1.0);
        close(report.arms[0].level_nps, 500_000.0);
        close(report.arms[1].level_nps, 1_000_000.0);
        let estimate = &report.contrasts[0].estimate;
        close(estimate.difference_percent, 100.0);
        assert!(estimate.pooled.is_none() && estimate.welch.is_none());
        assert!(estimate.interval_unavailable.is_some());
        assert_eq!(report.cycles, 3);
        assert_eq!(report.node_reports.reached, 12);
    }

    /// Both arms have an SD of 14.142 over two builds, so pooled and Welch give
    /// the same standard error, 14.142, with 2 degrees of freedom.
    #[test]
    fn the_t_intervals_match_hand_arithmetic() {
        let estimate = estimate(&[100.0, 120.0], &[130.0, 150.0], false);
        close(estimate.difference_nps, 30.0);
        close(estimate.difference_percent, 30.0 / 110.0 * 100.0);
        let pooled = estimate.pooled.unwrap();
        close(pooled.degrees_of_freedom, 2.0);
        close(pooled.t, 4.302_652_729_749_464);
        let se = 200.0_f64.sqrt();
        close(pooled.low_nps, 30.0 - pooled.t * se);
        close(pooled.high_percent, 100.0 * (30.0 + pooled.t * se) / 110.0);
        let welch = estimate.welch.unwrap();
        close(welch.degrees_of_freedom, 2.0);
        close(welch.low_nps, pooled.low_nps);
        assert!(estimate.paired.is_none());

        // Unequal spread and size: Welch–Satterthwaite falls below the pooled
        // 3.
        let uneven = super::estimate(&[100.0, 101.0], &[120.0, 140.0, 160.0], false);
        let (a, b) = (0.5 / 2.0, 400.0 / 3.0);
        let df = (a + b) * (a + b) / (a * a / 1.0 + b * b / 2.0);
        close(uneven.welch.as_ref().unwrap().degrees_of_freedom, df);
        assert!(df < 3.0);
        close(uneven.pooled.as_ref().unwrap().degrees_of_freedom, 3.0);

        let paired = super::estimate(&[100.0, 120.0, 110.0], &[101.0, 122.0, 110.0], true);
        let paired = paired.paired.unwrap();
        close(paired.degrees_of_freedom, 2.0);
        let differences: [f64; 3] = [1.0, 2.0, 0.0];
        let sd = variance(&differences).sqrt();
        close(paired.high_nps, 1.0 + paired.t * sd / 3.0_f64.sqrt());
    }

    #[test]
    fn divergence_counts_show_a_varying_search() {
        let mut participants = participants(&[("A", 2), ("B", 1)]);
        let design = design(3);
        let mut samples = samples(&participants, &design, 3, |_| 1_000_000);
        for sample in &mut samples {
            if sample.schedule.position_index == 2 && sample.schedule.build == "A2" {
                sample.measurement.best_move = "d2d4".into();
            }
            // The same change in every A build: arm A agrees with itself and
            // differs from arm B on this position.
            if sample.schedule.position_index == 0 && sample.schedule.arm == "A" {
                sample.measurement.best_move = "g1f3".into();
            }
            if sample.schedule.position_index == 1 && sample.schedule.arm == "B" {
                sample.measurement.reported_nodes = Some(1_000 + u64::from(sample.schedule.cycle));
            }
        }
        let report = summarize_nps(&design, &participants, &samples, &[], 10).unwrap();
        let arm = |name: &str| {
            report
                .divergence
                .arms
                .iter()
                .find(|arm| arm.arm == name)
                .unwrap()
                .clone()
        };
        // Whichever of A1 and A2 searched position 2 first is the reference, so
        // the other's three searches differ.
        assert_eq!(arm("A").positions_differing, 1);
        assert_eq!(arm("A").repeats_differing, 3);
        assert_eq!(arm("B").positions_differing, 1);
        assert_eq!(arm("B").repeats_differing, 2);
        assert!(report.divergence.tree_check);
        assert!(report.contrasts[0].positions_differing >= 1);

        participants[0]
            .participant
            .launch
            .options
            .insert("Threads".into(), UciOptionValue::String("4".into()));
        let report = summarize_nps(&design, &participants, &samples, &[], 10).unwrap();
        assert!(!report.divergence.tree_check);
    }

    #[test]
    fn node_reports_are_counted_where_the_engine_fell_short() {
        let participants = participants(&[("A", 1), ("B", 1)]);
        let design = design(2);
        let mut samples = samples(&participants, &design, 2, |_| 1_000_000);
        for sample in &mut samples {
            if sample.schedule.arm == "B" {
                sample.measurement.reported_nodes = if sample.schedule.position_index == 0 {
                    Some(750)
                } else {
                    None
                };
            }
        }
        let report = summarize_nps(&design, &participants, &samples, &[], 10).unwrap();
        let b = &report.arms[1].node_reports;
        assert_eq!((b.reached, b.short, b.missing), (0, 2, 2));
        close(b.reported_over_requested.unwrap(), 0.75);
        assert_eq!(report.arms[0].node_reports.reached, 4);
        assert_eq!(report.cycle_table[0].builds[1].node_reports.short, 1);
        assert_eq!(report.node_reports.unconfirmed(), 4);
    }

    #[test]
    fn a_self_pair_reports_its_median_difference_and_a_paired_interval() {
        let mut participants = participants(&[("A", 2), ("B", 2)]);
        for index in 0..2 {
            participants[index + 2].sha256 = participants[index].sha256.clone();
        }
        let design = design(2);
        let samples = samples(&participants, &design, 2, |entry| {
            1_000_000 + 10_000 * entry.participant_index as u64
        });
        let report = summarize_nps(&design, &participants, &samples, &[], 10).unwrap();
        let contrast = &report.contrasts[0];
        assert!(contrast.self_pair_median_difference_percent.is_some());
        assert!(contrast.estimate.paired.is_some());
        assert_eq!(contrast.ratio_pairs, 2 * 2 * 2);

        participants[2]
            .participant
            .launch
            .options
            .insert("LazyMargin".into(), UciOptionValue::String("2000".into()));
        let report = summarize_nps(&design, &participants, &samples, &[], 10).unwrap();
        assert!(
            report.contrasts[0]
                .self_pair_median_difference_percent
                .is_none()
        );
        assert!(report.contrasts[0].estimate.paired.is_some());
    }

    /// The mean of the per-cycle B/A ratios would be 3.7 here, although the
    /// medians are equal.
    #[test]
    fn arm_medians_avoid_the_naive_ratio_bias_on_a_left_skewed_sample() {
        let participants = participants(&[("A", 1), ("B", 1)]);
        let design = design(1);
        let a = [1.0, 10.0, 10.0];
        let b = [10.0, 10.0, 1.0];
        let mut samples = samples(&participants, &design, 3, |_| 1);
        for sample in &mut samples {
            let cycle = sample.schedule.cycle as usize;
            sample.measurement.authoritative_nps = if sample.schedule.arm == "A" {
                a[cycle]
            } else {
                b[cycle]
            };
        }
        let report = summarize_nps(&design, &participants, &samples, &[], 10).unwrap();
        assert_eq!(report.arms[0].median_nps, 10.0);
        assert_eq!(report.arms[1].median_nps, 10.0);
    }
}
