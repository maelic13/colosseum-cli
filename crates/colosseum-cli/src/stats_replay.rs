use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use colosseum_core::{PairGameResult, PentanomialVector, pentanomial_statistics};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::pgn_telemetry::{
    RunSides, SearchTelemetryReport, analyze_pgn, analyze_run_pgn, unavailable,
};
use crate::run_analysis::{
    FaultReport, TerminationReport, TournamentAnalysis, TournamentInputs, analyse_directory,
};

mod pgn;
mod phases;
mod replay;
mod report;
mod results;
mod sources;

use pgn::*;
pub(crate) use phases::*;
pub(crate) use replay::*;
pub(crate) use report::*;
pub(crate) use results::*;
use sources::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pgn_without_pair_identity_is_never_guessed_into_pairs() {
        let pgn = "[Event \"x\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"1-0\"]\n\n1-0\n\n[Event \"x\"]\n[White \"B\"]\n[Black \"A\"]\n[Result \"0-1\"]\n\n0-1\n";
        let (games, paired_capable, excluded, names, several_opponents) = pgn_games(pgn, Some("A"));
        assert!(excluded.is_empty());
        assert!(
            !paired_capable,
            "a PGN without identity tags must not claim pairs"
        );
        let report = build_report(
            "pgn-export",
            "x.pgn".into(),
            SourceGames {
                games,
                perspective: "A".into(),
                paired_capable,
                excluded,
                telemetry: unavailable("fixture has no annotations"),
                names,
                several_opponents,
            },
            vec![],
        );
        assert_eq!(report.wins, 2);
        assert_eq!(report.complete_pairs, 0);
        assert_eq!(report.unpaired_games, 2);
        assert_eq!(report.pairing, "unpaired");
    }

    /// One rendered game with the identity tags a Colosseum export carries,
    /// and its sample class when the run wrote one.
    fn game(
        number: u32,
        pair: u32,
        assignment: u32,
        white: &str,
        result: &str,
        sample: Option<&str>,
    ) -> String {
        let black = if white == "Alpha 1.0.0" {
            "Beta 1.0.0"
        } else {
            "Alpha 1.0.0"
        };
        let sample = sample
            .map(|class| format!("[ColosseumSample \"{class}\"]\n"))
            .unwrap_or_default();
        format!(
            "[Event \"Colosseum CLI fixed match\"]\n\
             [Site \"?\"]\n\
             [Date \"????.??.??\"]\n\
             [Round \"{number}\"]\n\
             [White \"{white}\"]\n\
             [Black \"{black}\"]\n\
             [Result \"{result}\"]\n\
             [GameNumber \"{number}\"]\n\
             [PairNumber \"{pair}\"]\n\
             [PairGame \"{assignment}\"]\n\
             [OpeningIndex \"0\"]\n\
             [OpeningLabel \"e4 e5\"]\n\
             {sample}\
             \n\
             1. e4 e5 {result}\n\n"
        )
    }

    /// Replay `text` as a `.pgn` file, the way `stats FILE.pgn` does.
    fn replay_pgn(text: &str) -> Result<StatsReplayReport, String> {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("games.pgn");
        fs::write(&path, text).unwrap();
        replay(&path, None)
    }

    /// The colour split counts the official sample only, from each engine's
    /// own side of the board: a post-terminal pair and a game nobody could
    /// score are recorded, but not counted.
    #[test]
    fn run_results_split_the_official_games_by_colour_and_leave_the_rest_out() {
        use colosseum_core::GameResult::{BlackWin, Draw, WhiteWin};
        let root = tempfile::tempdir().unwrap();
        let games = [
            // A wins as White, loses as Black, draws as White, wins as Black.
            (1, "a", WhiteWin, OFFICIAL_SAMPLE, true),
            (2, "b", WhiteWin, OFFICIAL_SAMPLE, true),
            (3, "a", Draw, OFFICIAL_SAMPLE, true),
            (4, "b", BlackWin, OFFICIAL_SAMPLE, true),
            (5, "a", BlackWin, POST_TERMINAL_SAMPLE, true),
            (6, "b", WhiteWin, OFFICIAL_SAMPLE, false),
        ];
        let mut journal = Vec::new();
        for (seq, (number, white, result, sample, scorable)) in games.into_iter().enumerate() {
            let game = crate::journal::GameRecord {
                white: white.into(),
                black: if white == "a" { "b" } else { "a" }.into(),
                result,
                sample: sample.into(),
                scorable,
                ..crate::run_writer::tests::record(number)
            };
            let span = crate::journal::PgnSpan {
                offset: 0,
                length: 0,
                sha256: String::new(),
            };
            journal.extend(crate::journal::encode_line(seq as u64, &game, &span));
        }
        fs::write(root.path().join(crate::journal::JOURNAL_FILE), journal).unwrap();

        let results = run_results(root.path(), Some(["Alpha", "Beta"]));
        let record = |wins, draws, losses| ColourRecord {
            games: wins + draws + losses,
            wins,
            draws,
            losses,
            score: Some(
                (f64::from(wins) + 0.5 * f64::from(draws)) / f64::from(wins + draws + losses),
            ),
        };
        assert_eq!(
            results.by_colour,
            [
                EngineColourResults {
                    engine: "Alpha".into(),
                    as_white: record(1, 1, 0),
                    as_black: record(1, 0, 1),
                },
                EngineColourResults {
                    engine: "Beta".into(),
                    as_white: record(1, 0, 1),
                    as_black: record(0, 1, 1),
                },
            ]
        );
        // By pair from A's side: a win and a loss (1), a draw and a win
        // (1.5); the third pair has a post-terminal and an unscorable game,
        // neither of which counts.
        let paired = results.paired.as_ref().unwrap();
        assert_eq!(paired.pentanomial, [0, 0, 1, 1, 0]);
        assert_eq!((paired.complete_pairs, paired.unpaired_games), (2, 0));
        assert!(paired.elo.is_some() && paired.normalized_elo.is_some());
        // No PGN, so no telemetry; the colours stand without it.
        assert_eq!(results.telemetry.status, "unavailable");
        // The same four counted games, by how they ended.
        let terminations = results.terminations.unwrap();
        assert_eq!(
            terminations.overall,
            BTreeMap::from([("Checkmate".to_owned(), 4)])
        );
        assert_eq!(terminations.by_engine[0].engine, "Alpha");
        assert_eq!(terminations.by_engine[0].losses.get("Checkmate"), Some(&1));
    }

    /// A PGN of two engines splits by colour under their own names; one of
    /// three engines cannot say whose colours a single split would be.
    #[test]
    fn a_pgn_of_two_engines_splits_by_colour_and_one_of_three_does_not() {
        let report = replay_pgn(&format!(
            "{}{}{}{}",
            game(1, 1, 1, "Alpha 1.0.0", "1-0", None),
            game(2, 1, 2, "Beta 1.0.0", "1-0", None),
            game(3, 2, 1, "Alpha 1.0.0", "1/2-1/2", None),
            game(4, 2, 2, "Beta 1.0.0", "0-1", None),
        ))
        .unwrap();
        let by_colour = report.by_colour.unwrap();
        assert_eq!(by_colour[0].engine, "Alpha 1.0.0");
        assert_eq!(by_colour[1].engine, "Beta 1.0.0");
        assert_eq!(
            (by_colour[0].as_white.wins, by_colour[0].as_white.draws),
            (1, 1)
        );
        assert_eq!(
            (by_colour[0].as_black.wins, by_colour[0].as_black.losses),
            (1, 1)
        );
        assert_eq!(by_colour[1].as_white.wins, 1);

        let third = game(5, 3, 1, "Alpha 1.0.0", "1-0", None).replace("Beta 1.0.0", "Gamma 1.0.0");
        let report = replay_pgn(&format!(
            "{}{}{third}",
            game(1, 1, 1, "Alpha 1.0.0", "1-0", None),
            game(2, 1, 2, "Beta 1.0.0", "1-0", None),
        ))
        .unwrap();
        assert!(report.by_colour.is_none(), "{:?}", report.by_colour);

        // Two engines, but the second encounter is Beta's: whose colours a
        // split would count changes from pair to pair.
        let report = replay_pgn(&format!(
            "{}{}{}{}",
            game(1, 1, 1, "Alpha 1.0.0", "1-0", None),
            game(2, 1, 2, "Beta 1.0.0", "1-0", None),
            game(3, 2, 1, "Beta 1.0.0", "1-0", None),
            game(4, 2, 2, "Alpha 1.0.0", "1-0", None),
        ))
        .unwrap();
        assert!(report.by_colour.is_none(), "{:?}", report.by_colour);
    }

    /// A PGN alone reproduces the pentanomial vector, because it says which
    /// pair each game belongs to and which colour assignment it is.
    #[test]
    fn the_frozen_annotated_fixture_replays_as_one_complete_pair() {
        let report =
            replay_pgn(include_str!("../../../tests/fixtures/annotated-games.pgn")).unwrap();
        assert_eq!(report.authority, "pgn-export");
        assert_eq!(report.pairing, "paired");
        assert_eq!(report.complete_pairs, 1);
        assert_eq!(report.unpaired_games, 0);
        // Alpha won its White game and lost the reversed one: one point of two.
        assert_eq!(report.pentanomial, Some([0, 0, 1, 0, 0]));
    }

    /// Two encounters of one game each, on the same opening.
    ///
    /// Numbering them one and two is enough for game-number arithmetic to
    /// call them a colour-reversed pair, but they are two different contests
    /// and their scores must never be added into one pentanomial unit.
    #[test]
    fn one_game_per_pair_is_never_joined_across_encounters() {
        let report = replay_pgn(&format!(
            "{}{}",
            game(1, 1, 1, "Alpha 1.0.0", "1-0", None),
            game(2, 2, 1, "Alpha 1.0.0", "0-1", None),
        ))
        .unwrap();
        assert_eq!(report.complete_pairs, 0);
        assert_eq!(report.unpaired_games, 2);
        assert_eq!(report.pentanomial, None);
    }

    /// Four games of one encounter are two pentanomial units, and the colour
    /// inversion belongs to every even assignment, not only to assignment two.
    #[test]
    fn four_games_per_pair_are_two_units_and_invert_every_even_assignment() {
        let report = replay_pgn(&format!(
            "{}{}{}{}",
            // The first unit is shared: Alpha wins as White, Beta wins as White.
            game(1, 1, 1, "Alpha 1.0.0", "1-0", None),
            game(2, 1, 2, "Beta 1.0.0", "1-0", None),
            // The second unit is Alpha's twice: as White, then as Black.
            game(3, 1, 3, "Alpha 1.0.0", "1-0", None),
            game(4, 1, 4, "Beta 1.0.0", "0-1", None),
        ))
        .unwrap();
        assert_eq!(report.complete_pairs, 2);
        assert_eq!(report.unpaired_games, 0);
        assert_eq!(report.pentanomial, Some([0, 0, 1, 0, 1]));
    }

    /// A run's own PGN keeps the pairs an SPRT finished after its boundary.
    /// Those are evidence, not sample: the replay leaves them out of the
    /// official vector and says so rather than dropping them silently.
    #[test]
    fn post_terminal_pairs_in_a_pgn_are_excluded_from_the_sample_and_named() {
        let official = Some(OFFICIAL_SAMPLE);
        let post_terminal = Some(POST_TERMINAL_SAMPLE);
        let report = replay_pgn(&format!(
            "{}{}{}{}{}{}",
            game(1, 1, 1, "Alpha 1.0.0", "1-0", official),
            game(2, 1, 2, "Beta 1.0.0", "0-1", official),
            game(3, 2, 1, "Alpha 1.0.0", "1/2-1/2", official),
            game(4, 2, 2, "Beta 1.0.0", "1-0", official),
            // Scored like the official pairs, it would move the vector.
            game(5, 3, 1, "Alpha 1.0.0", "0-1", post_terminal),
            game(6, 3, 2, "Beta 1.0.0", "1-0", post_terminal),
        ))
        .unwrap();
        assert_eq!(report.games, 4);
        assert_eq!(report.complete_pairs, 2);
        assert_eq!(report.unpaired_games, 0);
        // Alpha scored two of two, then one half of two.
        assert_eq!(report.pentanomial, Some([0, 1, 0, 0, 1]));
        assert_eq!(report.excluded_games, 2);
        assert_eq!(
            report.excluded_by_sample,
            BTreeMap::from([(POST_TERMINAL_SAMPLE.to_owned(), 2)])
        );
        assert!(
            report.warnings.iter().any(|warning| warning
                == "2 post-terminal games were excluded from the official sample; the run recorded them without scoring them"),
            "{:?}",
            report.warnings
        );
    }

    /// Nothing in the games of an invalidated SPSA iteration belongs to an
    /// official sample, and the replay says so instead of reporting them as
    /// statistics.
    #[test]
    fn a_pgn_of_only_invalid_games_is_refused_as_holding_no_official_sample() {
        let invalid = Some(INVALID_SAMPLE);
        let error = replay_pgn(&format!(
            "{}{}",
            game(1, 1, 1, "Alpha 1.0.0", "1-0", invalid),
            game(2, 1, 2, "Beta 1.0.0", "0-1", invalid),
        ))
        .unwrap_err();
        assert!(
            error.ends_with(
                "contains 2 invalid games and nothing that belongs to the official sample"
            ),
            "{error}"
        );
    }
}
