//! Long-lived, pair-atomic SPSA execution adapter.
//!
//! The CLI process and parsed opening set remain alive across the complete
//! tune, and each slot keeps its engines between games unless the run asks
//! for fresh processes (`--engine-processes per-game`). Only a complete,
//! fault-free mini-match advances the floating centre vector and becomes a
//! durable iteration. With an overlap `L`, games of up to `L + 1` iterations
//! run at once; iterations still commit whole and in order.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use colosseum_application::{
    CompletePair, SpsaIterationTransition, SpsaMiniMatchScore, SpsaRunSettings, SpsaTuningState,
    VerifiedSpsaSchedule,
};
use colosseum_core::{PairGameResult, SpsaIteration};
use colosseum_engine::{GameFault, GameSlotCpuAllocation};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cancellation::Cancellation;
use crate::match_runner::{
    FaultPolicy, MatchError, MatchExecutionPlan, MatchFaultCounts, MatchGame, PairGameSettings,
    Slots, SlotsEnded, play_pair_game, record_fault, run_on_slots,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpsaStatus {
    Completed,
    /// Stopped on request, at the last committed iteration: a mini-match the
    /// stop abandoned counts for nothing. The stored horizon is untouched, so
    /// the same run directory resumes where it left off.
    Cancelled,
    Invalid,
}

/// A committed iteration as the observer receives it, once: the centres before
/// and after, the two arm vectors with their gains, the pair score and its
/// faults. Only its [`SpsaIterationSummary`] outlives the call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaCommittedIteration {
    /// Zero-based schedule iteration.
    pub iteration: u32,
    pub centers_before: Vec<f64>,
    pub prepared: SpsaIteration,
    pub score: SpsaMiniMatchScore,
    pub centers_after: Vec<f64>,
    pub faults: MatchFaultCounts,
    pub games: SpsaJournalGames,
}

impl SpsaCommittedIteration {
    #[must_use]
    pub fn summary(&self) -> SpsaIterationSummary {
        SpsaIterationSummary {
            iteration: self.iteration,
            centers_after: self.centers_after.clone(),
            score: self.score,
            faults: self.faults,
            games: self.games,
        }
    }
}

/// What a tune keeps of a committed iteration: the centres it moved to, its
/// pair score and faults, and where its games are in the journal. The arm
/// vectors, perturbation signs, gains and the centres before are not kept:
/// the verified schedule and the previous centres give them again, and
/// storing them cost about 16 KB per iteration at 82 knobs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaIterationSummary {
    /// Zero-based schedule iteration.
    pub iteration: u32,
    pub centers_after: Vec<f64>,
    pub score: SpsaMiniMatchScore,
    pub faults: MatchFaultCounts,
    pub games: SpsaJournalGames,
}

/// An iteration that completed but may not update SPSA, as the observer
/// receives it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaInvalidIteration {
    /// Zero-based schedule iteration that completed but may not update SPSA.
    pub iteration: u32,
    pub centers_before: Vec<f64>,
    pub prepared: SpsaIteration,
    pub faults: MatchFaultCounts,
    pub reason: String,
    pub games: SpsaJournalGames,
}

impl SpsaInvalidIteration {
    #[must_use]
    pub fn summary(&self) -> SpsaInvalidSummary {
        SpsaInvalidSummary {
            iteration: self.iteration,
            faults: self.faults,
            reason: self.reason.clone(),
            games: self.games,
        }
    }
}

/// What a tune keeps of the iteration that invalidated it, which stood on the
/// last committed centres.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpsaInvalidSummary {
    pub iteration: u32,
    pub faults: MatchFaultCounts,
    pub reason: String,
    pub games: SpsaJournalGames,
}

/// Where an iteration's games are: the lines of the run's `games.jsonl` whose
/// game numbers run from `first` to `last`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpsaJournalGames {
    pub first: u32,
    pub last: u32,
}

impl SpsaJournalGames {
    /// The game numbers of zero-based `iteration`.
    fn of(iteration: u32, settings: SpsaRunSettings) -> Result<Self, SpsaDriverError> {
        let games = settings
            .pairs_per_iteration()
            .checked_mul(2)
            .ok_or(SpsaDriverError::PairIdentityOverflow)?;
        let first = iteration
            .checked_mul(games)
            .and_then(|value| value.checked_add(1))
            .ok_or(SpsaDriverError::PairIdentityOverflow)?;
        Ok(Self {
            first,
            last: first + games - 1,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpsaCheckpoint {
    pub completed_iterations: Vec<SpsaIterationSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invalid_iteration: Option<SpsaInvalidSummary>,
}

/// Every engine fault a tune has committed, the invalid iteration's included.
#[must_use]
pub fn tune_faults(
    completed: &[SpsaIterationSummary],
    invalid: Option<&SpsaInvalidSummary>,
) -> MatchFaultCounts {
    let mut faults = MatchFaultCounts::default();
    for iteration in completed {
        faults.absorb(iteration.faults);
    }
    if let Some(invalid) = invalid {
        faults.absorb(invalid.faults);
    }
    faults
}

/// A tune rebuilt from its journal: a summary per committed iteration, and the
/// last one in full for the reports that show its gains.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpsaReplay {
    pub completed_iterations: Vec<SpsaIterationSummary>,
    pub last: Option<SpsaCommittedIteration>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpsaDriverReport {
    pub status: SpsaStatus,
    pub settings: SpsaRunSettings,
    pub completed_iterations: Vec<SpsaIterationSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invalid_iteration: Option<SpsaInvalidSummary>,
    pub final_centers: Vec<f64>,
}

/// Receives each finished iteration with its games, once. The driver keeps only
/// the summary afterwards, so what it holds is bounded by the iteration in
/// flight, not by the length of the tune.
pub trait SpsaObserver: Send + Sync {
    fn iteration_committed(
        &self,
        iteration: &SpsaCommittedIteration,
        pairs: &[CompletePair<MatchGame>],
    ) -> Result<(), String>;
    fn iteration_invalid(
        &self,
        iteration: &SpsaInvalidIteration,
        pairs: &[CompletePair<MatchGame>],
    ) -> Result<(), String>;
}

#[derive(Clone)]
pub struct SpsaDriverRequest {
    pub schedule: VerifiedSpsaSchedule,
    pub settings: SpsaRunSettings,
    pub initial_centers: Vec<f64>,
    pub base_engine: colosseum_application::EngineLaunchSpec,
    pub game_settings: PairGameSettings,
    pub execution: MatchExecutionPlan,
    /// When engine faults void the tune. A forfeit within it is scored as the
    /// loss it is and moves the gradient like any other result.
    pub fault_policy: FaultPolicy,
    pub checkpoint: SpsaCheckpoint,
    pub progress: SpsaProgress,
    /// Stop cleanly once this many iterations are committed. This is a request
    /// about this invocation, never a change to the stored horizon.
    pub stop_after_iteration: Option<u32>,
    pub cancellation: Cancellation,
    pub observer: Option<Arc<dyn SpsaObserver>>,
}

impl std::fmt::Debug for SpsaDriverRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SpsaDriverRequest")
            .field("settings", &self.settings)
            .field("initial_centers", &self.initial_centers)
            .field(
                "completed_iterations",
                &self.checkpoint.completed_iterations.len(),
            )
            .field("progress", &self.progress.snapshot())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default)]
pub struct SpsaProgress {
    completed_iterations: Arc<AtomicU32>,
    completed_pairs: Arc<AtomicU32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SpsaProgressSnapshot {
    pub completed_iterations: u32,
    pub completed_pairs: u32,
}

impl SpsaProgress {
    #[must_use]
    pub fn snapshot(&self) -> SpsaProgressSnapshot {
        SpsaProgressSnapshot {
            completed_iterations: self.completed_iterations.load(Ordering::Relaxed),
            completed_pairs: self.completed_pairs.load(Ordering::Relaxed),
        }
    }

    fn initialize(&self, completed_iterations: u32, completed_pairs: u32) {
        self.completed_iterations
            .store(completed_iterations, Ordering::Relaxed);
        self.completed_pairs
            .store(completed_pairs, Ordering::Relaxed);
    }
}

pub async fn run_spsa(request: SpsaDriverRequest) -> Result<SpsaDriverReport, SpsaDriverError> {
    run_spsa_with(request, |number, slot, settings| async move {
        play_pair_game(number, &slot, &settings).await
    })
    .await
}

/// An iteration some of whose games have been launched and which is not
/// committed yet: the arms its games play, and its pairs as they complete.
struct BegunIteration {
    prepared: SpsaIteration,
    game_settings: Arc<PairGameSettings>,
    pairs: BTreeMap<u32, CompletePair<MatchGame>>,
}

/// What the tune's one slot loop keeps between games. Its games are held
/// only until their iteration commits, so what it holds is bounded by the
/// iterations in flight, at most `L + 1` of them.
struct TuneLoop {
    state: SpsaTuningState,
    /// The next game to launch, by number, counting from one.
    next_game: u32,
    /// Iterations begun and not committed, by iteration.
    begun: BTreeMap<u32, BegunIteration>,
    /// The first game of each pair to finish, until its other game does.
    halves: BTreeMap<u32, MatchGame>,
    completed_iterations: Vec<SpsaIterationSummary>,
    /// Faults over every committed game, a resumed run's included: the
    /// allowance is judged over the whole tune.
    run_faults: MatchFaultCounts,
}

/// What the loop reads and never changes.
struct TuneContext<'a> {
    settings: SpsaRunSettings,
    games_per_iteration: u32,
    last_game: u32,
    artifact: &'a colosseum_core::SpsaScheduleArtifact,
    base_engine: &'a colosseum_application::EngineLaunchSpec,
    game_settings: &'a PairGameSettings,
    fault_policy: FaultPolicy,
    progress: &'a SpsaProgress,
    stop_after_iteration: Option<u32>,
    cancellation: &'a Cancellation,
    observer: Option<&'a Arc<dyn SpsaObserver>>,
}

/// Why the loop ended before it drained.
enum TuneEnd {
    /// The fault allowance voided the tune at this iteration's commit.
    Invalid(SpsaInvalidSummary),
    Failed(SpsaDriverError),
}

impl From<SpsaDriverError> for TuneEnd {
    fn from(error: SpsaDriverError) -> Self {
        Self::Failed(error)
    }
}

impl From<colosseum_application::SpsaDriverPolicyError> for TuneEnd {
    fn from(error: colosseum_application::SpsaDriverPolicyError) -> Self {
        Self::Failed(error.into())
    }
}

impl TuneLoop {
    /// The next game to launch, or `None` when none may be now.
    ///
    /// Games are launched in number order. A game of iteration `k` waits
    /// until iteration `k − L − 1` is committed, the centre its arms stand
    /// on. A staged stop launches no game of its iteration or later; an
    /// interrupt, or a spent unit budget, launches no game of an iteration
    /// that has not begun, while one that has begun is launched to its last
    /// game, since only a whole mini-match counts.
    fn next_game(
        &mut self,
        context: &TuneContext<'_>,
    ) -> Result<Option<(u32, Arc<PairGameSettings>)>, TuneEnd> {
        if self.next_game > context.last_game {
            return Ok(None);
        }
        let iteration = (self.next_game - 1) / context.games_per_iteration;
        if context
            .stop_after_iteration
            .is_some_and(|limit| iteration >= limit)
        {
            return Ok(None);
        }
        if context.settings.center_updates(iteration) > self.state.completed_iterations() {
            return Ok(None);
        }
        if (self.next_game - 1).is_multiple_of(context.games_per_iteration) {
            if context.cancellation.stopping() {
                return Ok(None);
            }
            let prepared = self
                .state
                .prepare(iteration)?
                .ok_or(SpsaDriverError::CheckpointBeyondHorizon)?;
            let (plus, minus) = arm_launches(context.base_engine, context.artifact, &prepared)?;
            let mut game_settings = context.game_settings.clone();
            game_settings.engine_a = plus;
            game_settings.engine_b = minus;
            self.begun.insert(
                iteration,
                BegunIteration {
                    prepared,
                    game_settings: Arc::new(game_settings),
                    pairs: BTreeMap::new(),
                },
            );
        }
        let game_settings = self
            .begun
            .get(&iteration)
            .map(|begun| Arc::clone(&begun.game_settings))
            .ok_or(SpsaDriverError::CheckpointMismatch { iteration })?;
        let number = self.next_game;
        self.next_game += 1;
        Ok(Some((number, game_settings)))
    }

    /// Take a finished game. The two games of a pair may run at once on
    /// different slots, so a pair is reassembled by identity; each iteration
    /// whose pairs are all in commits once every iteration before it has.
    fn game_finished(&mut self, game: MatchGame, context: &TuneContext<'_>) -> Result<(), TuneEnd> {
        let pair_id = game.number.div_ceil(2);
        let Some(other) = self.halves.remove(&pair_id) else {
            self.halves.insert(pair_id, game);
            return Ok(());
        };
        let (first, second) = if other.number < game.number {
            (other, game)
        } else {
            (game, other)
        };
        context
            .progress
            .completed_pairs
            .fetch_add(1, Ordering::Relaxed);
        let pairs_per_iteration = context.settings.pairs_per_iteration();
        let iteration = (pair_id - 1) / pairs_per_iteration;
        let begun = self
            .begun
            .get_mut(&iteration)
            .ok_or(SpsaDriverError::CheckpointMismatch { iteration })?;
        let replaced = begun.pairs.insert(
            pair_id,
            CompletePair {
                pair_id,
                first,
                second,
            },
        );
        if replaced.is_some() {
            return Err(SpsaDriverError::CheckpointMismatch { iteration }.into());
        }
        while let Some(entry) = self.begun.first_entry() {
            if entry.get().pairs.len() != pairs_per_iteration as usize {
                break;
            }
            let iteration = *entry.key();
            let begun = entry.remove();
            self.commit(iteration, begun, context)?;
        }
        Ok(())
    }

    /// Commit the oldest uncommitted iteration from its whole mini-match, as
    /// the synchronous tune always has: the fault allowance judged over the
    /// committed games, the score, the update, then its games to the
    /// observer.
    fn commit(
        &mut self,
        iteration: u32,
        begun: BegunIteration,
        context: &TuneContext<'_>,
    ) -> Result<(), TuneEnd> {
        let pairs = begun.pairs.into_values().collect::<Vec<_>>();
        let faults = fault_counts(&pairs);
        if faults.infrastructure > 0 || pairs.iter().any(pair_is_unscorable) {
            return Err(SpsaDriverError::InfrastructureMiniMatch { iteration }.into());
        }
        self.run_faults.absorb(faults);
        let games_played = (u64::from(self.state.completed_iterations()) + 1)
            .saturating_mul(u64::from(context.games_per_iteration));
        if context.fault_policy.exceeded(self.run_faults, games_played) {
            let SpsaIterationTransition::Invalid(policy) = self.state.commit_iteration(
                begun.prepared,
                pairs.len() as u32,
                None,
                faults.engine_total().max(1),
            )?
            else {
                unreachable!("an engine fault cannot produce a committed update")
            };
            let invalid = SpsaInvalidIteration {
                iteration: policy.iteration,
                centers_before: policy.centers_before,
                prepared: policy.prepared,
                faults,
                reason: policy.reason,
                games: SpsaJournalGames::of(iteration, context.settings)?,
            };
            if let Some(observer) = context.observer {
                observer
                    .iteration_invalid(&invalid, &pairs)
                    .map_err(SpsaDriverError::Output)?;
            }
            return Err(TuneEnd::Invalid(invalid.summary()));
        }
        // Within the allowance a forfeit is a result: the game it ended is
        // scored as the loss it is and the gradient uses it.
        let score = score_mini_match(&pairs)?;
        let SpsaIterationTransition::Committed(update) =
            self.state
                .commit_iteration(begun.prepared, pairs.len() as u32, Some(score), 0)?
        else {
            unreachable!("a scored complete mini-match cannot invalidate")
        };
        let committed = SpsaCommittedIteration {
            iteration: update.iteration,
            centers_before: update.centers_before,
            prepared: update.prepared,
            score: update.score,
            centers_after: update.centers_after,
            faults,
            games: SpsaJournalGames::of(iteration, context.settings)?,
        };
        if let Some(observer) = context.observer {
            observer
                .iteration_committed(&committed, &pairs)
                .map_err(SpsaDriverError::Output)?;
        }
        // The observer committed the games to the journal; the driver keeps
        // the summary and lets the games go.
        drop(pairs);
        self.completed_iterations.push(committed.summary());
        context.cancellation.record_committed_unit();
        context
            .progress
            .completed_iterations
            .store(self.state.completed_iterations(), Ordering::Relaxed);
        Ok(())
    }
}

/// [`run_spsa`] with the game played by `play`, so a test can choose how
/// long each game takes and so in which order they finish.
///
/// The tune is one loop over its games, not one per iteration: a game takes
/// the lowest free slot as soon as the overlap allows it to start, whichever
/// iteration it belongs to. At overlap 0 a game of iteration `k + 1` may
/// start only once iteration `k` is committed, which is the synchronous tune.
async fn run_spsa_with<P, F>(
    request: SpsaDriverRequest,
    play: P,
) -> Result<SpsaDriverReport, SpsaDriverError>
where
    P: Fn(u32, GameSlotCpuAllocation, Arc<PairGameSettings>) -> F,
    F: std::future::Future<Output = MatchGame> + Send + 'static,
{
    let SpsaDriverRequest {
        schedule,
        settings,
        initial_centers,
        base_engine,
        game_settings,
        execution,
        fault_policy,
        checkpoint,
        progress,
        stop_after_iteration,
        cancellation,
        observer,
    } = request;
    if checkpoint.invalid_iteration.is_some() {
        return Err(SpsaDriverError::TerminalCheckpoint);
    }
    let artifact = schedule.artifact().clone();
    let state = resume_state(
        schedule,
        settings,
        initial_centers,
        &checkpoint.completed_iterations,
    )?;
    let completed_iterations = checkpoint.completed_iterations;
    let mut run_faults = MatchFaultCounts::default();
    for iteration in &completed_iterations {
        run_faults.absorb(iteration.faults);
    }
    let games_per_iteration = settings
        .pairs_per_iteration()
        .checked_mul(2)
        .ok_or(SpsaDriverError::PairIdentityOverflow)?;
    let last_game = settings
        .iterations
        .checked_mul(games_per_iteration)
        .ok_or(SpsaDriverError::PairIdentityOverflow)?;
    let resumed_iterations = state.completed_iterations();
    progress.initialize(
        resumed_iterations,
        resumed_iterations
            .checked_mul(settings.pairs_per_iteration())
            .ok_or(SpsaDriverError::PairIdentityOverflow)?,
    );
    let mut tune = TuneLoop {
        state,
        next_game: resumed_iterations * games_per_iteration + 1,
        begun: BTreeMap::new(),
        halves: BTreeMap::new(),
        completed_iterations,
        run_faults,
    };
    let context = TuneContext {
        settings,
        games_per_iteration,
        last_game,
        artifact: &artifact,
        base_engine: &base_engine,
        game_settings: &game_settings,
        fault_policy,
        progress: &progress,
        stop_after_iteration,
        cancellation: &cancellation,
        observer: observer.as_ref(),
    };
    let slots = Slots {
        pool: execution.slot_pool()?,
        concurrency: execution.concurrency,
        abandon: &cancellation,
    };
    let ended = run_on_slots(
        &mut tune,
        slots,
        |tune| tune.next_game(&context),
        |_, (number, game_settings), position| {
            play(number, execution.slots[position].clone(), game_settings)
        },
        |tune, game| tune.game_finished(game, &context),
        |error| TuneEnd::Failed(SpsaDriverError::Worker(error.to_string())),
    )
    .await;
    let status = match ended {
        Ok(SlotsEnded::Drained) => {
            // Every iteration that began was launched whole, so a drained
            // loop has committed all of them.
            if let Some((&iteration, begun)) = tune.begun.first_key_value() {
                return Err(SpsaDriverError::IncompleteMiniMatch {
                    iteration,
                    expected_pairs: settings.pairs_per_iteration(),
                    completed_pairs: begun.pairs.len() as u32,
                });
            }
            let completed = tune.state.completed_iterations();
            if completed == settings.iterations {
                SpsaStatus::Completed
            } else if cancellation.stopping()
                || stop_after_iteration.is_some_and(|limit| completed >= limit)
            {
                SpsaStatus::Cancelled
            } else {
                return Err(SpsaDriverError::LaunchStalled {
                    iteration: completed,
                });
            }
        }
        // A mini-match the stop abandoned counts for nothing; a resume plays
        // it again from its start.
        Ok(SlotsEnded::Abandoned) => SpsaStatus::Cancelled,
        Err(TuneEnd::Invalid(invalid)) => {
            return Ok(SpsaDriverReport {
                status: SpsaStatus::Invalid,
                settings,
                completed_iterations: tune.completed_iterations,
                invalid_iteration: Some(invalid),
                final_centers: tune.state.centers().to_vec(),
            });
        }
        Err(TuneEnd::Failed(error)) => return Err(error),
    };
    Ok(SpsaDriverReport {
        status,
        settings,
        completed_iterations: tune.completed_iterations,
        invalid_iteration: None,
        final_centers: tune.state.centers().to_vec(),
    })
}

/// Rebuild the committed iterations of a tune from their journalled games.
///
/// Nothing about an iteration is stored except its games. Its perturbation,
/// its gains and the centres it moved to are recomputed from the verified
/// schedule exactly as the driver computed them the first time, so a resumed
/// tune and a status report stand on the same arithmetic as the run that
/// wrote the games. An iteration whose games are not all present was cut by a
/// kill: it and anything after it are dropped, to be played again. What is
/// returned is the summaries and the last iteration in full; the games stay
/// in the journal. They are taken by value and let go as each iteration is
/// rebuilt, so a resumed tune does not carry the games it replayed.
pub fn replay_iterations(
    schedule: VerifiedSpsaSchedule,
    settings: SpsaRunSettings,
    initial_centers: Vec<f64>,
    mut iterations: std::collections::BTreeMap<u32, Vec<CompletePair<MatchGame>>>,
) -> Result<SpsaReplay, SpsaDriverError> {
    let mut state = SpsaTuningState::resume(schedule, settings, initial_centers, &[])?;
    let mut replay = SpsaReplay::default();
    for iteration in 0..settings.iterations {
        let Some(pairs) = iterations.remove(&iteration) else {
            break;
        };
        let pairs = pairs.as_slice();
        if pairs.len() != settings.pairs_per_iteration() as usize {
            break;
        }
        validate_pair_ids(iteration, settings, pairs)?;
        if let Some((game, reason)) = unusable_game(pairs) {
            return Err(SpsaDriverError::UnusableJournalGame {
                iteration,
                game,
                reason,
            });
        }
        let Some(prepared) = state.prepare_next()? else {
            return Err(SpsaDriverError::CheckpointBeyondHorizon);
        };
        let score = score_mini_match(pairs)?;
        let SpsaIterationTransition::Committed(update) =
            state.commit_iteration(prepared, pairs.len() as u32, Some(score), 0)?
        else {
            return Err(SpsaDriverError::CheckpointMismatch { iteration });
        };
        let committed = SpsaCommittedIteration {
            iteration: update.iteration,
            centers_before: update.centers_before,
            prepared: update.prepared,
            score: update.score,
            centers_after: update.centers_after,
            faults: fault_counts(pairs),
            games: SpsaJournalGames::of(iteration, settings)?,
        };
        replay.completed_iterations.push(committed.summary());
        replay.last = Some(committed);
    }
    Ok(replay)
}

fn arm_launches(
    base: &colosseum_application::EngineLaunchSpec,
    artifact: &colosseum_core::SpsaScheduleArtifact,
    prepared: &SpsaIteration,
) -> Result<
    (
        colosseum_application::EngineLaunchSpec,
        colosseum_application::EngineLaunchSpec,
    ),
    SpsaDriverError,
> {
    if artifact.knobs.len() != prepared.plus.len() || artifact.knobs.len() != prepared.minus.len() {
        return Err(SpsaDriverError::PreparedDimensionMismatch);
    }
    let base_label = base.label.clone().unwrap_or_else(|| {
        base.executable
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("engine")
            .to_owned()
    });
    let mut plus = base.clone();
    let mut minus = base.clone();
    plus.label = Some(format!("{base_label} [SPSA plus]"));
    minus.label = Some(format!("{base_label} [SPSA minus]"));
    for ((knob, plus_value), minus_value) in artifact
        .knobs
        .iter()
        .zip(&prepared.plus)
        .zip(&prepared.minus)
    {
        plus.options.insert(
            knob.name.clone(),
            colosseum_application::UciOptionValue::Spin(plus_value.sent),
        );
        minus.options.insert(
            knob.name.clone(),
            colosseum_application::UciOptionValue::Spin(minus_value.sent),
        );
    }
    Ok((plus, minus))
}

/// The tuning state after the summarised iterations, recomputed from their
/// scores: each iteration is prepared from the schedule again and must move
/// the centres exactly where its summary says they went.
fn resume_state(
    schedule: VerifiedSpsaSchedule,
    settings: SpsaRunSettings,
    initial_centers: Vec<f64>,
    summaries: &[SpsaIterationSummary],
) -> Result<SpsaTuningState, SpsaDriverError> {
    if summaries.len() > settings.iterations as usize {
        return Err(SpsaDriverError::CheckpointBeyondHorizon);
    }
    let mut state = SpsaTuningState::resume(schedule, settings, initial_centers, &[])?;
    for summary in summaries {
        let iteration = state.completed_iterations();
        let Some(prepared) = state.prepare_next()? else {
            return Err(SpsaDriverError::CheckpointBeyondHorizon);
        };
        let SpsaIterationTransition::Committed(update) = state.commit_iteration(
            prepared,
            settings.pairs_per_iteration(),
            Some(summary.score),
            0,
        )?
        else {
            return Err(SpsaDriverError::CheckpointMismatch { iteration });
        };
        if summary.iteration != iteration || update.centers_after != summary.centers_after {
            return Err(SpsaDriverError::CheckpointMismatch { iteration });
        }
    }
    Ok(state)
}

fn validate_pair_ids(
    iteration: u32,
    settings: SpsaRunSettings,
    pairs: &[CompletePair<MatchGame>],
) -> Result<(), SpsaDriverError> {
    let first = iteration
        .checked_mul(settings.pairs_per_iteration())
        .and_then(|value| value.checked_add(1))
        .ok_or(SpsaDriverError::PairIdentityOverflow)?;
    if pairs.len() != settings.pairs_per_iteration() as usize
        || pairs
            .iter()
            .enumerate()
            .any(|(offset, pair)| pair.pair_id != first + offset as u32)
    {
        return Err(SpsaDriverError::CheckpointMismatch { iteration });
    }
    Ok(())
}

fn score_mini_match(
    pairs: &[CompletePair<MatchGame>],
) -> Result<SpsaMiniMatchScore, SpsaDriverError> {
    let mut plus_wins = 0_u32;
    let mut plus_losses = 0_u32;
    let mut draws = 0_u32;
    for pair in pairs {
        for game in [&pair.first, &pair.second] {
            if !game.scorable {
                return Err(SpsaDriverError::UnscorableGame { game: game.number });
            }
            // The plus arm is engine A.
            match game.result_for_a() {
                PairGameResult::Win => plus_wins += 1,
                PairGameResult::Loss => plus_losses += 1,
                PairGameResult::Draw => draws += 1,
            }
        }
    }
    let difference = i32::try_from(plus_wins)
        .and_then(|wins| i32::try_from(plus_losses).map(|losses| wins - losses))
        .map_err(|_| SpsaDriverError::ScoreOverflow)?;
    Ok(SpsaMiniMatchScore {
        plus_wins,
        plus_losses,
        draws,
        difference,
    })
}

fn fault_counts(pairs: &[CompletePair<MatchGame>]) -> MatchFaultCounts {
    let mut counts = MatchFaultCounts::default();
    for pair in pairs {
        for game in [&pair.first, &pair.second] {
            record_fault(&mut counts, game.white, game.fault.as_ref());
        }
    }
    counts
}

/// The first game of a rebuilt iteration that no committed iteration can hold,
/// and why.
fn unusable_game(pairs: &[CompletePair<MatchGame>]) -> Option<(u32, &'static str)> {
    pairs
        .iter()
        .flat_map(|pair| [&pair.first, &pair.second])
        .find_map(|game| {
            // An engine fault is a scored result and belongs in the iteration;
            // a game nobody could score does not.
            (!game.scorable || matches!(game.fault, Some(GameFault::Infrastructure { .. })))
                .then_some((game.number, "could not be scored"))
        })
}

fn pair_is_unscorable(pair: &CompletePair<MatchGame>) -> bool {
    !pair.first.scorable
        || !pair.second.scorable
        || matches!(pair.first.fault, Some(GameFault::Infrastructure { .. }))
        || matches!(pair.second.fault, Some(GameFault::Infrastructure { .. }))
}

/// A recorded `center_updates`, as an error message names it.
fn updates_text(updates: Option<u32>) -> String {
    updates.map_or_else(|| "absent".to_owned(), |updates| updates.to_string())
}

#[derive(Debug, Error)]
pub enum SpsaDriverError {
    #[error(transparent)]
    Policy(#[from] colosseum_application::SpsaDriverPolicyError),
    #[error(transparent)]
    PairCommit(#[from] colosseum_application::PairCommitError),
    #[error(transparent)]
    Match(#[from] MatchError),
    #[error("SPSA checkpoint contains a terminal invalid iteration")]
    TerminalCheckpoint,
    #[error("SPSA checkpoint extends beyond the configured horizon")]
    CheckpointBeyondHorizon,
    #[error("SPSA checkpoint does not reproduce iteration {iteration}")]
    CheckpointMismatch { iteration: u32 },
    #[error(
        "SPSA iteration {iteration} in the journal holds game {game}, which {reason}; a tune commits no iteration with such a game, so this run directory cannot be resumed as it is: run the same command with --restart"
    )]
    UnusableJournalGame {
        iteration: u32,
        game: u32,
        reason: &'static str,
    },
    #[error(
        "SPSA game {game} of iteration {iteration} records center_updates {}, but at overlap {overlap} it must be {}; the journal was not written with this run's configuration",
        updates_text(*recorded),
        updates_text(*expected)
    )]
    CenterUpdatesMismatch {
        game: u32,
        iteration: u32,
        overlap: u32,
        recorded: Option<u32>,
        expected: Option<u32>,
    },
    #[error("SPSA prepared arm vector does not match the persisted knob vector")]
    PreparedDimensionMismatch,
    #[error("SPSA pair identity overflow")]
    PairIdentityOverflow,
    #[error("SPSA mini-match {iteration} completed {completed_pairs}/{expected_pairs} pairs")]
    IncompleteMiniMatch {
        iteration: u32,
        expected_pairs: u32,
        completed_pairs: u32,
    },
    #[error("SPSA mini-match {iteration} had a non-scorable infrastructure failure")]
    InfrastructureMiniMatch { iteration: u32 },
    #[error("SPSA launched no game of iteration {iteration} with nothing in flight and no stop")]
    LaunchStalled { iteration: u32 },
    #[error("SPSA game {game} is not scorable")]
    UnscorableGame { game: u32 },
    #[error("SPSA score difference is outside the supported integer range")]
    ScoreOverflow,
    #[error("SPSA worker failed: {0}")]
    Worker(String),
    #[error("durable SPSA output failed: {0}")]
    Output(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_runner::MatchSide;
    use colosseum_core::GameResult;
    use colosseum_core::Termination;
    use colosseum_engine::ClockAccountingReport;

    fn game(number: u32, scorable: bool, fault: Option<GameFault>) -> MatchGame {
        MatchGame {
            number,
            white: if number % 2 == 1 {
                MatchSide::A
            } else {
                MatchSide::B
            },
            result: GameResult::Draw,
            scorable,
            termination: Termination::FiftyMove,
            clock_accounting: ClockAccountingReport {
                model: "test".into(),
                version: 1,
                white_margin_ms: 0,
                black_margin_ms: 0,
                monotonic_resolution_ns: 1,
                white_charged_elapsed: None,
                black_charged_elapsed: None,
                white_round_trip: None,
                black_round_trip: None,
                phases: None,
            },
            opening: crate::match_runner::OpeningAssignment {
                book_index: None,
                label: "startpos".into(),
            },
            fault,
            error: None,
            pgn: String::new(),
            slot: None,
        }
    }

    fn one_knob_schedule() -> (VerifiedSpsaSchedule, SpsaRunSettings) {
        let artifact = colosseum_core::SpsaScheduleArtifact::derive(
            4,
            0.01,
            7,
            &[colosseum_core::SpsaEndSpec {
                name: "Tempo".into(),
                min: -100,
                max: 100,
                c_end: 4.0,
            }],
        )
        .unwrap();
        let verified = VerifiedSpsaSchedule::verify_written(&artifact, artifact.clone()).unwrap();
        (verified, SpsaRunSettings::new(4, 2).unwrap())
    }

    fn scored(difference: i32) -> SpsaMiniMatchScore {
        let (plus_wins, plus_losses, draws) = match difference {
            1 => (1, 0, 1),
            -1 => (0, 1, 1),
            _ => (0, 0, 2),
        };
        SpsaMiniMatchScore {
            plus_wins,
            plus_losses,
            draws,
            difference,
        }
    }

    /// Summaries of three iterations as the driver would commit them.
    fn committed_summaries() -> Vec<SpsaIterationSummary> {
        let (schedule, settings) = one_knob_schedule();
        let mut state = SpsaTuningState::resume(schedule, settings, vec![10.0], &[]).unwrap();
        (0..3)
            .map(|iteration| {
                let prepared = state.prepare_next().unwrap().unwrap();
                let score = scored([1, -1, 1][iteration as usize]);
                let SpsaIterationTransition::Committed(update) =
                    state.commit_iteration(prepared, 1, Some(score), 0).unwrap()
                else {
                    panic!("a scored iteration commits");
                };
                SpsaIterationSummary {
                    iteration,
                    centers_after: update.centers_after,
                    score,
                    faults: MatchFaultCounts::default(),
                    games: SpsaJournalGames::of(iteration, settings).unwrap(),
                }
            })
            .collect()
    }

    #[test]
    fn a_resume_recomputes_each_iteration_and_refuses_a_summary_it_does_not_reproduce() {
        let (schedule, settings) = one_knob_schedule();
        let summaries = committed_summaries();
        let state = resume_state(schedule.clone(), settings, vec![10.0], &summaries).unwrap();
        assert_eq!(state.completed_iterations(), 3);
        assert_eq!(state.centers(), summaries[2].centers_after.as_slice());

        // A centre that the scores do not lead to is refused where it first
        // diverges, and so is a score changed under it.
        let mut moved = summaries.clone();
        moved[1].centers_after[0] += 0.5;
        assert!(matches!(
            resume_state(schedule.clone(), settings, vec![10.0], &moved),
            Err(SpsaDriverError::CheckpointMismatch { iteration: 1 })
        ));
        let mut rescored = summaries.clone();
        rescored[0].score = scored(-1);
        assert!(matches!(
            resume_state(schedule.clone(), settings, vec![10.0], &rescored),
            Err(SpsaDriverError::CheckpointMismatch { iteration: 0 })
        ));
        let mut renumbered = summaries;
        renumbered[2].iteration = 5;
        assert!(matches!(
            resume_state(schedule, settings, vec![10.0], &renumbered),
            Err(SpsaDriverError::CheckpointMismatch { iteration: 2 })
        ));
    }

    #[test]
    fn each_arm_is_sent_its_own_perturbed_value() {
        let (schedule, settings) = one_knob_schedule();
        let artifact = schedule.artifact().clone();
        let state = SpsaTuningState::resume(schedule, settings, vec![10.0], &[]).unwrap();
        let prepared = state.prepare_next().unwrap().unwrap();
        let base = colosseum_application::EngineLaunchSpec::path_only("engine".into());
        let (plus, minus) = arm_launches(&base, &artifact, &prepared).unwrap();
        let sent = |spec: &colosseum_application::EngineLaunchSpec| match spec.options["Tempo"] {
            colosseum_application::UciOptionValue::Spin(value) => value,
            ref other => panic!("{other:?}"),
        };
        assert_eq!(sent(&plus), prepared.plus[0].sent);
        assert_eq!(sent(&minus), prepared.minus[0].sent);
        // Symmetric about the centre, in the direction of the drawn sign.
        let sign = i64::from(prepared.perturbations[0]);
        assert_eq!(sent(&plus) + sent(&minus), 20);
        assert!((sent(&plus) - sent(&minus)) * sign > 0);
    }

    #[test]
    fn a_rebuilt_iteration_with_an_unscorable_game_names_that_game() {
        let pairs = vec![
            CompletePair {
                pair_id: 1,
                first: game(1, true, None),
                second: game(2, true, None),
            },
            CompletePair {
                pair_id: 2,
                first: game(3, false, None),
                second: game(4, true, None),
            },
        ];
        let (number, reason) = unusable_game(&pairs).unwrap();
        assert_eq!((number, reason), (3, "could not be scored"));
        let message = SpsaDriverError::UnusableJournalGame {
            iteration: 0,
            game: number,
            reason,
        }
        .to_string();
        assert!(
            message.contains("iteration 0")
                && message.contains("game 3")
                && message.contains("--restart"),
            "{message}"
        );
        assert!(unusable_game(&pairs[..1]).is_none());
    }

    /// Every committed iteration an observer received, with its games.
    #[derive(Default)]
    struct Recorder {
        committed: std::sync::Mutex<Vec<(SpsaCommittedIteration, Vec<CompletePair<MatchGame>>)>>,
    }

    impl Recorder {
        fn take(&self) -> Vec<(SpsaCommittedIteration, Vec<CompletePair<MatchGame>>)> {
            std::mem::take(&mut *self.committed.lock().unwrap())
        }
    }

    impl SpsaObserver for Recorder {
        fn iteration_committed(
            &self,
            iteration: &SpsaCommittedIteration,
            pairs: &[CompletePair<MatchGame>],
        ) -> Result<(), String> {
            self.committed
                .lock()
                .unwrap()
                .push((iteration.clone(), pairs.to_vec()));
            Ok(())
        }

        fn iteration_invalid(
            &self,
            iteration: &SpsaInvalidIteration,
            _pairs: &[CompletePair<MatchGame>],
        ) -> Result<(), String> {
            Err(format!("iteration {} was invalid", iteration.iteration))
        }
    }

    const GAMES_PER_ITERATION: u32 = 4;

    /// A one-knob tune of `iterations` whose games are played in-process as
    /// instant results, on two slots.
    fn synthetic_tune(
        iterations: u32,
        checkpoint: SpsaCheckpoint,
        stop_after_iteration: Option<u32>,
        observer: Arc<Recorder>,
    ) -> SpsaDriverRequest {
        use crate::match_runner::{ConfiguredTimeControl, plan_execution, resolve_openings};
        use colosseum_engine::{CpuPlacementPolicy, SlotAllocation};
        let artifact = colosseum_core::SpsaScheduleArtifact::derive(
            iterations,
            0.01,
            7,
            &[colosseum_core::SpsaEndSpec {
                name: "Tempo".into(),
                min: -100,
                max: 100,
                c_end: 4.0,
            }],
        )
        .unwrap();
        let engine = colosseum_application::EngineLaunchSpec::path_only("engine".into());
        SpsaDriverRequest {
            schedule: VerifiedSpsaSchedule::verify_written(&artifact, artifact.clone()).unwrap(),
            settings: SpsaRunSettings::new(iterations, GAMES_PER_ITERATION).unwrap(),
            initial_centers: vec![10.0],
            base_engine: engine.clone(),
            game_settings: PairGameSettings {
                engine_a: engine.clone(),
                engine_b: engine.clone(),
                engine_a_time_control: ConfiguredTimeControl::default(),
                engine_b_time_control: ConfiguredTimeControl::default(),
                adjudication: colosseum_core::AdjudicationConfig::default(),
                ponder: false,
                openings: resolve_openings(None, 0, 0, false, 7).unwrap(),
                synthetic_games: true,
                engines: None,
                host_load: None,
            },
            execution: plan_execution(
                &engine,
                &engine,
                2,
                SlotAllocation::Shared { cores_per_game: 1 },
                CpuPlacementPolicy::Off,
                None,
            )
            .unwrap(),
            fault_policy: FaultPolicy::sequential(None, None),
            checkpoint,
            progress: SpsaProgress::default(),
            stop_after_iteration,
            cancellation: Cancellation::inactive(),
            observer: Some(observer),
        }
    }

    fn game_numbers(pairs: &[CompletePair<MatchGame>]) -> Vec<u32> {
        pairs
            .iter()
            .flat_map(|pair| [pair.first.number, pair.second.number])
            .collect()
    }

    /// The games of an iteration go to the observer, which journals them, once;
    /// the driver keeps a summary of each iteration and no game.
    #[tokio::test]
    async fn a_tune_hands_each_iterations_games_to_its_observer_once_and_keeps_only_summaries() {
        const ITERATIONS: u32 = 16;
        let recorder = Arc::new(Recorder::default());
        let report = run_spsa(synthetic_tune(
            ITERATIONS,
            SpsaCheckpoint::default(),
            None,
            Arc::clone(&recorder),
        ))
        .await
        .unwrap();
        assert_eq!(report.status, SpsaStatus::Completed);
        assert_eq!(report.completed_iterations.len(), ITERATIONS as usize);

        let observed = recorder.take();
        assert_eq!(observed.len(), ITERATIONS as usize);
        let mut every_game = Vec::new();
        for (index, ((committed, pairs), summary)) in observed
            .iter()
            .zip(&report.completed_iterations)
            .enumerate()
        {
            assert_eq!(committed.iteration as usize, index);
            assert_eq!(&committed.summary(), summary);
            let numbers = game_numbers(pairs);
            assert_eq!(
                numbers,
                (summary.games.first..=summary.games.last).collect::<Vec<_>>()
            );
            every_game.extend(numbers);
        }
        assert_eq!(
            every_game,
            (1..=ITERATIONS * GAMES_PER_ITERATION).collect::<Vec<_>>(),
            "a game was handed over twice or not at all"
        );

        // The result carries each iteration as a summary of fixed shape.
        let value = serde_json::to_value(&report).unwrap();
        for iteration in value["completed_iterations"].as_array().unwrap() {
            let keys = iteration
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>();
            assert_eq!(
                keys,
                ["centers_after", "faults", "games", "iteration", "score"],
                "{iteration}"
            );
            assert!(iteration.to_string().len() < 512, "{iteration}");
        }
    }

    /// A tune stopped part way and resumed replays the stopped run's games
    /// to rebuild its iterations, and then finishes the same tune as one
    /// that never stopped.
    #[tokio::test]
    async fn a_resumed_tune_finishes_the_same_tune_as_one_that_never_stopped() {
        const ITERATIONS: u32 = 10;
        const STOP_AT: u32 = 6;
        let whole = run_spsa(synthetic_tune(
            ITERATIONS,
            SpsaCheckpoint::default(),
            None,
            Arc::new(Recorder::default()),
        ))
        .await
        .unwrap();
        assert_eq!(whole.status, SpsaStatus::Completed);

        let recorder = Arc::new(Recorder::default());
        let stopped = run_spsa(synthetic_tune(
            ITERATIONS,
            SpsaCheckpoint::default(),
            Some(STOP_AT),
            Arc::clone(&recorder),
        ))
        .await
        .unwrap();
        assert_eq!(stopped.status, SpsaStatus::Cancelled);
        assert_eq!(stopped.completed_iterations.len(), STOP_AT as usize);

        // The journal holds the stopped run's games, and only those.
        let journal = recorder
            .take()
            .into_iter()
            .map(|(committed, pairs)| (committed.iteration, pairs))
            .collect::<std::collections::BTreeMap<_, _>>();
        let request = synthetic_tune(
            ITERATIONS,
            SpsaCheckpoint::default(),
            None,
            Arc::clone(&recorder),
        );
        let replay = replay_iterations(
            request.schedule.clone(),
            request.settings,
            request.initial_centers.clone(),
            journal,
        )
        .unwrap();
        assert_eq!(replay.completed_iterations, stopped.completed_iterations);

        let resumed = run_spsa(SpsaDriverRequest {
            checkpoint: SpsaCheckpoint {
                completed_iterations: replay.completed_iterations,
                invalid_iteration: None,
            },
            ..request
        })
        .await
        .unwrap();
        assert_eq!(resumed.status, SpsaStatus::Completed);
        assert_eq!(resumed.completed_iterations, whole.completed_iterations);
        assert_eq!(resumed.final_centers, whole.final_centers);
        // The resumed run played only the iterations the stopped one had not.
        let played = recorder
            .take()
            .into_iter()
            .map(|(committed, _)| committed.iteration)
            .collect::<Vec<_>>();
        assert_eq!(played, (STOP_AT..ITERATIONS).collect::<Vec<_>>());
    }
}

#[cfg(test)]
mod overlap_tests;
