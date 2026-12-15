//! `spsa history`: a tune's trajectory as rows, CSV or a table.

use crate::composition::shared::{MachineOutput, print_json};
use crate::composition::spsa::{
    SpsaHistoryCommand, inspect_spsa_run, overlap_line, spsa_clamp_counts_at,
};
use std::process::ExitCode;

use serde::Serialize;

use crate::{RunStatus, spsa_driver};

/// A tune's centre vector after each completed iteration.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct SpsaHistoryReport {
    pub(crate) run_status: RunStatus,
    pub(crate) completed_iterations: u64,
    pub(crate) planned_iterations: u32,
    /// The tune's overlap; absent for a synchronous tune.
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) overlap: u32,
    /// The tune's knob names, in the order of every row's centres.
    pub(crate) knobs: Vec<String>,
    pub(crate) rows: Vec<SpsaHistoryRow>,
}

/// The floating centres after `iteration` completed iterations; iteration 0
/// is the tune's initial values.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct SpsaHistoryRow {
    pub(crate) iteration: u64,
    pub(crate) centers: Vec<f64>,
    /// Per knob, in the order of `centers`: the iterations so far whose arm
    /// `centre - c` was sent as the knob's minimum.
    pub(crate) clamped_at_min: Vec<u32>,
    /// The same for `centre + c` and the maximum.
    pub(crate) clamped_at_max: Vec<u32>,
}

/// The rows of a tune's history: its initial centres, then the centres after
/// each completed iteration, thinned to every `every`th iteration while always
/// keeping the initial centres and the latest iteration.
pub(crate) fn spsa_history_rows(
    initial: &[f64],
    completed: &[spsa_driver::SpsaIterationSummary],
    every: u64,
) -> Vec<SpsaHistoryRow> {
    let every = every.max(1);
    let last = completed.len() as u64;
    std::iter::once(SpsaHistoryRow {
        iteration: 0,
        centers: initial.to_vec(),
        clamped_at_min: Vec::new(),
        clamped_at_max: Vec::new(),
    })
    .chain(completed.iter().enumerate().filter_map(|(index, summary)| {
        let iteration = index as u64 + 1;
        (iteration.is_multiple_of(every) || iteration == last).then(|| SpsaHistoryRow {
            iteration,
            centers: summary.centers_after.clone(),
            clamped_at_min: Vec::new(),
            clamped_at_max: Vec::new(),
        })
    }))
    .collect()
}

/// The history as comma-separated values: `iteration` and the knob names,
/// then one row per iteration.
pub(crate) fn spsa_history_csv(report: &SpsaHistoryReport) -> String {
    let mut text = std::iter::once("iteration".to_owned())
        .chain(report.knobs.iter().map(|name| csv_field(name)))
        .collect::<Vec<_>>()
        .join(",");
    text.push('\n');
    for row in &report.rows {
        text.push_str(&row.iteration.to_string());
        for center in &row.centers {
            text.push(',');
            text.push_str(&center.to_string());
        }
        text.push('\n');
    }
    text
}

/// A knob name as one CSV field, quoted when it holds a separator or a quote.
pub(super) fn csv_field(name: &str) -> String {
    if name.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", name.replace('"', "\"\""))
    } else {
        name.to_owned()
    }
}

/// The history as a table an operator reads, centres to three decimals.
pub(crate) fn spsa_history_table(report: &SpsaHistoryReport) -> String {
    let headers = std::iter::once("iteration".to_owned())
        .chain(report.knobs.iter().cloned())
        .collect::<Vec<_>>();
    let rows = report
        .rows
        .iter()
        .map(|row| {
            std::iter::once(row.iteration.to_string())
                .chain(row.centers.iter().enumerate().map(|(knob, center)| {
                    let mut cell = format!("{center:.3}");
                    for (marker, counts) in [('<', &row.clamped_at_min), ('>', &row.clamped_at_max)]
                    {
                        if let Some(count) = counts.get(knob).filter(|count| **count > 0) {
                            cell.push_str(&format!(" {marker}{count}"));
                        }
                    }
                    cell
                }))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let widths = (0..headers.len())
        .map(|column| {
            rows.iter()
                .map(|row| row[column].chars().count())
                .chain(std::iter::once(headers[column].chars().count()))
                .max()
                .unwrap_or(0)
        })
        .collect::<Vec<_>>();
    let line = |cells: &[String]| {
        cells
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:>width$}"))
            .collect::<Vec<_>>()
            .join("  ")
            + "\n"
    };
    let mut text = line(&headers);
    for row in &rows {
        text.push_str(&line(row));
    }
    if report
        .rows
        .iter()
        .flat_map(|row| row.clamped_at_min.iter().chain(&row.clamped_at_max))
        .any(|count| *count > 0)
    {
        text.push_str(
            "<N, >N: iterations so far whose arm centre - c was sent as the minimum, or centre + c as the maximum\n",
        );
    }
    if report.overlap > 0 {
        text.push_str(overlap_line(report.overlap).trim_start());
        text.push('\n');
    }
    text
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

pub(crate) fn run_spsa_history(command: &SpsaHistoryCommand, machine: bool) -> ExitCode {
    if machine && command.csv {
        eprintln!("SPSA history failed: choose one of --json and --csv");
        return ExitCode::from(2);
    }
    let inspected = match inspect_spsa_run(&command.run_directory, "SPSA history") {
        Ok(inspected) => inspected,
        Err(code) => return code,
    };
    let completed = &inspected.replay.completed_iterations;
    let initial = inspected.workflow.bound_tune.initial_centers();
    let clamps = match spsa_clamp_counts_at(
        &inspected.workflow.schedule,
        inspected.workflow.settings.overlap,
        &initial,
        completed,
    ) {
        Ok(clamps) => clamps,
        Err(error) => {
            eprintln!(
                "SPSA history failed: the stored schedule does not rebuild the arms: {error}"
            );
            return ExitCode::from(3);
        }
    };
    let mut report = SpsaHistoryReport {
        run_status: inspected.record.status,
        completed_iterations: completed.len() as u64,
        planned_iterations: inspected.workflow.settings.iterations,
        overlap: inspected.workflow.settings.overlap,
        knobs: inspected
            .workflow
            .schedule
            .knobs
            .iter()
            .map(|knob| knob.name.clone())
            .collect(),
        rows: spsa_history_rows(&initial, completed, command.every.unwrap_or(1)),
    };
    for row in &mut report.rows {
        let counts = &clamps[row.iteration as usize];
        row.clamped_at_min = counts.iter().map(|count| count.at_min).collect();
        row.clamped_at_max = counts.iter().map(|count| count.at_max).collect();
    }
    if machine {
        print_json(&MachineOutput::SpsaHistory {
            run_directory: &command.run_directory,
            report,
        });
    } else if command.csv {
        print!("{}", spsa_history_csv(&report));
    } else {
        print!("{}", spsa_history_table(&report));
    }
    ExitCode::SUCCESS
}
