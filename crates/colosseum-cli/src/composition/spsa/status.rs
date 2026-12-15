//! `spsa status`: where a tune stands, in figures.

use std::path::Path;
use std::process::ExitCode;

use colosseum_application::{SpsaCenterSample, SpsaStatusReport, SpsaTuneResult, diagnose_spsa};
use serde::Serialize;

use crate::RunStatus;
use crate::composition::durable::recorded_run_elapsed;
use crate::composition::shared::{MachineOutput, print_json};
use crate::composition::spsa::{
    InspectedSpsaRun, SpsaCentreTracker, clamped_text, inspect_spsa_run, overlap_line,
    spsa_clamp_counts_at, spsa_estimator_policy, spsa_iteration_detail,
};

#[derive(Debug, Serialize)]
pub(crate) struct SpsaStatusOutput {
    pub(crate) run_status: RunStatus,
    pub(crate) diagnostics: SpsaStatusReport,
    /// Per knob, in tune-file order: the completed iterations whose arm
    /// `centre - c` was sent as the minimum, or `centre + c` as the maximum.
    /// A knob can be clamped on every iteration while its centre never
    /// touches a bound, which bound contact does not show.
    pub(crate) arm_clamps: Vec<SpsaKnobClamps>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) candidate_result: Option<SpsaTuneResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) candidate_unavailable_reason: Option<String>,
    pub(crate) snapshot_authority: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct SpsaKnobClamps {
    pub(crate) name: String,
    pub(crate) completed_iterations: u32,
    pub(crate) clamped_at_min: u32,
    pub(crate) clamped_at_max: u32,
}

pub(crate) fn run_spsa_status(run_directory: &Path, machine: bool) -> ExitCode {
    let InspectedSpsaRun {
        record,
        workflow,
        replay,
        has_invalid,
    } = match inspect_spsa_run(run_directory, "SPSA status") {
        Ok(inspected) => inspected,
        Err(code) => return code,
    };
    let centers = replay
        .completed_iterations
        .iter()
        .map(|iteration| SpsaCenterSample {
            iteration: iteration.iteration,
            centers: iteration.centers_after.clone(),
        })
        .collect::<Vec<_>>();
    // The run's own elapsed time, which its checkpoint carries across every
    // invocation. A run directory from before it did has only the record's
    // start and last update, which are the tune's time only if it never
    // stopped.
    let resumed = record
        .anomalies
        .iter()
        .any(|anomaly| anomaly.code == "run-resumed");
    let elapsed = recorded_run_elapsed(run_directory)
        .map(|elapsed| elapsed.as_secs_f64())
        .or_else(|| {
            (!resumed).then_some(
                record
                    .updated_unix_ms
                    .saturating_sub(record.started_unix_ms) as f64
                    / 1_000.0,
            )
        });
    let completed = replay.completed_iterations.len() as u32;
    let arm_clamps = match spsa_clamp_counts_at(
        &workflow.schedule,
        workflow.settings.overlap,
        &workflow.bound_tune.initial_centers(),
        &replay.completed_iterations,
    ) {
        Ok(counts) => workflow
            .schedule
            .knobs
            .iter()
            .zip(counts.last().expect("the counts start from zeros"))
            .map(|(knob, count)| SpsaKnobClamps {
                name: knob.name.clone(),
                completed_iterations: completed,
                clamped_at_min: count.at_min,
                clamped_at_max: count.at_max,
            })
            .collect(),
        Err(error) => {
            eprintln!("SPSA status failed: the stored schedule does not rebuild the arms: {error}");
            return ExitCode::FAILURE;
        }
    };
    let invalid = has_invalid || record.status == RunStatus::Invalid;
    let diagnostics = match diagnose_spsa(
        &workflow.bound_tune,
        &workflow.schedule,
        workflow.settings,
        &centers,
        invalid,
        elapsed,
        workflow.stop_after_iteration,
    ) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("SPSA status failed: {error}");
            return ExitCode::FAILURE;
        }
    };
    let (candidate_result, candidate_unavailable_reason) = if invalid {
        (
            None,
            Some("the tune is invalid; no gate candidate is emitted".into()),
        )
    } else {
        match workflow.bound_tune.result_from_centers(
            workflow.engine_sha256,
            &workflow.schedule,
            workflow.settings,
            spsa_estimator_policy(workflow.final_window_percent),
            &centers,
        ) {
            Ok(result) => (Some(result), None),
            Err(error) => (None, Some(error.to_string())),
        }
    };
    let output = SpsaStatusOutput {
        run_status: record.status,
        diagnostics,
        arm_clamps,
        candidate_result,
        candidate_unavailable_reason,
        snapshot_authority: "checksum-verified current checkpoint with previous-generation fallback; read-only and never recovered in place".into(),
    };
    if machine {
        print_json(&MachineOutput::SpsaStatus {
            run_directory,
            report: output,
        });
    } else {
        print_spsa_status(&output, run_directory);
        // The trajectory the console deliberately does not print every block.
        if let Some(iteration) = &replay.last {
            for (label, value) in spsa_iteration_detail(
                iteration,
                SpsaCentreTracker::new(&workflow.schedule.knobs, &iteration.centers_before)
                    .moves_since_start(&iteration.centers_after),
                "in this iteration",
            ) {
                println!("{label}: {value}");
            }
        }
    }
    ExitCode::SUCCESS
}

/// The lifecycle view. The caller adds the last iteration's trajectory after
/// it, from the checkpoint it already verified.
pub(crate) fn print_spsa_status(report: &SpsaStatusOutput, run_directory: &Path) {
    println!(
        "SPSA {:?}: {}/{} iterations ({:.2}%)",
        report.run_status,
        report.diagnostics.completed_iterations,
        report.diagnostics.settings.iterations,
        report.diagnostics.percent_complete
    );
    if report.diagnostics.settings.overlap > 0 {
        println!(
            "{}",
            overlap_line(report.diagnostics.settings.overlap).trim_start()
        );
    }
    match report.diagnostics.eta.remaining_seconds {
        Some(seconds) => println!("ETA: {:.1} seconds", seconds),
        None => println!(
            "ETA unavailable: {}",
            report
                .diagnostics
                .eta
                .unavailable_reason
                .as_deref()
                .unwrap_or("no reason recorded")
        ),
    }
    if let Some(stop) = &report.diagnostics.eta.stop_point {
        match stop.remaining_seconds {
            Some(seconds) => println!(
                "ETA to the stop at iteration {}: {seconds:.1} seconds",
                stop.iteration
            ),
            None => println!(
                "ETA to the stop at iteration {} unavailable: no completed timed iteration is available",
                stop.iteration
            ),
        }
    }
    for knob in &report.diagnostics.knobs {
        let clamped = report
            .arm_clamps
            .iter()
            .find(|clamps| clamps.name == knob.name)
            .filter(|clamps| clamps.clamped_at_min > 0 || clamps.clamped_at_max > 0)
            .map_or_else(String::new, |clamps| {
                format!(
                    "; arm clamped {}",
                    clamped_text(
                        "",
                        clamps.clamped_at_min,
                        clamps.clamped_at_max,
                        clamps.completed_iterations
                    )
                    .trim_start()
                )
            });
        let share = |share: Option<f64>| {
            share.map_or_else(|| "-".to_owned(), |share| format!("{:.1}%", share * 100.0))
        };
        println!(
            "{}: {:.6} ({:.2}% of range); perturbation {:.3}; at a bound {}, moved {:.2}% of range, latest third spans {}{clamped}",
            knob.name,
            knob.current,
            knob.current_normalized_to_range * 100.0,
            knob.current_perturbation,
            share(knob.bound_contact_share),
            knob.net_movement_share_of_range * 100.0,
            share(knob.latest_third_span_share_of_range)
        );
    }
    if let Some(reason) = &report.candidate_unavailable_reason {
        println!("gate candidate unavailable: {reason}");
    } else {
        println!("gate candidate: available in JSON output");
    }
    println!("interpretation: {}", report.diagnostics.interpretation);
    println!("snapshot: {}", run_directory.display());
}
