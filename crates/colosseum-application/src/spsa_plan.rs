//! Runtime-neutral SPSA schedule and workload planning.

use std::collections::BTreeSet;

use colosseum_core::{SPSA_SCHEDULE_SCHEMA_VERSION, SpsaEndSpec, SpsaScheduleArtifact};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{SpsaRunSettings, SpsaRunSettingsError, SpsaTune, SpsaTuneAuditError};

/// Version 2 names the random-stream version in `rng_version`. Version 1
/// called the same value `stats_version`, which claimed the statistics
/// definition had changed whenever only the draws had.
pub const SPSA_PLAN_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq)]
pub enum SpsaTimingInput {
    Range {
        lower_seconds_per_game: f64,
        upper_seconds_per_game: f64,
    },
    PilotGames(Vec<f64>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "kebab-case")]
pub enum SpsaTimingBasis {
    UserRange {
        lower_seconds_per_game: f64,
        upper_seconds_per_game: f64,
    },
    PilotGames {
        samples: u32,
        lower_seconds_per_game: f64,
        median_seconds_per_game: f64,
        upper_seconds_per_game: f64,
    },
}

impl SpsaTimingBasis {
    fn from_input(input: SpsaTimingInput) -> Result<Self, SpsaPlanError> {
        match input {
            SpsaTimingInput::Range {
                lower_seconds_per_game,
                upper_seconds_per_game,
            } => {
                validate_seconds(lower_seconds_per_game)?;
                validate_seconds(upper_seconds_per_game)?;
                if lower_seconds_per_game > upper_seconds_per_game {
                    return Err(SpsaPlanError::DescendingTimingRange {
                        lower: lower_seconds_per_game,
                        upper: upper_seconds_per_game,
                    });
                }
                Ok(Self::UserRange {
                    lower_seconds_per_game,
                    upper_seconds_per_game,
                })
            }
            SpsaTimingInput::PilotGames(mut samples) => {
                if samples.is_empty() {
                    return Err(SpsaPlanError::EmptyPilot);
                }
                for value in &samples {
                    validate_seconds(*value)?;
                }
                samples.sort_by(f64::total_cmp);
                let lower_seconds_per_game = samples[0];
                let upper_seconds_per_game = samples[samples.len() - 1];
                let median_seconds_per_game = if samples.len().is_multiple_of(2) {
                    let high = samples.len() / 2;
                    (samples[high - 1] + samples[high]) / 2.0
                } else {
                    samples[samples.len() / 2]
                };
                Ok(Self::PilotGames {
                    samples: u32::try_from(samples.len())
                        .map_err(|_| SpsaPlanError::CountOverflow)?,
                    lower_seconds_per_game,
                    median_seconds_per_game,
                    upper_seconds_per_game,
                })
            }
        }
    }

    fn bounds(&self) -> (f64, f64) {
        match self {
            Self::UserRange {
                lower_seconds_per_game,
                upper_seconds_per_game,
            }
            | Self::PilotGames {
                lower_seconds_per_game,
                upper_seconds_per_game,
                ..
            } => (*lower_seconds_per_game, *upper_seconds_per_game),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaWallTimeEstimate {
    pub concurrency: u32,
    pub waves_per_iteration: u32,
    pub total_game_waves: u64,
    pub lower_seconds: f64,
    pub upper_seconds: f64,
    pub basis: SpsaTimingBasis,
    pub assumption: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpsaPlanPoint {
    /// Zero-based schedule iteration.
    pub iteration: u32,
    pub c: f64,
    pub a: f64,
    pub r: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaKnobPlan {
    pub name: String,
    pub initial: i64,
    pub min: i64,
    pub max: i64,
    pub c_end: f64,
    pub c0: f64,
    pub a0: f64,
    /// First zero-based iteration whose perturbation is below half a UCI unit.
    pub first_rounding_resolution_hazard: Option<u32>,
    pub trajectory: Vec<SpsaPlanPoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaHorizonComparison {
    pub iterations: u32,
    pub games: u64,
    pub pairs: u64,
    pub checkpoint_publications: u32,
    pub wall_time: Option<SpsaWallTimeEstimate>,
    /// With an overlap, in place of `wall_time`: the estimate at full slots,
    /// when the overlap fills them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap_wall_time: Option<SpsaOverlapWallTime>,
    pub knobs: Vec<SpsaHorizonKnob>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaHorizonKnob {
    pub name: String,
    pub first: SpsaPlanPoint,
    pub final_point: SpsaPlanPoint,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaPlanReport {
    pub schema_version: u32,
    pub schedule_schema_version: u32,
    /// The random-stream version the planned schedule would be drawn from.
    pub rng_version: u32,
    pub settings: SpsaRunSettings,
    pub r_end: f64,
    pub total_games: u64,
    pub total_pairs: u64,
    /// One publication follows each complete mini-match.
    pub checkpoint_publications: u32,
    /// The durable store retains current and previous checkpoint generations.
    pub checkpoint_generations_retained: u32,
    pub schedule_artifacts: u32,
    /// The synchronous tune's estimate, by waves; absent with an overlap,
    /// which `overlap_shape` estimates instead.
    pub wall_time: Option<SpsaWallTimeEstimate>,
    /// How one iteration's games fill the slots in a synchronous tune;
    /// absent with an overlap, which `overlap_shape` describes instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_shape: Option<SpsaWaveShape>,
    /// What an overlapped tune keeps in flight on the slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap_shape: Option<SpsaOverlapShape>,
    pub knobs: Vec<SpsaKnobPlan>,
    pub horizon_comparisons: Vec<SpsaHorizonComparison>,
    pub interpretation: String,
}

/// How one mini-match's games fill the game slots.
///
/// Every game of an iteration takes a free slot as it starts, and the update
/// waits for the last game. With games of about equal length an iteration
/// runs as waves of `slots` games, and a last wave that is not full leaves
/// slots idle while the whole machine waits for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaWaveShape {
    pub slots: u32,
    pub games_per_iteration: u32,
    /// Games running at once in a full wave.
    pub games_per_wave: u32,
    pub waves_per_iteration: u32,
    pub games_in_last_wave: u32,
    pub slots_idle_in_last_wave: u32,
    /// Games over slot-waves, for games of equal length: the share of the
    /// machine an iteration keeps busy.
    pub expected_occupancy: f64,
    /// Even multiples of the slot count between half and twice the requested
    /// games per iteration, offered when the request is not one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub suggested_games_per_iteration: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// What a tune run at an overlap `L` can keep in flight, for `slots` slots.
///
/// Slots are refilled across iteration boundaries while the iterations ahead
/// of the oldest one in flight hold games to give them: `L` iterations,
/// `L × G` games. On recorded game lengths, `L × G` of at least twice the
/// slots kept every slot busy at every shape tried; that overlap is the
/// default ([`crate::spsa_default_overlap`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaOverlapShape {
    pub overlap: u32,
    pub slots: u32,
    pub games_per_iteration: u32,
    /// `L + 1`: iterations whose games may be playing at once.
    pub iterations_in_flight: u64,
    /// `(L + 1) × G`: the games those iterations hold.
    pub games_in_flight: u64,
    /// `L × G`: the games of the iterations ahead of the oldest in flight,
    /// which are what a slot freed by the oldest one's tail can take.
    pub games_ahead: u64,
    /// The smallest overlap, at least 1, whose games ahead are at least
    /// twice the slots: the overlap a tune runs at when none is asked for.
    pub smallest_overlap_for_twice_the_slots: u32,
    /// Whether `games_ahead` is at least twice the slots.
    pub reaches_twice_the_slots: bool,
    /// The wall time at full slots, from a supplied game duration, when the
    /// overlap reaches twice the slots: games times seconds over slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_time: Option<SpsaOverlapWallTime>,
}

/// The wall time of an overlapped tune that fills its slots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaOverlapWallTime {
    pub slots: u32,
    pub lower_seconds: f64,
    pub upper_seconds: f64,
    pub basis: SpsaTimingBasis,
    pub assumption: String,
}

/// The overlap shape of `games_per_iteration` games at `overlap` on `slots`
/// slots, without a wall time.
#[must_use]
pub fn spsa_overlap_shape(games_per_iteration: u32, overlap: u32, slots: u32) -> SpsaOverlapShape {
    let slots = slots.max(1);
    let iterations_in_flight = u64::from(overlap) + 1;
    let games_in_flight = iterations_in_flight * u64::from(games_per_iteration);
    let games_ahead = u64::from(overlap) * u64::from(games_per_iteration);
    SpsaOverlapShape {
        overlap,
        slots,
        games_per_iteration,
        iterations_in_flight,
        games_in_flight,
        games_ahead,
        smallest_overlap_for_twice_the_slots: crate::spsa_default_overlap(
            games_per_iteration,
            slots,
        ),
        reaches_twice_the_slots: games_ahead >= 2 * u64::from(slots),
        wall_time: None,
    }
}

/// The wave shape of `games_per_iteration` games on `slots` slots.
#[must_use]
pub fn spsa_wave_shape(games_per_iteration: u32, slots: u32) -> SpsaWaveShape {
    let slots = slots.max(1);
    let games_per_wave = games_per_iteration.min(slots);
    let waves_per_iteration = games_per_iteration.div_ceil(slots);
    let games_in_last_wave = games_per_iteration - (waves_per_iteration.saturating_sub(1)) * slots;
    let slots_idle_in_last_wave = slots - games_in_last_wave.min(slots);
    let expected_occupancy = if waves_per_iteration == 0 {
        0.0
    } else {
        f64::from(games_per_iteration) / (f64::from(waves_per_iteration) * f64::from(slots))
    };
    let fills_waves = games_per_iteration.is_multiple_of(slots);
    let suggested_games_per_iteration = if fills_waves {
        Vec::new()
    } else {
        even_multiples_near(games_per_iteration, slots)
    };
    let warning = (!fills_waves).then(|| {
        let suggestions = suggested_games_per_iteration
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{games_per_iteration} games per iteration is not a multiple of {slots} slots: the last wave of each iteration runs {games_in_last_wave} games while {slots_idle_in_last_wave} slots idle, for {:.0}% expected occupancy; {suggestions} games per iteration fill every wave",
            expected_occupancy * 100.0
        )
    });
    SpsaWaveShape {
        slots,
        games_per_iteration,
        games_per_wave,
        waves_per_iteration,
        games_in_last_wave,
        slots_idle_in_last_wave,
        expected_occupancy,
        suggested_games_per_iteration,
        warning,
    }
}

/// Even multiples of `slots` from half to twice `games`, or the smallest even
/// multiple at or above `games` when that range holds none. Games per
/// iteration must be even: a mini-match is made of colour-reversed pairs.
fn even_multiples_near(games: u32, slots: u32) -> Vec<u32> {
    let step = if slots.is_multiple_of(2) {
        slots
    } else {
        slots.saturating_mul(2)
    };
    let low = games.div_ceil(2).max(1);
    let high = games.saturating_mul(2);
    let mut multiples = Vec::new();
    let mut candidate = low.div_ceil(step).max(1).saturating_mul(step);
    while candidate <= high && candidate > 0 {
        multiples.push(candidate);
        let Some(next) = candidate.checked_add(step) else {
            break;
        };
        candidate = next;
    }
    if multiples.is_empty() {
        multiples.push(games.div_ceil(step).max(1).saturating_mul(step));
    }
    multiples
}

pub fn plan_spsa(
    tune: &SpsaTune,
    settings: SpsaRunSettings,
    r_end: f64,
    concurrency: u32,
    timing: Option<SpsaTimingInput>,
    comparison_horizons: &[u32],
) -> Result<SpsaPlanReport, SpsaPlanError> {
    settings.validate()?;
    tune.audit_configuration()?;
    if concurrency == 0 {
        return Err(SpsaPlanError::ZeroConcurrency);
    }
    let timing = timing.map(SpsaTimingBasis::from_input).transpose()?;
    let primary = build_schedule(tune, settings, r_end, concurrency, timing.clone())?;
    let mut seen = BTreeSet::new();
    let mut horizon_comparisons = Vec::new();
    for &iterations in comparison_horizons {
        if iterations == 0 {
            return Err(SpsaPlanError::ZeroComparisonHorizon);
        }
        if iterations == settings.iterations || !seen.insert(iterations) {
            continue;
        }
        let comparison_settings = SpsaRunSettings::new(iterations, settings.games_per_iteration)?
            .with_overlap(settings.overlap);
        let comparison = build_schedule(
            tune,
            comparison_settings,
            r_end,
            concurrency,
            timing.clone(),
        )?;
        horizon_comparisons.push(SpsaHorizonComparison {
            iterations,
            games: comparison.total_games,
            pairs: comparison.total_pairs,
            checkpoint_publications: iterations,
            wall_time: comparison.wall_time,
            overlap_wall_time: comparison.overlap_wall_time,
            knobs: comparison
                .knobs
                .into_iter()
                .map(|knob| SpsaHorizonKnob {
                    name: knob.name,
                    first: knob.trajectory[0],
                    final_point: knob.trajectory[knob.trajectory.len() - 1],
                })
                .collect(),
        });
    }
    horizon_comparisons.sort_by_key(|comparison| comparison.iterations);

    Ok(SpsaPlanReport {
        schema_version: SPSA_PLAN_SCHEMA_VERSION,
        schedule_schema_version: SPSA_SCHEDULE_SCHEMA_VERSION,
        rng_version: primary.rng_version,
        settings,
        r_end,
        total_games: primary.total_games,
        total_pairs: primary.total_pairs,
        checkpoint_publications: settings.iterations,
        checkpoint_generations_retained: 2,
        schedule_artifacts: 1,
        wall_time: primary.wall_time,
        wave_shape: (settings.overlap == 0)
            .then(|| spsa_wave_shape(settings.games_per_iteration, concurrency)),
        overlap_shape: (settings.overlap > 0).then(|| SpsaOverlapShape {
            wall_time: primary.overlap_wall_time,
            ..spsa_overlap_shape(settings.games_per_iteration, settings.overlap, concurrency)
        }),
        knobs: primary.knobs,
        horizon_comparisons,
        interpretation: "factual schedule and workload arithmetic; timing assumes supplied end-to-end game durations and is not a chess-convergence forecast".into(),
    })
}

struct BuiltSchedule {
    rng_version: u32,
    total_games: u64,
    total_pairs: u64,
    wall_time: Option<SpsaWallTimeEstimate>,
    overlap_wall_time: Option<SpsaOverlapWallTime>,
    knobs: Vec<SpsaKnobPlan>,
}

fn build_schedule(
    tune: &SpsaTune,
    settings: SpsaRunSettings,
    r_end: f64,
    concurrency: u32,
    timing: Option<SpsaTimingBasis>,
) -> Result<BuiltSchedule, SpsaPlanError> {
    let end_specs = tune
        .parameters
        .iter()
        .map(|parameter| SpsaEndSpec {
            name: parameter.name.clone(),
            min: parameter.min,
            max: parameter.max,
            c_end: parameter.c_end,
        })
        .collect::<Vec<_>>();
    // Gain trajectories do not depend on perturbation draws. A fixed planning
    // seed keeps the derived artifact deterministic without pretending to pick
    // the execution seed.
    let artifact = SpsaScheduleArtifact::derive(settings.iterations, r_end, 0, &end_specs)?;
    artifact.validate()?;
    let total_games = u64::from(settings.iterations)
        .checked_mul(u64::from(settings.games_per_iteration))
        .ok_or(SpsaPlanError::CountOverflow)?;
    let total_pairs = u64::from(settings.iterations)
        .checked_mul(u64::from(settings.pairs_per_iteration()))
        .ok_or(SpsaPlanError::CountOverflow)?;
    // The wave model describes the synchronous tune. An overlapped one is
    // estimated at full slots, and only when its overlap fills them.
    let (wall_time, overlap_wall_time) = if settings.overlap == 0 {
        let wall_time = timing
            .map(|basis| estimate_wall_time(settings, concurrency, basis))
            .transpose()?;
        (wall_time, None)
    } else {
        let fills = spsa_overlap_shape(settings.games_per_iteration, settings.overlap, concurrency)
            .reaches_twice_the_slots;
        let overlap_wall_time = timing
            .filter(|_| fills)
            .map(|basis| estimate_filled_wall_time(total_games, concurrency, basis))
            .transpose()?;
        (None, overlap_wall_time)
    };
    let knobs = artifact
        .knobs
        .iter()
        .zip(&tune.parameters)
        .map(|(derived, parameter)| {
            let knob = derived.knob()?;
            let trajectory = (0..settings.iterations)
                .map(|iteration| {
                    let coefficients = artifact.schedule.coefficients(iteration, knob)?;
                    Ok(SpsaPlanPoint {
                        iteration,
                        c: coefficients.c,
                        a: coefficients.a,
                        r: coefficients.r,
                    })
                })
                .collect::<Result<Vec<_>, colosseum_core::SpsaError>>()?;
            let first_rounding_resolution_hazard = trajectory
                .iter()
                .find(|point| point.c < 0.5)
                .map(|point| point.iteration);
            Ok(SpsaKnobPlan {
                name: parameter.name.clone(),
                initial: parameter.initial,
                min: parameter.min,
                max: parameter.max,
                c_end: parameter.c_end,
                c0: derived.c0,
                a0: derived.a0,
                first_rounding_resolution_hazard,
                trajectory,
            })
        })
        .collect::<Result<Vec<_>, SpsaPlanError>>()?;
    Ok(BuiltSchedule {
        rng_version: artifact.rng_version,
        total_games,
        total_pairs,
        wall_time,
        overlap_wall_time,
        knobs,
    })
}

fn estimate_filled_wall_time(
    total_games: u64,
    slots: u32,
    basis: SpsaTimingBasis,
) -> Result<SpsaOverlapWallTime, SpsaPlanError> {
    let (lower, upper) = basis.bounds();
    let lower_seconds = total_games as f64 * lower / f64::from(slots);
    let upper_seconds = total_games as f64 * upper / f64::from(slots);
    if !lower_seconds.is_finite() || !upper_seconds.is_finite() {
        return Err(SpsaPlanError::TimingOverflow);
    }
    Ok(SpsaOverlapWallTime {
        slots,
        lower_seconds,
        upper_seconds,
        basis,
        assumption: "the overlap keeps every slot busy: games times seconds per game over slots; supplied durations include the complete game workload".into(),
    })
}

fn estimate_wall_time(
    settings: SpsaRunSettings,
    concurrency: u32,
    basis: SpsaTimingBasis,
) -> Result<SpsaWallTimeEstimate, SpsaPlanError> {
    let waves_per_iteration = settings.games_per_iteration.div_ceil(concurrency);
    let total_game_waves = u64::from(settings.iterations)
        .checked_mul(u64::from(waves_per_iteration))
        .ok_or(SpsaPlanError::CountOverflow)?;
    let (lower, upper) = basis.bounds();
    let lower_seconds = total_game_waves as f64 * lower;
    let upper_seconds = total_game_waves as f64 * upper;
    if !lower_seconds.is_finite() || !upper_seconds.is_finite() {
        return Err(SpsaPlanError::TimingOverflow);
    }
    Ok(SpsaWallTimeEstimate {
        concurrency,
        waves_per_iteration,
        total_game_waves,
        lower_seconds,
        upper_seconds,
        basis,
        assumption: "iterations are sequential; each game of a mini-match takes a free slot, so an iteration runs as waves of as many games as there are slots and ends with its last wave; supplied durations include the complete game workload".into(),
    })
}

fn validate_seconds(value: f64) -> Result<(), SpsaPlanError> {
    if value.is_finite() && value > 0.0 {
        Ok(())
    } else {
        Err(SpsaPlanError::InvalidGameSeconds { value })
    }
}

#[derive(Debug, Error)]
pub enum SpsaPlanError {
    #[error(transparent)]
    Settings(#[from] SpsaRunSettingsError),
    #[error(transparent)]
    Tune(#[from] SpsaTuneAuditError),
    #[error(transparent)]
    Schedule(#[from] colosseum_core::SpsaError),
    #[error("SPSA planning concurrency must be greater than zero")]
    ZeroConcurrency,
    #[error("SPSA comparison horizon must be greater than zero")]
    ZeroComparisonHorizon,
    #[error("game duration must be finite and positive; got {value}")]
    InvalidGameSeconds { value: f64 },
    #[error("game-duration range is descending: {lower}..{upper}")]
    DescendingTimingRange { lower: f64, upper: f64 },
    #[error("pilot timing requires at least one complete game duration")]
    EmptyPilot,
    #[error("SPSA workload count overflow")]
    CountOverflow,
    #[error("SPSA wall-time estimate overflow")]
    TimingOverflow,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SpsaTuneParameter;

    fn tune() -> SpsaTune {
        SpsaTune {
            parameters: vec![SpsaTuneParameter {
                name: "Hash".into(),
                initial: 16,
                min: 1,
                max: 1024,
                c_end: 1.0,
            }],
        }
    }

    #[test]
    fn schedule_and_cost_match_hand_computed_workload() {
        let report = plan_spsa(
            &tune(),
            SpsaRunSettings::new(4, 6).unwrap(),
            0.002,
            4,
            Some(SpsaTimingInput::Range {
                lower_seconds_per_game: 2.0,
                upper_seconds_per_game: 3.0,
            }),
            &[2, 8, 4, 2],
        )
        .unwrap();

        assert_eq!(report.total_games, 24);
        assert_eq!(report.total_pairs, 12);
        assert_eq!(report.checkpoint_publications, 4);
        assert_eq!(report.checkpoint_generations_retained, 2);
        let timing = report.wall_time.unwrap();
        assert_eq!(timing.waves_per_iteration, 2);
        assert_eq!(timing.total_game_waves, 8);
        assert_eq!((timing.lower_seconds, timing.upper_seconds), (16.0, 24.0));
        assert_eq!(report.horizon_comparisons.len(), 2);
        assert_eq!(report.horizon_comparisons[0].iterations, 2);
        assert_eq!(report.horizon_comparisons[1].iterations, 8);
        let knob = &report.knobs[0];
        assert_eq!(knob.trajectory.len(), 4);
        assert_eq!(knob.trajectory[3].c, 1.0);
        assert!((knob.trajectory[3].r - 0.002).abs() < 1e-15);
        assert_eq!(knob.first_rounding_resolution_hazard, None);
    }

    #[test]
    fn pilot_range_covers_every_controlled_game_sample() {
        let samples = vec![1.25, 2.0, 1.5, 1.75];
        let report = plan_spsa(
            &tune(),
            SpsaRunSettings::new(3, 2).unwrap(),
            0.002,
            2,
            Some(SpsaTimingInput::PilotGames(samples.clone())),
            &[],
        )
        .unwrap();
        let timing = report.wall_time.unwrap();
        let SpsaTimingBasis::PilotGames {
            samples: count,
            lower_seconds_per_game,
            median_seconds_per_game,
            upper_seconds_per_game,
        } = timing.basis
        else {
            panic!("expected pilot timing")
        };
        assert_eq!(count, 4);
        assert_eq!(lower_seconds_per_game, 1.25);
        assert_eq!(median_seconds_per_game, 1.625);
        assert_eq!(upper_seconds_per_game, 2.0);
        assert!(
            samples.iter().all(
                |sample| *sample >= lower_seconds_per_game && *sample <= upper_seconds_per_game
            )
        );
        assert_eq!((timing.lower_seconds, timing.upper_seconds), (3.75, 6.0));
    }

    #[test]
    fn invalid_timing_and_tune_are_refused() {
        assert!(matches!(
            plan_spsa(
                &tune(),
                SpsaRunSettings::new(1, 2).unwrap(),
                0.002,
                1,
                Some(SpsaTimingInput::Range {
                    lower_seconds_per_game: 2.0,
                    upper_seconds_per_game: 1.0,
                }),
                &[],
            ),
            Err(SpsaPlanError::DescendingTimingRange { .. })
        ));
        let mut invalid = tune();
        invalid.parameters[0].c_end = 0.49;
        assert!(matches!(
            plan_spsa(
                &invalid,
                SpsaRunSettings::new(1, 2).unwrap(),
                0.002,
                1,
                None,
                &[],
            ),
            Err(SpsaPlanError::Tune(_))
        ));
    }
}

#[cfg(test)]
mod wave_tests {
    use super::*;

    /// `L + 1` iterations in flight, and the `L × G` games ahead of the
    /// oldest against twice the slots; the smallest overlap that reaches it,
    /// never 0, is the default's.
    #[test]
    fn an_overlap_shape_states_what_is_in_flight_against_twice_the_slots() {
        let shape = spsa_overlap_shape(30, 1, 15);
        assert_eq!(
            (
                shape.iterations_in_flight,
                shape.games_in_flight,
                shape.games_ahead,
                shape.smallest_overlap_for_twice_the_slots,
                shape.reaches_twice_the_slots
            ),
            (2, 60, 30, 1, true)
        );
        for (games, slots, smallest) in [(16, 15, 2), (8, 15, 4), (2, 15, 15), (32, 60, 4)] {
            let shape = spsa_overlap_shape(games, 1, slots);
            assert_eq!(shape.smallest_overlap_for_twice_the_slots, smallest);
            assert_eq!(
                shape.smallest_overlap_for_twice_the_slots,
                crate::spsa_default_overlap(games, slots)
            );
            assert!(!shape.reaches_twice_the_slots);
            assert!(!spsa_overlap_shape(games, smallest - 1, slots).reaches_twice_the_slots);
            let reached = spsa_overlap_shape(games, smallest, slots);
            assert!(reached.reaches_twice_the_slots);
            assert!(reached.games_ahead >= 2 * u64::from(slots));
        }
    }

    /// With an overlap the plan states the overlap shape in place of the wave
    /// shape and, when the overlap fills the slots, estimates games times
    /// seconds over slots; the synchronous plan is as it was.
    #[test]
    fn an_overlapped_plan_replaces_the_wave_shape_and_estimates_at_full_slots() {
        let tune = SpsaTune {
            parameters: vec![crate::SpsaTuneParameter {
                name: "Hash".into(),
                initial: 16,
                min: 1,
                max: 1024,
                c_end: 1.0,
            }],
        };
        let timing = SpsaTimingInput::Range {
            lower_seconds_per_game: 20.0,
            upper_seconds_per_game: 35.0,
        };
        let synchronous = SpsaRunSettings::new(17, 30).unwrap();
        let plan = plan_spsa(&tune, synchronous, 0.002, 15, Some(timing.clone()), &[34]).unwrap();
        assert!(plan.wave_shape.is_some() && plan.overlap_shape.is_none());
        assert!(plan.wall_time.is_some());

        let plan = plan_spsa(
            &tune,
            synchronous.with_overlap(1),
            0.002,
            15,
            Some(timing.clone()),
            &[34],
        )
        .unwrap();
        assert!(plan.wave_shape.is_none() && plan.wall_time.is_none());
        let shape = plan.overlap_shape.unwrap();
        assert!(shape.reaches_twice_the_slots);
        let wall = shape.wall_time.unwrap();
        // 510 games of 20..35 seconds on 15 slots.
        assert_eq!((wall.lower_seconds, wall.upper_seconds), (680.0, 1_190.0));
        let comparison = &plan.horizon_comparisons[0];
        assert!(comparison.wall_time.is_none());
        assert_eq!(
            comparison.overlap_wall_time.as_ref().unwrap().lower_seconds,
            1_360.0
        );

        // An overlap that does not fill the slots gets no estimate.
        let small = plan_spsa(
            &tune,
            SpsaRunSettings::new(17, 8).unwrap().with_overlap(1),
            0.002,
            15,
            Some(timing),
            &[],
        )
        .unwrap();
        let shape = small.overlap_shape.unwrap();
        assert!(!shape.reaches_twice_the_slots);
        assert_eq!(shape.smallest_overlap_for_twice_the_slots, 4);
        assert!(shape.wall_time.is_none() && small.wall_time.is_none());
    }

    #[test]
    fn a_mini_match_that_fills_its_waves_needs_no_advice() {
        let shape = spsa_wave_shape(42, 14);
        assert_eq!(
            (
                shape.games_per_wave,
                shape.waves_per_iteration,
                shape.slots_idle_in_last_wave
            ),
            (14, 3, 0)
        );
        assert!((shape.expected_occupancy - 1.0).abs() < 1e-12);
        assert!(shape.warning.is_none());
        assert!(shape.suggested_games_per_iteration.is_empty());
    }

    #[test]
    fn a_partial_last_wave_is_named_with_the_even_multiples_that_fill_it() {
        let shape = spsa_wave_shape(32, 14);
        assert_eq!(shape.waves_per_iteration, 3);
        assert_eq!(shape.games_in_last_wave, 4);
        assert_eq!(shape.slots_idle_in_last_wave, 10);
        assert!((shape.expected_occupancy - 32.0 / 42.0).abs() < 1e-12);
        assert_eq!(shape.suggested_games_per_iteration, [28, 42, 56]);
        let warning = shape.warning.unwrap();
        assert!(warning.contains("28, 42, 56"), "{warning}");
        assert!(warning.contains("10 slots idle"), "{warning}");
        // Odd slot counts only have even multiples every two slots' worth.
        assert_eq!(
            spsa_wave_shape(32, 15).suggested_games_per_iteration,
            [30, 60]
        );
        // Fewer games than slots: one partial wave.
        let small = spsa_wave_shape(8, 14);
        assert_eq!(
            (small.games_per_wave, small.slots_idle_in_last_wave),
            (8, 6)
        );
        assert_eq!(small.suggested_games_per_iteration, [14]);
    }
}
