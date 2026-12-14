//! A finished run's results: the paired score, each engine's colours and its search.

use super::*;

/// One engine's games with one colour, from that engine's side of the board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ColourRecord {
    pub games: u32,
    pub wins: u32,
    pub draws: u32,
    pub losses: u32,
    /// Points per game, absent without games.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

impl ColourRecord {
    fn add(&mut self, outcome: PairGameResult) {
        match outcome {
            PairGameResult::Win => self.wins += 1,
            PairGameResult::Draw => self.draws += 1,
            PairGameResult::Loss => self.losses += 1,
        }
        self.games += 1;
        self.score =
            Some((f64::from(self.wins) + 0.5 * f64::from(self.draws)) / f64::from(self.games));
    }
}

/// One engine's games as White and as Black.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineColourResults {
    pub engine: String,
    pub as_white: ColourRecord,
    pub as_black: ColourRecord,
}

/// Both engines' games by colour from the first engine's outcomes: whether
/// it had White, and how it scored. The second engine's record is the same
/// games from the other side of the board.
pub(super) fn colour_results(
    games: impl IntoIterator<Item = (bool, PairGameResult)>,
    names: [String; 2],
) -> Vec<EngineColourResults> {
    let [first_name, second_name] = names;
    let mut first = EngineColourResults {
        engine: first_name,
        as_white: ColourRecord::default(),
        as_black: ColourRecord::default(),
    };
    let mut second = EngineColourResults {
        engine: second_name,
        as_white: ColourRecord::default(),
        as_black: ColourRecord::default(),
    };
    for (first_white, outcome) in games {
        if first_white {
            first.as_white.add(outcome);
            second.as_black.add(outcome.reversed());
        } else {
            first.as_black.add(outcome);
            second.as_white.add(outcome.reversed());
        }
    }
    vec![first, second]
}

/// What a run reports at its end, read back from its run directory exactly
/// as `stats` replays it: a two-engine run's paired score and games by
/// colour, a tournament's standings and pairs, how the counted games ended,
/// the faults and how they were scored, and each engine's search telemetry
/// from every game in the PGN.
#[derive(Debug, Clone, Serialize)]
pub struct RunResults {
    /// A two-engine run's official sample by colour-reversed pair, from
    /// engine A's side.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired: Option<PairedScore>,
    /// Engine A first, for a two-engine run. Only games of the official
    /// sample count: post-terminal pairs and games nobody could score are
    /// left out, as the sample leaves them out.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub by_colour: Vec<EngineColourResults>,
    pub telemetry: SearchTelemetryReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminations: Option<TerminationReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faults: Option<FaultReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tournament: Option<TournamentAnalysis>,
    /// Why the journal's analysis is missing, when it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analysis_unavailable: Option<String>,
}

/// A two-engine run's official sample counted by colour-reversed pair: the
/// pentanomial, and the Elo and normalized Elo estimated from it with their
/// 95% intervals, as the run's progress reports them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PairedScore {
    /// Pairs scoring 0, 0.5, 1, 1.5 and 2 for engine A.
    pub pentanomial: [u32; 5],
    pub complete_pairs: u32,
    /// Counted games whose pair is not complete: in no paired figure.
    pub unpaired_games: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elo: Option<EloEstimate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normalized_elo: Option<EloEstimate>,
    /// Why there are no estimates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimates_unavailable: Option<String>,
}

/// A point estimate and its 95% interval.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct EloEstimate {
    pub elo: f64,
    pub lower: f64,
    pub upper: f64,
}

impl PairedScore {
    fn from_journal(journal: &[u8]) -> Self {
        let (games, _) = journal_games(journal);
        let (sample, paired_games) = pair_units(&games);
        let (elo, normalized_elo, estimates_unavailable) =
            match pentanomial_statistics(&sample, Z95) {
                Ok(statistics) => (
                    Some(EloEstimate {
                        elo: statistics.logistic_elo.elo,
                        lower: statistics.logistic_elo.lower,
                        upper: statistics.logistic_elo.upper,
                    }),
                    Some(EloEstimate {
                        elo: statistics.normalized_elo.elo,
                        lower: statistics.normalized_elo.lower,
                        upper: statistics.normalized_elo.upper,
                    }),
                    None,
                ),
                Err(error) => (None, None, Some(error.to_string())),
            };
        Self {
            pentanomial: sample.counts(),
            complete_pairs: sample.counts().iter().sum(),
            unpaired_games: (games.len() - paired_games) as u32,
            elo,
            normalized_elo,
            estimates_unavailable,
        }
    }
}

/// The end-of-run results of the run in `root`: a two-engine run's, whose
/// engines A and B are named `names` in its PGN, or a tournament's, which
/// names its participants itself.
pub fn run_results(root: &Path, names: Option<[&str; 2]>) -> RunResults {
    let journal = fs::read(root.join(crate::journal::JOURNAL_FILE)).unwrap_or_default();
    let paired = names.map(|_| PairedScore::from_journal(&journal));
    let by_colour = match names {
        Some(names) => {
            let games = crate::journal::read_journal_bytes(&journal)
                .into_iter()
                .filter(|record| {
                    record.scorable && record.sample.eq_ignore_ascii_case(OFFICIAL_SAMPLE)
                })
                .filter_map(|record| {
                    let first_white = side_had_white(&record.white)?;
                    let white_score = PairGameResult::for_white(record.result);
                    Some((
                        first_white,
                        if first_white {
                            white_score
                        } else {
                            white_score.reversed()
                        },
                    ))
                });
            colour_results(games, names.map(str::to_owned))
        }
        None => Vec::new(),
    };
    let telemetry = match fs::read_to_string(root.join(crate::journal::PGN_FILE)) {
        Ok(text) => run_telemetry(&text, &journal, names),
        Err(error) => unavailable(format!("the run's PGN could not be read: {error}")),
    };
    let (analysis, analysis_unavailable) = match analyse_directory(root, names) {
        Some(Ok(analysis)) => (Some(analysis), None),
        Some(Err(error)) => (None, Some(error)),
        None => (None, Some("the run has no journal".to_owned())),
    };
    let (terminations, faults, tournament) = match analysis {
        Some(analysis) => (
            Some(analysis.terminations),
            Some(analysis.faults),
            analysis.tournament,
        ),
        None => (None, None, None),
    };
    RunResults {
        paired,
        by_colour,
        telemetry,
        terminations,
        faults,
        tournament,
        analysis_unavailable,
    }
}

/// A run's search telemetry from its own PGN. A two-engine run's is kept per
/// side, which its journal records for every game, so one binary run twice
/// is still two engines; a tournament's is per participant name.
pub(super) fn run_telemetry(
    pgn: &str,
    journal: &[u8],
    names: Option<[&str; 2]>,
) -> SearchTelemetryReport {
    let Some([a, b]) = names else {
        return analyze_pgn(pgn);
    };
    let games = crate::journal::read_journal_bytes(journal)
        .into_iter()
        .filter_map(|record| Some((record.number, side_had_white(&record.white)?)));
    analyze_run_pgn(pgn, &RunSides::new([a.to_owned(), b.to_owned()], games))
}

/// Whether the journal's `white` names engine A, for a two-engine run.
pub(super) fn side_had_white(white: &str) -> Option<bool> {
    if white.eq_ignore_ascii_case("a") {
        Some(true)
    } else if white.eq_ignore_ascii_case("b") {
        Some(false)
    } else {
        None
    }
}
