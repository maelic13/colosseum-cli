//! Reading games from PGN: tags, results and the engines that played them.

use super::*;

/// Read games from a PGN, with the pair and colour assignment that a run's own
/// tags name. Without a subject, each outcome is that of the pair's first
/// engine, as in the journal. A PGN without the tags gives unpaired statistics.
pub(super) fn pgn_games(
    text: &str,
    subject: Option<&str>,
) -> (Vec<RawGame>, bool, ExcludedGames, Option<[String; 2]>, bool) {
    let mut paired_capable = true;
    let mut excluded = ExcludedGames::default();
    // Every engine named, with whether it was ever the perspective's engine and
    // whether it was ever its opponent.
    let mut engines = BTreeMap::<String, (bool, bool)>::new();
    let games = split_pgn(text)
        .into_iter()
        .filter_map(|game| {
            // A run's PGN also holds games that do not count: unscorable ones,
            // pairs finished after an SPRT's boundary, and those of invalidated
            // SPSA iterations.
            if let Some(class) = pgn_tag(game, "ColosseumSample")
                .filter(|class| !class.eq_ignore_ascii_case(OFFICIAL_SAMPLE))
            {
                excluded.record(&class);
                return None;
            }
            let result = pgn_tag(game, "Result")?;
            let white = pgn_tag(game, "White").unwrap_or_default();
            let black = pgn_tag(game, "Black").unwrap_or_default();
            let white_score = token_result(&result)?;
            let identity = pgn_identity(game);
            if identity.is_none() {
                paired_capable = false;
            }
            let first_white = match subject {
                Some(name) if white == name => Some(true),
                Some(name) if black == name => Some(false),
                Some(_) => return None,
                // An even assignment has the colours reversed, so its White is
                // the pair's second engine.
                None => identity
                    .as_ref()
                    .map(|identity| identity.slot.is_first_assignment()),
            };
            let outcome = if first_white == Some(false) {
                white_score.reversed()
            } else {
                white_score
            };
            if first_white.is_some() {
                let (first, second) = if first_white == Some(true) {
                    (white, black)
                } else {
                    (black, white)
                };
                engines.entry(first).or_default().0 = true;
                engines.entry(second).or_default().1 = true;
            }
            Some(RawGame {
                slot: identity.as_ref().map(|identity| identity.slot),
                opening: identity.as_ref().map(|identity| identity.opening.clone()),
                outcome,
                first_white,
            })
        })
        .collect::<Vec<_>>();
    let paired_capable = paired_capable && !games.is_empty();
    let names = pgn_engine_names(&engines);
    // A colour split is one engine against one opponent, so a PGN of more
    // engines has none.
    let games = if names.is_some() {
        games
    } else {
        games
            .into_iter()
            .map(|game| RawGame {
                first_white: None,
                ..game
            })
            .collect()
    };
    let several_opponents = engines.len() > 2;
    (games, paired_capable, excluded, names, several_opponents)
}

/// The perspective's engine and its opponent, when the PGN names exactly two
/// engines and neither ever changes role.
pub(super) fn pgn_engine_names(engines: &BTreeMap<String, (bool, bool)>) -> Option<[String; 2]> {
    let [(first, first_sides), (second, second_sides)] = engines.iter().collect::<Vec<_>>()[..]
    else {
        return None;
    };
    match (first_sides, second_sides) {
        ((true, false), (false, true)) => Some([first.clone(), second.clone()]),
        ((false, true), (true, false)) => Some([second.clone(), first.clone()]),
        _ => None,
    }
}

/// The pair, colour assignment and opening named by a run's PGN tags.
#[derive(Debug, Clone)]
pub(super) struct PgnIdentity {
    slot: PairSlot,
    opening: String,
}

pub(super) fn pgn_identity(game: &str) -> Option<PgnIdentity> {
    let pair_number: u32 = pgn_tag(game, "PairNumber")?.parse().ok()?;
    let pair_game: u32 = pgn_tag(game, "PairGame")?.parse().ok()?;
    if pair_number == 0 || pair_game == 0 {
        return None;
    }
    // Two games are a pair only on one opening, so the identity carries
    // whichever tag names it.
    let opening = pgn_tag(game, "OpeningIndex")
        .or_else(|| pgn_tag(game, "OpeningLabel"))
        .unwrap_or_else(|| format!("pair {pair_number}"));
    Some(PgnIdentity {
        slot: PairSlot {
            pair_number,
            pair_game,
        },
        opening,
    })
}

pub(super) fn split_pgn(text: &str) -> Vec<&str> {
    let starts = text
        .match_indices("[Event ")
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if starts.is_empty() {
        return Vec::new();
    }
    starts
        .iter()
        .enumerate()
        .map(|(index, start)| &text[*start..starts.get(index + 1).copied().unwrap_or(text.len())])
        .collect()
}

pub(super) fn pgn_tag(game: &str, name: &str) -> Option<String> {
    let prefix = format!("[{name} \"");
    game.lines().find_map(|line| {
        line.strip_prefix(&prefix)?
            .strip_suffix("\"]")
            .map(str::to_owned)
    })
}

pub(super) fn result_tokens(text: &str) -> Vec<RawGame> {
    text.split_whitespace()
        .filter_map(token_result)
        .map(|outcome| RawGame {
            slot: None,
            opening: None,
            outcome,
            first_white: None,
        })
        .collect()
}

pub(super) fn token_result(token: &str) -> Option<PairGameResult> {
    match token.trim_matches(|character: char| character == '"' || character == ',') {
        "1-0" => Some(PairGameResult::Win),
        "0-1" => Some(PairGameResult::Loss),
        "1/2-1/2" => Some(PairGameResult::Draw),
        _ => None,
    }
}
