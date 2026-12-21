//! SPSA arms clamped at a range end, and knobs whose first arms leave the
//! range.

use crate::spsa_driver;
use colosseum_application::{SpsaTune, SpsaTuneWarning};
use colosseum_core::{SpsaDerivedKnob, SpsaScheduleArtifact};
use serde::Serialize;

/// How many iterations clamped one knob's arms at each range end.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct SpsaClampCount {
    pub(crate) at_min: u32,
    pub(crate) at_max: u32,
}

#[cfg(test)]
pub(crate) fn spsa_clamp_counts(
    schedule: &SpsaScheduleArtifact,
    initial: &[f64],
    completed: &[spsa_driver::SpsaIterationSummary],
) -> Result<Vec<Vec<SpsaClampCount>>, colosseum_core::SpsaError> {
    spsa_clamp_counts_at(schedule, 0, initial, completed)
}

/// Running clamp counts: entry `n` covers the first `n` completed iterations,
/// so entry 0 is all zeros. Each iteration's arms are rebuilt from the schedule
/// and the centre they stood on, the one after `max(0, k - overlap)` updates.
pub(crate) fn spsa_clamp_counts_at(
    schedule: &SpsaScheduleArtifact,
    overlap: u32,
    initial: &[f64],
    completed: &[spsa_driver::SpsaIterationSummary],
) -> Result<Vec<Vec<SpsaClampCount>>, colosseum_core::SpsaError> {
    let knobs = schedule
        .knobs
        .iter()
        .map(SpsaDerivedKnob::knob)
        .collect::<Result<Vec<_>, _>>()?;
    let mut running = vec![vec![SpsaClampCount::default(); knobs.len()]];
    // `centers[j]` is the centre after `j` updates.
    let mut centers = vec![initial];
    for (k, summary) in completed.iter().enumerate() {
        let under_arms = centers[k.saturating_sub(overlap as usize)];
        let clamps = colosseum_core::iteration_arm_clamps(
            schedule.schedule,
            summary.iteration,
            under_arms,
            &knobs,
        )?;
        let mut next = running.last().expect("the counts start from zeros").clone();
        for (count, clamp) in next.iter_mut().zip(clamps) {
            count.at_min += u32::from(clamp.at_min);
            count.at_max += u32::from(clamp.at_max);
        }
        running.push(next);
        centers.push(&summary.centers_after);
    }
    Ok(running)
}

pub(crate) fn spsa_clamp_warnings(
    schedule: &SpsaScheduleArtifact,
    counts: &[SpsaClampCount],
    completed_iterations: u32,
) -> Vec<SpsaTuneWarning> {
    schedule
        .knobs
        .iter()
        .zip(counts)
        .filter(|(_, count)| count.at_min > 0 || count.at_max > 0)
        .map(|(knob, count)| SpsaTuneWarning::ArmsClampedAtRangeEnd {
            name: knob.name.clone(),
            min: knob.min,
            max: knob.max,
            completed_iterations,
            clamped_at_min: count.at_min,
            clamped_at_max: count.at_max,
        })
        .collect()
}

/// A knob whose first arms, `seed ± c_0`, leave its range, so one of them is
/// sent as a range end.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct SpsaRailWarning {
    pub(crate) name: String,
    pub(crate) seed: i64,
    pub(crate) c0: f64,
    pub(crate) min: i64,
    pub(crate) max: i64,
    /// `seed - c_0` would be sent as `min`.
    pub(crate) clamped_at_min: bool,
    /// `seed + c_0` would be sent as `max`.
    pub(crate) clamped_at_max: bool,
}

pub(crate) fn spsa_rail_warnings(
    schedule: &SpsaScheduleArtifact,
    tune: &SpsaTune,
) -> Result<Vec<SpsaRailWarning>, colosseum_core::SpsaError> {
    let mut warnings = Vec::new();
    for (derived, parameter) in schedule.knobs.iter().zip(&tune.parameters) {
        let knob = derived.knob()?;
        let c = schedule.schedule.coefficients(0, knob)?.c;
        let clamp = colosseum_core::arm_clamp(parameter.initial as f64, c, knob);
        if clamp.at_min || clamp.at_max {
            warnings.push(SpsaRailWarning {
                name: derived.name.clone(),
                seed: parameter.initial,
                c0: c,
                min: derived.min,
                max: derived.max,
                clamped_at_min: clamp.at_min,
                clamped_at_max: clamp.at_max,
            });
        }
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    use colosseum_core::SpsaEndSpec;

    use crate::match_runner::MatchFaultCounts;

    /// The centres start mid-range and are beside the maximum from the first
    /// update on. Arms stand on a centre `L` updates old, so they clamp from
    /// iteration `L + 1`, not from iteration 1.
    #[test]
    fn clamp_counts_rebuild_the_arms_on_the_centre_they_stood_on() {
        let schedule = SpsaScheduleArtifact::derive(
            10,
            0.01,
            7,
            &[SpsaEndSpec {
                name: "Tempo".into(),
                min: 0,
                max: 100,
                c_end: 4.0,
            }],
        )
        .unwrap();
        let completed = (0..10)
            .map(|iteration| spsa_driver::SpsaIterationSummary {
                iteration,
                centers_after: vec![98.0],
                score: colosseum_application::SpsaMiniMatchScore {
                    plus_wins: 1,
                    plus_losses: 0,
                    draws: 1,
                    difference: 1,
                },
                faults: MatchFaultCounts::default(),
                games: spsa_driver::SpsaJournalGames {
                    first: iteration * 2 + 1,
                    last: iteration * 2 + 2,
                },
            })
            .collect::<Vec<_>>();
        let at_max = |overlap| {
            let counts = spsa_clamp_counts_at(&schedule, overlap, &[50.0], &completed).unwrap();
            assert!(counts.iter().flatten().all(|count| count.at_min == 0));
            counts.last().unwrap()[0].at_max
        };
        assert_eq!(at_max(0), 9);
        assert_eq!(at_max(1), 8);
        assert_eq!(at_max(2), 7);
        assert_eq!(at_max(20), 0);
        assert_eq!(
            spsa_clamp_counts(&schedule, &[50.0], &completed).unwrap(),
            spsa_clamp_counts_at(&schedule, 0, &[50.0], &completed).unwrap()
        );
    }
}
