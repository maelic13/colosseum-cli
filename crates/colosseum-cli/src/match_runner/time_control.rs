//! A side's configured control: the clock or limit it searches under, and its margin.

use super::*;

pub const DEFAULT_BASE_MS: u64 = 3_000;

pub const DEFAULT_INCREMENT_MS: u64 = 30;

/// How far past its clock a move may arrive before it forfeits: enough for
/// the harness's own delivery (about a millisecond measured) and the rare
/// scheduling delay, as fastchess and fishtest set it. An engine known to
/// stall for longer is given more with `--margin-ms`.
pub const DEFAULT_MARGIN_MS: u64 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredTimeControl {
    pub control: TimeControl,
    pub margin_ms: u64,
}

impl Default for ConfiguredTimeControl {
    fn default() -> Self {
        Self {
            control: TimeControl::Increment {
                base_ms: DEFAULT_BASE_MS,
                inc_ms: DEFAULT_INCREMENT_MS,
            },
            margin_ms: DEFAULT_MARGIN_MS,
        }
    }
}

impl ConfiguredTimeControl {
    /// The control as a forfeit's forensic names it, in milliseconds.
    pub(super) fn label(self) -> String {
        match self.control {
            TimeControl::PerMove { ms } => format!("movetime/{ms}ms"),
            TimeControl::SuddenDeath { base_ms } => format!("{base_ms}ms"),
            TimeControl::Increment { base_ms, inc_ms } => {
                format!("{base_ms}ms+{inc_ms}ms")
            }
            TimeControl::Nodes { nodes } => format!("nodes/{nodes}"),
            TimeControl::Depth { depth } => format!("depth/{depth}"),
            TimeControl::MovesPerPeriod {
                moves,
                period_ms,
                inc_ms: 0,
            } => format!("{moves}/{period_ms}ms"),
            TimeControl::MovesPerPeriod {
                moves,
                period_ms,
                inc_ms,
            } => format!("{moves}/{period_ms}ms+{inc_ms}ms"),
        }
    }
}
