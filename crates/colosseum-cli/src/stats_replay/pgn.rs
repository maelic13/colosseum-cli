//! Reading games from PGN: tags, results and the engines that played them.

use super::*;

/// Read games from a PGN, using the schedule identity tags when they are there.
///
/// A Colosseum export names the pair each game belongs to and which colour
/// assignment it is, so the pentanomial unit survives the round trip. Without
/// a subject the outcome is taken from the pair's first engine — the one that
/// had White in assignment 1 — which is the perspective the journal uses,
/// so the two sources agree. A PGN without the tags yields no identity and the
/// caller falls back to labelled unpaired statistics.
pub(super) fn pgn_games(
    text: &str,
    subject: Option<&str>,
) -> (Vec<RawGame>, bool, ExcludedGames, Option<[String; 2]>, bool) {
    let mut paired_capable = true;
    let mut excluded = ExcludedGames::default();
    // Every engine the games name, and whether it was ever the perspective's
    // engine and ever its opponent.
    let mut engines = BTreeMap::<String, (bool, bool)>::new();
    let games = split_pgn(text)
        .into_iter()
        .filter_map(|game| {
            // A run's own export keeps the games it played but did not count:
            // a game abandoned on an infrastructure fault, the pairs an SPRT
            // finished after its boundary, and the games of an invalidated
            // SPSA iteration. The official sample excludes them exactly as the
            // journal does.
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
                // An even assignment is the same opening with the colours
                // reversed, so its White is the pair's second engine.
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
    // Colours are one engine's against one opponent: a PGN of more engines,
    // a tournament's, has no single split to give.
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

/// The perspective's engine and its opponent, when a PGN names exactly two
/// engines and each kept its side; a tournament's PGN names more, or swaps
/// which engine of an encounter comes first.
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

/// The schedule identity a Colosseum export carries.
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
    // Both games of a pair must agree on their opening for the pair to be a
    // pair at all, so the identity carries whichever the export named.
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
