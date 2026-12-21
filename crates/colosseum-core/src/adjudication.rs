//! Adjudication: ending a game early on its engines' scores or its length.
//! Scores are centipawns from White's point of view, one per ply, with a mate
//! as a large magnitude. `move_count` is in full moves, two plies each.

use serde::{Deserialize, Serialize};

use crate::game::{GameResult, Termination};

/// Draw rule: both engines' scores stay near zero for `move_count` moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawAdjudication {
    /// Plies played before the rule may apply.
    pub min_ply: u32,
    /// Consecutive full moves within `score_cp`.
    pub move_count: u32,
    /// Largest absolute score in centipawns, inclusive.
    pub score_cp: i32,
}

/// Resign rule: the losing side's score stays hopeless for `move_count` moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResignAdjudication {
    /// Consecutive full moves at or beyond `score_cp`.
    pub move_count: u32,
    /// Score magnitude in centipawns, inclusive.
    pub score_cp: i32,
    /// Both engines must report the score; otherwise the losing one is enough.
    #[serde(default = "default_resign_two_sided")]
    pub two_sided: bool,
}

const fn default_resign_two_sided() -> bool {
    true
}

/// The adjudication rules in force; `None` turns one off. Mate, stalemate and
/// the other draws by rule end a game whatever is set here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AdjudicationConfig {
    /// Full moves after which the game is a draw.
    pub max_moves: Option<u32>,
    pub draw: Option<DrawAdjudication>,
    pub resign: Option<ResignAdjudication>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Adjudication {
    pub result: GameResult,
    pub termination: Termination,
}

/// The verdict on a game so far, or `None` if no rule applies. `white_pov_cp`
/// holds one score per ply. The resign rule is tried first, then the draw rule,
/// then the move cap.
#[must_use]
pub fn adjudicate(white_pov_cp: &[i32], config: &AdjudicationConfig) -> Option<Adjudication> {
    let plies = white_pov_cp.len();

    if let Some(resign) = config.resign
        && resign.move_count > 0
    {
        let window = (resign.move_count as usize) * 2;
        if resign.two_sided && plies >= window {
            let tail = &white_pov_cp[plies - window..];
            let threshold = resign.score_cp.abs();
            if tail.iter().all(|&v| v <= -threshold) {
                return Some(Adjudication {
                    result: GameResult::BlackWin,
                    termination: Termination::AdjudicatedResign,
                });
            }
            if tail.iter().all(|&v| v >= threshold) {
                return Some(Adjudication {
                    result: GameResult::WhiteWin,
                    termination: Termination::AdjudicatedResign,
                });
            }
        } else if !resign.two_sided {
            let threshold = resign.score_cp.abs();
            if engine_reports_past_threshold(white_pov_cp, 0, resign.move_count as usize, |score| {
                score <= -threshold
            }) {
                return Some(Adjudication {
                    result: GameResult::BlackWin,
                    termination: Termination::AdjudicatedResign,
                });
            }
            if engine_reports_past_threshold(white_pov_cp, 1, resign.move_count as usize, |score| {
                score >= threshold
            }) {
                return Some(Adjudication {
                    result: GameResult::WhiteWin,
                    termination: Termination::AdjudicatedResign,
                });
            }
        }
    }

    if let Some(draw) = config.draw
        && draw.move_count > 0
    {
        let window = (draw.move_count as usize) * 2;
        if plies as u32 >= draw.min_ply && plies >= window {
            let tail = &white_pov_cp[plies - window..];
            let threshold = draw.score_cp.abs();
            if tail.iter().all(|&v| v.abs() <= threshold) {
                return Some(Adjudication {
                    result: GameResult::Draw,
                    termination: Termination::AdjudicatedDraw,
                });
            }
        }
    }

    if let Some(max_moves) = config.max_moves
        && max_moves > 0
        && plies >= (max_moves as usize) * 2
    {
        return Some(Adjudication {
            result: GameResult::Draw,
            termination: Termination::MaxMoves,
        });
    }

    None
}

fn engine_reports_past_threshold(
    scores: &[i32],
    ply_parity: usize,
    required: usize,
    predicate: impl Fn(i32) -> bool,
) -> bool {
    let mut matching = 0;
    for (index, &score) in scores.iter().enumerate().rev() {
        if index % 2 != ply_parity {
            continue;
        }
        if !predicate(score) {
            return false;
        }
        matching += 1;
        if matching == required {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_config_never_adjudicates() {
        let cfg = AdjudicationConfig::default();
        assert_eq!(adjudicate(&[0, 0, 0, 0, 0, 0], &cfg), None);
    }

    #[test]
    fn resign_white_loses() {
        let cfg = AdjudicationConfig {
            resign: Some(ResignAdjudication {
                move_count: 2,
                score_cp: 800,
                two_sided: true,
            }),
            ..Default::default()
        };
        // The last four plies are all at or below -800.
        let scores = [10, -50, -900, -1000, -1200, -1500];
        assert_eq!(
            adjudicate(&scores, &cfg),
            Some(Adjudication {
                result: GameResult::BlackWin,
                termination: Termination::AdjudicatedResign,
            })
        );
    }

    #[test]
    fn resign_black_loses() {
        let cfg = AdjudicationConfig {
            resign: Some(ResignAdjudication {
                move_count: 2,
                score_cp: 800,
                two_sided: true,
            }),
            ..Default::default()
        };
        let scores = [900, 1000, 1100, 1200];
        assert_eq!(
            adjudicate(&scores, &cfg),
            Some(Adjudication {
                result: GameResult::WhiteWin,
                termination: Termination::AdjudicatedResign,
            })
        );
    }

    #[test]
    fn two_sided_resign_requires_both_engines_for_full_window() {
        let cfg = AdjudicationConfig {
            resign: Some(ResignAdjudication {
                move_count: 2,
                score_cp: 800,
                two_sided: true,
            }),
            ..Default::default()
        };
        // One ply of the window is inside the threshold.
        let scores = [-900, -50, -900, -1000];
        assert_eq!(adjudicate(&scores, &cfg), None);
        // Too few plies for the window.
        let short = [-900, -1000];
        assert_eq!(adjudicate(&short, &cfg), None);
    }

    #[test]
    fn one_sided_resign_uses_only_losing_engines_reports() {
        let cfg = AdjudicationConfig {
            resign: Some(ResignAdjudication {
                move_count: 2,
                score_cp: 800,
                two_sided: false,
            }),
            ..Default::default()
        };

        // White's own reports, plies 0 and 2, cross the threshold; Black's does
        // not.
        let scores = [-900, -50, -1000];
        assert_eq!(
            adjudicate(&scores, &cfg),
            Some(Adjudication {
                result: GameResult::BlackWin,
                termination: Termination::AdjudicatedResign,
            })
        );
    }

    #[test]
    fn legacy_resign_configuration_deserializes_as_two_sided() {
        let resign: ResignAdjudication =
            serde_json::from_str(r#"{"move_count":3,"score_cp":600}"#).unwrap();
        assert!(resign.two_sided);
    }

    #[test]
    fn draw_adjudication_triggers() {
        let cfg = AdjudicationConfig {
            draw: Some(DrawAdjudication {
                min_ply: 4,
                move_count: 2,
                score_cp: 8,
            }),
            ..Default::default()
        };
        let scores = [3, -2, 0, 5, -4, 1];
        assert_eq!(
            adjudicate(&scores, &cfg),
            Some(Adjudication {
                result: GameResult::Draw,
                termination: Termination::AdjudicatedDraw,
            })
        );
    }

    #[test]
    fn draw_respects_min_ply() {
        let cfg = AdjudicationConfig {
            draw: Some(DrawAdjudication {
                min_ply: 10,
                move_count: 2,
                score_cp: 8,
            }),
            ..Default::default()
        };
        // A drawn window, but before `min_ply`.
        let scores = [0, 0, 0, 0];
        assert_eq!(adjudicate(&scores, &cfg), None);
    }

    #[test]
    fn max_moves_is_a_draw() {
        let cfg = AdjudicationConfig {
            max_moves: Some(3),
            ..Default::default()
        };
        assert_eq!(adjudicate(&[0; 5], &cfg), None);
        assert_eq!(
            adjudicate(&[0; 6], &cfg),
            Some(Adjudication {
                result: GameResult::Draw,
                termination: Termination::MaxMoves,
            })
        );
    }

    #[test]
    fn resign_beats_draw_when_both_could_apply() {
        // The scores are too large for the draw rule.
        let cfg = AdjudicationConfig {
            draw: Some(DrawAdjudication {
                min_ply: 0,
                move_count: 1,
                score_cp: 10,
            }),
            resign: Some(ResignAdjudication {
                move_count: 1,
                score_cp: 800,
                two_sided: true,
            }),
            ..Default::default()
        };
        let scores = [1500, 1600];
        assert_eq!(
            adjudicate(&scores, &cfg).map(|a| a.termination),
            Some(Termination::AdjudicatedResign)
        );
    }
}
