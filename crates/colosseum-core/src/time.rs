//! Time control model. Supports time-per-move, game clocks (sudden death,
//! Fischer increment and repeating periods of moves), and fixed nodes/depth per
//! move. The enum is the seam these grew from; new variants are appended (never
//! reordered) to keep persisted tournaments deserializable.

use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;
use std::time::Duration;

/// How an engine's thinking time is bounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeControl {
    /// Fixed wall-clock time per move (`go movetime <ms>`).
    PerMove { ms: u64 },
    /// A whole-game time budget per side with no increment; flagging loses
    /// (`go wtime <ms> btime <ms>`).
    SuddenDeath { base_ms: u64 },
    /// A base time budget per side plus a per-move Fischer increment
    /// (`go wtime btime winc binc`).
    Increment { base_ms: u64, inc_ms: u64 },
    /// Fixed node count per move (`go nodes <n>`).
    Nodes { nodes: u64 },
    /// Fixed search depth per move (`go depth <d>`).
    Depth { depth: u32 },
    /// `moves` moves in `period_ms`, repeating, plus a per-move increment
    /// (`go wtime btime winc binc movestogo`). A completed period adds the
    /// next one's time to whatever is left.
    MovesPerPeriod {
        moves: NonZeroU32,
        period_ms: u64,
        inc_ms: u64,
    },
}

impl TimeControl {
    /// The per-move duration, when the control expresses one (`PerMove` only).
    #[must_use]
    pub fn movetime(&self) -> Option<Duration> {
        match self {
            Self::PerMove { ms } => Some(Duration::from_millis(*ms)),
            _ => None,
        }
    }

    /// Whether this control runs a per-side game clock.
    #[must_use]
    pub fn is_clock(&self) -> bool {
        self.initial_clock().is_some()
    }

    /// The starting per-side clock for clock-based controls.
    #[must_use]
    pub fn initial_clock(&self) -> Option<Duration> {
        match self {
            Self::SuddenDeath { base_ms } | Self::Increment { base_ms, .. } => {
                Some(Duration::from_millis(*base_ms))
            }
            Self::MovesPerPeriod { period_ms, .. } => Some(Duration::from_millis(*period_ms)),
            Self::PerMove { .. } | Self::Nodes { .. } | Self::Depth { .. } => None,
        }
    }

    /// The Fischer increment added after each move; zero for a control without.
    #[must_use]
    pub fn increment(&self) -> Duration {
        match self {
            Self::Increment { inc_ms, .. } | Self::MovesPerPeriod { inc_ms, .. } => {
                Duration::from_millis(*inc_ms)
            }
            _ => Duration::ZERO,
        }
    }

    /// The moves a side that has played `played` on this clock still has to
    /// make in its current period, the next one included; `None` for a
    /// control without periods.
    #[must_use]
    pub fn moves_to_go(&self, played: u32) -> Option<u32> {
        match self {
            Self::MovesPerPeriod { moves, .. } => Some(moves.get() - played % moves.get()),
            _ => None,
        }
    }

    /// What a side's clock gains once it has played its `played`-th move: the
    /// increment, and the next period's time when that move completed one.
    #[must_use]
    pub fn credit_after(&self, played: u32) -> Duration {
        let period = match self {
            Self::MovesPerPeriod {
                moves, period_ms, ..
            } if played.is_multiple_of(moves.get()) => Duration::from_millis(*period_ms),
            _ => Duration::ZERO,
        };
        self.increment().saturating_add(period)
    }

    /// This control as a PGN `TimeControl` tag gives it: seconds, so `40/10`,
    /// `3+0.03` or `300`. The standard has no form for a fixed time per move,
    /// written `0.1/move` as other runners do, and a search bounded by nodes
    /// or depth has no time control, `-`.
    #[must_use]
    pub fn pgn_value(&self) -> String {
        let clock = |base_ms: u64, inc_ms: u64| match inc_ms {
            0 => seconds(base_ms),
            _ => format!("{}+{}", seconds(base_ms), seconds(inc_ms)),
        };
        match self {
            Self::PerMove { ms } => format!("{}/move", seconds(*ms)),
            Self::SuddenDeath { base_ms } => clock(*base_ms, 0),
            Self::Increment { base_ms, inc_ms } => clock(*base_ms, *inc_ms),
            Self::Nodes { .. } | Self::Depth { .. } => "-".into(),
            Self::MovesPerPeriod {
                moves,
                period_ms,
                inc_ms,
            } => format!("{moves}/{}", clock(*period_ms, *inc_ms)),
        }
    }
}

/// Milliseconds as a decimal number of seconds, exact and without trailing
/// zeros.
fn seconds(ms: u64) -> String {
    let (whole, rest) = (ms / 1_000, ms % 1_000);
    if rest == 0 {
        return whole.to_string();
    }
    format!("{whole}.{rest:03}")
        .trim_end_matches('0')
        .to_owned()
}

impl Default for TimeControl {
    fn default() -> Self {
        Self::PerMove { ms: 100 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movetime_only_for_per_move() {
        assert_eq!(
            TimeControl::PerMove { ms: 250 }.movetime(),
            Some(Duration::from_millis(250))
        );
        assert_eq!(TimeControl::SuddenDeath { base_ms: 1000 }.movetime(), None);
        assert_eq!(
            TimeControl::Increment {
                base_ms: 1000,
                inc_ms: 100
            }
            .movetime(),
            None
        );
        assert_eq!(TimeControl::Nodes { nodes: 1000 }.movetime(), None);
        assert_eq!(TimeControl::Depth { depth: 12 }.movetime(), None);
    }

    #[test]
    fn clock_controls_report_initial_clock_and_increment() {
        let sd = TimeControl::SuddenDeath { base_ms: 60_000 };
        assert!(sd.is_clock());
        assert_eq!(sd.initial_clock(), Some(Duration::from_millis(60_000)));
        assert_eq!(sd.increment(), Duration::ZERO);

        let inc = TimeControl::Increment {
            base_ms: 60_000,
            inc_ms: 600,
        };
        assert!(inc.is_clock());
        assert_eq!(inc.initial_clock(), Some(Duration::from_millis(60_000)));
        assert_eq!(inc.increment(), Duration::from_millis(600));
    }

    fn period(moves: u32, period_ms: u64, inc_ms: u64) -> TimeControl {
        TimeControl::MovesPerPeriod {
            moves: NonZeroU32::new(moves).unwrap(),
            period_ms,
            inc_ms,
        }
    }

    #[test]
    fn a_period_counts_its_moves_down_and_credits_the_next_one_when_complete() {
        let control = period(4, 1_000, 50);
        assert!(control.is_clock());
        assert_eq!(control.initial_clock(), Some(Duration::from_secs(1)));
        let to_go = (0..9).map(|played| control.moves_to_go(played).unwrap());
        assert_eq!(to_go.collect::<Vec<_>>(), [4, 3, 2, 1, 4, 3, 2, 1, 4]);
        let credited = (1..=8).map(|played| control.credit_after(played).as_millis());
        assert_eq!(
            credited.collect::<Vec<_>>(),
            [50, 50, 50, 1_050, 50, 50, 50, 1_050]
        );

        // A clock without periods names no move count and gains only its
        // increment.
        let increment = TimeControl::Increment {
            base_ms: 1_000,
            inc_ms: 100,
        };
        assert_eq!(increment.moves_to_go(3), None);
        assert_eq!(increment.credit_after(40), Duration::from_millis(100));
    }

    #[test]
    fn pgn_values_are_in_seconds() {
        for (control, expected) in [
            (period(40, 10_000, 0), "40/10"),
            (period(40, 10_000, 100), "40/10+0.1"),
            (period(40, 900_000, 0), "40/900"),
            (
                TimeControl::Increment {
                    base_ms: 3_000,
                    inc_ms: 30,
                },
                "3+0.03",
            ),
            (
                TimeControl::Increment {
                    base_ms: 11_270,
                    inc_ms: 113,
                },
                "11.27+0.113",
            ),
            (TimeControl::SuddenDeath { base_ms: 300_000 }, "300"),
            (TimeControl::SuddenDeath { base_ms: 5 }, "0.005"),
            (TimeControl::PerMove { ms: 100 }, "0.1/move"),
            (TimeControl::Nodes { nodes: 10_000 }, "-"),
            (TimeControl::Depth { depth: 8 }, "-"),
        ] {
            assert_eq!(control.pgn_value(), expected);
        }
    }

    /// A configuration's hash covers its controls, so an existing one must
    /// serialize as it always has.
    #[test]
    fn existing_controls_keep_their_serialized_form() {
        let json = |control: TimeControl| serde_json::to_string(&control).unwrap();
        assert_eq!(
            json(TimeControl::Increment {
                base_ms: 3_000,
                inc_ms: 30
            }),
            r#"{"Increment":{"base_ms":3000,"inc_ms":30}}"#
        );
        assert_eq!(
            json(TimeControl::SuddenDeath { base_ms: 500 }),
            r#"{"SuddenDeath":{"base_ms":500}}"#
        );
        assert_eq!(
            json(period(40, 10_000, 0)),
            r#"{"MovesPerPeriod":{"moves":40,"period_ms":10000,"inc_ms":0}}"#
        );
    }

    #[test]
    fn non_clock_controls_have_no_clock() {
        for tc in [
            TimeControl::PerMove { ms: 100 },
            TimeControl::Nodes { nodes: 50_000 },
            TimeControl::Depth { depth: 8 },
        ] {
            assert!(!tc.is_clock());
            assert_eq!(tc.initial_clock(), None);
            assert_eq!(tc.increment(), Duration::ZERO);
        }
    }
}
