//! Runs a tournament's schedule: each game is a one-game match on a free slot.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use colosseum_application::{
    RateTournament, TournamentCompletedGame, TournamentFixedRating, TournamentPlan,
    TournamentResults, TournamentScheduleGame,
};
use colosseum_core::{AdjudicationConfig, GameResult, ParticipantId, Termination};
use colosseum_engine::KeptEngine;
use colosseum_engine::{ClockAccountingReport, GameFault, GamePairIdentity};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cancellation::Cancellation;
use crate::host_load::HostLoadRun;
use crate::journal::GameRecord;
use crate::match_runner::{
    ConfiguredTimeControl, EngineProcesses, FaultPolicy, FixedMatchRequest, MatchExecutionPlan,
    MatchOpenings, MatchProgress, OpeningAssignment, SlotEngines, Slots, run_fixed_match,
    run_on_slots,
};
use crate::run_analysis::EnginePondering;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TournamentRunStatus {
    Completed,
    /// Stopped on request with games left. Standings cover the played games,
    /// and the run can be resumed.
    Cancelled,
    Invalid,
    InfrastructureError,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TournamentGame {
    pub number: u32,
    pub encounter: u32,
    pub game_in_encounter: u32,
    pub round: u32,
    pub white: ParticipantId,
    pub black: ParticipantId,
    pub result: GameResult,
    pub scorable: bool,
    pub termination: Termination,
    pub clock_accounting: ClockAccountingReport,
    pub opening: OpeningAssignment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fault: Option<GameFault>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The moves, held only until the observer writes them to `games.pgn` and
    /// never serialized.
    #[serde(skip)]
    pub pgn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<crate::match_runner::SlotOccupancy>,
}

/// A participant's id as the journal writes it.
fn participant(text: &str) -> Option<ParticipantId> {
    serde_json::from_value(serde_json::Value::String(text.to_owned())).ok()
}

impl TournamentGame {
    #[must_use]
    pub fn journal_record(&self, sample: &str) -> GameRecord {
        GameRecord {
            number: self.number,
            pair_number: self.encounter,
            pair_game: self.game_in_encounter,
            white: self.white.to_string(),
            black: self.black.to_string(),
            result: self.result,
            scorable: self.scorable,
            termination: self.termination,
            opening: self.opening.clone(),
            fault: self.fault.clone(),
            sample: sample.to_owned(),
            clock: self.clock_accounting.clone(),
            iteration: None,
            center_updates: None,
            round: Some(self.round),
            error: self.error.clone(),
            slot: self.slot,
        }
    }

    /// The game without its moves. `None` when the record is not a tournament
    /// game's.
    #[must_use]
    pub fn from_journal(record: &GameRecord) -> Option<Self> {
        Some(Self {
            number: record.number,
            encounter: record.pair_number,
            game_in_encounter: record.pair_game,
            round: record.round?,
            white: participant(&record.white)?,
            black: participant(&record.black)?,
            result: record.result,
            scorable: record.scorable,
            termination: record.termination,
            clock_accounting: record.clock.clone(),
            opening: record.opening.clone(),
            fault: record.fault.clone(),
            error: record.error.clone(),
            pgn: String::new(),
            slot: record.slot,
        })
    }

    /// What the rating step reads of a game.
    pub fn evidence(&self) -> TournamentCompletedGame {
        TournamentCompletedGame {
            number: self.number,
            white: self.white,
            black: self.black,
            result: self.result,
            scorable: self.scorable,
            termination: self.termination,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TournamentReport {
    pub status: TournamentRunStatus,
    pub plan: TournamentPlan,
    pub results: TournamentResults,
    pub time_control: ConfiguredTimeControl,
    pub adjudication: AdjudicationConfig,
    pub ponder: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fault_early_bestmove: bool,
    /// Each participant's pondering over the counted games; `None` without
    /// `--ponder`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pondering: Option<Vec<EnginePondering>>,
    pub execution: MatchExecutionPlan,
    pub master_seed: u64,
    pub master_seed_generated: bool,
    pub opening_policy: crate::match_runner::OpeningPolicyReport,
    pub engine_faults: u32,
    pub max_engine_faults: u32,
    pub infrastructure_faults: u32,
    pub games: Vec<TournamentGame>,
}

pub trait TournamentObserver: Send + Sync {
    fn game_completed(&self, game: &TournamentGame) -> Result<(), String>;
}

#[derive(Clone)]
pub struct TournamentRunRequest {
    pub plan: TournamentPlan,
    pub anchor: Option<ParticipantId>,
    /// Pinned at supplied ratings; only the rest are estimated.
    pub fixed_ratings: Vec<TournamentFixedRating>,
    pub time_control: ConfiguredTimeControl,
    pub adjudication: AdjudicationConfig,
    pub ponder: bool,
    pub fault_early_bestmove: bool,
    pub engine_processes: EngineProcesses,
    pub execution: MatchExecutionPlan,
    pub master_seed: u64,
    pub master_seed_generated: bool,
    pub openings: MatchOpenings,
    /// More than this void the run. A time loss is an engine fault.
    pub max_engine_faults: u32,
    pub completed_games: Vec<TournamentGame>,
    pub cancellation: Cancellation,
    pub observer: Option<Arc<dyn TournamentObserver>>,
    pub host_load: Option<Arc<HostLoadRun>>,
}

impl std::fmt::Debug for TournamentRunRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TournamentRunRequest")
            .field("plan", &self.plan)
            .field("completed_games", &self.completed_games.len())
            .field("observer", &self.observer.as_ref().map(|_| "configured"))
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Error)]
pub enum TournamentRunError {
    #[error("tournament execution needs at least one game slot")]
    NoExecutionSlots,
    #[error("tournament checkpoint has duplicate game {0}")]
    DuplicateCheckpointGame(u32),
    #[error("tournament checkpoint failed validation: {0}")]
    InvalidCheckpoint(String),
    #[error("tournament participant {0} is missing")]
    MissingParticipant(ParticipantId),
    #[error("tournament worker failed: {0}")]
    Worker(String),
    #[error("tournament game runner failed: {0}")]
    Game(String),
    #[error("durable tournament output failed: {0}")]
    Output(String),
    #[error("tournament result calculation failed: {0}")]
    Results(String),
}

/// Give a slot's kept engines to its next game's `[white, black]`. Each side
/// gets the engine its participant left, or else one nobody claimed; the runner
/// quits that one when it does not fit the side's launch.
fn assign_kept_engines(
    engines: [Option<KeptEngine>; 2],
    kept_from: [Option<ParticipantId>; 2],
    sides: [ParticipantId; 2],
) -> [Option<KeptEngine>; 2] {
    let mut engines = engines;
    let mut assigned: [Option<KeptEngine>; 2] = [None, None];
    for (side, participant) in sides.iter().enumerate() {
        if let Some(index) =
            (0..2).find(|&index| kept_from[index] == Some(*participant) && engines[index].is_some())
        {
            assigned[side] = engines[index].take();
        }
    }
    for side in assigned.iter_mut().filter(|side| side.is_none()) {
        *side = engines.iter_mut().find_map(Option::take);
    }
    assigned
}

/// The identity written with a game. The encounter is the pair, whatever its
/// length, and the opening index counts in the whole book, not in the single
/// entry handed to the one-game match.
fn encounter_identity(
    scheduled: &TournamentScheduleGame,
    opening: &OpeningAssignment,
) -> GamePairIdentity {
    GamePairIdentity {
        game_number: scheduled.number,
        pair_number: scheduled.encounter,
        pair_game: scheduled.game_in_encounter,
        opening_index: opening.book_index,
        opening_label: opening.label.clone(),
    }
}

/// State of the slot loop. `kept_from` holds, per slot, the `[white, black]`
/// participants whose engines its last game left.
struct TournamentLoop {
    pending: VecDeque<TournamentScheduleGame>,
    kept_from: Vec<[Option<ParticipantId>; 2]>,
    games: Vec<TournamentGame>,
    infrastructure_error: bool,
}

pub async fn run_tournament(
    request: TournamentRunRequest,
) -> Result<TournamentReport, TournamentRunError> {
    if request.execution.slots.is_empty() {
        return Err(TournamentRunError::NoExecutionSlots);
    }
    let evidence = request
        .completed_games
        .iter()
        .map(TournamentGame::evidence)
        .collect::<Vec<_>>();
    RateTournament::execute_with_fixed_field(
        &request.plan,
        &evidence,
        request.anchor,
        &request.fixed_ratings,
    )
    .map_err(|error| TournamentRunError::InvalidCheckpoint(error.to_string()))?;
    let mut seen = BTreeSet::new();
    for game in &request.completed_games {
        if !seen.insert(game.number) {
            return Err(TournamentRunError::DuplicateCheckpointGame(game.number));
        }
    }
    let participants = request
        .plan
        .participants
        .iter()
        .map(|participant| {
            (
                participant.participant.id,
                participant.participant.launch.clone(),
            )
        })
        .collect::<HashMap<_, _>>();
    let pending = request
        .plan
        .schedule
        .iter()
        .filter(|game| !seen.contains(&game.number))
        .cloned()
        .collect::<VecDeque<_>>();
    let mut state = TournamentLoop {
        pending,
        kept_from: vec![[None, None]; request.execution.slots.len()],
        games: request.completed_games,
        infrastructure_error: false,
    };
    let slots = Slots {
        pool: request
            .execution
            .slot_pool()
            .map_err(|error| TournamentRunError::Game(error.to_string()))?,
        concurrency: request.execution.concurrency,
        abandon: &request.cancellation,
    };
    let kept_engines =
        SlotEngines::for_mode(request.engine_processes, request.execution.slots.len());
    let ponder = request.ponder;
    let fault_early_bestmove = request.fault_early_bestmove;
    run_on_slots(
        &mut state,
        slots,
        |state| {
            if state.infrastructure_error
                || request.cancellation.stopping()
                || state.pending.is_empty()
            {
                return Ok(None);
            }
            let scheduled = state.pending.pop_front().expect("pending is not empty");
            let white = participants
                .get(&scheduled.white)
                .cloned()
                .ok_or(TournamentRunError::MissingParticipant(scheduled.white))?;
            let black = participants
                .get(&scheduled.black)
                .cloned()
                .ok_or(TournamentRunError::MissingParticipant(scheduled.black))?;
            Ok(Some((scheduled, white, black)))
        },
        |state, (scheduled, white, black), position| {
            let slot = request.execution.slots[position].clone();
            let slot_index = slot.slot_index;
            let previous = state
                .kept_from
                .get_mut(slot_index)
                .map(|kept| std::mem::replace(kept, [Some(scheduled.white), Some(scheduled.black)]))
                .unwrap_or_default();
            let kept_engines = kept_engines.clone();
            let host_load = request.host_load.clone();
            let execution = MatchExecutionPlan {
                concurrency: 1,
                allocation: request.execution.allocation,
                placement_policy: request.execution.placement_policy.clone(),
                slots: vec![slot],
                hash_memory: request.execution.hash_memory.clone(),
                // Reported once, when the run starts.
                threads_over_cpus: Vec::new(),
            };
            let (openings, opening) = request.openings.select_encounter(scheduled.encounter);
            let time_control = request.time_control;
            let adjudication = request.adjudication;
            let master_seed = request.master_seed;
            async move {
                if let Some(store) = &kept_engines {
                    let engines = store.take(slot_index).await;
                    let assigned =
                        assign_kept_engines(engines, previous, [scheduled.white, scheduled.black]);
                    // The one-game match plays its engine A as White.
                    store.put(slot_index, assigned).await;
                }
                let report = run_fixed_match(FixedMatchRequest {
                    engine_a: white,
                    engine_b: black,
                    games: 1,
                    engine_a_time_control: time_control,
                    engine_b_time_control: time_control,
                    adjudication,
                    ponder,
                    fault_early_bestmove,
                    // The tournament keeps the engines itself; without that,
                    // each game starts its own.
                    engine_processes: EngineProcesses::PerGame,
                    fault_policy: FaultPolicy {
                        max_engine_faults: u32::MAX,
                        max_time_losses: u32::MAX,
                        rate: None,
                    },
                    execution,
                    master_seed,
                    master_seed_generated: false,
                    openings,
                    completed_games: Vec::new(),
                    progress: MatchProgress::default(),
                    // The tournament's own loop handles the stop.
                    cancellation: Cancellation::inactive(),
                    identity_override: Some(encounter_identity(&scheduled, &opening)),
                    kept_engines,
                    observer: None,
                    host_load,
                })
                .await
                .map_err(|error| error.to_string())?;
                let game = report
                    .games
                    .into_iter()
                    .next()
                    .ok_or_else(|| "one-game runner returned no game".to_owned())?;
                let pgn = game
                    .pgn
                    .replacen(
                        "[Event \"Colosseum CLI fixed match\"]",
                        "[Event \"Colosseum CLI tournament\"]",
                        1,
                    )
                    .replacen(
                        "[Round \"1\"]",
                        &format!("[Round \"{}\"]", scheduled.round),
                        1,
                    );
                Ok::<_, String>(TournamentGame {
                    number: scheduled.number,
                    encounter: scheduled.encounter,
                    game_in_encounter: scheduled.game_in_encounter,
                    round: scheduled.round,
                    white: scheduled.white,
                    black: scheduled.black,
                    result: game.result,
                    scorable: game.scorable,
                    termination: game.termination,
                    clock_accounting: game.clock_accounting,
                    opening,
                    fault: game.fault,
                    error: game.error,
                    pgn,
                    slot: game.slot,
                })
            }
        },
        |state, game| {
            // The game's engines have exited or are ready for the slot's next
            // game.
            let game = game.map_err(TournamentRunError::Game)?;
            state.infrastructure_error |=
                matches!(game.fault, Some(GameFault::Infrastructure { .. }));
            if let Some(observer) = &request.observer {
                observer
                    .game_completed(&game)
                    .map_err(TournamentRunError::Output)?;
            }
            // The observer has written the moves.
            let mut game = game;
            game.pgn = String::new();
            request.cancellation.record_committed_unit();
            state.games.push(game);
            Ok(())
        },
        |error| TournamentRunError::Worker(error.to_string()),
    )
    .await?;
    let TournamentLoop { mut games, .. } = state;
    if let Some(engines) = &kept_engines {
        engines.shutdown().await;
    }
    games.sort_by_key(|game| game.number);
    let engine_faults = games
        .iter()
        .filter(|game| matches!(game.fault, Some(GameFault::Engine { .. })))
        .count() as u32;
    let infrastructure_faults = games
        .iter()
        .filter(|game| matches!(game.fault, Some(GameFault::Infrastructure { .. })))
        .count() as u32;
    let status = tournament_status(
        infrastructure_faults,
        engine_faults > request.max_engine_faults,
        request.cancellation.stopping(),
        games.len(),
        request.plan.schedule.len(),
    );
    let evidence = games
        .iter()
        .map(TournamentGame::evidence)
        .collect::<Vec<_>>();
    let results = RateTournament::execute_with_fixed_field(
        &request.plan,
        &evidence,
        request.anchor,
        &request.fixed_ratings,
    )
    .map_err(|error| TournamentRunError::Results(error.to_string()))?;
    Ok(TournamentReport {
        status,
        plan: request.plan,
        results,
        time_control: request.time_control,
        adjudication: request.adjudication,
        ponder: request.ponder,
        fault_early_bestmove: request.fault_early_bestmove,
        pondering: None,
        execution: request.execution,
        master_seed: request.master_seed,
        master_seed_generated: request.master_seed_generated,
        opening_policy: request.openings.report().clone(),
        engine_faults,
        max_engine_faults: request.max_engine_faults,
        infrastructure_faults,
        games,
    })
}

fn tournament_status(
    infrastructure_faults: u32,
    faults_exceeded: bool,
    stopping: bool,
    played: usize,
    scheduled: usize,
) -> TournamentRunStatus {
    if infrastructure_faults > 0 {
        TournamentRunStatus::InfrastructureError
    } else if faults_exceeded {
        TournamentRunStatus::Invalid
    } else if stopping && played < scheduled {
        // Only a stop that left games unplayed cancels.
        TournamentRunStatus::Cancelled
    } else {
        TournamentRunStatus::Completed
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use colosseum_application::{
        EngineLaunchSpec, PlanTournament, RuntimeParticipant, TournamentDesign,
        TournamentParticipant,
    };
    use colosseum_core::Format;
    use colosseum_engine::pgn::{PgnTags, build_pgn};

    use super::*;

    fn plan(games_per_pair: u32) -> TournamentPlan {
        let participants = (0..3)
            .map(|index| TournamentParticipant {
                participant: RuntimeParticipant {
                    id: ParticipantId::from_u128(index + 1),
                    launch: EngineLaunchSpec::path_only(format!("engine-{index}").into()),
                },
                initial_rating: 1_500.0,
            })
            .collect();
        PlanTournament::execute(
            participants,
            TournamentDesign {
                format: Format::RoundRobin { cycles: 1 },
                games_per_pair,
            },
        )
        .unwrap()
    }

    #[test]
    fn a_stop_that_left_no_game_undone_is_a_completed_tournament() {
        use TournamentRunStatus::{Cancelled, Completed, InfrastructureError, Invalid};
        // The interrupt arrived while the last game was being joined.
        assert_eq!(tournament_status(0, false, true, 6, 6), Completed);
        assert_eq!(tournament_status(0, false, true, 5, 6), Cancelled);
        assert_eq!(tournament_status(0, false, false, 6, 6), Completed);
        // An infrastructure failure outranks an exceeded allowance, and both
        // outrank the stop.
        assert_eq!(tournament_status(1, true, true, 5, 6), InfrastructureError);
        assert_eq!(tournament_status(0, true, true, 5, 6), Invalid);
    }

    /// One game per encounter gives no pentanomial unit, two give one and four
    /// give two. A replay of the PGN must not pair games of different
    /// encounters.
    #[test]
    fn a_tournament_pgn_names_each_encounter_as_its_pair_for_any_games_per_pair() {
        for (games_per_pair, expected_units) in [(1, 0), (2, 3), (4, 6)] {
            let plan = plan(games_per_pair);
            let mut pgn = String::new();
            let mut encounters = BTreeMap::<u32, Vec<u32>>::new();
            for scheduled in &plan.schedule {
                let opening = OpeningAssignment {
                    book_index: Some(scheduled.encounter as usize - 1),
                    label: format!("opening {}", scheduled.encounter),
                };
                let identity = encounter_identity(scheduled, &opening);
                assert_eq!(identity.game_number, scheduled.number);
                assert_eq!(identity.opening_index, opening.book_index);
                encounters
                    .entry(identity.pair_number)
                    .or_default()
                    .push(identity.pair_game);
                pgn.push_str(&build_pgn(
                    &PgnTags {
                        event: "Colosseum CLI tournament".into(),
                        site: "?".into(),
                        date: "2026.09.22".into(),
                        round: scheduled.round,
                        white: scheduled.white.to_string(),
                        black: scheduled.black.to_string(),
                        result: GameResult::WhiteWin,
                        time_controls: Default::default(),
                        termination: Some(Termination::Checkmate),
                        fen: None,
                        opening_plies: 0,
                        identity: Some(identity),
                        time_margins_ms: None,
                        node_budgets: [None, None],
                        depth_limits: [None, None],
                        slot: None,
                        forfeited_search: None,
                    },
                    &[],
                    &[],
                ));
                pgn.push('\n');
            }
            // Three encounters, each numbering its own games from one.
            let expected = (1..=games_per_pair).collect::<Vec<_>>();
            assert_eq!(encounters.len(), 3, "{games_per_pair} games per pair");
            assert!(encounters.values().all(|games| *games == expected));

            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("games.pgn");
            std::fs::write(&path, pgn).unwrap();
            let report = crate::stats_replay::replay(&path, None).unwrap();
            assert_eq!(report.games, 3 * games_per_pair);
            assert_eq!(
                report.complete_pairs, expected_units,
                "{games_per_pair} games per pair"
            );
            assert_eq!(
                report.unpaired_games,
                3 * games_per_pair - 2 * expected_units
            );
        }
    }
}
