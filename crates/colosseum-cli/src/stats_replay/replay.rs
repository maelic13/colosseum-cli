//! Replaying a run directory or a file: which games count and how they pair.

use super::*;

/// Games a source recorded outside its own official sample, counted by the
/// class that excluded them.
///
/// A replay that silently dropped them would report a smaller sample than the
/// file holds with nothing to explain the difference.
#[derive(Debug, Clone, Default)]
pub(super) struct ExcludedGames(pub(super) BTreeMap<String, u32>);

impl ExcludedGames {
    pub(super) fn record(&mut self, class: &str) {
        *self.0.entry(class.to_ascii_lowercase()).or_default() += 1;
    }

    pub(super) fn total(&self) -> u32 {
        self.0.values().sum()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// "1 unscorable game", "2 unscorable and 6 post-terminal games".
    pub(super) fn summary(&self) -> String {
        let parts = self
            .0
            .iter()
            .map(|(class, count)| format!("{count} {class}"))
            .collect::<Vec<_>>();
        let counted = match parts.split_last() {
            Some((last, [])) => last.clone(),
            Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
            None => "0".to_owned(),
        };
        if self.total() == 1 {
            format!("{counted} game")
        } else {
            format!("{counted} games")
        }
    }
}

/// Where a game sits in the schedule: which pair, and which colour assignment
/// of that pair.
///
/// A pentanomial unit is two consecutive assignments of one pair, so an
/// encounter played with four games per pair holds two units. Deriving that
/// from the game number instead would silently pair games from different
/// encounters whenever a pair is not exactly two games long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PairSlot {
    pub(super) pair_number: u32,
    pub(super) pair_game: u32,
}

impl PairSlot {
    /// The pentanomial unit this game belongs to.
    pub(super) fn unit(self) -> (u32, u32) {
        (self.pair_number, self.pair_game.div_ceil(2))
    }

    /// True for the assignment that played the pair's first engine as White.
    pub(super) fn is_first_assignment(self) -> bool {
        self.pair_game % 2 == 1
    }
}

#[derive(Debug, Clone)]
pub(super) struct RawGame {
    pub(super) slot: Option<PairSlot>,
    pub(super) opening: Option<String>,
    /// The outcome from the perspective's side.
    pub(super) outcome: PairGameResult,
    /// Whether the perspective's engine had White, when the source says.
    pub(super) first_white: Option<bool>,
}

/// Replay `path`, from `subject`'s side when one is named.
pub fn replay(path: &Path, subject: Option<&str>) -> Result<StatsReplayReport, String> {
    if path.is_dir() {
        let tournament = TournamentInputs::read(path).transpose()?;
        let names = run_engine_names(&path.join("resolved-config.json"));
        if let Some(subject) = subject {
            check_subject(path, subject, names.as_ref(), tournament.as_ref())?;
        }
        let mut report = replay_directory(path, subject)?;
        report.game_phases = game_phase_report(&path.join(crate::journal::JOURNAL_FILE));
        match analyse_directory(path, names.as_ref().map(|[a, b]| [a.as_str(), b.as_str()])) {
            Some(Ok(analysis)) => {
                report.terminations = Some(analysis.terminations);
                report.faults = Some(analysis.faults);
                report.tournament = analysis.tournament;
            }
            Some(Err(error)) => report
                .warnings
                .push(format!("the run's journal could not be analysed: {error}")),
            None => {}
        }
        if let Some(analysis) = report.tournament.clone() {
            report_tournament_as_pairs(&mut report, &analysis, subject);
        }
        Ok(report)
    } else if let Some(directory) = directory_of_named_journal(path) {
        replay(directory, subject)
    } else {
        let mut report = replay_file(path, subject)?;
        if let Some(subject) = subject
            && report.perspective != subject
        {
            return Err(format!(
                "--subject {subject:?} cannot be applied to {}: it names no engine of that source",
                path.display()
            ));
        }
        let journal = path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("jsonl"));
        if journal {
            report.game_phases = game_phase_report(path);
        }
        Ok(report)
    }
}

/// Refuse a `--subject` the run directory has no engine of, rather than
/// silently report from another side.
pub(super) fn check_subject(
    path: &Path,
    subject: &str,
    names: Option<&[String; 2]>,
    tournament: Option<&TournamentInputs>,
) -> Result<(), String> {
    let known = match (tournament, names) {
        (Some(inputs), _) => inputs
            .participants()
            .names()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        (None, Some(names)) => names.to_vec(),
        (None, None) => {
            return Err(format!(
                "--subject {subject:?} cannot be applied to {}: the run directory does not name its engines",
                path.display()
            ));
        }
    };
    if known.iter().any(|name| name == subject) {
        Ok(())
    } else {
        Err(format!(
            "--subject {subject:?} names no engine of {}; its engines are {}",
            path.display(),
            known
                .iter()
                .map(|name| format!("{name:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }
}

/// A tournament's games are against several opponents, so pooling them into
/// one pentanomial and one Elo gives a number that is not a rating. The pairs
/// carry the statistics instead; the top-level W/D/L is the subject's score
/// against the whole field, labelled as such. A tournament whose counted
/// games are all between one pair is that pair, and keeps its statistics.
pub(super) fn report_tournament_as_pairs(
    report: &mut StatsReplayReport,
    analysis: &TournamentAnalysis,
    subject: Option<&str>,
) {
    if analysis.pairs_played <= 1 {
        return;
    }
    report.pentanomial = None;
    report.paired_statistics = None;
    report.paired_statistics_unavailable = None;
    report.by_colour = None;
    report.pairing = "per-pair";
    report.complete_pairs = analysis.colour_pairs;
    report.unpaired_games = analysis.unpaired_games;
    report
        .warnings
        .retain(|warning| !warning.starts_with("pair/opening identity"));
    report.warnings.push(
        "a tournament's games are against several opponents, so no pooled pentanomial or Elo is reported; each pair's are under tournament.pairs"
            .into(),
    );
    let subject = subject.map(str::to_owned).or_else(|| {
        (analysis.format == "gauntlet" && analysis.subjects.len() == 1)
            .then(|| analysis.subjects[0].clone())
    });
    let Some(subject) = subject else {
        report.perspective =
            "first engine of each encounter; a tournament has no single side, see the pairs".into();
        return;
    };
    let mut own = analysis
        .pairs
        .iter()
        .filter(|pair| pair.engine == subject)
        .map(|pair| (pair.result.wins, pair.result.draws, pair.result.losses))
        .collect::<Vec<_>>();
    if own.is_empty() {
        // A gauntlet reports from its seeds' side; an opponent's own side is
        // the same games the other way round.
        own = analysis
            .pairs
            .iter()
            .filter(|pair| pair.opponent == subject)
            .map(|pair| (pair.result.losses, pair.result.draws, pair.result.wins))
            .collect();
    }
    let (wins, draws, losses) = own.into_iter().fold((0, 0, 0), |total, pair| {
        (total.0 + pair.0, total.1 + pair.1, total.2 + pair.2)
    });
    let games = wins + draws + losses;
    report.perspective = format!("{subject} against the whole field: a score, not a rating");
    report.games = games;
    report.wins = wins;
    report.draws = draws;
    report.losses = losses;
    report.score = if games == 0 {
        0.0
    } else {
        (f64::from(wins) + 0.5 * f64::from(draws)) / f64::from(games)
    };
}

pub(super) fn replay_directory(
    path: &Path,
    subject: Option<&str>,
) -> Result<StatsReplayReport, String> {
    // The final result, then the journal, which is the structured record of a
    // run still going or stopped. A checkpoint holds aggregates, not games, so
    // it is not a source of statistics.
    let candidates = [
        ("structured-run-store", path.join("result.json")),
        (
            "structured-run-store",
            path.join(crate::journal::JOURNAL_FILE),
        ),
        ("pgn-export", path.join("games.pgn")),
        ("forensic-log", path.join("run.log")),
        ("console", path.join("console.txt")),
    ];
    let mut attempts = Vec::new();
    for (authority, candidate) in candidates {
        if !candidate.is_file() {
            attempts.push(ReplayAttempt {
                authority,
                path: candidate,
                accepted: false,
                detail: "not present".into(),
            });
            continue;
        }
        match read_source(authority, &candidate, subject) {
            Ok(mut source) if !source.games.is_empty() => {
                attempts.push(ReplayAttempt {
                    authority,
                    path: candidate.clone(),
                    accepted: true,
                    detail: format!("replayed {} scored games", source.games.len()),
                });
                source.telemetry = directory_telemetry(path, source.telemetry);
                return Ok(build_report(authority, candidate, source, attempts));
            }
            Ok(source) => attempts.push(ReplayAttempt {
                authority,
                path: candidate,
                accepted: false,
                detail: empty_detail(&source.excluded),
            }),
            Err(error) => attempts.push(ReplayAttempt {
                authority,
                path: candidate,
                accepted: false,
                detail: error,
            }),
        }
    }
    Err(format!(
        "no replayable source found in {}; attempted structured store, PGN, forensic log and console",
        path.display()
    ))
}

/// Say why a source yielded nothing to score.
///
/// "No games" and "games the run itself did not count" are different facts,
/// and a reader looking at a file full of games deserves the second one.
pub(super) fn empty_detail(excluded: &ExcludedGames) -> String {
    if excluded.is_empty() {
        "contains no scored games".to_owned()
    } else {
        format!(
            "contains {} and nothing that belongs to the official sample",
            excluded.summary()
        )
    }
}

/// A run directory is one evidence set.
///
/// Statistics keep structured authority, but the annotations live in the
/// directory's own `games.pgn`, so reading the journal is no reason to report
/// telemetry as unavailable when the PGN beside it carries the moves.
///
/// A two-engine run's PGN is read per side, as its end-of-run results are,
/// even when the source replayed was the PGN itself, which knows only names.
pub(super) fn directory_telemetry(
    directory: &Path,
    from_source: SearchTelemetryReport,
) -> SearchTelemetryReport {
    let names = run_engine_names(&directory.join("resolved-config.json"));
    if from_source.status == "available" && names.is_none() {
        return from_source;
    }
    let pgn = directory.join("games.pgn");
    let Ok(text) = fs::read_to_string(&pgn) else {
        return from_source;
    };
    let journal = fs::read(directory.join(crate::journal::JOURNAL_FILE)).unwrap_or_default();
    let from_pgn = run_telemetry(
        &text,
        &journal,
        names.as_ref().map(|[a, b]| [a.as_str(), b.as_str()]),
    );
    if from_pgn.status == "available" {
        from_pgn
    } else {
        from_source
    }
}

/// The run directory whose journal a result names in place of its games, as
/// a tune's `result.json` does.
pub(super) fn directory_of_named_journal(path: &Path) -> Option<&Path> {
    let document: serde_json::Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let directory = path.parent()?;
    (document.get("games")?.as_str()? == crate::journal::JOURNAL_FILE
        && directory.join(crate::journal::JOURNAL_FILE).is_file())
    .then_some(directory)
}

pub(super) fn replay_file(path: &Path, subject: Option<&str>) -> Result<StatsReplayReport, String> {
    let authority = match path.extension().and_then(|value| value.to_str()) {
        Some(value) if value.eq_ignore_ascii_case("json") => "structured-run-store",
        Some(value) if value.eq_ignore_ascii_case("jsonl") => "structured-run-store",
        Some(value) if value.eq_ignore_ascii_case("pgn") => "pgn-export",
        Some(value) if value.eq_ignore_ascii_case("log") => "forensic-log",
        _ => "console",
    };
    let source = read_source(authority, path, subject)?;
    if source.games.is_empty() {
        return Err(format!(
            "{} {}",
            path.display(),
            empty_detail(&source.excluded)
        ));
    }
    let attempts = vec![ReplayAttempt {
        authority,
        path: path.to_owned(),
        accepted: true,
        detail: format!("replayed {} scored games", source.games.len()),
    }];
    Ok(build_report(authority, path.to_owned(), source, attempts))
}
