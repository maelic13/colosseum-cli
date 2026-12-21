//! SPSA tuning: the tune file, its check against the engine's advertised
//! options, the iteration state machine and the result vector.

use std::collections::{HashSet, VecDeque};

use colosseum_core::{
    SPSA_SCHEDULE_SCHEMA_VERSION, SpsaEndSpec, SpsaError, SpsaIteration, SpsaKnob,
    SpsaScheduleArtifact, prepare_iteration, round_half_away_from_zero, update_centers,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{EngineInspection, UciOptionSchema};

pub const DEFAULT_SPSA_ITERATIONS: u32 = 5_000;
pub const DEFAULT_SPSA_GAMES_PER_ITERATION: u32 = 32;
/// `max(1, ceil(2 × slots / G))`: the smallest overlap whose iterations ahead
/// of the oldest hold twice the slots' games. On recorded game lengths that
/// kept every slot busy at every mini-match size and slot count tried.
#[must_use]
pub const fn spsa_default_overlap(games_per_iteration: u32, slots: u32) -> u32 {
    let games = if games_per_iteration == 0 {
        1
    } else {
        games_per_iteration as u64
    };
    let slots = if slots == 0 { 1 } else { slots as u64 };
    let overlap = (2 * slots).div_ceil(games);
    if overlap == 0 {
        1
    } else if overlap > u32::MAX as u64 {
        u32::MAX
    } else {
        overlap as u32
    }
}
pub const SPSA_TUNE_RESULT_SCHEMA_VERSION: u32 = 3;

/// One iteration of one colour-reversed pair is the smallest valid tune.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpsaRunSettings {
    pub iterations: u32,
    pub games_per_iteration: u32,
    /// Bounded delay `L`: iteration `k` plays on the centre after
    /// `max(0, k − L)` updates, so its games may start once iteration
    /// `k − L − 1` is committed. Zero is the synchronous tune and is not
    /// serialized, so a stored run without the field keeps its hash.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub overlap: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl Default for SpsaRunSettings {
    fn default() -> Self {
        Self {
            iterations: DEFAULT_SPSA_ITERATIONS,
            games_per_iteration: DEFAULT_SPSA_GAMES_PER_ITERATION,
            overlap: spsa_default_overlap(DEFAULT_SPSA_GAMES_PER_ITERATION, 1),
        }
    }
}

impl SpsaRunSettings {
    /// Synchronous: overlap 0.
    pub fn new(iterations: u32, games_per_iteration: u32) -> Result<Self, SpsaRunSettingsError> {
        let settings = Self {
            iterations,
            games_per_iteration,
            overlap: 0,
        };
        settings.validate()?;
        Ok(settings)
    }

    #[must_use]
    pub const fn with_overlap(self, overlap: u32) -> Self {
        Self { overlap, ..self }
    }

    /// `max(0, k − L)`: the number of updates in the centre iteration `k` plays
    /// on.
    #[must_use]
    pub const fn center_updates(self, iteration: u32) -> u32 {
        iteration.saturating_sub(self.overlap)
    }

    pub fn validate(self) -> Result<(), SpsaRunSettingsError> {
        if self.iterations == 0 {
            return Err(SpsaRunSettingsError::ZeroIterations);
        }
        if self.games_per_iteration == 0 {
            return Err(SpsaRunSettingsError::ZeroGamesPerIteration);
        }
        if !self.games_per_iteration.is_multiple_of(2) {
            return Err(SpsaRunSettingsError::IncompleteColourPair {
                games_per_iteration: self.games_per_iteration,
            });
        }
        Ok(())
    }

    #[must_use]
    pub const fn pairs_per_iteration(self) -> u32 {
        self.games_per_iteration / 2
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SpsaRunSettingsError {
    #[error("SPSA iterations must be greater than zero")]
    ZeroIterations,
    #[error("SPSA games per iteration must be greater than zero")]
    ZeroGamesPerIteration,
    #[error(
        "SPSA games per iteration must be even so each mini-match contains complete colour pairs; got {games_per_iteration}"
    )]
    IncompleteColourPair { games_per_iteration: u32 },
}

/// Mini-match score from the plus arm's side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpsaMiniMatchScore {
    pub plus_wins: u32,
    pub plus_losses: u32,
    pub draws: u32,
    pub difference: i32,
}

impl SpsaMiniMatchScore {
    fn validate(self, expected_games: u32) -> Result<(), SpsaDriverPolicyError> {
        let games = self
            .plus_wins
            .checked_add(self.plus_losses)
            .and_then(|value| value.checked_add(self.draws))
            .ok_or(SpsaDriverPolicyError::ScoreOverflow)?;
        let difference = i32::try_from(self.plus_wins)
            .and_then(|wins| i32::try_from(self.plus_losses).map(|losses| wins - losses))
            .map_err(|_| SpsaDriverPolicyError::ScoreOverflow)?;
        if games != expected_games || difference != self.difference {
            return Err(SpsaDriverPolicyError::InvalidScore {
                expected_games,
                actual_games: games,
                expected_difference: difference,
                actual_difference: self.difference,
            });
        }
        Ok(())
    }
}

/// One applied update, as stored in the checkpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaCommittedUpdate {
    pub iteration: u32,
    pub centers_before: Vec<f64>,
    pub prepared: SpsaIteration,
    pub score: SpsaMiniMatchScore,
    pub centers_after: Vec<f64>,
}

/// A mini-match rejected for its engine faults. It gives no gradient and ends
/// the tune.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaInvalidUpdate {
    pub iteration: u32,
    pub centers_before: Vec<f64>,
    pub prepared: SpsaIteration,
    pub engine_faults: u32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SpsaIterationTransition {
    Committed(SpsaCommittedUpdate),
    Invalid(SpsaInvalidUpdate),
}

/// SPSA state machine. Up to `L` iterations ahead of the next commit may be
/// prepared, but commits are strictly in order, and each is checked against the
/// iteration prepared again from the retained centres.
#[derive(Debug, Clone)]
pub struct SpsaTuningState {
    schedule: VerifiedSpsaSchedule,
    settings: SpsaRunSettings,
    knobs: Vec<SpsaKnob>,
    /// The newest centres, oldest first, at most `L + 1`: enough for every
    /// iteration that may be prepared.
    centers: VecDeque<Vec<f64>>,
    completed_iterations: u32,
    invalid: bool,
}

impl SpsaTuningState {
    pub fn resume(
        schedule: VerifiedSpsaSchedule,
        settings: SpsaRunSettings,
        initial_centers: Vec<f64>,
        history: &[SpsaCommittedUpdate],
    ) -> Result<Self, SpsaDriverPolicyError> {
        settings.validate()?;
        let artifact = schedule.artifact();
        if artifact.schedule.iterations() != settings.iterations {
            return Err(SpsaDriverPolicyError::ScheduleHorizonMismatch {
                schedule: artifact.schedule.iterations(),
                settings: settings.iterations,
            });
        }
        if history.len() > settings.iterations as usize {
            return Err(SpsaDriverPolicyError::HistoryBeyondHorizon);
        }
        let knobs = artifact
            .knobs
            .iter()
            .map(|knob| knob.knob())
            .collect::<Result<Vec<_>, _>>()?;
        let mut state = Self {
            schedule,
            settings,
            knobs,
            centers: VecDeque::from([initial_centers]),
            completed_iterations: 0,
            invalid: false,
        };
        for stored in history {
            let iteration = state.completed_iterations;
            let prepared = state
                .prepare_next()?
                .ok_or(SpsaDriverPolicyError::HistoryBeyondHorizon)?;
            if stored.iteration != iteration
                || stored.centers_before != state.centers()
                || stored.prepared != prepared
            {
                return Err(SpsaDriverPolicyError::HistoryMismatch { iteration });
            }
            let transition = state.commit_iteration(
                prepared,
                settings.pairs_per_iteration(),
                Some(stored.score),
                0,
            )?;
            let SpsaIterationTransition::Committed(replayed) = transition else {
                unreachable!("fault-free history can only produce a committed update")
            };
            if &replayed != stored {
                return Err(SpsaDriverPolicyError::HistoryMismatch { iteration });
            }
        }
        // Checks the initial vector before any game is launched.
        if state.completed_iterations < state.settings.iterations {
            state.prepare_next()?;
        }
        Ok(state)
    }

    /// The next iteration to commit; `None` once the horizon is complete.
    pub fn prepare_next(&self) -> Result<Option<SpsaIteration>, SpsaDriverPolicyError> {
        self.prepare(self.completed_iterations)
    }

    /// Prepare `iteration` on the centre after
    /// [`SpsaRunSettings::center_updates`] updates, which need not be the
    /// newest. `None` past the horizon; an error when it is already committed
    /// or more than the overlap ahead.
    pub fn prepare(&self, iteration: u32) -> Result<Option<SpsaIteration>, SpsaDriverPolicyError> {
        if self.invalid {
            return Err(SpsaDriverPolicyError::TuneAlreadyInvalid);
        }
        if iteration >= self.settings.iterations {
            return Ok(None);
        }
        if iteration < self.completed_iterations {
            return Err(SpsaDriverPolicyError::IterationAlreadyCommitted {
                iteration,
                completed: self.completed_iterations,
            });
        }
        let updates = self.settings.center_updates(iteration);
        let centers =
            self.center_after(updates)
                .ok_or(SpsaDriverPolicyError::BeyondOverlapWindow {
                    iteration,
                    completed: self.completed_iterations,
                    overlap: self.settings.overlap,
                })?;
        let artifact = self.schedule.artifact();
        prepare_iteration(
            artifact.schedule,
            artifact.perturbations.master_seed,
            iteration,
            centers,
            &self.knobs,
        )
        .map(Some)
        .map_err(Into::into)
    }

    /// The centre after `updates` updates, while it is retained.
    fn center_after(&self, updates: u32) -> Option<&[f64]> {
        if updates > self.completed_iterations {
            return None;
        }
        let behind = (self.completed_iterations - updates) as usize;
        let newest = self.centers.len().checked_sub(1)?;
        self.centers
            .get(newest.checked_sub(behind)?)
            .map(Vec::as_slice)
    }

    /// Commit the next iteration from its whole mini-match. `prepared` must
    /// equal that iteration prepared again here.
    pub fn commit_iteration(
        &mut self,
        prepared: SpsaIteration,
        completed_pairs: u32,
        score: Option<SpsaMiniMatchScore>,
        engine_faults: u32,
    ) -> Result<SpsaIterationTransition, SpsaDriverPolicyError> {
        if self.invalid {
            return Err(SpsaDriverPolicyError::TuneAlreadyInvalid);
        }
        let iteration = self.completed_iterations;
        if prepared.iteration != iteration && iteration < self.settings.iterations {
            return Err(SpsaDriverPolicyError::OutOfOrderCommit {
                expected: iteration,
                actual: prepared.iteration,
            });
        }
        let expected = self
            .prepare_next()?
            .ok_or(SpsaDriverPolicyError::HorizonComplete)?;
        if prepared != expected {
            return Err(SpsaDriverPolicyError::PreparedIterationMismatch { iteration });
        }
        if completed_pairs != self.settings.pairs_per_iteration() {
            return Err(SpsaDriverPolicyError::IncompleteMiniMatch {
                iteration,
                expected_pairs: self.settings.pairs_per_iteration(),
                completed_pairs,
            });
        }
        if engine_faults > 0 {
            if score.is_some() {
                return Err(SpsaDriverPolicyError::FaultedGradientSupplied { iteration });
            }
            self.invalid = true;
            return Ok(SpsaIterationTransition::Invalid(SpsaInvalidUpdate {
                iteration,
                centers_before: self.centers().to_vec(),
                prepared,
                engine_faults,
                reason: "an engine-attributable fault invalidates the complete mini-match; no gradient was applied".into(),
            }));
        }
        let score = score.ok_or(SpsaDriverPolicyError::MissingScore { iteration })?;
        score.validate(self.settings.games_per_iteration)?;
        // The update moves the newest centre, although the arms played on an
        // older one.
        let centers_before = self.centers().to_vec();
        let centers_after =
            update_centers(&centers_before, &self.knobs, &prepared, score.difference)?;
        self.centers.push_back(centers_after.clone());
        let retained = (self.settings.overlap as usize).saturating_add(1);
        while self.centers.len() > retained {
            self.centers.pop_front();
        }
        self.completed_iterations += 1;
        Ok(SpsaIterationTransition::Committed(SpsaCommittedUpdate {
            iteration,
            centers_before,
            prepared,
            score,
            centers_after,
        }))
    }

    /// The newest centre.
    #[must_use]
    pub fn centers(&self) -> &[f64] {
        self.centers
            .back()
            .expect("the state always holds the newest centre")
    }

    #[must_use]
    pub const fn completed_iterations(&self) -> u32 {
        self.completed_iterations
    }
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum SpsaDriverPolicyError {
    #[error(transparent)]
    Settings(#[from] SpsaRunSettingsError),
    #[error(transparent)]
    Schedule(#[from] SpsaError),
    #[error("SPSA schedule horizon {schedule} does not match run setting {settings}")]
    ScheduleHorizonMismatch { schedule: u32, settings: u32 },
    #[error("SPSA durable history extends beyond the configured horizon")]
    HistoryBeyondHorizon,
    #[error("SPSA durable history does not reproduce iteration {iteration}")]
    HistoryMismatch { iteration: u32 },
    #[error("SPSA prepared inputs do not reproduce iteration {iteration}")]
    PreparedIterationMismatch { iteration: u32 },
    #[error("SPSA iterations commit in order: iteration {expected} is next, not {actual}")]
    OutOfOrderCommit { expected: u32, actual: u32 },
    #[error("SPSA iteration {iteration} is already committed ({completed} iterations are)")]
    IterationAlreadyCommitted { iteration: u32, completed: u32 },
    #[error(
        "SPSA iteration {iteration} cannot be prepared yet: at overlap {overlap} its centre needs more than the {completed} committed iterations"
    )]
    BeyondOverlapWindow {
        iteration: u32,
        completed: u32,
        overlap: u32,
    },
    #[error("SPSA mini-match {iteration} completed {completed_pairs}/{expected_pairs} pairs")]
    IncompleteMiniMatch {
        iteration: u32,
        expected_pairs: u32,
        completed_pairs: u32,
    },
    #[error(
        "SPSA score count/difference is inconsistent: expected {expected_games} games and difference {expected_difference}, got {actual_games} games and {actual_difference}"
    )]
    InvalidScore {
        expected_games: u32,
        actual_games: u32,
        expected_difference: i32,
        actual_difference: i32,
    },
    #[error("SPSA score count overflow")]
    ScoreOverflow,
    #[error("SPSA iteration {iteration} supplied a gradient despite an engine fault")]
    FaultedGradientSupplied { iteration: u32 },
    #[error("SPSA iteration {iteration} has no complete mini-match score")]
    MissingScore { iteration: u32 },
    #[error("SPSA tune is already invalid")]
    TuneAlreadyInvalid,
    #[error("SPSA horizon is already complete")]
    HorizonComplete,
}

/// One tune-file entry: an integer UCI spin option.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpsaTuneParameter {
    pub name: String,
    pub initial: i64,
    pub min: i64,
    pub max: i64,
    pub c_end: f64,
}

/// A parsed tune file. The parameter order is the order in which the RNG stream
/// draws the perturbations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpsaTune {
    pub parameters: Vec<SpsaTuneParameter>,
}

/// The spin option as the engine advertised it in the handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpsaLiveSpin {
    pub name: String,
    pub default: i64,
    pub min: i64,
    pub max: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaBoundParameter {
    pub parameter: SpsaTuneParameter,
    pub advertised: SpsaLiveSpin,
}

/// A tune whose every parameter is matched to an advertised spin option.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaBoundTune {
    pub parameters: Vec<SpsaBoundParameter>,
}

/// Audit findings that do not stop a tune. They stay in the run record because
/// they affect how the tune is read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SpsaTuneWarning {
    InitialDiffersFromEngineDefault {
        name: String,
        initial: i64,
        advertised_default: i64,
    },
    InitialOnLowerRail {
        name: String,
        initial: i64,
        rail: i64,
    },
    InitialOnUpperRail {
        name: String,
        initial: i64,
        rail: i64,
    },
    /// Iterations in which `centre - c` or `centre + c` was sent as a range
    /// end. A clamped arm measures a smaller perturbation than the update
    /// assumes.
    ArmsClampedAtRangeEnd {
        name: String,
        min: i64,
        max: i64,
        completed_iterations: u32,
        clamped_at_min: u32,
        clamped_at_max: u32,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpsaTuneAudit {
    pub warnings: Vec<SpsaTuneWarning>,
}

/// The centre after one iteration. The number is explicit so that a reordered
/// history is detected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaCenterSample {
    pub iteration: u32,
    pub centers: Vec<f64>,
}

/// Tail window whose centres are averaged into the result. Its place follows
/// from the horizon, so more history does not move it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpsaFinalWindow {
    pub percent: u32,
    pub planned_iterations: u32,
    /// Zero-based and inclusive.
    pub start_iteration: u32,
    /// Always the horizon.
    pub end_iteration_exclusive: u32,
    pub planned_samples: u32,
    /// Fewer than `planned_samples` until the tune completes.
    pub samples_used: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaResultParameter {
    pub name: String,
    pub original: i64,
    /// Before rounding to the UCI integer.
    pub estimate: f64,
    pub tuned: i64,
    pub min: i64,
    pub max: i64,
}

/// The estimator asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpsaEstimatorPolicy {
    /// The centre after the last completed iteration. The default, so that no
    /// checkpoint is picked after seeing the results.
    FinalCenter,
    /// The mean of the centres over the last `percent` of the horizon.
    TailWindowMean { percent: u32 },
}

/// The estimator that produced a stored vector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SpsaEstimator {
    FinalCenter {
        /// Zero-based.
        iteration: u32,
    },
    TailWindowMean(SpsaFinalWindow),
}

/// The tuned vector, read by `sprt --apply`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpsaTuneResult {
    pub schema_version: u32,
    pub schedule_schema_version: u32,
    /// RNG stream version of the schedule, copied from its artifact.
    pub rng_version: u32,
    pub engine_sha256: String,
    pub settings: SpsaRunSettings,
    pub estimator: SpsaEstimator,
    /// Less than the horizon for a candidate read from a running tune.
    pub completed_iterations: u32,
    pub parameters: Vec<SpsaResultParameter>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpsaGateHashStatus {
    Verified,
    MismatchOverridden,
}

/// Whether a gate ran the executable the vector was tuned on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpsaGateIdentity {
    pub expected_sha256: String,
    pub actual_sha256: String,
    pub status: SpsaGateHashStatus,
}

impl SpsaTune {
    /// Checks that need no engine: duplicates, range shape and UCI integer
    /// resolution. A dry run gets them too; [`SpsaBoundTune::audit`] adds those
    /// against the advertised options.
    pub fn audit_configuration(&self) -> Result<(), SpsaTuneAuditError> {
        let mut names = HashSet::with_capacity(self.parameters.len());
        for parameter in &self.parameters {
            if !names.insert(&parameter.name) {
                return Err(SpsaTuneAuditError::DuplicateParameter {
                    name: parameter.name.clone(),
                });
            }
            validate_tune_parameter_shape(parameter)?;
        }
        Ok(())
    }

    /// Match every parameter to a spin option the engine advertises.
    /// [`SpsaBoundTune::audit`] checks the ranges.
    pub fn bind_live_schema(
        &self,
        inspection: &EngineInspection,
    ) -> Result<SpsaBoundTune, SpsaTuneError> {
        if self.parameters.is_empty() {
            return Err(SpsaTuneError::EmptyParameters);
        }
        let parameters = self
            .parameters
            .iter()
            .map(|parameter| {
                let option = inspection
                    .options
                    .iter()
                    .find(|option| option.name() == parameter.name)
                    .ok_or_else(|| SpsaTuneError::OptionNotAdvertised {
                        name: parameter.name.clone(),
                    })?;
                let UciOptionSchema::Spin {
                    name,
                    default,
                    min,
                    max,
                } = option
                else {
                    return Err(SpsaTuneError::OptionIsNotSpin {
                        name: parameter.name.clone(),
                        advertised_kind: option_kind(option),
                    });
                };
                Ok(SpsaBoundParameter {
                    parameter: parameter.clone(),
                    advertised: SpsaLiveSpin {
                        name: name.clone(),
                        default: *default,
                        min: *min,
                        max: *max,
                    },
                })
            })
            .collect::<Result<Vec<_>, SpsaTuneError>>()?;
        Ok(SpsaBoundTune { parameters })
    }
}

impl SpsaBoundTune {
    /// Check the whole vector against the advertised ranges. What would make an
    /// arm unmeasurable is an error; a start away from the default or on a
    /// range end may be intended and is a warning.
    pub fn audit(&self) -> Result<SpsaTuneAudit, SpsaTuneAuditError> {
        let mut warnings = Vec::new();
        let mut names = HashSet::with_capacity(self.parameters.len());
        for bound in &self.parameters {
            let parameter = &bound.parameter;
            if !names.insert(&parameter.name) {
                return Err(SpsaTuneAuditError::DuplicateParameter {
                    name: parameter.name.clone(),
                });
            }
            validate_tune_parameter_shape(parameter)?;
            for (field, value) in [
                ("initial", parameter.initial),
                ("min", parameter.min),
                ("max", parameter.max),
            ] {
                if value < bound.advertised.min || value > bound.advertised.max {
                    return Err(SpsaTuneAuditError::ValueOutsideAdvertisedRange {
                        name: parameter.name.clone(),
                        field,
                        value,
                        advertised_min: bound.advertised.min,
                        advertised_max: bound.advertised.max,
                    });
                }
            }
            if parameter.initial != bound.advertised.default {
                warnings.push(SpsaTuneWarning::InitialDiffersFromEngineDefault {
                    name: parameter.name.clone(),
                    initial: parameter.initial,
                    advertised_default: bound.advertised.default,
                });
            }
            if parameter.initial == parameter.min {
                warnings.push(SpsaTuneWarning::InitialOnLowerRail {
                    name: parameter.name.clone(),
                    initial: parameter.initial,
                    rail: parameter.min,
                });
            }
            if parameter.initial == parameter.max {
                warnings.push(SpsaTuneWarning::InitialOnUpperRail {
                    name: parameter.name.clone(),
                    initial: parameter.initial,
                    rail: parameter.max,
                });
            }
        }
        Ok(SpsaTuneAudit { warnings })
    }

    /// The result vector under `estimator`. The tail-window mean accepts a
    /// partial history once its window has begun, so a running tune can be read
    /// too.
    pub fn result_from_centers(
        &self,
        engine_sha256: String,
        schedule: &SpsaScheduleArtifact,
        settings: SpsaRunSettings,
        estimator: SpsaEstimatorPolicy,
        history: &[SpsaCenterSample],
    ) -> Result<SpsaTuneResult, SpsaTuneResultError> {
        settings.validate()?;
        if let SpsaEstimatorPolicy::TailWindowMean { percent } = estimator
            && !(1..=100).contains(&percent)
        {
            return Err(SpsaTuneResultError::InvalidWindowPercent { percent });
        }
        if schedule.schedule.iterations() != settings.iterations {
            return Err(SpsaTuneResultError::ScheduleHorizonMismatch {
                schedule: schedule.schedule.iterations(),
                settings: settings.iterations,
            });
        }
        if history.len() > settings.iterations as usize {
            return Err(SpsaTuneResultError::HistoryBeyondHorizon);
        }
        for (index, sample) in history.iter().enumerate() {
            let expected_iteration =
                u32::try_from(index).map_err(|_| SpsaTuneResultError::HistoryBeyondHorizon)?;
            if sample.iteration != expected_iteration {
                return Err(SpsaTuneResultError::HistoryOrder {
                    expected: expected_iteration,
                    actual: sample.iteration,
                });
            }
            if sample.centers.len() != self.parameters.len() {
                return Err(SpsaTuneResultError::CenterDimension {
                    iteration: sample.iteration,
                    expected: self.parameters.len(),
                    actual: sample.centers.len(),
                });
            }
        }
        let completed_iterations =
            u32::try_from(history.len()).map_err(|_| SpsaTuneResultError::HistoryBeyondHorizon)?;
        let (selected, recorded) = match estimator {
            SpsaEstimatorPolicy::FinalCenter => {
                let last = history
                    .last()
                    .ok_or(SpsaTuneResultError::NoCompletedIteration)?;
                (
                    vec![last],
                    SpsaEstimator::FinalCenter {
                        iteration: last.iteration,
                    },
                )
            }
            SpsaEstimatorPolicy::TailWindowMean { percent } => {
                let planned_samples = u32::try_from(
                    (u64::from(settings.iterations) * u64::from(percent)).div_ceil(100),
                )
                .expect("a percentage of a u32 horizon fits in u32");
                let start_iteration = settings.iterations - planned_samples;
                let selected = history
                    .iter()
                    .filter(|sample| sample.iteration >= start_iteration)
                    .collect::<Vec<_>>();
                if selected.is_empty() {
                    return Err(SpsaTuneResultError::FinalWindowNotReached {
                        start_iteration,
                        completed_iterations,
                    });
                }
                let samples_used = selected.len() as u32;
                (
                    selected,
                    SpsaEstimator::TailWindowMean(SpsaFinalWindow {
                        percent,
                        planned_iterations: settings.iterations,
                        start_iteration,
                        end_iteration_exclusive: settings.iterations,
                        planned_samples,
                        samples_used,
                    }),
                )
            }
        };
        let parameters = self
            .parameters
            .iter()
            .enumerate()
            .map(|(parameter_index, bound)| {
                let mut sum = 0.0;
                for sample in &selected {
                    let value = sample.centers[parameter_index];
                    if !value.is_finite()
                        || value < bound.parameter.min as f64
                        || value > bound.parameter.max as f64
                    {
                        return Err(SpsaTuneResultError::InvalidCenter {
                            iteration: sample.iteration,
                            name: bound.parameter.name.clone(),
                            value,
                        });
                    }
                    sum += value;
                }
                let estimate = sum / selected.len() as f64;
                if !estimate.is_finite() {
                    return Err(SpsaTuneResultError::NonFiniteEstimate {
                        name: bound.parameter.name.clone(),
                    });
                }
                Ok(SpsaResultParameter {
                    name: bound.parameter.name.clone(),
                    original: bound.parameter.initial,
                    estimate,
                    tuned: round_half_away_from_zero(estimate)?,
                    min: bound.parameter.min,
                    max: bound.parameter.max,
                })
            })
            .collect::<Result<Vec<_>, SpsaTuneResultError>>()?;
        let result = SpsaTuneResult {
            schema_version: SPSA_TUNE_RESULT_SCHEMA_VERSION,
            schedule_schema_version: schedule.schema_version,
            rng_version: schedule.rng_version,
            engine_sha256,
            settings,
            estimator: recorded,
            completed_iterations,
            parameters,
        };
        result.validate()?;
        Ok(result)
    }

    #[must_use]
    pub fn end_specs(&self) -> Vec<SpsaEndSpec> {
        self.parameters
            .iter()
            .map(|bound| SpsaEndSpec {
                name: bound.parameter.name.clone(),
                min: bound.parameter.min,
                max: bound.parameter.max,
                c_end: bound.parameter.c_end,
            })
            .collect()
    }

    #[must_use]
    pub fn initial_centers(&self) -> Vec<f64> {
        self.parameters
            .iter()
            .map(|bound| bound.parameter.initial as f64)
            .collect()
    }
}

impl SpsaTuneResult {
    pub fn validate(&self) -> Result<(), SpsaTuneResultError> {
        if self.schema_version != SPSA_TUNE_RESULT_SCHEMA_VERSION {
            return Err(SpsaTuneResultError::UnsupportedResultSchema {
                version: self.schema_version,
            });
        }
        if self.schedule_schema_version != SPSA_SCHEDULE_SCHEMA_VERSION {
            return Err(SpsaTuneResultError::UnsupportedScheduleSchema {
                version: self.schedule_schema_version,
            });
        }
        if self.rng_version != colosseum_core::rng::RNG_VERSION {
            return Err(SpsaTuneResultError::UnsupportedRngVersion {
                version: self.rng_version,
            });
        }
        self.settings.validate()?;
        if self.engine_sha256.len() != 64
            || !self
                .engine_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(SpsaTuneResultError::InvalidExecutableHash);
        }
        if self.completed_iterations == 0 || self.completed_iterations > self.settings.iterations {
            return Err(SpsaTuneResultError::InvalidCompletedIterations {
                completed: self.completed_iterations,
                horizon: self.settings.iterations,
            });
        }
        match &self.estimator {
            SpsaEstimator::FinalCenter { iteration } => {
                if *iteration != self.completed_iterations - 1 {
                    return Err(SpsaTuneResultError::InvalidFinalCenterIteration {
                        iteration: *iteration,
                        completed: self.completed_iterations,
                    });
                }
            }
            SpsaEstimator::TailWindowMean(window) => {
                if !(1..=100).contains(&window.percent) {
                    return Err(SpsaTuneResultError::InvalidWindowPercent {
                        percent: window.percent,
                    });
                }
                let planned_samples = u32::try_from(
                    (u64::from(self.settings.iterations) * u64::from(window.percent)).div_ceil(100),
                )
                .expect("a percentage of a u32 horizon fits in u32");
                let expected_start = self.settings.iterations - planned_samples;
                if window.planned_iterations != self.settings.iterations
                    || window.start_iteration != expected_start
                    || window.end_iteration_exclusive != self.settings.iterations
                    || window.planned_samples != planned_samples
                    || window.samples_used == 0
                    || window.samples_used > planned_samples
                {
                    return Err(SpsaTuneResultError::InvalidWindow);
                }
            }
        }
        if self.parameters.is_empty() {
            return Err(SpsaTuneResultError::EmptyParameters);
        }
        let mut names = HashSet::with_capacity(self.parameters.len());
        for parameter in &self.parameters {
            if !names.insert(&parameter.name) {
                return Err(SpsaTuneResultError::DuplicateResultParameter {
                    name: parameter.name.clone(),
                });
            }
            if parameter.min >= parameter.max
                || parameter.original < parameter.min
                || parameter.original > parameter.max
                || parameter.tuned < parameter.min
                || parameter.tuned > parameter.max
                || !parameter.estimate.is_finite()
                || parameter.estimate < parameter.min as f64
                || parameter.estimate > parameter.max as f64
            {
                return Err(SpsaTuneResultError::InvalidResultParameter {
                    name: parameter.name.clone(),
                });
            }
        }
        Ok(())
    }

    pub fn verify_gate_identity(
        &self,
        actual_sha256: String,
        allow_mismatch: bool,
    ) -> Result<SpsaGateIdentity, SpsaTuneResultError> {
        self.validate()?;
        let status = if actual_sha256 == self.engine_sha256 {
            SpsaGateHashStatus::Verified
        } else if allow_mismatch {
            SpsaGateHashStatus::MismatchOverridden
        } else {
            return Err(SpsaTuneResultError::ExecutableHashMismatch {
                expected: self.engine_sha256.clone(),
                actual: actual_sha256,
            });
        };
        Ok(SpsaGateIdentity {
            expected_sha256: self.engine_sha256.clone(),
            actual_sha256,
            status,
        })
    }
}

fn validate_tune_parameter_shape(parameter: &SpsaTuneParameter) -> Result<(), SpsaTuneAuditError> {
    if parameter.min >= parameter.max {
        return Err(SpsaTuneAuditError::InvalidTuningBounds {
            name: parameter.name.clone(),
            min: parameter.min,
            max: parameter.max,
        });
    }
    if parameter.initial < parameter.min || parameter.initial > parameter.max {
        return Err(SpsaTuneAuditError::InitialOutsideTuningBounds {
            name: parameter.name.clone(),
            initial: parameter.initial,
            min: parameter.min,
            max: parameter.max,
        });
    }
    // Half-away-from-zero rounding: below 0.5 both arms round to an integral
    // centre, so the engine would play itself and the parameter goes
    // unmeasured.
    if parameter.c_end.is_finite() && parameter.c_end > 0.0 && parameter.c_end < 0.5 {
        return Err(SpsaTuneAuditError::PerturbationRoundsToZero {
            name: parameter.name.clone(),
            c_end: parameter.c_end,
        });
    }
    Ok(())
}

fn option_kind(option: &UciOptionSchema) -> &'static str {
    match option {
        UciOptionSchema::Check { .. } => "check",
        UciOptionSchema::Spin { .. } => "spin",
        UciOptionSchema::Combo { .. } => "combo",
        UciOptionSchema::Button { .. } => "button",
        UciOptionSchema::String { .. } => "string",
    }
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum SpsaTuneError {
    #[error("SPSA tune file must declare at least one parameter")]
    EmptyParameters,
    #[error("SPSA parameter {name:?} was not advertised by the live UCI engine")]
    OptionNotAdvertised { name: String },
    #[error("SPSA parameter {name:?} must map to an advertised spin option, not {advertised_kind}")]
    OptionIsNotSpin {
        name: String,
        advertised_kind: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum SpsaTuneAuditError {
    #[error("SPSA tune parameter {name:?} is declared more than once")]
    DuplicateParameter { name: String },
    #[error(
        "SPSA parameter {name:?} has invalid tuning bounds: min {min} must be less than max {max}"
    )]
    InvalidTuningBounds { name: String, min: i64, max: i64 },
    #[error(
        "SPSA parameter {name:?} initial value {initial} must lie within its tuning bounds [{min}, {max}]"
    )]
    InitialOutsideTuningBounds {
        name: String,
        initial: i64,
        min: i64,
        max: i64,
    },
    #[error(
        "SPSA parameter {name:?} {field} value {value} is outside advertised UCI spin range [{advertised_min}, {advertised_max}]"
    )]
    ValueOutsideAdvertisedRange {
        name: String,
        field: &'static str,
        value: i64,
        advertised_min: i64,
        advertised_max: i64,
    },
    #[error(
        "SPSA parameter {name:?} c_end {c_end} rounds to zero at the end of the schedule; use at least 0.5 for an integer UCI option"
    )]
    PerturbationRoundsToZero { name: String, c_end: f64 },
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum SpsaTuneResultError {
    #[error(transparent)]
    Settings(#[from] SpsaRunSettingsError),
    #[error(transparent)]
    Schedule(#[from] SpsaError),
    #[error("SPSA final-window percent must be in 1..=100, got {percent}")]
    InvalidWindowPercent { percent: u32 },
    #[error("SPSA schedule horizon {schedule} does not match run setting {settings}")]
    ScheduleHorizonMismatch { schedule: u32, settings: u32 },
    #[error("SPSA centre history extends beyond the configured horizon")]
    HistoryBeyondHorizon,
    #[error("SPSA centre history expected iteration {expected}, got {actual}")]
    HistoryOrder { expected: u32, actual: u32 },
    #[error("SPSA iteration {iteration} has {actual} centres; expected {expected}")]
    CenterDimension {
        iteration: u32,
        expected: usize,
        actual: usize,
    },
    #[error(
        "SPSA final window starts at iteration {start_iteration}, but only {completed_iterations} iterations are complete"
    )]
    FinalWindowNotReached {
        start_iteration: u32,
        completed_iterations: u32,
    },
    #[error("SPSA iteration {iteration} has invalid centre {value} for {name:?}")]
    InvalidCenter {
        iteration: u32,
        name: String,
        value: f64,
    },
    #[error("SPSA estimate for {name:?} is not finite")]
    NonFiniteEstimate { name: String },
    #[error("SPSA has no completed iteration to take a final centre vector from")]
    NoCompletedIteration,
    #[error("SPSA result claims {completed} completed iterations against a horizon of {horizon}")]
    InvalidCompletedIterations { completed: u32, horizon: u32 },
    #[error(
        "SPSA final-centre result names iteration {iteration} after {completed} completed iterations"
    )]
    InvalidFinalCenterIteration { iteration: u32, completed: u32 },
    #[error("unsupported SPSA tune-result schema version {version}")]
    UnsupportedResultSchema { version: u32 },
    #[error("unsupported SPSA schedule schema version {version}")]
    UnsupportedScheduleSchema { version: u32 },
    #[error("unsupported SPSA random-stream version {version}")]
    UnsupportedRngVersion { version: u32 },
    #[error("SPSA tune-result executable SHA-256 must be 64 lowercase hexadecimal characters")]
    InvalidExecutableHash,
    #[error("SPSA tune-result window is inconsistent with its frozen horizon")]
    InvalidWindow,
    #[error("SPSA tune result contains no parameters")]
    EmptyParameters,
    #[error("SPSA tune-result parameter {name:?} is duplicated")]
    DuplicateResultParameter { name: String },
    #[error("SPSA tune-result parameter {name:?} is outside its recorded bounds")]
    InvalidResultParameter { name: String },
    #[error(
        "SPSA gate executable SHA-256 mismatch: expected {expected}, got {actual}; use the explicit mismatch override only if this is intentional"
    )]
    ExecutableHashMismatch { expected: String, actual: String },
}

/// Proof that the schedule read back from disk is valid and equals the one
/// derived from the run's inputs. The driver takes only this type.
#[derive(Debug, Clone)]
pub struct VerifiedSpsaSchedule {
    artifact: SpsaScheduleArtifact,
}

impl VerifiedSpsaSchedule {
    pub fn verify_written(
        expected: &SpsaScheduleArtifact,
        written: SpsaScheduleArtifact,
    ) -> Result<Self, SpsaPreflightError> {
        expected.validate()?;
        written.validate()?;
        if &written != expected {
            return Err(SpsaPreflightError::WrittenScheduleMismatch);
        }
        Ok(Self { artifact: written })
    }

    #[must_use]
    pub fn artifact(&self) -> &SpsaScheduleArtifact {
        &self.artifact
    }
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum SpsaPreflightError {
    #[error("SPSA schedule is invalid: {0}")]
    InvalidSchedule(#[from] SpsaError),
    #[error("written SPSA schedule does not exactly match the schedule derived from run inputs")]
    WrittenScheduleMismatch,
}

#[cfg(test)]
mod tests {
    use colosseum_core::{SpsaEndSpec, SpsaScheduleArtifact};

    use super::*;

    fn inspection(options: Vec<UciOptionSchema>) -> EngineInspection {
        EngineInspection {
            name: Some("fixture".into()),
            author: None,
            options,
            diagnostics: Vec::new(),
        }
    }

    fn parameter(initial: i64, min: i64, max: i64, c_end: f64) -> SpsaTuneParameter {
        SpsaTuneParameter {
            name: "Hash".into(),
            initial,
            min,
            max,
            c_end,
        }
    }

    fn bind(parameter: SpsaTuneParameter) -> SpsaBoundTune {
        SpsaTune {
            parameters: vec![parameter],
        }
        .bind_live_schema(&inspection(vec![UciOptionSchema::Spin {
            name: "Hash".into(),
            default: 16,
            min: 1,
            max: 1024,
        }]))
        .unwrap()
    }

    #[test]
    fn run_settings_default_to_useful_production_values_without_becoming_minima() {
        let defaults = SpsaRunSettings::default();
        assert_eq!(defaults.iterations, DEFAULT_SPSA_ITERATIONS);
        assert_eq!(
            defaults.games_per_iteration,
            DEFAULT_SPSA_GAMES_PER_ITERATION
        );
        assert_eq!(defaults.pairs_per_iteration(), 16);

        let short = SpsaRunSettings::new(1, 2).unwrap();
        assert_eq!(short.iterations, 1);
        assert_eq!(short.games_per_iteration, 2);
        assert_eq!(short.pairs_per_iteration(), 1);
    }

    #[test]
    fn run_settings_reject_only_non_executable_iteration_or_pair_counts() {
        assert_eq!(
            SpsaRunSettings::new(0, 2),
            Err(SpsaRunSettingsError::ZeroIterations)
        );
        assert_eq!(
            SpsaRunSettings::new(1, 0),
            Err(SpsaRunSettingsError::ZeroGamesPerIteration)
        );
        assert_eq!(
            SpsaRunSettings::new(1, 3),
            Err(SpsaRunSettingsError::IncompleteColourPair {
                games_per_iteration: 3
            })
        );
    }

    fn schedule(seed: u64) -> SpsaScheduleArtifact {
        SpsaScheduleArtifact::derive(
            100,
            0.01,
            seed,
            &[SpsaEndSpec {
                name: "Tempo".into(),
                min: -100,
                max: 100,
                c_end: 1.0,
            }],
        )
        .unwrap()
    }

    #[test]
    fn verified_token_requires_the_written_schedule_to_match_resolved_inputs() {
        let expected = schedule(7);
        let verified = VerifiedSpsaSchedule::verify_written(&expected, expected.clone()).unwrap();
        assert_eq!(verified.artifact(), &expected);
        assert_eq!(
            VerifiedSpsaSchedule::verify_written(&expected, schedule(8)).unwrap_err(),
            SpsaPreflightError::WrittenScheduleMismatch
        );
    }

    #[test]
    fn application_state_owns_complete_iteration_commit_and_exact_resume() {
        let artifact = schedule(7);
        let verified = VerifiedSpsaSchedule::verify_written(&artifact, artifact.clone()).unwrap();
        let settings = SpsaRunSettings::new(100, 2).unwrap();
        let mut state =
            SpsaTuningState::resume(verified.clone(), settings, vec![0.0], &[]).unwrap();
        let prepared = state.prepare_next().unwrap().unwrap();
        assert!(matches!(
            state.commit_iteration(prepared.clone(), 0, None, 0),
            Err(SpsaDriverPolicyError::IncompleteMiniMatch { .. })
        ));
        let score = SpsaMiniMatchScore {
            plus_wins: 1,
            plus_losses: 0,
            draws: 1,
            difference: 1,
        };
        let SpsaIterationTransition::Committed(update) =
            state.commit_iteration(prepared, 1, Some(score), 0).unwrap()
        else {
            panic!("fault-free complete mini-match must commit")
        };
        assert_eq!(state.completed_iterations(), 1);
        assert_eq!(state.centers(), update.centers_after);

        let resumed = SpsaTuningState::resume(verified, settings, vec![0.0], &[update]).unwrap();
        assert_eq!(resumed.completed_iterations(), 1);
        assert_eq!(resumed.centers(), state.centers());
        assert_eq!(
            resumed.prepare_next().unwrap().unwrap().iteration,
            1,
            "resume must continue the exact RNG iteration"
        );
    }

    #[test]
    fn run_settings_give_the_centre_under_the_arms_from_the_overlap() {
        let synchronous = SpsaRunSettings::new(10, 4).unwrap();
        assert_eq!(synchronous.overlap, 0);
        assert_eq!(SpsaRunSettings::default().overlap, 1);
        // The smallest overlap, at least 1, with twice the slots' games ahead.
        for (games, slots, overlap) in [
            (30, 15, 1),
            (32, 14, 1),
            (32, 1, 1),
            (16, 15, 2),
            (8, 15, 4),
            (2, 15, 15),
            (30, 30, 2),
            (64, 30, 1),
            (32, 60, 4),
        ] {
            assert_eq!(
                spsa_default_overlap(games, slots),
                overlap,
                "{games} x {slots}"
            );
            assert!(u64::from(overlap) * u64::from(games) >= 2 * u64::from(slots));
        }
        let overlapped = synchronous.with_overlap(2);
        assert_eq!(
            (0..5)
                .map(|k| overlapped.center_updates(k))
                .collect::<Vec<_>>(),
            [0, 0, 0, 1, 2]
        );
        assert_eq!(synchronous.center_updates(7), 7);
    }

    fn two_knob_schedule(iterations: u32) -> SpsaScheduleArtifact {
        SpsaScheduleArtifact::derive(
            iterations,
            0.05,
            11,
            &[
                SpsaEndSpec {
                    name: "Tempo".into(),
                    min: -100,
                    max: 100,
                    c_end: 2.0,
                },
                SpsaEndSpec {
                    name: "Reduction".into(),
                    min: 0,
                    max: 40,
                    c_end: 1.0,
                },
            ],
        )
        .unwrap()
    }

    fn score_of(difference: i32, games: u32) -> SpsaMiniMatchScore {
        let decisive = difference.unsigned_abs();
        let (plus_wins, plus_losses) = if difference >= 0 {
            (decisive, 0)
        } else {
            (0, decisive)
        };
        SpsaMiniMatchScore {
            plus_wins,
            plus_losses,
            draws: games - decisive,
            difference,
        }
    }

    #[test]
    fn an_overlapped_state_prepares_within_its_window_and_commits_only_in_order() {
        let artifact = two_knob_schedule(20);
        let verified = VerifiedSpsaSchedule::verify_written(&artifact, artifact.clone()).unwrap();
        let settings = SpsaRunSettings::new(20, 4).unwrap().with_overlap(2);
        let knobs = artifact
            .knobs
            .iter()
            .map(|knob| knob.knob().unwrap())
            .collect::<Vec<_>>();
        let start = vec![10.0, 20.0];
        let independent = |iteration: u32, centers: &[f64]| {
            prepare_iteration(artifact.schedule, 11, iteration, centers, &knobs).unwrap()
        };
        let mut state = SpsaTuningState::resume(verified, settings, start.clone(), &[]).unwrap();

        // Iterations 0, 1 and 2 play on the start; 3 has no centre yet.
        for iteration in 0..3 {
            assert_eq!(
                state.prepare(iteration).unwrap().unwrap(),
                independent(iteration, &start)
            );
        }
        assert_eq!(
            state.prepare(3),
            Err(SpsaDriverPolicyError::BeyondOverlapWindow {
                iteration: 3,
                completed: 0,
                overlap: 2,
            })
        );
        let one = state.prepare(1).unwrap().unwrap();
        assert_eq!(
            state.commit_iteration(one, 2, Some(score_of(2, 4)), 0),
            Err(SpsaDriverPolicyError::OutOfOrderCommit {
                expected: 0,
                actual: 1,
            })
        );
        let wrong_centre = independent(0, &[11.0, 20.0]);
        assert_eq!(
            state.commit_iteration(wrong_centre, 2, Some(score_of(2, 4)), 0),
            Err(SpsaDriverPolicyError::PreparedIterationMismatch { iteration: 0 })
        );
        assert_eq!(state.completed_iterations(), 0);

        let zero = state.prepare(0).unwrap().unwrap();
        let SpsaIterationTransition::Committed(update) = state
            .commit_iteration(zero, 2, Some(score_of(2, 4)), 0)
            .unwrap()
        else {
            panic!("a scored iteration commits");
        };
        assert_eq!(update.centers_before, start);
        assert_eq!(
            state.prepare(0),
            Err(SpsaDriverPolicyError::IterationAlreadyCommitted {
                iteration: 0,
                completed: 1,
            })
        );
        // Iteration 3 plays on the centre after one update; 4 has none yet.
        assert_eq!(
            state.prepare(3).unwrap().unwrap(),
            independent(3, &update.centers_after)
        );
        assert!(matches!(
            state.prepare(4),
            Err(SpsaDriverPolicyError::BeyondOverlapWindow { iteration: 4, .. })
        ));
        assert_eq!(state.prepare(20), Ok(None));
    }

    /// Every iteration is prepared as early as the window allows, and the
    /// commits must match the recurrence computed here from the core functions.
    #[test]
    fn an_overlapped_state_commits_the_recurrence_and_resumes_it_exactly() {
        const ITERATIONS: u32 = 30;
        const GAMES: u32 = 6;
        let artifact = two_knob_schedule(ITERATIONS);
        let verified = VerifiedSpsaSchedule::verify_written(&artifact, artifact.clone()).unwrap();
        let knobs = artifact
            .knobs
            .iter()
            .map(|knob| knob.knob().unwrap())
            .collect::<Vec<_>>();
        let scores = (0..ITERATIONS)
            .map(|k| [3, -2, 0, 6, -6, 1, -1][k as usize % 7])
            .collect::<Vec<i32>>();
        let start = vec![-95.0, 3.0];
        for overlap in [0, 1, 2, 5] {
            // theta[j+1] = clamp(theta[j] + c r D delta), with the arms of j on
            // theta[max(0, j - L)].
            let mut theta = vec![start.clone()];
            for k in 0..ITERATIONS {
                let under_arms = &theta[k.saturating_sub(overlap) as usize];
                let prepared =
                    prepare_iteration(artifact.schedule, 11, k, under_arms, &knobs).unwrap();
                let next =
                    update_centers(&theta[k as usize], &knobs, &prepared, scores[k as usize])
                        .unwrap();
                theta.push(next);
            }

            let settings = SpsaRunSettings::new(ITERATIONS, GAMES)
                .unwrap()
                .with_overlap(overlap);
            let mut state =
                SpsaTuningState::resume(verified.clone(), settings, start.clone(), &[]).unwrap();
            let mut ahead = std::collections::BTreeMap::new();
            let mut history = Vec::new();
            for k in 0..ITERATIONS {
                // Prepare all the window allows, as the driver does.
                for j in k..=(k + overlap).min(ITERATIONS - 1) {
                    ahead
                        .entry(j)
                        .or_insert_with(|| state.prepare(j).unwrap().unwrap());
                }
                let prepared = ahead.remove(&k).unwrap();
                // The scores are fixed, so the centres agree at any lag and
                // only the arms show which centre was used.
                let under_arms = &theta[k.saturating_sub(overlap) as usize];
                assert_eq!(
                    prepared,
                    prepare_iteration(artifact.schedule, 11, k, under_arms, &knobs).unwrap()
                );
                if under_arms != &theta[k as usize] {
                    assert_ne!(
                        prepared,
                        prepare_iteration(artifact.schedule, 11, k, &theta[k as usize], &knobs)
                            .unwrap(),
                        "L={overlap} k={k}: arms on the newest centre"
                    );
                }
                let SpsaIterationTransition::Committed(update) = state
                    .commit_iteration(
                        prepared,
                        GAMES / 2,
                        Some(score_of(scores[k as usize], GAMES)),
                        0,
                    )
                    .unwrap()
                else {
                    panic!("a scored iteration commits");
                };
                assert_eq!(
                    update.centers_before, theta[k as usize],
                    "L={overlap} k={k}"
                );
                assert_eq!(
                    update.centers_after,
                    theta[k as usize + 1],
                    "L={overlap} k={k}"
                );
                history.push(update);
            }
            assert_eq!(state.centers(), theta[ITERATIONS as usize]);
            let resumed =
                SpsaTuningState::resume(verified.clone(), settings, start.clone(), &history)
                    .unwrap();
            assert_eq!(resumed.centers(), state.centers());
            // Another overlap gives other arms, so the history is refused.
            if overlap > 0 {
                assert!(matches!(
                    SpsaTuningState::resume(
                        verified.clone(),
                        settings.with_overlap(0),
                        start.clone(),
                        &history
                    ),
                    Err(SpsaDriverPolicyError::HistoryMismatch { .. })
                ));
            }
        }
    }

    #[test]
    fn application_state_never_turns_an_engine_fault_into_a_gradient() {
        let artifact = schedule(7);
        let verified = VerifiedSpsaSchedule::verify_written(&artifact, artifact.clone()).unwrap();
        let settings = SpsaRunSettings::new(100, 2).unwrap();
        let mut state = SpsaTuningState::resume(verified, settings, vec![0.0], &[]).unwrap();
        let prepared = state.prepare_next().unwrap().unwrap();
        assert!(matches!(
            state.commit_iteration(
                prepared.clone(),
                1,
                Some(SpsaMiniMatchScore {
                    plus_wins: 1,
                    plus_losses: 0,
                    draws: 1,
                    difference: 1,
                }),
                1,
            ),
            Err(SpsaDriverPolicyError::FaultedGradientSupplied { iteration: 0 })
        ));
        let SpsaIterationTransition::Invalid(invalid) =
            state.commit_iteration(prepared, 1, None, 1).unwrap()
        else {
            panic!("engine fault must invalidate")
        };
        assert_eq!(invalid.centers_before, [0.0]);
        assert_eq!(state.centers(), [0.0]);
        assert_eq!(state.completed_iterations(), 0);
        assert!(matches!(
            state.prepare_next(),
            Err(SpsaDriverPolicyError::TuneAlreadyInvalid)
        ));
    }

    #[test]
    fn tune_binding_preserves_parameter_order_and_the_advertised_spin_schema() {
        let tune = SpsaTune {
            parameters: vec![
                SpsaTuneParameter {
                    name: "Reduction".into(),
                    initial: 12,
                    min: 0,
                    max: 64,
                    c_end: 0.5,
                },
                SpsaTuneParameter {
                    name: "Aspiration".into(),
                    initial: 20,
                    min: 1,
                    max: 128,
                    c_end: 1.25,
                },
            ],
        };
        let bound = tune
            .bind_live_schema(&inspection(vec![
                UciOptionSchema::Spin {
                    name: "Aspiration".into(),
                    default: 16,
                    min: 0,
                    max: 256,
                },
                UciOptionSchema::Spin {
                    name: "Reduction".into(),
                    default: 8,
                    min: 0,
                    max: 128,
                },
            ]))
            .unwrap();
        assert_eq!(
            bound
                .parameters
                .iter()
                .map(|parameter| parameter.parameter.name.as_str())
                .collect::<Vec<_>>(),
            ["Reduction", "Aspiration"]
        );
        assert_eq!(bound.parameters[0].advertised.default, 8);
        assert_eq!(bound.initial_centers(), [12.0, 20.0]);
        assert_eq!(
            bound
                .end_specs()
                .into_iter()
                .map(|spec| spec.name)
                .collect::<Vec<_>>(),
            ["Reduction", "Aspiration"]
        );
    }

    #[test]
    fn configuration_audit_rejects_duplicate_unmeasurable_and_out_of_range_vectors() {
        assert_eq!(
            SpsaTune {
                parameters: vec![parameter(16, 1, 1024, 1.0), parameter(16, 1, 1024, 1.0)]
            }
            .audit_configuration(),
            Err(SpsaTuneAuditError::DuplicateParameter {
                name: "Hash".into()
            })
        );
        assert_eq!(
            SpsaTune {
                parameters: vec![parameter(16, 32, 32, 1.0)]
            }
            .audit_configuration(),
            Err(SpsaTuneAuditError::InvalidTuningBounds {
                name: "Hash".into(),
                min: 32,
                max: 32,
            })
        );
        assert_eq!(
            SpsaTune {
                parameters: vec![parameter(16, 32, 64, 1.0)]
            }
            .audit_configuration(),
            Err(SpsaTuneAuditError::InitialOutsideTuningBounds {
                name: "Hash".into(),
                initial: 16,
                min: 32,
                max: 64,
            })
        );
        assert_eq!(
            SpsaTune {
                parameters: vec![parameter(16, 1, 1024, 0.499_999)]
            }
            .audit_configuration(),
            Err(SpsaTuneAuditError::PerturbationRoundsToZero {
                name: "Hash".into(),
                c_end: 0.499_999,
            })
        );
        assert_eq!(
            bind(parameter(1025, 1, 1025, 1.0)).audit(),
            Err(SpsaTuneAuditError::ValueOutsideAdvertisedRange {
                name: "Hash".into(),
                field: "initial",
                value: 1025,
                advertised_min: 1,
                advertised_max: 1024,
            })
        );
        assert_eq!(
            bind(parameter(16, 0, 1024, 1.0)).audit(),
            Err(SpsaTuneAuditError::ValueOutsideAdvertisedRange {
                name: "Hash".into(),
                field: "min",
                value: 0,
                advertised_min: 1,
                advertised_max: 1024,
            })
        );
        assert!(bind(parameter(16, 1, 1024, 0.5)).audit().is_ok());
    }

    #[test]
    fn configuration_audit_records_default_and_rail_warnings_without_refusal() {
        let audit = bind(parameter(1, 1, 1024, 1.0)).audit().unwrap();
        assert_eq!(
            audit.warnings,
            vec![
                SpsaTuneWarning::InitialDiffersFromEngineDefault {
                    name: "Hash".into(),
                    initial: 1,
                    advertised_default: 16,
                },
                SpsaTuneWarning::InitialOnLowerRail {
                    name: "Hash".into(),
                    initial: 1,
                    rail: 1,
                },
            ]
        );
    }

    #[test]
    fn final_window_result_is_horizon_frozen_rounded_and_hash_gated() {
        let bound = bind(parameter(16, 1, 1024, 1.0));
        let settings = SpsaRunSettings::new(10, 2).unwrap();
        let schedule =
            SpsaScheduleArtifact::derive(settings.iterations, 0.002, 7, &bound.end_specs())
                .unwrap();
        let mut history = (0..7)
            .map(|iteration| SpsaCenterSample {
                iteration,
                centers: vec![16.0],
            })
            .collect::<Vec<_>>();
        let window = SpsaEstimatorPolicy::TailWindowMean { percent: 30 };
        assert!(matches!(
            bound.result_from_centers("0".repeat(64), &schedule, settings, window, &history),
            Err(SpsaTuneResultError::FinalWindowNotReached {
                start_iteration: 7,
                completed_iterations: 7,
            })
        ));
        // The final centre needs no window, so it exists from iteration 1 on.
        let early = bound
            .result_from_centers(
                "0".repeat(64),
                &schedule,
                settings,
                SpsaEstimatorPolicy::FinalCenter,
                &history,
            )
            .unwrap();
        assert_eq!(early.estimator, SpsaEstimator::FinalCenter { iteration: 6 });
        assert_eq!(early.completed_iterations, 7);

        for (iteration, center) in [(7, 10.0), (8, 11.0), (9, 13.5)] {
            history.push(SpsaCenterSample {
                iteration,
                centers: vec![center],
            });
        }
        let result = bound
            .result_from_centers("0".repeat(64), &schedule, settings, window, &history)
            .unwrap();
        let SpsaEstimator::TailWindowMean(recorded) = &result.estimator else {
            panic!("expected a tail-window mean, got {:?}", result.estimator);
        };
        assert_eq!(recorded.start_iteration, 7);
        assert_eq!(recorded.planned_samples, 3);
        assert_eq!(recorded.samples_used, 3);
        assert_eq!(result.parameters[0].estimate, 11.5);
        assert_eq!(result.parameters[0].tuned, 12);

        let final_center = bound
            .result_from_centers(
                "0".repeat(64),
                &schedule,
                settings,
                SpsaEstimatorPolicy::FinalCenter,
                &history,
            )
            .unwrap();
        assert_eq!(
            final_center.estimator,
            SpsaEstimator::FinalCenter { iteration: 9 }
        );
        assert_eq!(final_center.parameters[0].estimate, 13.5);
        assert_eq!(final_center.parameters[0].tuned, 14);
        assert_eq!(final_center.schema_version, SPSA_TUNE_RESULT_SCHEMA_VERSION);

        assert!(matches!(
            bound.result_from_centers(
                "0".repeat(64),
                &schedule,
                settings,
                SpsaEstimatorPolicy::FinalCenter,
                &[],
            ),
            Err(SpsaTuneResultError::NoCompletedIteration)
        ));
        assert_eq!(
            result
                .verify_gate_identity("0".repeat(64), false)
                .unwrap()
                .status,
            SpsaGateHashStatus::Verified
        );
        assert!(matches!(
            result.verify_gate_identity("1".repeat(64), false),
            Err(SpsaTuneResultError::ExecutableHashMismatch { .. })
        ));
        assert_eq!(
            result
                .verify_gate_identity("1".repeat(64), true)
                .unwrap()
                .status,
            SpsaGateHashStatus::MismatchOverridden
        );
    }

    #[test]
    fn tune_binding_rejects_empty_missing_and_non_spin_live_options() {
        let inspection = inspection(vec![UciOptionSchema::Check {
            name: "Use NNUE".into(),
            default: true,
        }]);
        assert_eq!(
            SpsaTune {
                parameters: Vec::new()
            }
            .bind_live_schema(&inspection),
            Err(SpsaTuneError::EmptyParameters)
        );
        let missing = SpsaTune {
            parameters: vec![SpsaTuneParameter {
                name: "Missing".into(),
                initial: 1,
                min: 0,
                max: 2,
                c_end: 0.5,
            }],
        };
        assert_eq!(
            missing.bind_live_schema(&inspection),
            Err(SpsaTuneError::OptionNotAdvertised {
                name: "Missing".into()
            })
        );
        let non_spin = SpsaTune {
            parameters: vec![SpsaTuneParameter {
                name: "Use NNUE".into(),
                initial: 1,
                min: 0,
                max: 2,
                c_end: 0.5,
            }],
        };
        assert_eq!(
            non_spin.bind_live_schema(&inspection),
            Err(SpsaTuneError::OptionIsNotSpin {
                name: "Use NNUE".into(),
                advertised_kind: "check"
            })
        );
    }
}
