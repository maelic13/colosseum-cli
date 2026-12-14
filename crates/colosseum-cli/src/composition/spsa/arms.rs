//! Arms clamped at a range end, and knobs whose first arms leave the range.

use crate::spsa_driver;
use colosseum_application::{SpsaTune, SpsaTuneWarning};
use colosseum_core::{SpsaDerivedKnob, SpsaScheduleArtifact};
use serde::Serialize;

/// How many completed iterations clamped one knob's arms at each range end.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct SpsaClampCount {
    pub(crate) at_min: u32,
    pub(crate) at_max: u32,
}

/// The running clamp counts of a tune: entry `n` holds every knob's counts
/// over its first `n` completed iterations, so entry 0 is all zeros. Each
/// iteration's arms are rebuilt from the centres it started from and the
/// schedule's gain, exactly as the driver built them.
pub(crate) fn spsa_clamp_counts(
    schedule: &SpsaScheduleArtifact,
    initial: &[f64],
    completed: &[spsa_driver::SpsaIterationSummary],
) -> Result<Vec<Vec<SpsaClampCount>>, colosseum_core::SpsaError> {
    let knobs = schedule
        .knobs
        .iter()
        .map(SpsaDerivedKnob::knob)
        .collect::<Result<Vec<_>, _>>()?;
    let mut running = vec![vec![SpsaClampCount::default(); knobs.len()]];
    let mut centers = initial;
    for summary in completed {
        let clamps = colosseum_core::iteration_arm_clamps(
            schedule.schedule,
            summary.iteration,
            centers,
            &knobs,
        )?;
        let mut next = running.last().expect("the counts start from zeros").clone();
        for (count, clamp) in next.iter_mut().zip(clamps) {
            count.at_min += u32::from(clamp.at_min);
            count.at_max += u32::from(clamp.at_max);
        }
        running.push(next);
        centers = &summary.centers_after;
    }
    Ok(running)
}

/// One audit warning per knob whose arms were clamped at all.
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

/// A knob whose first arms, `seed ± c_0`, already leave its range: from the
/// first iteration on, one arm is sent as a range end.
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

/// Every knob whose iteration-1 arms leave its range, by the test the tune's
/// clamp counts use.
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
