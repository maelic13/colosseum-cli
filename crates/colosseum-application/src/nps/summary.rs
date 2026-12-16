//! A read's figures, computed from its measured searches alone, so `status`
//! and a resumed run compute the same ones from the journal.
//!
//! A build's rate in a cycle is its searches' requested nodes over their
//! summed harness time; its per-build median is the median of those rates
//! over cycles; an arm's level is the mean of its builds' medians, and the
//! estimate is the difference of the levels. The intervals are Student-t on
//! the per-build medians, so they carry the spread between builds of one
//! source (a PGO build's fixed offset), which cycles of one build cannot
//! show.

use std::collections::{BTreeMap, BTreeSet};

use colosseum_core::options::is_thread_option;
use colosseum_core::student_t::student_t_quantile;
use colosseum_core::{NamedRng, rng::stream_names};
use serde::{Deserialize, Serialize};

use super::schedule::arms;
use super::{
    NodeReport, NpsError, NpsExperimentDesign, NpsExperimentParticipant, NpsMeasuredSample,
};

/// How many searches' last node reports reached the budget, fell short of
/// it or were missing, and the sum of the reported counts over the sum of
/// the budgets of the searches that reported one.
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

    /// True when a search's work was not confirmed by its engine's report.
    #[must_use]
    pub fn unconfirmed(&self) -> u64 {
        self.short + self.missing
    }
}

/// One build's searches in one cycle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsBuildCycle {
    pub arm: String,
    pub build: String,
    pub searches: u64,
    pub nodes: u64,
    pub harness_ns: u64,
    /// `nodes` over `harness_ns`, per second.
    pub rate_nps: f64,
    pub node_reports: NpsNodeCounts,
}

/// One arm's rate in one cycle: the mean of its builds' rates, and its
/// relative deviation from the median of the arm's cycle rates.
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
    pub samples: usize,
    /// The median of the build's searches' rates, every position pooled.
    pub median_nps: f64,
    /// The median over cycles of the build's cycle rates.
    pub cycle_median_nps: f64,
    pub node_reports: NpsNodeCounts,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsArmSummary {
    pub arm: String,
    pub samples: usize,
    /// The median of the arm's searches' rates, every position pooled.
    pub median_nps: f64,
    /// The highest build's pooled median.
    pub best_of_nps: f64,
    /// A seeded bootstrap 95% interval for `median_nps`.
    pub median_ci95: [f64; 2],
    /// The mean of the builds' cycle medians: the arm's level.
    pub level_nps: f64,
    pub builds: Vec<NpsBuildSummary>,
    pub node_reports: NpsNodeCounts,
}

/// A 95% Student-t interval for the difference of the levels, in NPS and as
/// a percentage of the first arm's level.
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
    /// That difference as a percentage of the first arm's level.
    pub difference_percent: f64,
    /// Pooled variance of the per-build medians, `nA + nB − 2` degrees of
    /// freedom.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pooled: Option<NpsInterval>,
    /// Welch's, with Welch–Satterthwaite degrees of freedom.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub welch: Option<NpsInterval>,
    /// Build `i` against build `i`, `n − 1` degrees of freedom: only when
    /// the arms hold the same bytes in the same order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired: Option<NpsInterval>,
    /// Why there is no interval, when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_unavailable: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsContrast {
    pub first: String,
    pub second: String,
    pub estimate: NpsEstimate,
    /// Positions whose first search in one arm and in the other differ, in
    /// best move or in the last reported node count.
    pub positions_differing: usize,
    /// When the arms run the same bytes with the same settings: the second
    /// arm's pooled median against the first's, in per cent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_pair_median_difference_percent: Option<f64>,
    /// The standard deviation of the per-round B/A ratio of medians, over
    /// the paired searches of each position of each cycle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_round_ratio_sd: Option<f64>,
    /// How many pairs that standard deviation is computed from.
    pub ratio_pairs: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsArmDivergence {
    pub arm: String,
    /// Searches whose best move or last reported node count differ from the
    /// arm's first search of the same position, any build.
    pub repeats_differing: usize,
    /// Positions with at least one such search.
    pub positions_differing: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsDivergence {
    /// False when a build sets a recognised thread option above one: its
    /// trees vary by design, and the counts are not a tree check.
    pub tree_check: bool,
    pub arms: Vec<NpsArmDivergence>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpsExperimentReport {
    pub design: NpsExperimentDesign,
    /// Complete cycles summarised.
    pub cycles: usize,
    pub arms: Vec<NpsArmSummary>,
    pub contrasts: Vec<NpsContrast>,
    pub cycle_table: Vec<NpsCycleRow>,
    pub node_reports: NpsNodeCounts,
    pub divergence: NpsDivergence,
    pub samples: Vec<NpsMeasuredSample>,
}

/// The figures of a read's measured searches. Warm-up searches in `samples`
/// are ignored. With no measured search there are no arms and no contrast.
pub fn summarize_nps(
    design: &NpsExperimentDesign,
    participants: &[NpsExperimentParticipant],
    samples: &[NpsMeasuredSample],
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
                rate_nps: 0.0,
                node_reports: NpsNodeCounts::default(),
            });
        cell.searches += 1;
        cell.nodes += sample.measurement.requested_nodes;
        cell.harness_ns += sample.measurement.harness_elapsed_ns;
        cell.node_reports.add(sample);
    }
    for cell in cells.values_mut() {
        cell.rate_nps = rate(cell.nodes, cell.harness_ns);
    }

    // Each arm's cycle rates, the mean of its builds' rates.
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
    // Each arm's per-build cycle medians, in build order.
    let mut build_medians = Vec::new();
    for (arm, members) in &arm_members {
        let arm_samples = samples
            .iter()
            .filter(|sample| sample.schedule.arm == *arm)
            .collect::<Vec<_>>();
        if arm_samples.is_empty() {
            continue;
        }
        let values = arm_samples
            .iter()
            .map(|sample| sample.measurement.authoritative_nps)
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
            builds.push(NpsBuildSummary {
                build: participants[index].build.clone(),
                sha256: participants[index].sha256.clone(),
                samples: build_samples.len(),
                median_nps: median(
                    &build_samples
                        .iter()
                        .map(|sample| sample.measurement.authoritative_nps)
                        .collect::<Vec<_>>(),
                ),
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
        samples,
    })
}

fn rate(nodes: u64, nanoseconds: u64) -> f64 {
    if nanoseconds == 0 {
        0.0
    } else {
        nodes as f64 * 1_000_000_000.0 / nanoseconds as f64
    }
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// The sample variance (`n − 1`); zero for a single value.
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

/// The difference of the arms' levels and its intervals, from each arm's
/// per-build cycle medians.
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
    // Two arms without spread: the interval has no width, and the pooled
    // degrees of freedom stand in for an undefined ratio.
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

/// The arms hold equally many builds, build `i` of one with the same bytes
/// as build `i` of the other.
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

/// And are launched the same way: a self pair.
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

fn sets_threads_above_one(participants: &[NpsExperimentParticipant]) -> bool {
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

/// A search's tree as standard UCI shows it.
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

/// The SD of the per-round ratio of the second arm's median to the first's,
/// a round being one position of one cycle and only paired searches
/// counting; and how many pairs there were.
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

    /// Builds `A1…`, `B1…` of distinct bytes.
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
        }
    }

    /// Every search of `cycles` with a harness time from `time(entry)`,
    /// reporting the budget and `e2e4`.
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

    /// A cycle rate is nodes over summed time, not a median of searches;
    /// an arm's cycle rate is the mean of its builds'; a deviation is
    /// against the median of the arm's cycle rates.
    #[test]
    fn cycle_rates_and_deviations_match_hand_arithmetic() {
        let participants = participants(&[("A", 1), ("B", 1)]);
        let design = design(2);
        // Position 0 takes 1 ms, position 1 takes 3 ms; arm B is twice as
        // fast; cycle 1 of arm A is 10% slower.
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
        let report = summarize_nps(&design, &participants, &samples, 10).unwrap();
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

    /// Two builds an arm: the per-build medians 100/120 against 130/150 give
    /// a difference of 30 with SDs of 14.142 each; pooled and Welch agree on
    /// the standard error, 14.142, with 2 degrees of freedom.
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

        // Unequal spread and size: Welch's degrees of freedom from
        // Welch–Satterthwaite, below the pooled 3.
        let uneven = super::estimate(&[100.0, 101.0], &[120.0, 140.0, 160.0], false);
        let (a, b) = (0.5 / 2.0, 400.0 / 3.0);
        let df = (a + b) * (a + b) / (a * a / 1.0 + b * b / 2.0);
        close(uneven.welch.as_ref().unwrap().degrees_of_freedom, df);
        assert!(df < 3.0);
        close(uneven.pooled.as_ref().unwrap().degrees_of_freedom, 3.0);

        // The same bytes in order: build i against build i.
        let paired = super::estimate(&[100.0, 120.0, 110.0], &[101.0, 122.0, 110.0], true);
        let paired = paired.paired.unwrap();
        close(paired.degrees_of_freedom, 2.0);
        let differences: [f64; 3] = [1.0, 2.0, 0.0];
        let sd = variance(&differences).sqrt();
        close(paired.high_nps, 1.0 + paired.t * sd / 3.0_f64.sqrt());
    }

    /// A build that changes its best move or its count on one position shows
    /// in its arm's counts and between the arms; a thread option above one
    /// marks them as no tree check.
    #[test]
    fn divergence_counts_show_a_varying_search() {
        let mut participants = participants(&[("A", 2), ("B", 1)]);
        let design = design(3);
        let mut samples = samples(&participants, &design, 3, |_| 1_000_000);
        for sample in &mut samples {
            if sample.schedule.position_index == 2 && sample.schedule.build == "A2" {
                sample.measurement.best_move = "d2d4".into();
            }
            // Every A build on position 0: no divergence within arm A, one
            // position between the arms.
            if sample.schedule.position_index == 0 && sample.schedule.arm == "A" {
                sample.measurement.best_move = "g1f3".into();
            }
            if sample.schedule.position_index == 1 && sample.schedule.arm == "B" {
                sample.measurement.reported_nodes = Some(1_000 + u64::from(sample.schedule.cycle));
            }
        }
        let report = summarize_nps(&design, &participants, &samples, 10).unwrap();
        let arm = |name: &str| {
            report
                .divergence
                .arms
                .iter()
                .find(|arm| arm.arm == name)
                .unwrap()
                .clone()
        };
        // A1 searched position 2 first in at least one ordering, or A2 did;
        // either way A1's and A2's three searches differ by build.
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
        let report = summarize_nps(&design, &participants, &samples, 10).unwrap();
        assert!(!report.divergence.tree_check);
    }

    /// Short and missing reports are counted by build, arm and cycle, with
    /// reported over requested over the searches that reported.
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
        let report = summarize_nps(&design, &participants, &samples, 10).unwrap();
        let b = &report.arms[1].node_reports;
        assert_eq!((b.reached, b.short, b.missing), (0, 2, 2));
        close(b.reported_over_requested.unwrap(), 0.75);
        assert_eq!(report.arms[0].node_reports.reached, 4);
        assert_eq!(report.cycle_table[0].builds[1].node_reports.short, 1);
        assert_eq!(report.node_reports.unconfirmed(), 4);
    }

    /// A self pair: the same bytes and settings in both arms gives the
    /// paired interval and the self-pair figure.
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
        let report = summarize_nps(&design, &participants, &samples, 10).unwrap();
        let contrast = &report.contrasts[0];
        assert!(contrast.self_pair_median_difference_percent.is_some());
        assert!(contrast.estimate.paired.is_some());
        assert_eq!(contrast.ratio_pairs, 2 * 2 * 2);

        participants[2]
            .participant
            .launch
            .options
            .insert("LazyMargin".into(), UciOptionValue::String("2000".into()));
        let report = summarize_nps(&design, &participants, &samples, 10).unwrap();
        assert!(
            report.contrasts[0]
                .self_pair_median_difference_percent
                .is_none()
        );
        assert!(report.contrasts[0].estimate.paired.is_some());
    }

    /// The pooled medians are not biased by pairing ratios of a left-skewed
    /// sample.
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
        let report = summarize_nps(&design, &participants, &samples, 10).unwrap();
        assert_eq!(report.arms[0].median_nps, 10.0);
        assert_eq!(report.arms[1].median_nps, 10.0);
    }
}
