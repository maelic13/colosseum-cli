//! Reading games from a journal, a structured report or a log, by the source's authority.

use super::*;

/// What one evidence source yielded.
pub(super) struct SourceGames {
    pub(super) games: Vec<RawGame>,
    pub(super) perspective: String,
    pub(super) paired_capable: bool,
    /// Games the source recorded but did not count towards its official
    /// sample, so a reader can see they were left out rather than lost.
    pub(super) excluded: ExcludedGames,
    pub(super) telemetry: SearchTelemetryReport,
    /// The perspective's engine and its opponent, when the source names them.
    pub(super) names: Option<[String; 2]>,
    /// The games are against more than one opponent, as a tournament's PGN
    /// is: pooling them into one pentanomial and Elo gives no rating.
    pub(super) several_opponents: bool,
}

/// Read one evidence source, from `subject`'s side when the source names
/// it. A PGN chooses its side by name as it reads; a structured source is
/// read from engine A's side and turned round when the subject is engine B.
pub(super) fn read_source(
    authority: &'static str,
    path: &Path,
    subject: Option<&str>,
) -> Result<SourceGames, String> {
    let mut source = read_source_as_written(authority, path, subject)?;
    if authority != "pgn-export"
        && let (Some(subject), Some([first, second])) = (subject, source.names.clone())
    {
        if subject == second {
            for game in &mut source.games {
                game.outcome = game.outcome.reversed();
                game.first_white = game.first_white.map(|white| !white);
            }
            source.names = Some([second, first]);
            source.perspective = subject.to_owned();
        } else if subject == first {
            source.perspective = subject.to_owned();
        }
    }
    Ok(source)
}

pub(super) fn read_source_as_written(
    authority: &'static str,
    path: &Path,
    subject: Option<&str>,
) -> Result<SourceGames, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let journal = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("jsonl"));
    if journal && authority == "structured-run-store" {
        let (games, excluded) = journal_games(text.as_bytes());
        return Ok(SourceGames {
            games,
            perspective: "engine A".into(),
            paired_capable: true,
            excluded,
            telemetry: unavailable("the journal holds no PGN move annotations"),
            names: run_engine_names(path),
            several_opponents: false,
        });
    }
    match authority {
        "structured-run-store" => structured_games(&text).map(|(games, excluded)| SourceGames {
            games,
            perspective: "engine A".into(),
            paired_capable: true,
            excluded,
            telemetry: unavailable("structured source has no PGN move annotations"),
            names: run_engine_names(path),
            several_opponents: false,
        }),
        "pgn-export" => {
            let (games, paired_capable, excluded, names, several_opponents) =
                pgn_games(&text, subject);
            let perspective = match (subject, paired_capable) {
                (Some(value), _) => value.to_owned(),
                (None, true) => "first engine of each pair".into(),
                (None, false) => "White side".into(),
            };
            Ok(SourceGames {
                games,
                perspective,
                paired_capable,
                excluded,
                telemetry: analyze_pgn(&text),
                names,
                several_opponents,
            })
        }
        "forensic-log" => Ok(SourceGames {
            games: log_games(&text),
            perspective: "engine A".into(),
            paired_capable: true,
            excluded: ExcludedGames::default(),
            telemetry: unavailable("forensic log has no PGN move annotations"),
            names: run_engine_names(path),
            several_opponents: false,
        }),
        _ => Ok(SourceGames {
            games: result_tokens(&text),
            perspective: "White side (console tokens)".into(),
            paired_capable: false,
            excluded: ExcludedGames::default(),
            telemetry: unavailable("console source has no PGN move annotations"),
            names: None,
            several_opponents: false,
        }),
    }
}

pub(super) fn structured_games(text: &str) -> Result<(Vec<RawGame>, ExcludedGames), String> {
    let mut value: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if value.get("payload").is_some() {
        let payload = value
            .get("payload")
            .cloned()
            .ok_or_else(|| "checkpoint envelope has no payload".to_owned())?;
        let expected = value
            .get("payload_sha256")
            .and_then(Value::as_str)
            .ok_or_else(|| "checkpoint envelope has no payload checksum".to_owned())?;
        let actual = crate::digest::hex(&Sha256::digest(
            serde_json::to_vec(&payload).expect("JSON checkpoint payload is serializable"),
        ));
        if actual != expected {
            return Err("checkpoint payload checksum mismatch".into());
        }
        value = payload;
    }
    let mut candidates = Vec::<(Vec<RawGame>, ExcludedGames)>::new();
    collect_structured_candidates(&value, &mut candidates);
    candidates
        .into_iter()
        .max_by_key(|(games, _)| games.len())
        .ok_or_else(|| "structured document contains no game array".into())
}

pub(super) fn collect_structured_candidates(
    value: &Value,
    output: &mut Vec<(Vec<RawGame>, ExcludedGames)>,
) {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                if key == "official_pairs"
                    && let Some(pairs) = child.as_array()
                {
                    let candidate = structured_candidate(
                        pairs
                            .iter()
                            .flat_map(|pair| [pair.get("first"), pair.get("second")])
                            .flatten(),
                    );
                    if !candidate.0.is_empty() {
                        output.push(candidate);
                    }
                }
                if key == "games"
                    && let Some(games) = child.as_array()
                {
                    let candidate = structured_candidate(games.iter());
                    if !candidate.0.is_empty() {
                        output.push(candidate);
                    }
                }
                collect_structured_candidates(child, output);
            }
        }
        Value::Array(values) => {
            for child in values {
                collect_structured_candidates(child, output);
            }
        }
        _ => {}
    }
}

/// Read one array of structured games, counting what it cannot score.
///
/// A driver records the game it abandoned on an infrastructure fault and then
/// leaves it out of its own statistics. The replay does the same, and says how
/// many it left out so the count agrees with the run's own PGN.
pub(super) fn structured_candidate<'a>(
    values: impl Iterator<Item = &'a Value>,
) -> (Vec<RawGame>, ExcludedGames) {
    let mut games = Vec::new();
    let mut excluded = ExcludedGames::default();
    for value in values {
        if value.get("scorable").and_then(Value::as_bool) == Some(false) {
            excluded.record(UNSCORABLE_SAMPLE);
            continue;
        }
        if let Some(game) = parse_structured_game(value) {
            games.push(game);
        }
    }
    (games, excluded)
}

pub(super) fn parse_structured_game(value: &Value) -> Option<RawGame> {
    // The forensic log reads games one event at a time and has no array to
    // count exclusions against, so the guard stays here as well.
    if value.get("scorable").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let result = value.get("result")?.as_str()?;
    let white = value.get("white").and_then(Value::as_str);
    let white_score = match result {
        "WhiteWin" | "white-win" | "1-0" => PairGameResult::Win,
        "BlackWin" | "black-win" | "0-1" => PairGameResult::Loss,
        "Draw" | "draw" | "1/2-1/2" => PairGameResult::Draw,
        _ => return None,
    };
    let slot = structured_slot(value);
    let first_white = white.and_then(side_had_white);
    let outcome = match white {
        // A match or an SPRT names the two sides of its own pair, so the
        // record says outright which of them had White.
        Some(side) if side.eq_ignore_ascii_case("a") => white_score,
        Some(side) if side.eq_ignore_ascii_case("b") => white_score.reversed(),
        // A tournament names participants by identity instead, and its
        // encounter alternates colours: the odd assignment gave White to the
        // engine the pair is scored from. Taking every game from White's side
        // would score a pair as its two colours rather than as one contest.
        _ => match slot {
            Some(slot) if !slot.is_first_assignment() => white_score.reversed(),
            _ => white_score,
        },
    };
    Some(RawGame {
        slot,
        opening: value
            .get("opening")
            .map(|opening| serde_json::to_string(opening).unwrap_or_default()),
        outcome,
        first_white,
    })
}

/// Read the pair slot a structured game records.
///
/// A tournament game names its encounter and its position inside it. A match
/// or SPRT game names only its number, and there the pair is the two
/// consecutive games that share an opening, odd first.
pub(super) fn structured_slot(value: &Value) -> Option<PairSlot> {
    let field = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
    };
    // A journal record names its pair directly; a tournament result names its
    // encounter; a match result names only the game number.
    for (pair, game) in [
        ("pair_number", "pair_game"),
        ("encounter", "game_in_encounter"),
    ] {
        if let (Some(pair_number), Some(pair_game)) = (field(pair), field(game)) {
            return Some(PairSlot {
                pair_number,
                pair_game,
            });
        }
    }
    let number = field("number").filter(|number| *number > 0)?;
    Some(PairSlot {
        pair_number: number.div_ceil(2),
        pair_game: if number % 2 == 1 { 1 } else { 2 },
    })
}

/// The games of a run's journal, `games.jsonl`: every verified line, with the
/// games the run did not count set aside by the class it wrote them with.
///
/// A game nobody could score keeps its pair's or iteration's class in the
/// journal, marked `scorable: false`; it is set aside as `unscorable`, which
/// is how the run's own PGN tags it, so the two sources agree.
pub(super) fn journal_games(bytes: &[u8]) -> (Vec<RawGame>, ExcludedGames) {
    let mut games = Vec::new();
    let mut excluded = ExcludedGames::default();
    for record in crate::journal::read_journal_bytes(bytes) {
        if !record.scorable {
            excluded.record(UNSCORABLE_SAMPLE);
            continue;
        }
        if !record.sample.eq_ignore_ascii_case(OFFICIAL_SAMPLE) {
            excluded.record(&record.sample);
            continue;
        }
        let value = serde_json::to_value(&record).expect("a journal record is serializable");
        if let Some(game) = parse_structured_game(&value) {
            games.push(game);
        }
    }
    (games, excluded)
}

pub(super) fn log_games(text: &str) -> Vec<RawGame> {
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|value| value.get("event").and_then(Value::as_str) == Some("game-completed"))
        .filter_map(|value| parse_structured_game(&value["game"]))
        .collect()
}
