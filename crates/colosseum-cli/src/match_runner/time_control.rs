//! One side's clock or search limit, and its time margin.

use super::*;

pub const DEFAULT_BASE_MS: u64 = 3_000;

pub const DEFAULT_INCREMENT_MS: u64 = 30;

/// How late a move may arrive before it forfeits. Covers the harness's own
/// delivery, about a millisecond measured, and a rare scheduling delay.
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
    /// The control as a forfeit's incident report names it.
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
