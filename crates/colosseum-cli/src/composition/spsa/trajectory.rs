//! Progress blocks of a running tune: how its centres move and what each
//! iteration did.

use crate::composition::shared::{fault_allowance_text, fault_counts_text};
use crate::composition::spsa::DurableSpsaOutput;
use crate::progress::{ProgressBlock, ProgressSchedule, ProgressUnit};
use crate::{match_runner, progress, spsa_driver};
use colosseum_application::SpsaRunSettings;
use colosseum_core::{SpsaDerivedKnob, SpsaIteration, round_half_away_from_zero};

/// How far each centre moved, as a fraction of its knob's range, so knobs of
/// different widths compare.
pub(crate) struct SpsaCentreTracker {
    /// In schedule order.
    knobs: Vec<SpsaKnobRange>,
    initial: Vec<f64>,
    /// The centres at the previous published block.
    previous: Vec<f64>,
}

pub(super) struct SpsaKnobRange {
    name: String,
    min: i64,
    max: i64,
    width: f64,
}

impl SpsaCentreTracker {
    pub(crate) fn new(knobs: &[SpsaDerivedKnob], initial_centers: &[f64]) -> Self {
        Self {
            knobs: knobs
                .iter()
                .map(|knob| SpsaKnobRange {
                    name: knob.name.clone(),
                    min: knob.min,
                    max: knob.max,
                    width: (knob.max - knob.min) as f64,
                })
                .collect(),
            initial: initial_centers.to_vec(),
            previous: initial_centers.to_vec(),
        }
    }

    /// The three largest moves since the tune began, largest first.
    pub(crate) fn moves_since_start(&self, centers: &[f64]) -> Option<String> {
        self.largest(&self.initial, centers)
    }

    /// The three largest moves since the previous published block.
    pub(crate) fn moves_since_last_block(&self, centers: &[f64]) -> Option<String> {
        self.largest(&self.previous, centers)
    }

    fn largest(&self, baseline: &[f64], centers: &[f64]) -> Option<String> {
        if centers.len() != self.knobs.len() || baseline.len() != self.knobs.len() {
            return None;
        }
        let mut moves = self
            .knobs
            .iter()
            .zip(centers)
            .zip(baseline)
            .filter(|((knob, _), _)| knob.width > 0.0)
            .map(|((knob, center), baseline)| (knob.name.clone(), (center - baseline) / knob.width))
            .collect::<Vec<_>>();
        moves.sort_by(|left, right| {
            right
                .1
                .abs()
                .partial_cmp(&left.1.abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        moves.truncate(3);
        (!moves.is_empty()).then(|| {
            moves
                .iter()
                .map(|(name, moved)| format!("{name} {moved:+.4}"))
                .collect::<Vec<_>>()
                .join(", ")
        })
    }

    /// Knobs whose centre rounds onto a range end, where the gradient becomes
    /// one-sided.
    pub(crate) fn at_a_rail(&self, centers: &[f64]) -> String {
        if centers.len() != self.knobs.len() {
            return "unknown".to_owned();
        }
        let railed = self
            .knobs
            .iter()
            .zip(centers)
            .filter_map(|(knob, center)| {
                let rounded = round_half_away_from_zero(*center).ok()?;
                if rounded <= knob.min {
                    Some(format!("{} at {}", knob.name, knob.min))
                } else if rounded >= knob.max {
                    Some(format!("{} at {}", knob.name, knob.max))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        if railed.is_empty() {
            "none".to_owned()
        } else {
            railed.join(", ")
        }
    }

    /// Takes a published block's centres as the new baseline.
    pub(crate) fn remember(&mut self, centers: &[f64]) {
        if centers.len() == self.knobs.len() {
            self.previous = centers.to_vec();
        }
    }
}

/// One iteration's mini-match score, gain and perturbation scale, and largest
/// moves. Progress blocks record it without printing it; `spsa status` prints
/// it.
pub(crate) fn spsa_iteration_detail(
    iteration: &spsa_driver::SpsaCommittedIteration,
    moves: Option<String>,
    moves_span: &str,
) -> Vec<(String, String)> {
    let score = iteration.score;
    vec![
        (
            "last mini-match".to_owned(),
            format!(
                "iteration {}: {:+} (plus {} / draws {} / minus {})",
                iteration.iteration,
                score.difference,
                score.plus_wins,
                score.draws,
                score.plus_losses
            ),
        ),
        (
            "schedule".to_owned(),
            coefficient_summary(&iteration.prepared),
        ),
        (
            "moved most".to_owned(),
            match moves {
                Some(moves) => format!("{moves} (range units {moves_span})"),
                None => "none recorded yet".to_owned(),
            },
        ),
    ]
}

/// The tune's progress block: games, faults, centres at a range end and time
/// left. A stop requested before the horizon gets its own estimate, at the same
/// rate.
pub(crate) fn spsa_progress_block(
    observer: &DurableSpsaOutput,
    schedule: &ProgressSchedule,
    settings: SpsaRunSettings,
    stop_after_iteration: Option<u32>,
    centres: &SpsaCentreTracker,
    fault_policy: match_runner::FaultPolicy,
) -> ProgressBlock {
    let (done, last, faults) = observer.snapshot();
    let total = u64::from(settings.iterations);
    let mut block = ProgressBlock::new(
        "spsa",
        ProgressUnit::Iterations,
        done,
        Some(total),
        schedule.run_elapsed(),
    );
    let games_per_iteration = u64::from(settings.games_per_iteration);
    let since_start = schedule.units_since_start(done);
    let elapsed = schedule.session_elapsed().as_secs_f64();
    block.field(
        "games",
        (observer.iterations_played() * games_per_iteration).to_string(),
    );
    if since_start > 0 && elapsed > 0.0 {
        block.field(
            "rate",
            format!(
                "{}/iteration, {:.0} games/hour",
                progress::format_duration(elapsed / since_start as f64),
                (since_start * games_per_iteration) as f64 * 3600.0 / elapsed
            ),
        );
    }
    block.field(
        "faults",
        format!(
            "{}; {}",
            fault_counts_text(faults),
            fault_allowance_text(
                fault_policy,
                faults,
                observer.iterations_played() * u64::from(settings.games_per_iteration)
            )
        ),
    );
    if let Some(iteration) = &last {
        // At a range end the gradient is one-sided, which is worth a line;
        // "none" is not.
        let railed = centres.at_a_rail(&iteration.centers_after);
        if railed != "none" {
            block.field("at a rail", railed);
        }
        for (label, value) in spsa_iteration_detail(
            iteration,
            centres.moves_since_last_block(&iteration.centers_after),
            "since the previous block",
        ) {
            block.detail(label, value);
        }
        block.detail(
            "moved most since start",
            centres
                .moves_since_start(&iteration.centers_after)
                .unwrap_or_else(|| "nothing yet".to_owned()),
        );
    }
    let time_for = |remaining: u64| match progress::time_for_units(
        since_start,
        schedule.session_elapsed(),
        remaining,
    ) {
        Some(left) => progress::format_duration(left.as_secs_f64()),
        None => "unknown".to_owned(),
    };
    // A stop at or past the horizon is the end, which the next line gives.
    if let Some(stop) = stop_after_iteration
        .map(u64::from)
        .filter(|stop| *stop < total)
    {
        block.field(
            "time to stop",
            format!(
                "{}, at iteration {stop}",
                time_for(stop.saturating_sub(done))
            ),
        );
    }
    // Last, so it is in the same place on every block.
    block.field("time remaining", time_for(total.saturating_sub(done)));
    block
}

/// The gain `a` and perturbation scale `c`: one value when every knob agrees, a
/// range otherwise.
pub(super) fn coefficient_summary(prepared: &SpsaIteration) -> String {
    let summarize = |values: Vec<f64>| -> String {
        let low = values.iter().copied().fold(f64::INFINITY, f64::min);
        let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if !low.is_finite() || !high.is_finite() {
            "unavailable".to_owned()
        } else if (high - low).abs() < 1e-12 {
            format!("{low:.4}")
        } else {
            format!("{low:.4}..{high:.4}")
        }
    };
    format!(
        "gain a {}, perturbation scale c {}",
        summarize(prepared.coefficients.iter().map(|value| value.a).collect()),
        summarize(prepared.coefficients.iter().map(|value| value.c).collect())
    )
}
