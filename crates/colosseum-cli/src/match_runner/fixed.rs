//! A fixed match: a set number of games, no sequential stopping.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MatchStatus {
    Completed,
    /// Stopped cleanly on request before every requested game was played. The
    /// games already scored are kept and the run directory resumes.
    Cancelled,
    Invalid,
    InfrastructureError,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FixedMatchReport {
    pub status: MatchStatus,
    pub games_requested: u32,
    pub games_attempted: u32,
    pub games_completed: u32,
    pub engine_a: MatchScore,
    pub engine_b: MatchScore,
    pub engine_a_time_control: ConfiguredTimeControl,
    pub engine_b_time_control: ConfiguredTimeControl,
    pub adjudication: AdjudicationConfig,
    pub ponder: bool,
    pub fault_policy: FaultPolicy,
    pub faults: MatchFaultCounts,
    pub execution: MatchExecutionPlan,
    pub master_seed: u64,
    pub master_seed_generated: bool,
    pub openings: OpeningPolicyReport,
    pub games: Vec<MatchGame>,
}

#[derive(Clone)]
pub struct FixedMatchRequest {
    pub engine_a: EngineLaunchSpec,
    pub engine_b: EngineLaunchSpec,
    pub games: u32,
    pub engine_a_time_control: ConfiguredTimeControl,
    pub engine_b_time_control: ConfiguredTimeControl,
    pub adjudication: AdjudicationConfig,
    pub ponder: bool,
    pub engine_processes: EngineProcesses,
    pub fault_policy: FaultPolicy,
    pub execution: MatchExecutionPlan,
    pub master_seed: u64,
    pub master_seed_generated: bool,
    pub openings: MatchOpenings,
    pub completed_games: Vec<MatchGame>,
    pub progress: MatchProgress,
    pub cancellation: Cancellation,
    /// Schedule identity to write instead of the one this match would derive.
    ///
    /// A tournament plays each game through a one-game match, which would
    /// otherwise call every game the first assignment of its own first pair.
    /// The tournament knows the encounter and the opening it selected, so it
    /// supplies them rather than having them patched into the written text.
    pub identity_override: Option<GamePairIdentity>,
    /// Engines a caller keeps across matches, indexed by slot. When set, the
    /// match plays with them instead of a store of its own, whatever
    /// `engine_processes` says, and leaves them running for the caller.
    pub kept_engines: Option<Arc<SlotEngines>>,
    pub observer: Option<Arc<dyn MatchObserver>>,
    /// The run's host-load sampler, which each game reports its slot's
    /// figure from; `None` when nothing samples.
    pub host_load: Option<Arc<HostLoadRun>>,
}

impl std::fmt::Debug for FixedMatchRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FixedMatchRequest")
            .field("games", &self.games)
            .field("completed_games", &self.completed_games.len())
            .field("progress", &self.progress.snapshot())
            .field("observer", &self.observer.as_ref().map(|_| "configured"))
            .finish_non_exhaustive()
    }
}

pub trait MatchObserver: Send + Sync {
    fn game_completed(&self, game: &MatchGame) -> Result<(), String>;
}

#[derive(Debug, Clone, Default)]
pub struct MatchProgress {
    attempted: Arc<AtomicU32>,
    scored: Arc<AtomicU32>,
    faults: Arc<AtomicU32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MatchProgressSnapshot {
    pub attempted: u32,
    pub scored: u32,
    pub faults: u32,
}

impl MatchProgress {
    #[must_use]
    pub fn snapshot(&self) -> MatchProgressSnapshot {
        MatchProgressSnapshot {
            attempted: self.attempted.load(Ordering::Relaxed),
            scored: self.scored.load(Ordering::Relaxed),
            faults: self.faults.load(Ordering::Relaxed),
        }
    }

    fn record(&self, game: &MatchGame) {
        self.attempted.fetch_add(1, Ordering::Relaxed);
        if game.scorable {
            self.scored.fetch_add(1, Ordering::Relaxed);
        }
        if game.fault.is_some() {
            self.faults.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Debug, Error)]
pub enum MatchError {
    #[error("a fixed match needs at least one game")]
    ZeroGames,
    #[error("match concurrency must be at least one")]
    ZeroConcurrency,
    #[error("cores per engine must be at least one")]
    ZeroCoresPerEngine,
    #[error("CPU placement could not be resolved: {0}")]
    Placement(String),
    #[error("per-side --a-cores/--b-cores allocations require concurrency 1")]
    DirectCpuConcurrency,
    #[error("per-side core lists cannot be combined with a global placement policy")]
    DirectAndGlobalCpuPlacement,
    #[error("a trusted memory budget requires explicit numeric Hash options on both engines")]
    UnknownHashForBudget,
    #[error("Hash memory lower bound {required_mb} MB exceeds trusted budget {budget_mb} MB")]
    MemoryBudgetExceeded { required_mb: u64, budget_mb: u64 },
    #[error("a match worker failed: {0}")]
    Worker(String),
    #[error("opening book could not be loaded: {0}")]
    Opening(String),
    #[error("opening start index {start_index} is outside a book with {openings} openings")]
    BookStartOutOfRange { start_index: usize, openings: usize },
    #[error(
        "this schedule needs {required} openings but only {remaining} remain from --book-start {start_index} in a book of {openings}; it is short by {shortfall}. Supply a larger book, lower --book-start, shorten the schedule, or pass --book-wrap to reuse openings deliberately"
    )]
    BookExhausted {
        start_index: usize,
        openings: usize,
        remaining: usize,
        required: usize,
        shortfall: usize,
    },
    #[error("durable match output failed: {0}")]
    Output(String),
    #[error("pair identity {0} cannot be represented as two game numbers")]
    PairIdentityOutOfRange(u32),
    #[error(
        "the execution plan has {slots} CPU slots for {concurrency} concurrent games; every live game needs a slot of its own"
    )]
    SlotCountMismatch { slots: usize, concurrency: usize },
}

/// Run exactly `games`, alternating colours by game number and retaining
/// deterministic report order independently of completion order.
/// The same executable path is valid for both sides because side identity is
/// the resolved launch specification, not the path.
pub async fn run_fixed_match(request: FixedMatchRequest) -> Result<FixedMatchReport, MatchError> {
    let FixedMatchRequest {
        engine_a,
        engine_b,
        games,
        engine_a_time_control,
        engine_b_time_control,
        adjudication,
        ponder,
        engine_processes,
        fault_policy,
        execution,
        master_seed,
        master_seed_generated,
        openings,
        completed_games,
        progress,
        cancellation,
        identity_override,
        kept_engines: caller_engines,
        observer,
        host_load,
    } = request;
    if games == 0 {
        return Err(MatchError::ZeroGames);
    }
    let owns_engines = caller_engines.is_none();
    let kept_engines =
        caller_engines.or_else(|| SlotEngines::for_mode(engine_processes, execution.slots.len()));
    let (engine_a, engine_b) = engine_specs(engine_a, engine_b);
    let mut report = FixedMatchReport {
        status: MatchStatus::Completed,
        games_requested: games,
        games_attempted: 0,
        games_completed: 0,
        engine_a: MatchScore {
            name: engine_a.name.clone(),
            wins: 0,
            losses: 0,
            draws: 0,
        },
        engine_b: MatchScore {
            name: engine_b.name.clone(),
            wins: 0,
            losses: 0,
            draws: 0,
        },
        engine_a_time_control,
        engine_b_time_control,
        adjudication,
        ponder,
        fault_policy,
        faults: MatchFaultCounts::default(),
        execution: execution.clone(),
        master_seed,
        master_seed_generated,
        openings: openings.report().clone(),
        games: completed_games,
    };

    let completed_numbers = report
        .games
        .iter()
        .map(|game| game.number)
        .collect::<BTreeSet<_>>();
    let mut pending = (1..=games)
        .filter(|number| !completed_numbers.contains(number))
        .collect::<VecDeque<_>>();
    for game in &report.games {
        progress.record(game);
    }
    let slots = Slots {
        pool: execution.slot_pool()?,
        concurrency: execution.concurrency,
        abandon: &cancellation,
    };
    run_on_slots(
        &mut report,
        slots,
        |_| {
            Ok(if cancellation.stopping() {
                None
            } else {
                pending.pop_front()
            })
        },
        |_, number, position| {
            let slot = &execution.slots[position];
            let mut engine_a = engine_a.clone();
            let mut engine_b = engine_b.clone();
            engine_a.allocated_cpus = slot.engine_a.allocation.clone();
            engine_b.allocated_cpus = slot.engine_b.allocation.clone();
            let (opening, opening_assignment) = openings.assignment(number);
            play_game(GameRequest {
                number,
                slot: slot.slot_index,
                engines: kept_engines.clone(),
                host_load: host_load.clone(),
                identity_override: identity_override.clone(),
                engine_a,
                engine_b,
                time_control_a: engine_a_time_control,
                time_control_b: engine_b_time_control,
                adjudication,
                ponder,
                opening,
                opening_assignment,
            })
        },
        |report, mut game: MatchGame| {
            if let Some(observer) = &observer {
                observer.game_completed(&game).map_err(MatchError::Output)?;
                // The observer committed the moves; the report keeps the
                // summary. A match with no observer is a tournament's one-game
                // match, whose caller commits the moves itself.
                game.strip_moves();
            }
            progress.record(&game);
            report.games.push(game);
            cancellation.record_committed_unit();
            Ok(())
        },
        |error| MatchError::Worker(error.to_string()),
    )
    .await?;
    if owns_engines && let Some(engines) = &kept_engines {
        engines.shutdown().await;
    }
    report.games.sort_by_key(|game| game.number);
    for game in report.games.clone() {
        let white_side = game.white;
        report.games_attempted += 1;
        if game.scorable {
            record_score(&mut report, white_side, game.result);
            report.games_completed += 1;
        }
        record_fault(&mut report.faults, white_side, game.fault.as_ref());
    }
    report.status = match_status(
        &report.games,
        report.faults,
        fault_policy,
        cancellation.stopping(),
        games,
    );
    Ok(report)
}

/// How a match that played `played` of `requested` games ended.
pub(super) fn match_status(
    played: &[MatchGame],
    faults: MatchFaultCounts,
    fault_policy: FaultPolicy,
    stopping: bool,
    requested: u32,
) -> MatchStatus {
    if played
        .iter()
        .any(|game| matches!(game.fault, Some(GameFault::Infrastructure { .. })))
    {
        MatchStatus::InfrastructureError
    } else if fault_policy.exceeded(faults, played.len() as u64) {
        MatchStatus::Invalid
    } else if stopping && played.len() < requested as usize {
        // A stop is only a stop when work was actually left undone. An
        // interrupt that arrives while the last game is being joined still
        // produced every requested game, and that is a completed match.
        MatchStatus::Cancelled
    } else {
        MatchStatus::Completed
    }
}

pub(super) fn record_score(report: &mut FixedMatchReport, white: MatchSide, result: GameResult) {
    let winner = match result {
        GameResult::WhiteWin => Some(white),
        GameResult::BlackWin => Some(white.other()),
        GameResult::Draw => None,
    };
    match winner {
        Some(MatchSide::A) => {
            report.engine_a.wins += 1;
            report.engine_b.losses += 1;
        }
        Some(MatchSide::B) => {
            report.engine_b.wins += 1;
            report.engine_a.losses += 1;
        }
        None => {
            report.engine_a.draws += 1;
            report.engine_b.draws += 1;
        }
    }
}
