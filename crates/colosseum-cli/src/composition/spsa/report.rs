//! A finished tune's report: its result, the knobs at a rail, the warnings.

use std::path::Path;

use colosseum_application::{
    EngineLaunchSpec, SpsaBoundTune, SpsaEstimator, SpsaTuneAudit, SpsaTuneResult, SpsaTuneWarning,
};
use colosseum_core::{AdjudicationConfig, SpsaScheduleArtifact, round_half_away_from_zero};
use serde::Serialize;

use crate::composition::shared::{fault_allowance_text, fault_counts_text};
use crate::composition::spsa::SpsaRailWarning;
use crate::{match_runner, spsa_driver};

pub(crate) fn print_spsa_rail_warning(warning: &SpsaRailWarning) {
    let ends = match (warning.clamped_at_min, warning.clamped_at_max) {
        (true, true) => format!("both ends, {} and {}", warning.min, warning.max),
        (true, false) => format!("its minimum {}", warning.min),
        _ => format!("its maximum {}", warning.max),
    };
    eprintln!(
        "SPSA rail warning: {:?} starts at {} with c_0 {:.3}, so its first arms {} +/- {:.3} leave [{}, {}] and one is sent at {ends}",
        warning.name, warning.seed, warning.c0, warning.seed, warning.c0, warning.min, warning.max
    );
}

/// Version 4 adds to `tune_audit` a warning per knob whose arms were clamped
/// at a range end. Version 3 keeps per iteration only what the schedule
/// cannot give again: the centres after it, its pair score and faults.
/// Version 2 also stored the arm vectors, perturbation signs and gains, about
/// 16 KB per iteration at 82 knobs; version 1 carried every game's full
/// record.
pub(crate) const SPSA_RESULT_SCHEMA_VERSION: u32 = 4;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SpsaReport {
    pub(crate) schema_version: u32,
    /// Where the games are: the run directory's journal. Each iteration's
    /// summary names the game numbers it holds.
    pub(crate) games: &'static str,
    pub(crate) engine: EngineLaunchSpec,
    pub(crate) schedule: SpsaScheduleArtifact,
    pub(crate) bound_tune: SpsaBoundTune,
    pub(crate) tune_audit: SpsaTuneAudit,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tuned_result: Option<SpsaTuneResult>,
    pub(crate) engine_sha256: String,
    pub(crate) engine_time_control: match_runner::ConfiguredTimeControl,
    pub(crate) adjudication: AdjudicationConfig,
    pub(crate) ponder: bool,
    pub(crate) execution: match_runner::MatchExecutionPlan,
    pub(crate) master_seed: u64,
    pub(crate) master_seed_generated: bool,
    pub(crate) openings: match_runner::OpeningPolicyReport,
    pub(crate) fault_policy: match_runner::FaultPolicy,
    pub(crate) driver: spsa_driver::SpsaDriverReport,
}

/// One row of the result table, already rendered.
pub(super) struct SpsaResultRow {
    parameter: String,
    initial: String,
    tuned: String,
    estimate: String,
    delta: String,
    range: String,
}

/// The result as a table in tune-file order.
///
/// The per-parameter prose this replaces said each value twice, once
/// unrounded and once as a `setoption` line, and neither form let a reader
/// compare a knob against where it started or against its own range. The
/// paste-ready forms are the `tuned-options.*` artifacts, which is where a
/// reader who wants to copy values should go.
pub(super) fn spsa_result_rows(report: &SpsaReport) -> Vec<SpsaResultRow> {
    report
        .bound_tune
        .parameters
        .iter()
        .enumerate()
        .map(|(index, bound)| {
            let parameter = &bound.parameter;
            let tuned = report
                .tuned_result
                .as_ref()
                .and_then(|result| result.parameters.get(index))
                .map(|tuned| tuned.tuned);
            let estimate = report
                .tuned_result
                .as_ref()
                .and_then(|result| result.parameters.get(index))
                .map(|tuned| tuned.estimate)
                .or_else(|| report.driver.final_centers.get(index).copied());
            SpsaResultRow {
                parameter: parameter.name.clone(),
                initial: parameter.initial.to_string(),
                tuned: tuned.map_or_else(|| "-".to_owned(), |value| value.to_string()),
                estimate: estimate.map_or_else(|| "-".to_owned(), |value| format!("{value:.4}")),
                delta: tuned.map_or_else(
                    || "-".to_owned(),
                    |value| format!("{:+}", value - parameter.initial),
                ),
                range: format!("{}..{}", parameter.min, parameter.max),
            }
        })
        .collect()
}

/// Knobs whose tuned value sits on one of its own rails, where the gradient
/// was one-sided and the result is a boundary rather than an optimum.
pub(super) fn spsa_railed_parameters(report: &SpsaReport) -> String {
    let railed = report
        .bound_tune
        .parameters
        .iter()
        .enumerate()
        .filter_map(|(index, bound)| {
            let parameter = &bound.parameter;
            let value = report
                .tuned_result
                .as_ref()
                .and_then(|result| result.parameters.get(index))
                .map(|tuned| tuned.tuned)
                .or_else(|| {
                    report
                        .driver
                        .final_centers
                        .get(index)
                        .copied()
                        .and_then(|center| round_half_away_from_zero(center).ok())
                })?;
            if value <= parameter.min {
                Some(format!("{} at {}", parameter.name, parameter.min))
            } else if value >= parameter.max {
                Some(format!("{} at {}", parameter.name, parameter.max))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    if railed.is_empty() {
        "none".to_owned()
    } else {
        railed.join(", ")
    }
}

pub(crate) fn print_spsa(report: &SpsaReport, run_directory: &Path) {
    let settings = report.driver.settings;
    let committed = report.driver.completed_iterations.len() as u64;
    let games = committed * u64::from(settings.games_per_iteration);
    let faults = spsa_driver::tune_faults(
        &report.driver.completed_iterations,
        report.driver.invalid_iteration.as_ref(),
    );
    let games_played = (committed + u64::from(report.driver.invalid_iteration.is_some()))
        * u64::from(settings.games_per_iteration);
    let fault_line = format!(
        "{}; {}",
        fault_counts_text(faults),
        fault_allowance_text(report.fault_policy, faults, games_played)
    );
    // An absolute path: the reader may be in any directory when they come back.
    let files = dunce::canonicalize(run_directory)
        .unwrap_or_else(|_| run_directory.to_path_buf())
        .display()
        .to_string();
    let rule = "-".repeat(50);

    if report.driver.status != spsa_driver::SpsaStatus::Completed {
        // A stopped or invalid tune has no result to tabulate; `spsa status`
        // shows where every parameter stands at any time.
        println!("{rule}");
        match (&report.driver.status, &report.driver.invalid_iteration) {
            (spsa_driver::SpsaStatus::Invalid, Some(invalid)) => println!(
                "SPSA invalid at iteration {} of {}: {}. No values were taken from it.",
                invalid.iteration + 1,
                settings.iterations,
                invalid.reason
            ),
            (spsa_driver::SpsaStatus::Invalid, None) => println!(
                "SPSA invalid after iteration {committed} of {}.",
                settings.iterations
            ),
            _ => println!(
                "SPSA stopped after iteration {committed} of {}. Nothing is lost; run the same command again to resume.",
                settings.iterations
            ),
        }
        println!("  games    {games} played");
        if settings.overlap > 0 {
            println!("  overlap  {}", settings.overlap);
        }
        println!("  faults   {fault_line}");
        println!("  clamped  {}", spsa_clamped_arms(report));
        println!("  files    {files}");
        return;
    }

    println!(
        "SPSA finished: {committed} of {} iterations, {games} games",
        settings.iterations
    );
    let rows = spsa_result_rows(report);
    let headers = ["parameter", "start", "tuned", "exact", "change", "range"];
    let columns: Vec<Vec<&str>> = vec![
        rows.iter().map(|row| row.parameter.as_str()).collect(),
        rows.iter().map(|row| row.initial.as_str()).collect(),
        rows.iter().map(|row| row.tuned.as_str()).collect(),
        rows.iter().map(|row| row.estimate.as_str()).collect(),
        rows.iter().map(|row| row.delta.as_str()).collect(),
        rows.iter().map(|row| row.range.as_str()).collect(),
    ];
    let widths = headers
        .iter()
        .zip(&columns)
        .map(|(header, column)| {
            column
                .iter()
                .map(|value| value.chars().count())
                .chain(std::iter::once(header.chars().count()))
                .max()
                .unwrap_or(0)
        })
        .collect::<Vec<_>>();
    let render = |cells: &[&str]| -> String {
        cells
            .iter()
            .zip(&widths)
            .enumerate()
            .map(|(index, (cell, width))| {
                // The name reads left to right; every number reads right to
                // left, so a column of them lines up on its digits.
                if index == 0 {
                    format!("{cell:<width$}")
                } else {
                    format!("{cell:>width$}")
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_owned()
    };
    println!("{}", render(&headers));
    for row in &rows {
        println!(
            "{}",
            render(&[
                &row.parameter,
                &row.initial,
                &row.tuned,
                &row.estimate,
                &row.delta,
                &row.range,
            ])
        );
    }
    println!("{rule}");
    println!(
        "  tuned      {}",
        match report.tuned_result.as_ref().map(|result| &result.estimator) {
            Some(SpsaEstimator::FinalCenter { .. }) =>
                "the values the tune ended on, rounded to whole numbers".to_owned(),
            Some(SpsaEstimator::TailWindowMean(window)) => format!(
                "the average of the last {}% of iterations, rounded to whole numbers",
                window.percent
            ),
            None => "none: this tune produced no values".to_owned(),
        }
    );
    if settings.overlap > 0 {
        println!(
            "  overlap    {}: iteration k's arms stood on the centres after k - {} updates",
            settings.overlap, settings.overlap
        );
    }
    println!("  faults     {fault_line}");
    println!("  at a rail  {}", spsa_railed_parameters(report));
    println!("  clamped    {}", spsa_clamped_arms(report));
    println!("  files      {files}");
    println!("             tuned-options.txt   setoption lines, ready to paste");
    println!("             tuned-options.toml  the same as a run-file fragment");
    println!("             result.json         one summary per iteration; games in games.jsonl");
    println!("  next       verify the tuned values with an SPRT against the start values");
}

/// The knobs whose arms reached a range end, with how often, from the
/// report's audit: "none", or "Aggression at min on 12 of 40 iterations".
pub(super) fn spsa_clamped_arms(report: &SpsaReport) -> String {
    let clamped = report
        .tune_audit
        .warnings
        .iter()
        .filter_map(|warning| match warning {
            SpsaTuneWarning::ArmsClampedAtRangeEnd {
                name,
                completed_iterations,
                clamped_at_min,
                clamped_at_max,
                ..
            } => Some(clamped_text(
                name,
                *clamped_at_min,
                *clamped_at_max,
                *completed_iterations,
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    if clamped.is_empty() {
        "none".to_owned()
    } else {
        clamped.join(", ")
    }
}

pub(super) fn clamped_text(name: &str, at_min: u32, at_max: u32, iterations: u32) -> String {
    let ends = [("min", at_min), ("max", at_max)]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(end, count)| format!("at {end} on {count}"))
        .collect::<Vec<_>>()
        .join(" and ");
    format!("{name} {ends} of {iterations} iterations")
}

pub(crate) fn print_spsa_tune_warning(warning: &SpsaTuneWarning) {
    match warning {
        SpsaTuneWarning::InitialDiffersFromEngineDefault {
            name,
            initial,
            advertised_default,
        } => eprintln!(
            "SPSA tune warning: {name:?} starts at {initial}, but the engine advertises default {advertised_default}; this may be deliberate"
        ),
        SpsaTuneWarning::InitialOnLowerRail {
            name,
            initial,
            rail,
        } => eprintln!(
            "SPSA tune warning: {name:?} starts on its lower rail ({initial} = {rail}); its initial gradient is one-sided"
        ),
        SpsaTuneWarning::InitialOnUpperRail {
            name,
            initial,
            rail,
        } => eprintln!(
            "SPSA tune warning: {name:?} starts on its upper rail ({initial} = {rail}); its initial gradient is one-sided"
        ),
        SpsaTuneWarning::ArmsClampedAtRangeEnd {
            name,
            completed_iterations,
            clamped_at_min,
            clamped_at_max,
            ..
        } => eprintln!(
            "SPSA tune warning: an arm clamped at a range end: {}",
            clamped_text(
                name,
                *clamped_at_min,
                *clamped_at_max,
                *completed_iterations
            )
        ),
    }
}
