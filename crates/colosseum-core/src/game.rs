//! Game results, terminations, per-game statistics and pairings.

use serde::{Deserialize, Serialize};

use crate::ids::EngineId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GameResult {
    WhiteWin,
    BlackWin,
    Draw,
}

impl GameResult {
    /// The value of the PGN `Result` tag.
    #[must_use]
    pub fn pgn(self) -> &'static str {
        match self {
            Self::WhiteWin => "1-0",
            Self::BlackWin => "0-1",
            Self::Draw => "1/2-1/2",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Termination {
    Checkmate,
    Stalemate,
    FiftyMove,
    Threefold,
    InsufficientMaterial,
    AdjudicatedDraw,
    AdjudicatedResign,
    MaxMoves,
    TimeForfeit,
    EngineCrash,
    IllegalMove,
    /// Stopped before its end; not counted as a result.
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct GameStats {
    pub plies: u32,
    pub white_nps: Option<u64>,
    pub black_nps: Option<u64>,
    /// Mean search depth per move.
    pub white_depth: Option<f64>,
    pub black_depth: Option<f64>,
    /// Mean wall-clock milliseconds per move.
    pub white_move_ms: Option<f64>,
    pub black_move_ms: Option<f64>,
    /// Wall-clock milliseconds, the engines' start and exit included.
    pub duration_ms: Option<u64>,
}

/// One scheduled game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pairing {
    pub white: EngineId,
    pub black: EngineId,
    pub round: u32,
}
