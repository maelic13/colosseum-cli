//! A replay's report and the sample classes a written game may carry.

use super::*;

pub(super) const Z95: f64 = 1.959_963_984_540_054;

/// The `ColosseumSample` class of a game a run recorded but cannot score.
///
/// The runner abandons a game on an infrastructure fault — an engine that
/// never spawned, an affinity call the operating system refused — and still
/// writes it, because the abandoned game is the evidence for the abort. It
/// carries a result only because the report and PGN shapes require one, and
/// every driver leaves it out of its own statistics. A replay that scored it
/// would report a larger sample than the run ever had.
pub const UNSCORABLE_SAMPLE: &str = "unscorable";

/// The `ColosseumSample` class of a game that counts.
pub const OFFICIAL_SAMPLE: &str = "official";

/// The `ColosseumSample` class of a pair an SPRT finished after its boundary.
pub const POST_TERMINAL_SAMPLE: &str = "post-terminal";

/// The `ColosseumSample` class of a game of an invalidated SPSA iteration.
pub const INVALID_SAMPLE: &str = "invalid";

#[derive(Debug, Clone, Serialize)]
pub struct ReplayAttempt {
    pub authority: &'static str,
    pub path: PathBuf,
    pub accepted: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatsReplayReport {
    pub authority: &'static str,
    pub source: PathBuf,
    pub perspective: String,
    pub pairing: &'static str,
    pub games: u32,
    pub wins: u32,
    pub draws: u32,
    pub losses: u32,
    pub score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pentanomial: Option<[u32; 5]>,
    pub complete_pairs: u32,
    pub unpaired_games: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_statistics: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_statistics_unavailable: Option<String>,
    /// Games this source recorded that its own run did not count.
    pub excluded_games: u32,
    /// Those games by the sample class that excluded them.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub excluded_by_sample: BTreeMap<String, u32>,
    pub attempts: Vec<ReplayAttempt>,
    pub warnings: Vec<String>,
    pub telemetry: SearchTelemetryReport,
    /// Where each game's wall time went, from a run's journal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_phases: Option<GamePhaseReport>,
    /// The replayed games by colour, the perspective's engine first. Absent
    /// when the source cannot say which engine had White, or names more than
    /// two engines.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_colour: Option<Vec<EngineColourResults>>,
    /// How a run directory's counted games ended, overall and per engine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminations: Option<TerminationReport>,
    /// A run directory's faulted games and time losses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faults: Option<FaultReport>,
    /// A tournament's standings and pairs. A tournament has no pooled
    /// pentanomial or Elo: its games are against several opponents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tournament: Option<TournamentAnalysis>,
}

/// The complete colour-reversed units among `games`, as a pentanomial, and
/// how many games they hold. A unit counts when both of its assignments are
/// there, in order, on one opening; any other game is left unpaired.
pub(super) fn pair_units(games: &[RawGame]) -> (PentanomialVector, usize) {
    let mut sample = PentanomialVector::default();
    let mut paired_games = 0;
    let mut by_unit = BTreeMap::<(u32, u32), Vec<&RawGame>>::new();
    for game in games {
        if let Some(slot) = game.slot {
            by_unit.entry(slot.unit()).or_default().push(game);
        }
    }
    for unit in by_unit.values_mut() {
        unit.sort_by_key(|game| game.slot.map(|slot| slot.pair_game));
        let assignments = unit
            .iter()
            .filter_map(|game| game.slot.map(|slot| slot.pair_game))
            .collect::<Vec<_>>();
        if unit.len() == 2
            && unit[0].slot.is_some_and(PairSlot::is_first_assignment)
            && assignments[1] == assignments[0] + 1
            && unit[0].opening == unit[1].opening
        {
            sample.record_pair(unit[0].outcome, unit[1].outcome);
            paired_games += 2;
        }
    }
    (sample, paired_games)
}

pub(super) fn build_report(
    authority: &'static str,
    path: PathBuf,
    source: SourceGames,
    attempts: Vec<ReplayAttempt>,
) -> StatsReplayReport {
    let SourceGames {
        games,
        perspective,
        paired_capable,
        excluded,
        telemetry,
        names,
        several_opponents,
    } = source;
    let mut wins = 0;
    let mut draws = 0;
    let mut losses = 0;
    for game in &games {
        match game.outcome {
            PairGameResult::Win => wins += 1,
            PairGameResult::Draw => draws += 1,
            PairGameResult::Loss => losses += 1,
        }
    }
    let (mut sample, paired_games) = if paired_capable {
        pair_units(&games)
    } else {
        (PentanomialVector::default(), 0)
    };
    for _ in paired_games..games.len() {
        sample.record_unpaired_game();
    }
    let paired_statistics = pentanomial_statistics(&sample, Z95)
        .ok()
        .filter(|_| !several_opponents)
        .map(|stats| {
            json!({
                "score": stats.score,
                "variance": stats.variance,
                "standard_error": stats.standard_error,
                    "logistic_elo": {
                        "elo": stats.logistic_elo.elo,
                        "score": stats.logistic_elo.score,
                        "lower": stats.logistic_elo.lower,
                        "upper": stats.logistic_elo.upper,
                    },
                    "normalized_elo": {
                        "elo": stats.normalized_elo.elo,
                        "lower": stats.normalized_elo.lower,
                        "upper": stats.normalized_elo.upper,
                    },
                "los": stats.los,
                "draw_ratio": stats.draw_ratio,
                "pairs_ratio": stats.pairs_ratio,
                "win_loss_to_double_draw_ratio": stats.win_loss_to_double_draw_ratio,
            })
        });
    let unavailable = (sample.pairs() > 0 && paired_statistics.is_none() && !several_opponents)
        .then(|| {
            pentanomial_statistics(&sample, Z95)
                .expect_err("statistics were unavailable")
                .to_string()
        });
    let by_colour = games
        .iter()
        .map(|game| {
            game.first_white
                .map(|first_white| (first_white, game.outcome))
        })
        .collect::<Option<Vec<_>>>()
        .map(|games| {
            colour_results(
                games,
                names.unwrap_or_else(|| ["engine A".to_owned(), "engine B".to_owned()]),
            )
        });
    let games_count = games.len() as u32;
    let mut warnings = Vec::new();
    if !excluded.is_empty() {
        let (verb, pronoun) = if excluded.total() == 1 {
            ("was", "it")
        } else {
            ("were", "them")
        };
        warnings.push(format!(
            "{} {verb} excluded from the official sample; the run recorded {pronoun} without scoring {pronoun}",
            excluded.summary()
        ));
    }
    if several_opponents {
        warnings.push(
            "these games are against several opponents, so no pooled pentanomial or Elo is reported; replay the run directory for each pair's"
                .into(),
        );
    }
    if sample.unpaired_games() > 0 {
        warnings.push(
            "pair/opening identity is absent or incomplete for some games; unpaired W/D/L is reported without invented pentanomial statistics"
                .into(),
        );
    }
    if telemetry.status == "available" {
        warnings.push(telemetry.node_semantics_warning.into());
    }
    StatsReplayReport {
        authority,
        source: path,
        perspective,
        pairing: if several_opponents {
            "several-opponents"
        } else if sample.pairs() > 0 {
            "paired"
        } else {
            "unpaired"
        },
        games: games_count,
        wins,
        draws,
        losses,
        score: (f64::from(wins) + 0.5 * f64::from(draws)) / f64::from(games_count),
        pentanomial: (sample.pairs() > 0 && !several_opponents).then(|| sample.counts()),
        complete_pairs: sample.pairs(),
        unpaired_games: sample.unpaired_games(),
        paired_statistics,
        paired_statistics_unavailable: unavailable,
        excluded_games: excluded.total(),
        excluded_by_sample: excluded.0,
        attempts,
        warnings,
        telemetry,
        game_phases: None,
        by_colour,
        terminations: None,
        faults: None,
        tournament: None,
    }
}

/// The names of engines A and B of the run directory a structured source
/// sits in, as its PGN names them: the label, or the executable's file stem.
pub(crate) fn run_engine_names(source: &Path) -> Option<[String; 2]> {
    let config: Value =
        serde_json::from_slice(&fs::read(source.parent()?.join("resolved-config.json")).ok()?)
            .ok()?;
    let name = |key: &str| -> Option<String> {
        let engine = config.get(key)?;
        if let Some(label) = engine.get("label").and_then(Value::as_str) {
            return Some(label.to_owned());
        }
        Path::new(engine.get("executable")?.as_str()?)
            .file_stem()?
            .to_str()
            .filter(|stem| !stem.is_empty())
            .map(str::to_owned)
    };
    let [a, b] = [name("engine_a")?, name("engine_b")?];
    // The run's PGN names two sides of one name by their side, and so must
    // every figure read back from it.
    Some(if a == b {
        [format!("{a} (A)"), format!("{b} (B)")]
    } else {
        [a, b]
    })
}
