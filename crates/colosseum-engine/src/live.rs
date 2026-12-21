//! Live state of a running game, shared behind a mutex: the runner writes each
//! `info` line, move and clock as the game goes on, for a client to read.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use colosseum_core::{EngineId, GameId, GameResult, Termination, TimeControl};
use colosseum_uci::Score;

pub type LiveGameHandle = Arc<Mutex<LiveGameState>>;

/// A side's latest search info. It stays after the move, until the side's next
/// search overwrites it.
#[derive(Debug, Clone, Default)]
pub struct LiveSearch {
    /// From White's point of view.
    pub score: Option<Score>,
    pub depth: Option<u32>,
    pub seldepth: Option<u32>,
    pub nodes: Option<u64>,
    pub nps: Option<u64>,
    /// Principal variation in UCI notation.
    pub pv: Vec<String>,
}

/// One line of a side's search log, added at each new depth.
#[derive(Debug, Clone)]
pub struct SearchLine {
    /// From White's point of view.
    pub score: Option<Score>,
    pub depth: u32,
    pub seldepth: Option<u32>,
    pub nodes: Option<u64>,
    /// Time into the search, in milliseconds.
    pub elapsed_ms: u64,
    /// Principal variation in UCI notation, cut to 16 moves.
    pub pv: Vec<String>,
}

/// The oldest lines of a side's search log are dropped beyond this.
pub const SEARCH_LOG_CAP: usize = 80;

/// Score of a completed search, for an evaluation graph.
#[derive(Debug, Clone, Copy)]
pub struct EvalPoint {
    /// Plies played when the move completed, opening moves included.
    pub ply: u32,
    pub by_white: bool,
    /// From White's point of view.
    pub score: Score,
}

#[derive(Debug)]
pub struct LiveGameState {
    pub game_id: GameId,
    pub round: u32,
    pub white: EngineId,
    pub black: EngineId,
    pub white_name: String,
    pub black_name: String,
    /// `None` is the standard start position.
    pub start_fen: Option<String>,
    pub time_control: TimeControl,
    pub san_moves: Vec<String>,
    pub uci_moves: Vec<String>,
    /// Plies played from the opening, which have no evaluation.
    pub opening_plies: u32,
    /// Ratings when the game was launched; later updates do not change them.
    pub white_elo: Option<i32>,
    pub black_elo: Option<i32>,
    /// Remaining time; `None` when the time control has no clock.
    pub white_clock_ms: Option<u64>,
    pub black_clock_ms: Option<u64>,
    pub white_to_move: bool,
    /// Set during a `go ponder` search, on the opponent's time.
    pub white_pondering: bool,
    pub black_pondering: bool,
    pub search_started: Option<Instant>,
    pub white_search: LiveSearch,
    pub black_search: LiveSearch,
    /// One line per completed depth, newest last, at most [`SEARCH_LOG_CAP`].
    pub white_log: Vec<SearchLine>,
    pub black_log: Vec<SearchLine>,
    pub evals: Vec<EvalPoint>,
    /// Set once, at the end; nothing changes after it.
    pub finished: Option<(GameResult, Termination)>,
}

impl LiveGameState {
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        game_id: GameId,
        round: u32,
        white: (EngineId, String),
        black: (EngineId, String),
        start_fen: Option<String>,
        time_control: TimeControl,
    ) -> Self {
        Self {
            game_id,
            round,
            white: white.0,
            black: black.0,
            white_name: white.1,
            black_name: black.1,
            start_fen,
            time_control,
            san_moves: Vec::new(),
            uci_moves: Vec::new(),
            opening_plies: 0,
            white_elo: None,
            black_elo: None,
            white_clock_ms: None,
            black_clock_ms: None,
            white_to_move: true,
            white_pondering: false,
            black_pondering: false,
            search_started: None,
            white_search: LiveSearch::default(),
            black_search: LiveSearch::default(),
            white_log: Vec::new(),
            black_log: Vec::new(),
            evals: Vec::new(),
            finished: None,
        }
    }

    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new_handle(
        game_id: GameId,
        round: u32,
        white: (EngineId, String),
        black: (EngineId, String),
        start_fen: Option<String>,
        time_control: TimeControl,
    ) -> LiveGameHandle {
        Arc::new(Mutex::new(Self::new(
            game_id,
            round,
            white,
            black,
            start_fen,
            time_control,
        )))
    }

    #[must_use]
    pub fn name(&self, white: bool) -> &str {
        if white {
            &self.white_name
        } else {
            &self.black_name
        }
    }
}

/// UCI scores are from the side to move's point of view.
#[must_use]
pub fn to_white_pov(score: Score, mover_is_white: bool) -> Score {
    if mover_is_white {
        score
    } else {
        match score {
            Score::Cp(cp) => Score::Cp(-cp),
            Score::Mate(m) => Score::Mate(-m),
        }
    }
}
