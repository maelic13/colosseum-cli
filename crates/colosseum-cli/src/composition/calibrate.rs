//! The `calibrate` command: a match between two copies of one binary, which
//! should measure zero Elo.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::Args;
use colosseum_application::{
    CalibrationBinaries, CalibrationDesign, CalibrationInterval, CalibrationStatus,
    EngineLaunchSpec, classify_calibration,
};
use colosseum_application::{
    DEFAULT_CALIBRATION_CONFIDENCE, DEFAULT_CALIBRATION_GAMES, DEFAULT_CALIBRATION_TOLERANCE_NELO,
};
use colosseum_core::{
    AdjudicationConfig, EloModel, PentanomialVector, fixed_n_achieved_resolution,
};
use serde::Serialize;
use serde_json::json;

use crate::cancellation::Cancellation;
use crate::composition::CANCELLED_EXIT_CODE;
use crate::composition::conditions::{current_directory, paired_path_pointers};
use crate::composition::durable::{
    DurableSession, ResultsFailure, ResumeFacts, announce_resume, begin_host_load,
    journal_pondering, log_stop, note_thread_warnings, open_run, publish_final, record_run_results,
    settle, with_progress,
};
use crate::composition::engine_options::{check_engine_options, paired_engines};
use crate::composition::match_command::{DurableMatchOutput, MatchOutputKind};
use crate::composition::shared::{
    MachineOutput, MatchConditions, PairedProgress, Players, executable_sha256,
    fault_allowance_text, fault_counts_text, forfeit_allowance, preview_run_directory, print_json,
    print_output, publish_progress,
};
use crate::composition::stats::print_results_file;
use crate::match_runner::FaultPolicy;
use crate::progress::{ProgressBlock, ProgressSchedule, ProgressUnit};
use crate::{OfficialSample, RunStatus, built_in_defaults, match_runner, progress, resolve_config};

#[derive(Debug, Args)]
pub(crate) struct CalibrationCommand {
    /// Path to the first copy of the representative executable.
    pub(crate) engine_a: PathBuf,
    /// Path to the second copy of the representative executable.
    pub(crate) engine_b: PathBuf,

    /// Complete games to measure; it must be even so every sample is colour-paired.
    #[arg(long, default_value_t = DEFAULT_CALIBRATION_GAMES)]
    pub(crate) games: u32,
    /// Two-sided confidence level for the normalized-Elo interval.
    #[arg(long, default_value_t = DEFAULT_CALIBRATION_CONFIDENCE)]
    pub(crate) confidence: f64,
    /// Inclusive normalized-Elo interval tolerance around zero.
    #[arg(long, default_value_t = DEFAULT_CALIBRATION_TOLERANCE_NELO)]
    pub(crate) tolerance_nelo: f64,

    /// Games between progress blocks on standard error, counting only
    /// games whose colour-reversed pair is complete.
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) progress_every: u64,
    /// Shortest time between two progress blocks. A run whose games finish
    /// faster than this coalesces them instead of flooding the console.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) progress_min_secs: u64,

    #[command(flatten)]
    pub(crate) conditions: MatchConditions,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CalibrationReport {
    pub(crate) status: CalibrationStatus,
    pub(crate) design: CalibrationDesign,
    pub(crate) binaries: CalibrationBinaries,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) interval: Option<CalibrationInterval>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) statistics_unavailable: Option<String>,
    pub(crate) fixed_match: match_runner::FixedMatchReport,
}
impl DurableMatchOutput {
    pub(crate) fn finish_calibration(&self, report: &CalibrationReport) -> Result<(), String> {
        self.final_writes(
            serde_json::to_vec_pretty(report).map_err(|error| error.to_string())?,
            &json!({
                "event": "calibration-finished",
                "status": report.status,
                "attempted": report.fixed_match.games_attempted,
                "scored": report.fixed_match.games_completed,
            }),
        )
    }
}

pub(crate) struct PreparedCalibration {
    pub(crate) design: CalibrationDesign,
    pub(crate) binaries: CalibrationBinaries,
    pub(crate) engine_a: EngineLaunchSpec,
    pub(crate) engine_b: EngineLaunchSpec,
    pub(crate) engine_a_time_control: match_runner::ConfiguredTimeControl,
    pub(crate) engine_b_time_control: match_runner::ConfiguredTimeControl,
    pub(crate) adjudication: AdjudicationConfig,
    pub(crate) ponder: bool,
    pub(crate) engine_processes: match_runner::EngineProcesses,
    pub(crate) fault_policy: match_runner::FaultPolicy,
    pub(crate) execution: match_runner::MatchExecutionPlan,
    pub(crate) master_seed: u64,
    pub(crate) master_seed_generated: bool,
    pub(crate) openings: match_runner::MatchOpenings,
    pub(crate) current_directory: PathBuf,
    pub(crate) resolved: crate::ResolvedConfig,
}

pub(crate) async fn run_calibration(
    command: CalibrationCommand,
    machine: bool,
    dry_run: bool,
    cancellation: Cancellation,
) -> ExitCode {
    let prepared = match prepare_calibration(&command) {
        Ok(prepared) => prepared,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    let engine_options = match Box::pin(check_engine_options(
        paired_engines(&prepared.engine_a, &prepared.engine_b),
        command.conditions.allow_unsupported_options,
    ))
    .await
    {
        Ok(report) => report,
        Err(failure) => return failure.exit(),
    };
    if dry_run {
        print_output(
            &MachineOutput::DryRun {
                command: "calibrate",
                config_sha256: prepared.resolved.sha256(),
                resolved_configuration: prepared.resolved.value(),
                invocations: vec![&prepared.engine_a, &prepared.engine_b],
                wave_shape: None,
                overlap_shape: None,
                rail_warnings: None,
                thread_warnings: &prepared.execution.threads_over_cpus,
                engine_options: engine_options.if_any(),
                run_directory: preview_run_directory(
                    command.conditions.run_directory.as_deref(),
                    &prepared.resolved,
                    command.conditions.restart,
                ),
            },
            machine,
        );
        return ExitCode::SUCCESS;
    }

    let conditions = &command.conditions;
    let opened = match open_run(
        "calibrate",
        conditions.run_directory.as_deref(),
        conditions.restart,
        &prepared.resolved,
        &prepared.current_directory,
    )
    .await
    {
        Ok(opened) => opened,
        Err(failure) => return failure.exit(),
    };
    let completed_games = opened
        .journal
        .records
        .iter()
        .filter_map(match_runner::MatchGame::from_journal)
        .collect::<Vec<_>>();
    let workflow = json!({
        "kind": "calibration",
        "progress": {"every": command.progress_every, "unit": "games", "min_secs": command.progress_min_secs},
        "pgn_annotation_writer": colosseum_engine::pgn::PGN_ANNOTATION_WRITER,
        "optional": true,
        "design": prepared.design,
        "binaries": prepared.binaries,
        "engine_a_time_control": prepared.engine_a_time_control,
        "engine_b_time_control": prepared.engine_b_time_control,
        "adjudication": prepared.adjudication,
        "ponder": prepared.ponder,
        "engine_processes": prepared.engine_processes,
        "fault_policy": prepared.fault_policy,
        "execution": prepared.execution,
        "master_seed": prepared.master_seed,
        "master_seed_generated": prepared.master_seed_generated,
        "openings": prepared.openings.report(),
        "engine_options": &engine_options,
    });
    let session = match opened.start("calibrate", "calibration", workflow).await {
        Ok(session) => session,
        Err(failure) => return failure.exit(),
    };
    let DurableSession {
        directory,
        resumed,
        clock,
        writer,
        mut recorder,
    } = session;
    let observer = Arc::new(DurableMatchOutput::new(
        writer.clone(),
        MatchOutputKind::Calibration,
        &completed_games,
    ));
    let progress = match_runner::MatchProgress::default();
    // Progress counts the games in complete pairs, the interval's sample.
    let resumed_games = PairedProgress::from_games(&completed_games).paired_games();
    let games_planned = u64::from(prepared.design.games / 2) * 2;
    let resume = ResumeFacts::of(
        resumed,
        ProgressUnit::Games,
        resumed_games,
        Some(games_planned),
    );
    let players = Players::new(&prepared.engine_a, &prepared.engine_b);
    let mut request = match_runner::FixedMatchRequest {
        engine_a: prepared.engine_a,
        engine_b: prepared.engine_b,
        games: prepared.design.games,
        engine_a_time_control: prepared.engine_a_time_control,
        engine_b_time_control: prepared.engine_b_time_control,
        adjudication: prepared.adjudication,
        ponder: prepared.ponder,
        engine_processes: prepared.engine_processes,
        fault_policy: prepared.fault_policy,
        execution: prepared.execution,
        master_seed: prepared.master_seed,
        master_seed_generated: prepared.master_seed_generated,
        openings: prepared.openings,
        completed_games,
        progress: progress.clone(),
        cancellation: cancellation.clone(),
        identity_override: None,
        kept_engines: None,
        observer: Some(observer.clone()),
        host_load: None,
    };
    if !machine {
        eprintln!(
            "calibration run directory: {}",
            directory.paths().root.display()
        );
    }
    if let Err(failure) = engine_options.note(&mut recorder) {
        return failure.exit();
    }
    if let Err(failure) = note_thread_warnings(&request.execution, &mut recorder) {
        return failure.exit();
    }
    let host_load = match begin_host_load(
        &command.conditions.host_load,
        &request.execution,
        &mut recorder,
        machine,
    )
    .await
    {
        Ok(run) => run,
        Err(failure) => return failure.exit(),
    };
    request.host_load = Some(Arc::clone(&host_load));
    announce_resume(&writer, resume);
    let mut schedule = ProgressSchedule::new(
        command.progress_every,
        command.progress_min_secs,
        resumed_games,
    )
    .on_clock(clock);
    let running = match_runner::run_fixed_match(request);
    tokio::pin!(running);
    let outcome = with_progress(
        running,
        &mut schedule,
        || observer.units(),
        |schedule| {
            let block = calibration_progress_block(
                &observer.sample().0,
                schedule,
                &players,
                games_planned,
                prepared.fault_policy,
            );
            publish_progress(&block, &writer, &mut recorder);
        },
    )
    .await;
    let final_block = calibration_progress_block(
        &observer.sample().0,
        &schedule,
        &players,
        games_planned,
        prepared.fault_policy,
    );
    publish_final(&mut schedule, &final_block, |block| {
        publish_progress(block, &writer, &mut recorder);
    });
    let mut fixed_match = match outcome {
        Ok(report) => report,
        Err(error) => {
            eprintln!("calibration failed: {error}");
            drop(recorder);
            let _ = settle(&writer).await;
            return ExitCode::from(3);
        }
    };
    let (status, interval, statistics_unavailable, exit_code) = match fixed_match.status {
        match_runner::MatchStatus::InfrastructureError => {
            eprintln!("calibration failed: a non-scorable infrastructure fault occurred");
            return ExitCode::from(3);
        }
        match_runner::MatchStatus::Invalid => (CalibrationStatus::Invalid, None, None, 5),
        // The interval needs the whole fixed sample, so a stopped calibration
        // has none.
        match_runner::MatchStatus::Cancelled => (
            CalibrationStatus::Inconclusive,
            None,
            Some("the calibration stopped cleanly before its fixed sample was complete".to_owned()),
            CANCELLED_EXIT_CODE,
        ),
        match_runner::MatchStatus::Completed => {
            let (interval, unavailable) = match calibration_interval(&fixed_match, prepared.design)
            {
                Ok((interval, unavailable)) => (interval, unavailable),
                Err(error) => {
                    eprintln!("calibration failed: {error}");
                    return ExitCode::from(3);
                }
            };
            let status = classify_calibration(
                prepared.design,
                interval,
                fixed_match.faults.engine_total(),
                prepared.fault_policy.max_engine_faults,
            );
            let exit_code = calibration_exit_code(status);
            (status, interval, unavailable, exit_code)
        }
    };
    let names = Some(players.distinct_names());
    match journal_pondering(&writer, prepared.ponder, names).await {
        Ok(pondering) => fixed_match.pondering = pondering,
        Err(error) => {
            eprintln!("calibration output failed: {error}");
            return ExitCode::from(3);
        }
    }
    let report = CalibrationReport {
        status,
        design: prepared.design,
        binaries: prepared.binaries,
        interval,
        statistics_unavailable,
        fixed_match,
    };
    if let Err(error) = observer.finish_calibration(&report) {
        eprintln!("calibration output failed: {error}");
        return ExitCode::from(3);
    }
    let pentanomial = calibration_sample(&report.fixed_match)
        .map(|sample| sample.counts().map(u64::from))
        .unwrap_or([0; 5]);
    let sample = OfficialSample {
        committed_units: u64::from(report.fixed_match.games_attempted),
        scored_games: u64::from(report.fixed_match.games_completed),
        completed_pairs: u64::from(report.fixed_match.games_completed / 2),
        pentanomial,
        unpaired_games: 0,
    };
    if let Err(error) = recorder.update_sample(sample) {
        eprintln!("run record failed: {error}");
        return ExitCode::from(3);
    }
    let results =
        match record_run_results(&writer, &mut recorder, Some(players.distinct_names())).await {
            Ok(results) => Some(results),
            Err(ResultsFailure::Output(error)) => {
                eprintln!("calibration output failed: {error}");
                return ExitCode::from(3);
            }
            Err(ResultsFailure::Record(error)) => {
                eprintln!("run record failed: {error}");
                return ExitCode::from(3);
            }
        };
    let run_status = if status == CalibrationStatus::Invalid {
        RunStatus::Invalid
    } else if report.fixed_match.status == match_runner::MatchStatus::Cancelled {
        RunStatus::Cancelled
    } else {
        RunStatus::Completed
    };
    if run_status == RunStatus::Cancelled {
        log_stop(
            &writer,
            ProgressUnit::Games,
            u64::from(report.fixed_match.games_completed / 2) * 2,
            exit_code,
        );
    }
    if let Err(error) = recorder.finish(run_status) {
        eprintln!("run record failed: {error}");
        return ExitCode::from(3);
    }
    if let Err(error) = settle(&writer).await {
        eprintln!("calibration output failed: {error}");
        return ExitCode::from(3);
    }
    if machine {
        print_json(&MachineOutput::Calibration {
            run_directory: directory.paths().root.clone(),
            report,
            resume,
            results,
            host_load: Some(host_load.report()),
        });
    } else {
        print_calibration(&report, results.as_ref(), &directory.paths().root);
    }
    ExitCode::from(exit_code)
}

pub(crate) fn prepare_calibration(
    command: &CalibrationCommand,
) -> Result<PreparedCalibration, String> {
    let design = CalibrationDesign::new(command.games, command.confidence, command.tolerance_nelo)
        .map_err(|error| error.to_string())?;
    let conditions = &command.conditions;
    let shared = conditions.shared();
    shared.require_book_for_book_flags()?;
    let (master_seed, master_seed_generated) = shared.master_seed()?;
    let adjudication = shared.adjudication();
    let fault_policy = conditions.fault_policy(forfeit_allowance(u64::from(design.games)));
    let (engine_a_time_control, engine_b_time_control) = conditions.time_controls()?;
    let (engine_a, engine_b) =
        conditions.engines(command.engine_a.clone(), command.engine_b.clone())?;
    let binaries = CalibrationBinaries::new(
        executable_sha256(&engine_a.executable)?,
        executable_sha256(&engine_b.executable)?,
    )
    .map_err(|error| error.to_string())?;
    let execution = shared.execution(&engine_a, &engine_b)?;
    let openings = shared.openings(design.games.div_ceil(2), master_seed)?;
    let current_directory = current_directory()?;
    let resolved = resolve_config(
        built_in_defaults(),
        None,
        json!({
            "command": "calibrate",
            "design": design,
            "binaries": &binaries,
            "engine_a": &engine_a,
            "engine_b": &engine_b,
            "engine_a_time_control": engine_a_time_control,
            "engine_b_time_control": engine_b_time_control,
            "adjudication": adjudication,
            "ponder": conditions.ponder,
            "engine_processes": conditions.engine_processes,
            "fault_policy": fault_policy,
            "execution": execution,
            "master_seed": master_seed,
            "master_seed_generated": master_seed_generated,
            "openings": openings.report(),
        }),
        &[],
        &current_directory,
        &paired_path_pointers(conditions.book.is_some()),
    )
    .map_err(|error| error.to_string())?;
    Ok(PreparedCalibration {
        design,
        binaries,
        engine_a,
        engine_b,
        engine_a_time_control,
        engine_b_time_control,
        adjudication,
        ponder: conditions.ponder,
        engine_processes: conditions.engine_processes,
        fault_policy,
        execution,
        master_seed,
        master_seed_generated,
        openings,
        current_directory,
        resolved,
    })
}

/// The calibration's progress block: paired statistics without an LLR, since a
/// fixed sample has no sequential boundary. It counts the games in complete
/// pairs against `games_planned`.
pub(crate) fn calibration_progress_block(
    sample: &PairedProgress,
    schedule: &ProgressSchedule,
    players: &Players,
    games_planned: u64,
    policy: FaultPolicy,
) -> ProgressBlock {
    let done = sample.paired_games();
    let mut block = ProgressBlock::new(
        "calibrate",
        ProgressUnit::Games,
        done,
        Some(games_planned),
        schedule.run_elapsed(),
    );
    block.field("players", players.to_string());
    sample.add_fields(&mut block, policy);
    if let Some(rate) =
        progress::rate_per_hour(schedule.units_since_start(done), schedule.session_hours())
    {
        block.field("rate", format!("{rate:.0} games/hour"));
    }
    block.field(
        "time remaining",
        match progress::time_for_units(
            schedule.units_since_start(done),
            schedule.session_elapsed(),
            games_planned.saturating_sub(done),
        ) {
            Some(left) => progress::format_duration(left.as_secs_f64()),
            None => "unknown".to_owned(),
        },
    );
    block
}

pub(crate) fn calibration_interval(
    report: &match_runner::FixedMatchReport,
    design: CalibrationDesign,
) -> Result<(Option<CalibrationInterval>, Option<String>), String> {
    let sample = calibration_sample(report)?;
    match fixed_n_achieved_resolution(&sample, EloModel::Normalized, design.significance()) {
        Ok(resolution) => Ok((Some(resolution.into()), None)),
        Err(error) => Ok((None, Some(error.to_string()))),
    }
}

pub(crate) fn calibration_sample(
    report: &match_runner::FixedMatchReport,
) -> Result<PentanomialVector, String> {
    if report.games.len() != report.games_requested as usize {
        return Err("calibration did not retain every requested game".into());
    }
    let mut sample = PentanomialVector::default();
    for [first, second] in report.games.as_chunks::<2>().0 {
        if !first.scorable || !second.scorable {
            return Err("calibration cannot compute an interval from a non-scorable game".into());
        }
        if first.number + 1 != second.number
            || first.white != match_runner::MatchSide::A
            || second.white != match_runner::MatchSide::B
        {
            return Err(
                "calibration game schedule is not a complete colour-reversed prefix".into(),
            );
        }
        sample.record_pair(first.result_for_a(), second.result_for_a());
    }
    Ok(sample)
}

pub(crate) fn calibration_exit_code(status: CalibrationStatus) -> u8 {
    match status {
        CalibrationStatus::Pass => 0,
        CalibrationStatus::Fail => 1,
        CalibrationStatus::Inconclusive => 4,
        CalibrationStatus::Invalid => 5,
    }
}

pub(crate) fn print_calibration(
    report: &CalibrationReport,
    results: Option<&crate::stats_replay::RunResults>,
    run_directory: &Path,
) {
    println!(
        "calibration {:?}: {} games, {:.0}% confidence, +/-{} nElo tolerance",
        report.status,
        report.design.games,
        report.design.confidence * 100.0,
        report.design.tolerance_nelo
    );
    if let Some(interval) = report.interval {
        println!(
            "normalized Elo: {:.3} [{:.3}, {:.3}]",
            interval.estimate_nelo, interval.lower_nelo, interval.upper_nelo
        );
    }
    if let Some(reason) = &report.statistics_unavailable {
        println!("interval unavailable: {reason}");
    }
    let faults = report.fixed_match.faults;
    println!(
        "faults: {}; {}",
        fault_counts_text(faults),
        fault_allowance_text(
            report.fixed_match.fault_policy,
            faults,
            u64::from(report.fixed_match.games_attempted)
        )
    );
    print_results_file(results, run_directory);
    println!("artifacts: {}", run_directory.display());
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;
    use std::time::Instant;

    use colosseum_core::PairGameResult;

    use crate::composition::shared::{PairedProgress, Players};
    use crate::match_runner::FaultPolicy;
    use crate::progress::ProgressSchedule;

    #[test]
    fn a_calibration_block_reports_its_paired_sample() {
        // All draws: a zero-variance sample.
        let mut sample = PairedProgress::default();
        for _ in 0..4 {
            sample
                .vector
                .record_pair(PairGameResult::Draw, PairGameResult::Draw);
        }
        sample.pairs = 4;
        sample.scored_games = 8;
        sample.draws = 8;
        let started = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .expect("a host that has been up for a minute");
        let schedule = ProgressSchedule::started_at(4, 1, 0, started);
        let players = Players {
            a: "Engine 1".into(),
            b: "Engine 2".into(),
        };
        let block =
            calibration_progress_block(&sample, &schedule, &players, 8, FaultPolicy::default());
        let text = block.render();
        assert!(
            text.starts_with("progress [calibrate]: 8/8 games (100%),"),
            "{text}"
        );
        for field in ["players", "W/D/L", "Ptnml", "faults", "time remaining"] {
            assert!(text.contains(field), "{field} missing from:\n{text}");
        }
        assert!(text.contains("[0, 0, 4, 0, 0]"), "{text}");
        assert!(text.contains("time remaining  0s"), "{text}");
        // The unit is games, not pairs.
        assert!(text.contains(" games/hour"), "{text}");
        assert!(!text.contains("pair"), "{text}");
        // A zero-variance sample has no estimate in either Elo model.
        assert_eq!(text.matches("unavailable:").count(), 2, "{text}");
        assert!(text.contains("nElo"), "{text}");
    }
}
