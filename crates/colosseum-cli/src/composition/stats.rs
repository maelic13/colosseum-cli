//! The `stats` command: replay, and the offline experiment planners.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Subcommand, ValueEnum};
use colosseum_application::{
    FixedPlanObjective, FixedPlanRequest, SprtLengthPlanRequest, plan_fixed, plan_sprt_length,
};

use crate::composition::shared::{MachineOutput, print_json};
use crate::composition::sprt::SprtModelArg;
use crate::progress;

#[derive(Debug, Args)]
pub(crate) struct StatsCommand {
    /// Run directory or structured JSON, PGN, log, or console-text file.
    pub(crate) input: Option<PathBuf>,
    /// The engine whose side the replay reports from, by name. A run
    /// directory refuses a name that is not one of its engines.
    #[arg(long)]
    pub(crate) subject: Option<String>,
    #[command(subcommand)]
    pub(crate) action: Option<StatsAction>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum StatsAction {
    /// Plan prospective fixed-N or expected SPRT length.
    Plan(StatsPlanCommand),
}

#[derive(Debug, Args)]
pub(crate) struct StatsPlanCommand {
    #[command(subcommand)]
    pub(crate) action: StatsPlanAction,
}

#[derive(Debug, Subcommand)]
pub(crate) enum StatsPlanAction {
    /// Estimate fixed-N pairs under explicit distribution assumptions.
    Fixed(StatsFixedPlanCommand),
    /// Simulate a capped SPRT length distribution under explicit assumptions.
    Sprt(StatsSprtPlanCommand),
}

#[derive(Debug, Args)]
pub(crate) struct StatsFixedPlanCommand {
    #[arg(long, value_enum)]
    pub(crate) objective: FixedPlanObjectiveArg,
    #[arg(long, value_enum)]
    pub(crate) model: SprtModelArg,
    /// Positive effect (difference) or symmetric margin (equivalence), in selected Elo model.
    #[arg(long)]
    pub(crate) effect_or_margin: f64,
    #[arg(long, default_value_t = 0.05)]
    pub(crate) significance: f64,
    #[arg(long, default_value_t = 0.8)]
    pub(crate) power: f64,
    /// Five comma-separated pentanomial probabilities summing to one.
    #[arg(long)]
    pub(crate) distribution: String,
    /// Optional five comma-separated observed bin counts for achieved resolution.
    #[arg(long)]
    pub(crate) observed_pentanomial: Option<String>,
}

#[derive(Debug, Args)]
pub(crate) struct StatsSprtPlanCommand {
    #[arg(long, value_enum)]
    pub(crate) model: SprtModelArg,
    #[arg(long)]
    pub(crate) elo0: f64,
    #[arg(long)]
    pub(crate) elo1: f64,
    #[arg(long, default_value_t = 0.05)]
    pub(crate) alpha: f64,
    #[arg(long, default_value_t = 0.05)]
    pub(crate) beta: f64,
    /// Five comma-separated assumed true pentanomial probabilities.
    #[arg(long)]
    pub(crate) distribution: String,
    #[arg(long, default_value_t = 1_000, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) simulations: u32,
    #[arg(long, value_parser = clap::value_parser!(u32).range(2..))]
    pub(crate) max_pairs: u32,
    #[arg(long, default_value_t = 0)]
    pub(crate) seed: u64,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum FixedPlanObjectiveArg {
    Difference,
    Equivalence,
}

impl From<FixedPlanObjectiveArg> for FixedPlanObjective {
    fn from(value: FixedPlanObjectiveArg) -> Self {
        match value {
            FixedPlanObjectiveArg::Difference => Self::Difference,
            FixedPlanObjectiveArg::Equivalence => Self::Equivalence,
        }
    }
}
/// The run-directory file that holds a finished run's results as text.
pub(crate) const RESULTS_FILE: &str = "results.txt";

pub(crate) fn run_stats(command: StatsCommand, machine: bool) -> ExitCode {
    if let Some(StatsAction::Plan(plan)) = command.action {
        if command.input.is_some() || command.subject.is_some() {
            eprintln!("configuration error: stats plan does not accept replay input or --subject");
            return ExitCode::from(2);
        }
        return run_stats_plan(plan.action, machine);
    }
    let Some(input) = command.input else {
        eprintln!("configuration error: stats requires an input path or the plan subcommand");
        return ExitCode::from(2);
    };
    match crate::stats_replay::replay(&input, command.subject.as_deref()) {
        Ok(report) => {
            for warning in &report.warnings {
                eprintln!("stats warning: {warning}");
            }
            if machine {
                print_json(&MachineOutput::StatsReplay { report });
            } else {
                println!(
                    "authority: {} ({})",
                    report.authority,
                    report.source.display()
                );
                println!("perspective: {}", report.perspective);
                println!(
                    "{} games: {} wins, {} draws, {} losses; score {:.6}",
                    report.games, report.wins, report.draws, report.losses, report.score
                );
                println!(
                    "pairing: {}; {} paired games, {} unpaired games",
                    report.pairing,
                    u64::from(report.complete_pairs) * 2,
                    report.unpaired_games
                );
                if let Some(vector) = report.pentanomial {
                    println!("pentanomial: {vector:?}");
                }
                if let Some(by_colour) = &report.by_colour {
                    for line in colour_lines(by_colour) {
                        println!("{line}");
                    }
                }
                if let Some(reason) = &report.paired_statistics_unavailable {
                    println!("paired statistics unavailable: {reason}");
                }
                if let Some(tournament) = &report.tournament {
                    for line in tournament_lines(tournament) {
                        println!("{line}");
                    }
                }
                if let Some(terminations) = &report.terminations {
                    for line in termination_lines(terminations) {
                        println!("{line}");
                    }
                }
                if let Some(faults) = &report.faults {
                    for line in fault_lines(faults) {
                        println!("{line}");
                    }
                }
                if let Some(pondering) = &report.pondering {
                    for line in pondering_lines(pondering) {
                        println!("{line}");
                    }
                }
                println!("search telemetry: {}", report.telemetry.status);
                if let Some(reason) = &report.telemetry.unavailable_reason {
                    println!("telemetry unavailable: {reason}");
                }
                for engine in &report.telemetry.engines {
                    println!(
                        "{}: {}/{} annotated moves ({:.1}%); depth mean/median {}; non-mate depth mean/median {} over {} moves; nodes per move mean/median {}; elapsed mean/median {}; implied NPS mean/median {}; total nodes over total time {}",
                        engine.engine,
                        engine.annotated_moves,
                        engine.eligible_moves,
                        engine.annotation_coverage * 100.0,
                        metric_text(&engine.depth),
                        metric_text(&engine.non_mate_depth),
                        engine.non_mate_depth.samples,
                        metric_text(&engine.nodes),
                        metric_text(&engine.elapsed_seconds),
                        metric_text(&engine.implied_nps),
                        engine
                            .nodes_per_second
                            .map_or_else(|| "unavailable".to_owned(), |nps| format!("{nps:.3}")),
                    );
                    if let Some(line) = overhead_text(&engine.harness_overhead_ms) {
                        println!("{}: {line}", engine.engine);
                    }
                    if let Some(budget) = &engine.node_budget {
                        println!("{}: {}", engine.engine, node_budget_text(budget));
                    }
                }
                if let Some(phases) = &report.game_phases {
                    println!(
                        "game phases over {} games, ms mean / p50 / p90 / p99 / max:",
                        phases.games
                    );
                    for phase in &phases.phases {
                        println!(
                            "  {:<17} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1}",
                            phase.phase,
                            phase.mean_ms,
                            phase.p50_ms,
                            phase.p90_ms,
                            phase.p99_ms,
                            phase.max_ms
                        );
                    }
                }
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("statistics replay failed: {error}");
            ExitCode::FAILURE
        }
    }
}

/// One line per engine: its games as White, then as Black.
pub(crate) fn colour_lines(by_colour: &[crate::stats_replay::EngineColourResults]) -> Vec<String> {
    let record = |record: &crate::stats_replay::ColourRecord| match record.score {
        Some(score) => format!(
            "{} W / {} D / {} L of {}, score {:.1}%",
            record.wins,
            record.draws,
            record.losses,
            record.games,
            score * 100.0
        ),
        None => "no games".to_owned(),
    };
    by_colour
        .iter()
        .map(|engine| {
            format!(
                "{}: as White {}; as Black {}",
                engine.engine,
                record(&engine.as_white),
                record(&engine.as_black)
            )
        })
        .collect()
}

/// The text of the results file: the figures `stats` replays from the same run
/// directory.
pub(crate) fn run_results_lines(results: &crate::stats_replay::RunResults) -> Vec<String> {
    let mut lines = results
        .paired
        .as_ref()
        .map(paired_score_lines)
        .unwrap_or_default();
    lines.extend(colour_lines(&results.by_colour));
    if let Some(tournament) = &results.tournament {
        lines.extend(tournament_lines(tournament));
    }
    if let Some(terminations) = &results.terminations {
        lines.extend(termination_lines(terminations));
    }
    if let Some(faults) = &results.faults {
        lines.extend(fault_lines(faults));
    }
    if let Some(pondering) = &results.pondering {
        lines.extend(pondering_lines(pondering));
    }
    if let Some(reason) = &results.analysis_unavailable {
        lines.push(format!("game analysis unavailable: {reason}"));
    }
    let telemetry = &results.telemetry;
    if let Some(reason) = &telemetry.unavailable_reason {
        lines.push(format!("search telemetry unavailable: {reason}"));
    }
    for engine in &telemetry.engines {
        let mut parts = vec![format!(
            "{} of {} moves annotated ({:.1}%)",
            grouped(engine.annotated_moves.into()),
            grouped(engine.eligible_moves.into()),
            engine.annotation_coverage * 100.0
        )];
        if let (Some(mean), Some(median)) = (engine.depth.mean, engine.depth.median) {
            parts.push(format!("depth {mean:.2} mean, {median} median"));
        }
        if let (Some(mean), Some(median)) =
            (engine.non_mate_depth.mean, engine.non_mate_depth.median)
        {
            parts.push(format!(
                "without mate scores {mean:.2} mean, {median} median over {} moves",
                grouped(engine.non_mate_depth.samples.into())
            ));
        }
        if let Some(mean) = engine.nodes.mean {
            parts.push(format!("{} nodes per move", grouped(mean.round() as u64)));
        }
        if let Some(mean) = engine.elapsed_seconds.mean {
            parts.push(format!("{:.1} ms per move", mean * 1_000.0));
        }
        if let Some(nps) = engine.nodes_per_second {
            parts.push(format!("{:.2}M nodes per second", nps / 1e6));
        }
        lines.push(format!("{}: {}", engine.engine, parts.join("; ")));
        if let Some(budget) = &engine.node_budget {
            lines.push(format!("{}: {}", engine.engine, node_budget_text(budget)));
        }
    }
    if let Some(sides) = &telemetry.sides {
        lines.extend(side_lines(&telemetry.engines, sides));
    }
    lines
}

/// The two sides' speed over their own time and their depth, over the run and
/// by fifths of its games. A figure the moves do not give is left out.
fn side_lines(
    engines: &[crate::pgn_telemetry::EngineTelemetryReport],
    sides: &crate::pgn_telemetry::SideComparison,
) -> Vec<String> {
    let speed = |nps: f64| format!("{:.3}M", nps / 1e6);
    let ratio =
        |ratio: Option<f64>| ratio.map_or_else(String::new, |ratio| format!("; B/A {ratio:.4}"));
    let mut lines = Vec::new();
    let overall = sides
        .engines
        .iter()
        .filter_map(|name| engines.iter().find(|engine| engine.engine == *name))
        .filter_map(|engine| {
            Some(format!(
                "{} {}",
                engine.engine,
                speed(engine.engine_time_nps?)
            ))
        })
        .collect::<Vec<_>>();
    if !overall.is_empty() {
        lines.push(format!(
            "nodes per second over the engines' own time: {}{}",
            overall.join(", "),
            ratio(sides.engine_time_nps_b_over_a)
        ));
    }
    if !sides.fifths.is_empty() {
        lines.push("by fifths of the games, in the order they ended:".into());
    }
    for fifth in &sides.fifths {
        let window = match (fifth.started_unix_us, fifth.ended_unix_us) {
            (Some(start), Some(end)) => format!(", {} to {} UTC", utc_text(start), utc_text(end)),
            _ => String::new(),
        };
        let engines = fifth
            .engines
            .iter()
            .map(|engine| {
                let mut parts = Vec::new();
                if let Some(depth) = engine.depth {
                    parts.push(format!("depth {depth:.2}"));
                }
                if let Some(depth) = engine.non_mate_depth {
                    parts.push(format!("{depth:.2} without mate scores"));
                }
                if let Some(nps) = engine.engine_time_nps {
                    parts.push(format!("{} NPS", speed(nps)));
                }
                if parts.is_empty() {
                    parts.push("no figures".into());
                }
                format!("{} {}", engine.engine, parts.join(", "))
            })
            .collect::<Vec<_>>();
        lines.push(format!(
            "  fifth {} ({} game{}{window}): {}{}",
            fifth.fifth,
            fifth.games,
            if fifth.games == 1 { "" } else { "s" },
            engines.join("; "),
            ratio(fifth.engine_time_nps_b_over_a)
        ));
    }
    lines
}

/// `2026-12-21 21:03:05`, from microseconds since the Unix epoch.
fn utc_text(unix_us: u64) -> String {
    let seconds = unix_us / 1_000_000;
    let (days, time) = (seconds / 86_400, seconds % 86_400);
    // Civil date from days since 1970-01-01, in 400-year eras that begin on
    // 1 March.
    let days = days as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        time / 3_600,
        time / 60 % 60,
        time % 60
    )
}

/// `node budget 5,000: largest 5,000 nodes reported; 0 of 120 moves over`.
pub(crate) fn node_budget_text(metric: &crate::pgn_telemetry::NodeBudgetMetric) -> String {
    let largest = metric.max_nodes.map_or_else(
        || "no node count reported".to_owned(),
        |nodes| {
            let noun = if nodes == 1 { "node" } else { "nodes" };
            format!("largest {} {noun} reported", grouped(nodes))
        },
    );
    let unreported = metric.moves_with_budget - metric.reported_moves;
    let unreported = if unreported > 0 {
        format!(", {} reported no nodes", grouped(unreported.into()))
    } else {
        String::new()
    };
    format!(
        "node budget {}: {largest}; {} of {} moves over{unreported}",
        grouped(metric.budget),
        grouped(metric.over_budget.into()),
        grouped(metric.moves_with_budget.into()),
    )
}

/// `Elo -2.1 +/- 7.5; nElo -6.2 +/- 15.2 over 2000 paired games`, then `Ptnml:
/// [24, 252, 474, 221, 29]` and any games outside a complete pair.
fn paired_score_lines(paired: &crate::stats_replay::PairedScore) -> Vec<String> {
    let paired_games = progress::plural(u64::from(paired.complete_pairs) * 2, "paired game");
    let estimates = match (paired.elo, paired.normalized_elo) {
        (Some(elo), Some(normalized)) => format!(
            "Elo {}; nElo {} over {paired_games}",
            progress::estimate(elo.elo, elo.lower, elo.upper),
            progress::estimate(normalized.elo, normalized.lower, normalized.upper),
        ),
        _ => format!(
            "Elo and nElo unavailable: {}",
            paired
                .estimates_unavailable
                .as_deref()
                .unwrap_or("no estimate")
        ),
    };
    let mut lines = vec![estimates, format!("Ptnml: {:?}", paired.pentanomial)];
    if paired.unpaired_games > 0 {
        lines.push(format!(
            "unpaired: {} outside a complete pair, in no paired figure",
            progress::plural(u64::from(paired.unpaired_games), "counted game")
        ));
    }
    lines
}

/// `+172.8`, or `unbounded` where the score gives no finite Elo.
fn elo_text(elo: Option<f64>) -> String {
    elo.map_or_else(|| "unbounded".to_owned(), |elo| format!("{elo:+.1}"))
}

/// `248-88-64 of 400, 73.0%, Elo +172.8 [+141.5, +206.9]`.
fn score_elo_text(result: &colosseum_core::ScoreElo) -> String {
    let score = result.score.map_or_else(
        || "no games".to_owned(),
        |score| format!("{:.1}%", score * 100.0),
    );
    format!(
        "{}-{}-{} of {}, {score}, Elo {} [{}, {}]",
        result.wins,
        result.draws,
        result.losses,
        result.games,
        elo_text(result.elo),
        elo_text(result.elo_lower),
        elo_text(result.elo_upper)
    )
}

fn pair_line(pair: &crate::run_analysis::PairReport) -> Vec<String> {
    let mut line = format!("vs {}: {}", pair.opponent, score_elo_text(&pair.result));
    if let (Some(vector), Some(elo)) = (pair.pentanomial, pair.pentanomial_elo) {
        line.push_str(&format!(
            "; Ptnml {vector:?}, Elo {:+.1} [{:+.1}, {:+.1}]",
            elo.elo, elo.lower, elo.upper
        ));
    }
    let mut lines = vec![line];
    if let Some(excluding) = &pair.excluding_faults {
        lines.push(format!(
            "  excluding {} fault-scored {}: {}",
            pair.fault_scored_games,
            if pair.fault_scored_games == 1 {
                "game"
            } else {
                "games"
            },
            score_elo_text(excluding)
        ));
    }
    lines
}

/// The standings, then the pairs grouped by engine: one group for a gauntlet's
/// seed, one per engine in a round robin.
pub(crate) fn tournament_lines(
    tournament: &crate::run_analysis::TournamentAnalysis,
) -> Vec<String> {
    let mut lines = Vec::new();
    match &tournament.standings_unavailable {
        Some(reason) => lines.push(format!("standings unavailable: {reason}")),
        None => {
            lines.push("standings, ratings with 95% intervals:".to_owned());
            lines.extend(standing_lines(&tournament.standings));
        }
    }
    lines.push(
        "pairs, each from its engine's side; Elo by the trinomial formula with a 95% interval:"
            .to_owned(),
    );
    let mut engine = None;
    for pair in &tournament.pairs {
        if engine != Some(&pair.engine) {
            lines.push(format!("  {}:", pair.engine));
            engine = Some(&pair.engine);
        }
        for line in pair_line(pair) {
            lines.push(format!("    {line}"));
        }
    }
    lines
}

/// `1. Name 3428.8 +/- 19.2 [3409.6, 3448.0] - 2007/2400 points (1787-440-173)`.
pub(crate) fn standing_lines(
    standings: &[colosseum_application::TournamentStanding],
) -> Vec<String> {
    standings
        .iter()
        .map(|standing| {
            let rating = if standing.fixed {
                format!("{:.1} (fixed)", standing.rating)
            } else {
                match standing.error_95 {
                    Some(error) => format!(
                        "{:.1} +/- {error:.1} [{:.1}, {:.1}]",
                        standing.rating,
                        standing.rating - error,
                        standing.rating + error
                    ),
                    None => format!("{:.1} (interval unavailable)", standing.rating),
                }
            };
            format!(
                "  {}. {} {rating} - {}/{} points ({}-{}-{})",
                standing.rank,
                standing.name,
                standing.points,
                standing.games,
                standing.wins,
                standing.draws,
                standing.losses
            )
        })
        .collect()
}

/// `Checkmate 1960, Threefold 291`, most frequent first.
fn counts_text(counts: &BTreeMap<String, u32>) -> String {
    if counts.is_empty() {
        return "none".to_owned();
    }
    let mut sorted = counts.iter().collect::<Vec<_>>();
    sorted.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    sorted
        .into_iter()
        .map(|(kind, count)| format!("{kind} {count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn termination_lines(report: &crate::run_analysis::TerminationReport) -> Vec<String> {
    let mut lines = vec![format!("terminations: {}", counts_text(&report.overall))];
    for engine in &report.by_engine {
        lines.push(format!(
            "  {}: won {}; drew {}; lost {}",
            engine.engine,
            counts_text(&engine.wins),
            counts_text(&engine.draws),
            counts_text(&engine.losses)
        ));
    }
    lines
}

pub(crate) fn fault_lines(report: &crate::run_analysis::FaultReport) -> Vec<String> {
    let faults = if report.faults.is_empty() {
        "none".to_owned()
    } else {
        report
            .faults
            .iter()
            .map(|fault| {
                format!(
                    "{} {} ({}) during {} x{}, scored as {}",
                    fault.engine,
                    fault.termination,
                    fault.kind,
                    fault.phase,
                    fault.games,
                    if fault.scored_as == "not scored" {
                        "nothing: not scored".to_owned()
                    } else {
                        format!("a {}", fault.scored_as)
                    }
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    let time_losses = report
        .time_losses
        .iter()
        .filter(|engine| engine.games > 0)
        .map(|engine| format!("{} {}", engine.engine, engine.games))
        .collect::<Vec<_>>();
    vec![
        format!("faults: {faults}"),
        format!(
            "time losses: {}",
            if time_losses.is_empty() {
                "none".to_owned()
            } else {
                time_losses.join(", ")
            }
        ),
    ]
}

/// One line per engine under `pondering:`.
pub(crate) fn pondering_lines(engines: &[crate::run_analysis::EnginePondering]) -> Vec<String> {
    let mut lines = vec!["pondering:".to_owned()];
    let ms = |nanos: u64| nanos as f64 / 1e6;
    lines.extend(engines.iter().map(|engine| {
        let gap = match (engine.ponderhit_gap_min_ns, engine.ponderhit_gap_median_ns) {
            (Some(smallest), Some(median)) => format!(
                ", gap from go ponder {:.3} ms smallest, {:.3} ms median",
                ms(smallest),
                ms(median)
            ),
            _ => String::new(),
        };
        format!(
            "  {}: {} in {}; {}{gap}",
            engine.engine,
            crate::progress::plural(engine.early_bestmoves.into(), "early bestmove"),
            crate::progress::plural(engine.games.into(), "game"),
            crate::progress::plural(engine.ponderhits.into(), "ponderhit"),
        )
    }));
    lines
}

pub(crate) fn print_results_file(
    results: Option<&crate::stats_replay::RunResults>,
    run_directory: &Path,
) {
    if results.is_some() {
        println!("results: {}", run_directory.join(RESULTS_FILE).display());
    }
}

/// `1234567` as `1,234,567`.
pub(crate) fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// `None` when the source recorded no overhead.
pub(crate) fn overhead_text(metric: &crate::pgn_telemetry::OverheadMetric) -> Option<String> {
    let (Some(p50), Some(p99), Some(p999), Some(max)) =
        (metric.p50, metric.p99, metric.p999, metric.max)
    else {
        return None;
    };
    let margin = if metric.moves_with_margin > 0 {
        format!(
            "{} of {} moves over the time margin",
            metric.over_margin, metric.moves_with_margin
        )
    } else {
        "time margin not recorded".to_owned()
    };
    Some(format!(
        "harness overhead p50 {p50:.0} ms, p99 {p99:.0} ms, p999 {p999:.0} ms, max {max:.0} ms over {} moves; {margin}",
        metric.samples
    ))
}

pub(crate) fn metric_text(metric: &crate::pgn_telemetry::TelemetryMetric) -> String {
    match (metric.mean, metric.median) {
        (Some(mean), Some(median)) => format!("{mean:.3}/{median:.3}"),
        _ => "unavailable".into(),
    }
}

pub(crate) fn run_stats_plan(action: StatsPlanAction, machine: bool) -> ExitCode {
    match action {
        StatsPlanAction::Fixed(command) => {
            let request = match parse_fixed_plan_request(command) {
                Ok(value) => value,
                Err(error) => {
                    eprintln!("configuration error: {error}");
                    return ExitCode::from(2);
                }
            };
            match plan_fixed(request) {
                Ok(report) => {
                    if machine {
                        print_json(&MachineOutput::StatsFixedPlan { report });
                    } else {
                        println!(
                            "required: {} games, in colour-reversed pairs",
                            report.required_games
                        );
                        println!(
                            "planned score half-width: {:.8}",
                            report.planned_score_half_width
                        );
                        if let Some(achieved) = &report.achieved_resolution {
                            println!(
                                "observed {} games: estimate {:.4}, interval {:.4}..{:.4}, conservative resolution {:.4}",
                                u64::from(achieved.pairs) * 2,
                                achieved.estimate,
                                achieved.lower,
                                achieved.upper,
                                achieved.conservative_resolution
                            );
                        }
                        println!("interpretation: {}", report.interpretation);
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("statistics plan failed: {error}");
                    ExitCode::from(2)
                }
            }
        }
        StatsPlanAction::Sprt(command) => {
            let distribution = match parse_f64_five(&command.distribution) {
                Ok(value) => value,
                Err(error) => {
                    eprintln!("configuration error: {error}");
                    return ExitCode::from(2);
                }
            };
            let request = SprtLengthPlanRequest {
                model: command.model.into(),
                elo0: command.elo0,
                elo1: command.elo1,
                alpha: command.alpha,
                beta: command.beta,
                assumed_true_distribution: distribution,
                simulations: command.simulations,
                max_pairs: command.max_pairs,
                seed: command.seed,
            };
            match plan_sprt_length(request) {
                Ok(report) => {
                    if machine {
                        print_json(&MachineOutput::StatsSprtPlan { report });
                    } else {
                        println!(
                            "expected games: mean {:.2}, median {}, 5%..95% {}..{}; capped {} of {}",
                            report.mean_pairs * 2.0,
                            u64::from(report.median_pairs) * 2,
                            u64::from(report.p05_pairs) * 2,
                            u64::from(report.p95_pairs) * 2,
                            report.capped,
                            report.request.simulations
                        );
                        println!("interpretation: {}", report.interpretation);
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("statistics plan failed: {error}");
                    ExitCode::from(2)
                }
            }
        }
    }
}

pub(crate) fn parse_fixed_plan_request(
    command: StatsFixedPlanCommand,
) -> Result<FixedPlanRequest, String> {
    Ok(FixedPlanRequest {
        objective: command.objective.into(),
        model: command.model.into(),
        effect_or_margin: command.effect_or_margin,
        significance: command.significance,
        power: command.power,
        assumed_distribution: parse_f64_five(&command.distribution)?,
        observed_pentanomial: command
            .observed_pentanomial
            .as_deref()
            .map(parse_u32_five)
            .transpose()?,
    })
}

pub(crate) fn parse_f64_five(value: &str) -> Result<[f64; 5], String> {
    let parsed = value
        .split(',')
        .map(|item| {
            item.parse::<f64>()
                .map_err(|_| format!("invalid number {item:?}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    parsed
        .try_into()
        .map_err(|values: Vec<f64>| format!("expected five values, got {}", values.len()))
}

pub(crate) fn parse_u32_five(value: &str) -> Result<[u32; 5], String> {
    let parsed = value
        .split(',')
        .map(|item| {
            item.parse::<u32>()
                .map_err(|_| format!("invalid count {item:?}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    parsed
        .try_into()
        .map_err(|values: Vec<u32>| format!("expected five counts, got {}", values.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_written_as_its_utc_date_and_clock() {
        assert_eq!(utc_text(0), "1970-01-01 00:00:00");
        // Leap day of a leap year divisible by 400.
        assert_eq!(utc_text(951_782_400_000_000), "2000-02-29 00:00:00");
        assert_eq!(utc_text(1_798_059_785_999_999), "2026-12-23 21:03:05");
    }

    use std::path::PathBuf;

    #[test]
    fn counts_are_grouped_in_thousands() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(181_306), "181,306");
        assert_eq!(grouped(1_190_627), "1,190,627");
    }

    /// Manual check: prints the end-of-run results of the run directory named
    /// by `COLOSSEUM_RECORDED_RUN`, without replaying its games.
    #[test]
    #[ignore = "reads a recorded run directory named by COLOSSEUM_RECORDED_RUN"]
    fn the_end_of_run_results_of_a_recorded_run() {
        let root = PathBuf::from(
            std::env::var_os("COLOSSEUM_RECORDED_RUN")
                .expect("COLOSSEUM_RECORDED_RUN names a run directory"),
        );
        let [a, b] = crate::stats_replay::run_engine_names(&root.join("result.json"))
            .expect("the run directory names its engines");
        let results = crate::stats_replay::run_results(&root, Some([a.as_str(), b.as_str()]));
        for line in run_results_lines(&results) {
            println!("{line}");
        }
        println!("{}", serde_json::to_string_pretty(&results).unwrap());
    }
}
