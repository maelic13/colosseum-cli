//! One game, or one colour-reversed pair, played on a slot.

use super::*;

pub(super) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MatchSide {
    A,
    B,
}

impl MatchSide {
    pub(crate) fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MatchScore {
    pub name: String,
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchGame {
    pub number: u32,
    pub white: MatchSide,
    pub result: GameResult,
    pub scorable: bool,
    pub termination: Termination,
    pub clock_accounting: ClockAccountingReport,
    pub opening: OpeningAssignment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fault: Option<GameFault>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The moves, held only until they are written to `games.pgn` and never
    /// serialized: they would be most of a long run's memory and reports.
    #[serde(skip)]
    pub pgn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<SlotOccupancy>,
}

impl MatchGame {
    #[must_use]
    pub(crate) fn result_for_a(&self) -> colosseum_core::PairGameResult {
        let for_white = colosseum_core::PairGameResult::for_white(self.result);
        match self.white {
            MatchSide::A => for_white,
            MatchSide::B => for_white.reversed(),
        }
    }

    #[must_use]
    pub fn journal_record(&self, sample: &str, iteration: Option<u32>) -> GameRecord {
        let side = |side: MatchSide| match side {
            MatchSide::A => "a".to_owned(),
            MatchSide::B => "b".to_owned(),
        };
        GameRecord {
            number: self.number,
            pair_number: self.number.div_ceil(2),
            pair_game: if self.number % 2 == 1 { 1 } else { 2 },
            white: side(self.white),
            black: side(self.white.other()),
            result: self.result,
            scorable: self.scorable,
            termination: self.termination,
            opening: self.opening.clone(),
            fault: self.fault.clone(),
            sample: sample.to_owned(),
            clock: self.clock_accounting.clone(),
            iteration,
            center_updates: None,
            round: None,
            error: self.error.clone(),
            slot: self.slot,
        }
    }

    /// The game without its moves. `None` when the record does not name sides
    /// `a` and `b`.
    #[must_use]
    pub fn from_journal(record: &GameRecord) -> Option<Self> {
        let white = match record.white.as_str() {
            "a" => MatchSide::A,
            "b" => MatchSide::B,
            _ => return None,
        };
        Some(Self {
            number: record.number,
            white,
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

    pub fn strip_moves(&mut self) {
        self.pgn = String::new();
    }
}

#[derive(Debug, Clone)]
pub struct PairGameSettings {
    pub engine_a: EngineLaunchSpec,
    pub engine_b: EngineLaunchSpec,
    pub engine_a_time_control: ConfiguredTimeControl,
    pub engine_b_time_control: ConfiguredTimeControl,
    pub adjudication: AdjudicationConfig,
    pub ponder: bool,
    pub fault_early_bestmove: bool,
    pub openings: MatchOpenings,
    /// For scale tests: games are instant results without engine processes, so
    /// a tune of thousands of iterations runs quickly.
    pub synthetic_games: bool,
    /// Set when slots keep their engines between games.
    pub engines: Option<Arc<SlotEngines>>,
    pub host_load: Option<Arc<HostLoadRun>>,
}

/// Play both colours of one opening on one slot. The second game is played even
/// when the first one faults, since only a whole pair can be committed.
pub async fn play_pair(
    pair_id: u32,
    slot: &GameSlotCpuAllocation,
    settings: PairGameSettings,
) -> Result<CompletePair<MatchGame>, MatchError> {
    let (first_number, second_number) = pair_game_numbers(pair_id)?;
    let first = play_pair_game(first_number, slot, &settings).await;
    let second = play_pair_game(second_number, slot, &settings).await;
    Ok(CompletePair {
        pair_id,
        first,
        second,
    })
}

/// `2p − 1` with engine A as White, then `2p` with the colours reversed.
pub fn pair_game_numbers(pair_id: u32) -> Result<(u32, u32), MatchError> {
    if pair_id == 0 {
        return Err(MatchError::PairIdentityOutOfRange(pair_id));
    }
    let first = pair_id
        .checked_mul(2)
        .and_then(|value| value.checked_sub(1))
        .ok_or(MatchError::PairIdentityOutOfRange(pair_id))?;
    let second = first
        .checked_add(1)
        .ok_or(MatchError::PairIdentityOutOfRange(pair_id))?;
    Ok((first, second))
}

/// Play one game of the pair schedule; its number gives the colours, the
/// opening and the identity. An SPSA mini-match places games singly and
/// reassembles the pairs by identity.
pub async fn play_pair_game(
    number: u32,
    slot: &GameSlotCpuAllocation,
    settings: &PairGameSettings,
) -> MatchGame {
    if settings.synthetic_games {
        return synthetic_game(number, slot, settings);
    }
    let mut engine_a = settings.engine_a.clone();
    let mut engine_b = settings.engine_b.clone();
    engine_a.allocated_cpus = slot.engine_a.allocation.clone();
    engine_b.allocated_cpus = slot.engine_b.allocation.clone();
    let (opening, opening_assignment) = settings.openings.assignment(number);
    let (engine_a, engine_b) = engine_specs(engine_a, engine_b);
    play_game(GameRequest {
        number,
        slot: slot.slot_index,
        engines: settings.engines.clone(),
        host_load: settings.host_load.clone(),
        identity_override: None,
        engine_a,
        engine_b,
        time_control_a: settings.engine_a_time_control,
        time_control_b: settings.engine_b_time_control,
        adjudication: settings.adjudication,
        ponder: settings.ponder,
        fault_early_bestmove: settings.fault_early_bestmove,
        opening,
        opening_assignment,
    })
    .await
}

/// An instant game for scale tests, its result drawn from its number. The
/// record is complete, with a PGN that holds the schedule tags and no moves.
pub(super) fn synthetic_game(
    number: u32,
    slot: &GameSlotCpuAllocation,
    settings: &PairGameSettings,
) -> MatchGame {
    let started_unix_us = unix_us();
    let (_, opening) = settings.openings.assignment(number);
    let a_is_white = number % 2 == 1;
    let result = match number % 3 {
        0 => GameResult::Draw,
        1 => GameResult::WhiteWin,
        _ => GameResult::BlackWin,
    };
    let pgn = colosseum_engine::pgn::build_pgn(
        &colosseum_engine::pgn::PgnTags {
            event: "Colosseum CLI synthetic game".into(),
            site: "?".into(),
            date: "????.??.??".into(),
            round: number,
            white: if a_is_white { "A" } else { "B" }.into(),
            black: if a_is_white { "B" } else { "A" }.into(),
            result,
            time_controls: Default::default(),
            termination: Some(Termination::MaxMoves),
            fen: None,
            opening_plies: 0,
            identity: Some(GamePairIdentity {
                game_number: number,
                pair_number: number.div_ceil(2),
                pair_game: if a_is_white { 1 } else { 2 },
                opening_index: opening.book_index,
                opening_label: opening.label.clone(),
            }),
            time_margins_ms: None,
            node_budgets: [None, None],
            depth_limits: [None, None],
            slot: Some(slot.slot_index),
            forfeited_search: None,
        },
        &[],
        &[],
    );
    MatchGame {
        number,
        white: if a_is_white {
            MatchSide::A
        } else {
            MatchSide::B
        },
        result,
        scorable: true,
        termination: Termination::MaxMoves,
        clock_accounting: ClockAccountingReport {
            model: "synthetic".into(),
            version: 0,
            white_margin_ms: 0,
            black_margin_ms: 0,
            monotonic_resolution_ns: 1,
            white_charged_elapsed: None,
            black_charged_elapsed: None,
            white_round_trip: None,
            black_round_trip: None,
            white_ponder: None,
            black_ponder: None,
            phases: None,
        },
        opening,
        fault: None,
        error: None,
        pgn,
        slot: Some(SlotOccupancy {
            index: slot.slot_index,
            started_unix_us,
            ended_unix_us: unix_us(),
            outside_share_max: None,
        }),
    }
}

pub(super) struct GameRequest {
    pub(super) number: u32,
    pub(super) slot: usize,
    pub(super) engines: Option<Arc<SlotEngines>>,
    pub(super) host_load: Option<Arc<HostLoadRun>>,
    pub(super) identity_override: Option<GamePairIdentity>,
    pub(super) engine_a: EngineGameSpec,
    pub(super) engine_b: EngineGameSpec,
    pub(super) time_control_a: ConfiguredTimeControl,
    pub(super) time_control_b: ConfiguredTimeControl,
    pub(super) adjudication: AdjudicationConfig,
    pub(super) ponder: bool,
    pub(super) fault_early_bestmove: bool,
    pub(super) opening: ResolvedOpening,
    pub(super) opening_assignment: OpeningAssignment,
}

pub(super) async fn play_game(request: GameRequest) -> MatchGame {
    let GameRequest {
        number,
        slot,
        engines,
        host_load,
        identity_override,
        engine_a,
        engine_b,
        time_control_a: engine_a_time_control,
        time_control_b: engine_b_time_control,
        adjudication,
        ponder,
        fault_early_bestmove,
        opening,
        opening_assignment,
    } = request;
    let a_is_white = number % 2 == 1;
    let white_side = if a_is_white {
        MatchSide::A
    } else {
        MatchSide::B
    };
    let (white, black, white_time_control, black_time_control) = if a_is_white {
        (
            engine_a,
            engine_b,
            engine_a_time_control,
            engine_b_time_control,
        )
    } else {
        (
            engine_b,
            engine_a,
            engine_b_time_control,
            engine_a_time_control,
        )
    };
    let game_id = GameId::from_u128(u128::from(number) + 100);
    let spec = GameSpec {
        game_id,
        event: "Colosseum CLI fixed match".into(),
        site: "?".into(),
        date: "????.??.??".into(),
        round: number,
        white: white.clone(),
        black: black.clone(),
        start_fen: opening.start_fen,
        opening_moves: opening.moves,
        white_time_control: white_time_control.control,
        black_time_control: black_time_control.control,
        time_control_label: format!(
            "white {}; black {}",
            white_time_control.label(),
            black_time_control.label()
        ),
        adjudication,
        ponder,
        fault_early_bestmove,
        white_time_margin: Duration::from_millis(white_time_control.margin_ms),
        black_time_margin: Duration::from_millis(black_time_control.margin_ms),
        handshake_timeout: HANDSHAKE_TIMEOUT,
        // The odd game of a pair has engine A as White; the even one repeats
        // the opening with colours reversed.
        identity: Some(identity_override.unwrap_or_else(|| GamePairIdentity {
            game_number: number,
            pair_number: number.div_ceil(2),
            pair_game: if a_is_white { 1 } else { 2 },
            opening_index: opening_assignment.book_index,
            opening_label: opening_assignment.label.clone(),
        })),
        slot: Some(slot),
        host_load: host_load.as_ref().and_then(|run| run.registry()),
    };
    let live = LiveGameState::new_handle(
        game_id,
        number,
        (white.id, white.name.clone()),
        (black.id, black.name.clone()),
        spec.start_fen.clone(),
        white_time_control.control,
    );
    if let Some(run) = &host_load {
        run.begin_game(slot);
    }
    let started_unix_us = unix_us();
    // `run_game` returns once both engine processes have exited. Kept engines
    // may instead be ready for the slot's next game.
    let game = match &engines {
        Some(engines) => {
            let [a, b] = engines.take(slot).await;
            let kept = if a_is_white { [a, b] } else { [b, a] };
            let (game, [white, black]) = run_game_keeping(spec, live, kept).await;
            let sides = if a_is_white {
                [white, black]
            } else {
                [black, white]
            };
            engines.put(slot, sides).await;
            game
        }
        None => run_game(spec, live).await,
    };
    let ended_unix_us = unix_us();
    let outside_share_max = host_load.as_ref().and_then(|run| run.end_game(slot));
    MatchGame {
        number,
        white: white_side,
        result: game.result,
        scorable: game.scorable,
        termination: game.termination,
        clock_accounting: game.clock_accounting,
        opening: opening_assignment,
        fault: game.fault,
        error: game.error,
        pgn: game.pgn,
        slot: Some(SlotOccupancy {
            index: slot,
            started_unix_us,
            ended_unix_us,
            outside_share_max,
        }),
    }
}

/// Both sides' specs, engine A first. Sides with one name, as when a binary
/// plays itself, become `name (A)` and `name (B)`, so the PGN and the
/// per-engine figures keep them apart.
pub(super) fn engine_specs(
    a: EngineLaunchSpec,
    b: EngineLaunchSpec,
) -> (EngineGameSpec, EngineGameSpec) {
    let mut a = engine_spec(a, EngineId::from_u128(1));
    let mut b = engine_spec(b, EngineId::from_u128(2));
    if a.name == b.name {
        a.name = format!("{} (A)", a.name);
        b.name = format!("{} (B)", b.name);
    }
    (a, b)
}

pub(super) fn engine_spec(launch: EngineLaunchSpec, id: EngineId) -> EngineGameSpec {
    let name = launch.display_name();
    EngineGameSpec {
        id,
        name,
        spawn: SpawnOptions {
            path: launch.executable,
            args: launch.arguments,
            working_dir: launch.working_directory,
            env: launch.environment,
        },
        options: launch
            .options
            .into_iter()
            .map(|(name, value)| (name, value.command_value()))
            .collect(),
        allocated_cpus: launch.allocated_cpus,
    }
}
