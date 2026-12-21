//! Tournament format and opening book.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// How encounters are scheduled. The schedule is fixed before the first game
/// and does not depend on results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    /// Every engine meets every other, `cycles` times.
    RoundRobin { cycles: u32 },
    /// Each of the first `seeds` engines meets every engine that is not a seed,
    /// `cycles` times.
    Gauntlet { seeds: u32, cycles: u32 },
}

impl Default for Format {
    fn default() -> Self {
        Self::RoundRobin { cycles: 1 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpeningFormat {
    /// One position per line: `<board> <stm> <castling> <ep> [opcodes]`.
    Epd,
    /// Games, whose first `plies` half-moves are the openings.
    Pgn,
}

impl OpeningFormat {
    /// EPD unless the extension is `pgn`.
    #[must_use]
    pub fn from_extension(ext: &str) -> Self {
        if ext.eq_ignore_ascii_case("pgn") {
            Self::Pgn
        } else {
            Self::Epd
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Epd => "EPD",
            Self::Pgn => "PGN",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OpeningOrder {
    /// In file order.
    #[default]
    Sequential,
    /// Shuffled by [`OpeningBook::seed`].
    Random,
}

/// A file of starting positions. Each encounter draws one opening and plays it
/// with both colours; the book repeats when it runs out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpeningBook {
    pub path: PathBuf,
    pub format: OpeningFormat,
    pub order: OpeningOrder,
    /// Half-moves to play from each PGN game; ignored for EPD.
    pub plies: u32,
    /// Openings to use at most; `None` uses all.
    pub count: Option<u32>,
    /// Seed of [`OpeningOrder::Random`], stored so a resumed run keeps its
    /// order.
    pub seed: u64,
}

impl OpeningBook {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        let format = path
            .extension()
            .and_then(|e| e.to_str())
            .map_or(OpeningFormat::Epd, OpeningFormat::from_extension);
        Self {
            path,
            format,
            order: OpeningOrder::Sequential,
            plies: 8,
            count: None,
            seed: 0,
        }
    }
}
