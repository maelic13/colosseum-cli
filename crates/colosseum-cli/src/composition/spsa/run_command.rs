//! A live tune: resolve it, open or resume its run directory, play it, report it.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use colosseum_application::{
    DEFAULT_SPSA_GAMES_PER_ITERATION, EngineLaunchSpec, InspectEngine, RuntimeParticipant,
    SpsaCenterSample, SpsaEstimatorPolicy, SpsaRunSettings, SpsaTune, SpsaTuneResultError,
    spsa_default_overlap, spsa_overlap_shape, spsa_wave_shape,
};
use colosseum_core::{AdjudicationConfig, ParticipantId, SpsaEndSpec, SpsaScheduleArtifact};
use colosseum_uci::UciSessionFactory;
use serde_json::{Value, json};

use crate::cancellation::Cancellation;
use crate::composition::CANCELLED_EXIT_CODE;
use crate::composition::conditions::{current_directory, shared_flags};
use crate::composition::durable::{
    OpenedJournal, ResumeFacts, announce_resume, begin_host_load, note_thread_warnings,
    open_journal, publish_final, settle, with_progress,
};
use crate::composition::shared::{
    MachineOutput, TimeControlFlags, configure_ponder, executable_sha256, preview_run_directory,
    print_json, print_output, resolve_time_control, validate_ponder,
};
use crate::composition::spsa::{
    DurableSpsaOutput, SPSA_RESULT_SCHEMA_VERSION, SpsaCentreTracker, SpsaCommand, SpsaReport,
    SpsaSeedSource, describe_spsa_estimator, print_spsa, print_spsa_rail_warning,
    print_spsa_tune_warning, read_stored_spsa_inputs, replay_journal, seed_spsa_tune,
    spsa_clamp_counts_at, spsa_clamp_warnings, spsa_estimator_policy, spsa_iterations,
    spsa_progress_block, spsa_rail_warnings,
};
use crate::progress::{ProgressSchedule, ProgressUnit};
use crate::run_writer::RunWriter;
use crate::stats_replay::INVALID_SAMPLE;
use crate::{
    RunDirectory, RunRecord, RunRecorder, built_in_defaults, load_spsa_tune, match_runner,
    persist_and_verify_spsa_schedule, progress, resolve_config, spsa_driver,
};

pub(crate) async fn run_spsa_command(
    command: SpsaCommand,
    machine: bool,
    dry_run: bool,
    cancellation: Cancellation,
) -> ExitCode {
    let conditions = &command.conditions;
    let horizon = match spsa_horizon(&command) {
        Ok(horizon) => horizon,
        Err(code) => return code,
    };
    let prepared = match prepare_spsa(&command, horizon) {
        Ok(prepared) => prepared,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    let PreparedSpsa {
        r_end,
        final_window_percent,
        estimator,
        settings,
        tune,
        seeded_from,
        master_seed,
        master_seed_generated,
        engine,
        engine_time_control,
        adjudication,
        execution,
        openings,
        expected_schedule,
        current_directory,
        fault_policy,
        resolved,
    } = prepared;
    if dry_run {
        // A warning, never a refusal: whether a knob may start where its
        // first arms leave the range is the registration's decision.
        let rail_warnings = match spsa_rail_warnings(&expected_schedule, &tune) {
            Ok(warnings) => warnings,
            Err(error) => {
                eprintln!("configuration error: {error}");
                return ExitCode::from(2);
            }
        };
        for warning in &rail_warnings {
            print_spsa_rail_warning(warning);
        }
        print_output(
            &MachineOutput::DryRun {
                command: "spsa",
                config_sha256: resolved.sha256(),
                resolved_configuration: resolved.value(),
                invocations: vec![&engine],
                // The wave shape describes the synchronous tune; an overlap
                // states what it keeps in flight instead.
                wave_shape: (settings.overlap == 0)
                    .then(|| spsa_wave_shape(settings.games_per_iteration, conditions.concurrency)),
                overlap_shape: (settings.overlap > 0).then(|| {
                    spsa_overlap_shape(
                        settings.games_per_iteration,
                        settings.overlap,
                        conditions.concurrency,
                    )
                }),
                rail_warnings: Some(rail_warnings),
                thread_warnings: &execution.threads_over_cpus,
                run_directory: preview_run_directory(
                    conditions.run_directory.as_deref(),
                    &resolved,
                    conditions.restart,
                ),
            },
            machine,
        );
        return ExitCode::SUCCESS;
    }

    let opened = match &conditions.run_directory {
        Some(path) => RunDirectory::open_explicit(path, &resolved, conditions.restart),
        None => RunDirectory::create_unique(&current_directory, "spsa", &resolved),
    };
    let opened = match opened {
        Ok(opened) => opened,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    if let Some(archived) = &opened.archived {
        eprintln!("archived previous run at {}", archived.display());
    }
    let resumed = opened.resumed;
    let directory = Arc::new(opened.directory);
    let engine_sha256 = match executable_sha256(&engine.executable) {
        Ok(hash) => hash,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    let recorded_engine = match serde_json::from_value::<EngineLaunchSpec>(
        resolved
            .value()
            .get("engine")
            .cloned()
            .unwrap_or(Value::Null),
    ) {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("configuration error: could not retain resolved SPSA engine: {error}");
            return ExitCode::from(2);
        }
    };
    if resumed {
        let stored_record = match RunRecord::read(&directory.paths().root) {
            Ok(record) => record,
            Err(error) => {
                eprintln!("resume failed: {error}");
                return ExitCode::from(3);
            }
        };
        let stored_hash = stored_record
            .workflow
            .get("engine_sha256")
            .and_then(Value::as_str);
        if stored_hash != Some(engine_sha256.as_str()) {
            eprintln!(
                "resume failed: SPSA engine content changed (stored {}, current {})",
                stored_hash.unwrap_or("missing"),
                engine_sha256
            );
            return ExitCode::from(2);
        }
    }
    let mut recorder = match if resumed {
        RunRecorder::resume(&directory)
    } else {
        RunRecorder::begin(&directory, "spsa")
    } {
        Ok(recorder) => recorder,
        Err(error) => {
            eprintln!("run record failed: {error}");
            return ExitCode::from(3);
        }
    };

    let mut inspection_launch = engine.clone();
    inspection_launch.allocated_cpus = colosseum_application::CpuAllocation::Unrestricted;
    let inspection = match InspectEngine::execute(
        &UciSessionFactory,
        &RuntimeParticipant {
            id: ParticipantId::from_u128(51),
            launch: inspection_launch,
        },
    )
    .await
    {
        Ok(inspection) => inspection,
        Err(error) => {
            eprintln!("SPSA engine inspection failed: {error}");
            return ExitCode::from(3);
        }
    };
    let bound_tune = match tune.bind_live_schema(&inspection) {
        Ok(bound) => bound,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    let tune_audit = match bound_tune.audit() {
        Ok(audit) => audit,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    for warning in &tune_audit.warnings {
        print_spsa_tune_warning(warning);
    }
    let verified_schedule = match persist_and_verify_spsa_schedule(&directory, &expected_schedule) {
        Ok(schedule) => schedule,
        Err(error) => {
            eprintln!("SPSA schedule preflight failed: {error}");
            return ExitCode::from(3);
        }
    };
    let OpenedJournal {
        records: journal_records,
        resume: journal_resume,
        prior_elapsed,
    } = match open_journal(&directory, resumed).await {
        Ok(journal) => journal,
        Err(error) => {
            eprintln!("resume failed: {error}");
            return ExitCode::from(3);
        }
    };
    if journal_records
        .iter()
        .any(|record| record.sample == INVALID_SAMPLE)
    {
        eprintln!("resume failed: an invalidated SPSA tune cannot be extended");
        return ExitCode::from(2);
    }
    // Iteration boundaries and every centre are recomputed from the games,
    // never read back from a stored copy of the state.
    // The replay consumes the journal's games: once they have given their
    // summaries, a long tune does not carry every game it resumed over to its
    // end.
    let replay = match replay_journal(
        verified_schedule.clone(),
        settings,
        bound_tune.initial_centers(),
        journal_records,
    ) {
        Ok(replay) => replay,
        Err(error) => {
            eprintln!("resume failed: the journal does not replay: {error}");
            return ExitCode::from(3);
        }
    };
    let clock = progress::RunClock::resumed_after(prior_elapsed);
    let writer = match RunWriter::start(Arc::clone(&directory), journal_resume).await {
        Ok(writer) => writer.on_clock(clock),
        Err(error) => {
            eprintln!("SPSA output failed: {error}");
            return ExitCode::from(3);
        }
    };
    recorder.write_through(writer.clone());
    if let Err(error) = recorder.set_workflow(json!({
        "kind": "spsa",
        "progress": {"every": conditions.progress_every, "unit": "iterations", "min_secs": conditions.progress_min_secs},
        "stop_after_iteration": command.stop_after_iteration,
        "pgn_annotation_writer": colosseum_engine::pgn::PGN_ANNOTATION_WRITER,
        "settings": settings,
        "r_end": r_end,
        "final_window_percent": final_window_percent,
        "bound_tune": &bound_tune,
        "tune_audit": &tune_audit,
        "engine_sha256": &engine_sha256,
        "schedule": verified_schedule.artifact(),
        "seeded_from": &seeded_from,
        "engine_time_control": engine_time_control,
        "adjudication": adjudication,
        "ponder": conditions.ponder,
        "engine_processes": conditions.engine_processes,
        "execution": execution,
        "master_seed": master_seed,
        "master_seed_generated": master_seed_generated,
        "openings": openings.report(),
        "fault_policy": fault_policy
    })) {
        eprintln!("run record failed: {error}");
        return ExitCode::from(3);
    }
    if let Err(failure) = note_thread_warnings(&execution, &mut recorder) {
        return failure.exit();
    }
    let host_load =
        match begin_host_load(&conditions.host_load, &execution, &mut recorder, machine).await {
            Ok(run) => run,
            Err(failure) => return failure.exit(),
        };
    let observer = match DurableSpsaOutput::new(
        writer.clone(),
        &replay.completed_iterations,
        replay.last,
        recorder,
        settings,
    ) {
        Ok(output) => Arc::new(output),
        Err(error) => {
            eprintln!("SPSA output failed: {error}");
            return ExitCode::from(3);
        }
    };
    colosseum_engine::incidents::set_dir(directory.paths().root.join("failed-games"));
    if !machine {
        eprintln!("SPSA run directory: {}", directory.paths().root.display());
    }
    let resume = ResumeFacts::of(
        resumed,
        ProgressUnit::Iterations,
        replay.completed_iterations.len() as u64,
        Some(u64::from(settings.iterations)),
    );
    announce_resume(&writer, resume);
    let progress = spsa_driver::SpsaProgress::default();
    let knobs = verified_schedule.artifact().knobs.clone();
    let initial_centers = bound_tune.initial_centers();
    let resumed_iterations = observer.committed_iterations();
    let kept_engines =
        match_runner::SlotEngines::for_mode(conditions.engine_processes, execution.slots.len());
    let driver_request = spsa_driver::SpsaDriverRequest {
        schedule: verified_schedule,
        settings,
        initial_centers: bound_tune.initial_centers(),
        base_engine: engine.clone(),
        game_settings: match_runner::PairGameSettings {
            engine_a: engine.clone(),
            engine_b: engine,
            engine_a_time_control: engine_time_control,
            engine_b_time_control: engine_time_control,
            adjudication,
            ponder: conditions.ponder,
            openings: openings.clone(),
            synthetic_games: conditions.synthetic_games,
            engines: kept_engines.clone(),
            host_load: Some(Arc::clone(&host_load)),
        },
        execution: execution.clone(),
        fault_policy,
        checkpoint: spsa_driver::SpsaCheckpoint {
            completed_iterations: replay.completed_iterations,
            invalid_iteration: None,
        },
        stop_after_iteration: command.stop_after_iteration,
        progress: progress.clone(),
        cancellation: cancellation.clone(),
        observer: Some(observer.clone()),
    };
    let mut schedule = ProgressSchedule::new(
        conditions.progress_every,
        conditions.progress_min_secs,
        resumed_iterations,
    )
    .on_clock(clock);
    let mut centres = SpsaCentreTracker::new(&knobs, &initial_centers);
    let running = spsa_driver::run_spsa(driver_request);
    tokio::pin!(running);
    let outcome = with_progress(
        running,
        &mut schedule,
        || observer.committed_iterations(),
        |schedule| {
            let block = spsa_progress_block(
                &observer,
                schedule,
                settings,
                command.stop_after_iteration,
                &centres,
                fault_policy,
            );
            observer.publish_progress(&block);
            centres.remember(&observer.current_centers());
        },
    )
    .await;
    if let Some(engines) = &kept_engines {
        engines.shutdown().await;
    }
    let final_block = spsa_progress_block(
        &observer,
        &schedule,
        settings,
        command.stop_after_iteration,
        &centres,
        fault_policy,
    );
    publish_final(&mut schedule, &final_block, |block| {
        observer.publish_progress(block);
    });
    let driver = match outcome {
        Ok(report) => report,
        Err(error) => {
            eprintln!("SPSA failed: {error}");
            drop(observer);
            let _ = settle(&writer).await;
            return ExitCode::from(3);
        }
    };
    let status = driver.status;
    let tuned_result = if matches!(
        status,
        spsa_driver::SpsaStatus::Completed | spsa_driver::SpsaStatus::Cancelled
    ) {
        let history = driver
            .completed_iterations
            .iter()
            .map(|iteration| SpsaCenterSample {
                iteration: iteration.iteration,
                centers: iteration.centers_after.clone(),
            })
            .collect::<Vec<_>>();
        match bound_tune.result_from_centers(
            engine_sha256.clone(),
            &expected_schedule,
            settings,
            estimator,
            &history,
        ) {
            Ok(result) => Some(result),
            // Stopped before there was anything to take values from: no
            // iteration is committed, or none of the final window's is. The
            // run is as resumable as any other stopped one.
            Err(
                SpsaTuneResultError::NoCompletedIteration
                | SpsaTuneResultError::FinalWindowNotReached { .. },
            ) if status == spsa_driver::SpsaStatus::Cancelled => None,
            Err(error) => {
                eprintln!("SPSA result failed: {error}");
                return ExitCode::from(3);
            }
        }
    } else {
        None
    };
    // Which arms reached a range end is reported, never acted on: the
    // driver's arms and updates are untouched.
    let mut tune_audit = tune_audit;
    match spsa_clamp_counts_at(
        &expected_schedule,
        settings.overlap,
        &bound_tune.initial_centers(),
        &driver.completed_iterations,
    ) {
        Ok(counts) => tune_audit.warnings.extend(spsa_clamp_warnings(
            &expected_schedule,
            counts.last().expect("the counts start from zeros"),
            driver.completed_iterations.len() as u32,
        )),
        Err(error) => {
            eprintln!("SPSA result failed: the schedule does not rebuild the arms: {error}");
            return ExitCode::from(3);
        }
    }
    let report = SpsaReport {
        schema_version: SPSA_RESULT_SCHEMA_VERSION,
        games: crate::journal::JOURNAL_FILE,
        engine: recorded_engine,
        schedule: expected_schedule,
        bound_tune,
        tune_audit,
        tuned_result,
        engine_sha256,
        engine_time_control,
        adjudication,
        ponder: conditions.ponder,
        execution,
        master_seed,
        master_seed_generated,
        openings: openings.report().clone(),
        fault_policy,
        driver,
    };
    if let Err(error) = observer.finish(&report) {
        eprintln!("SPSA output failed: {error}");
        return ExitCode::from(3);
    }
    if let Err(error) = settle(&writer).await {
        eprintln!("SPSA output failed: {error}");
        return ExitCode::from(3);
    }
    if machine {
        print_json(&MachineOutput::Spsa {
            run_directory: directory.paths().root.clone(),
            report: Box::new(report),
            resume,
            host_load: Some(host_load.report()),
        });
    } else {
        print_spsa(&report, &directory.paths().root);
    }
    match status {
        spsa_driver::SpsaStatus::Completed => ExitCode::SUCCESS,
        spsa_driver::SpsaStatus::Cancelled => ExitCode::from(CANCELLED_EXIT_CODE),
        spsa_driver::SpsaStatus::Invalid => ExitCode::from(5),
    }
}

/// A tune's horizon: stored with a run directory that resumes, or from the
/// command line.
pub(super) struct SpsaHorizon {
    iterations: u32,
    games_per_iteration: u32,
    /// The stored overlap of a run that resumes, or the one a new run asked
    /// for; `None` is a new run that named none and takes the default.
    overlap: Option<u32>,
    r_end: f64,
    final_window_percent: Option<u32>,
}

/// The stored horizon of a run directory that resumes, said so, or a new
/// one from the command line. A refusal is printed here; its exit code is
/// returned.
pub(super) fn spsa_horizon(command: &SpsaCommand) -> Result<SpsaHorizon, ExitCode> {
    let conditions = &command.conditions;
    let stored_schedule_inputs = match conditions
        .run_directory
        .as_deref()
        .filter(|path| path.exists() && !conditions.restart)
        .map(read_stored_spsa_inputs)
        .transpose()
    {
        Ok(inputs) => inputs,
        Err(error) => {
            eprintln!("resume failed: {error}");
            return Err(ExitCode::from(2));
        }
    };
    if let Some((stored, stored_r_end, stored_window)) = stored_schedule_inputs {
        // The overlap is part of the run's identity: a resume keeps the one
        // the run was started with, and an explicit other one is refused
        // rather than silently ignored.
        if let Some(requested) = command.overlap
            && requested != stored.overlap
        {
            eprintln!(
                "configuration error: this run directory was started with --overlap {}; it cannot resume with --overlap {requested}. Resume without --overlap, or start a new run",
                stored.overlap
            );
            return Err(ExitCode::from(2));
        }
        let overlap = if stored.overlap == 0 {
            String::new()
        } else {
            format!(", overlap {}", stored.overlap)
        };
        eprintln!(
            "resuming the stored SPSA horizon: {} iterations, {} games per iteration, r_end {}, estimator {}{overlap}",
            stored.iterations,
            stored.games_per_iteration,
            stored_r_end,
            describe_spsa_estimator(stored_window)
        );
        return Ok(SpsaHorizon {
            iterations: stored.iterations,
            games_per_iteration: stored.games_per_iteration,
            overlap: Some(stored.overlap),
            r_end: stored_r_end,
            final_window_percent: stored_window,
        });
    }
    let Some(r_end) = command.r_end else {
        eprintln!("configuration error: --r-end is required for a new SPSA run");
        return Err(ExitCode::from(2));
    };
    let games_per_iteration = command
        .games_per_iteration
        .unwrap_or(DEFAULT_SPSA_GAMES_PER_ITERATION);
    let iterations =
        match spsa_iterations(command.iterations, command.total_games, games_per_iteration) {
            Ok(iterations) => iterations,
            Err(error) => {
                eprintln!("configuration error: {error}");
                return Err(ExitCode::from(2));
            }
        };
    Ok(SpsaHorizon {
        iterations,
        games_per_iteration,
        overlap: command.overlap,
        r_end,
        final_window_percent: command.final_window_percent,
    })
}

/// What a tune resolves before it opens a run directory.
pub(super) struct PreparedSpsa {
    r_end: f64,
    final_window_percent: Option<u32>,
    estimator: SpsaEstimatorPolicy,
    settings: SpsaRunSettings,
    tune: SpsaTune,
    seeded_from: Option<SpsaSeedSource>,
    master_seed: u64,
    master_seed_generated: bool,
    engine: EngineLaunchSpec,
    engine_time_control: match_runner::ConfiguredTimeControl,
    adjudication: AdjudicationConfig,
    execution: match_runner::MatchExecutionPlan,
    openings: match_runner::MatchOpenings,
    expected_schedule: SpsaScheduleArtifact,
    current_directory: PathBuf,
    fault_policy: match_runner::FaultPolicy,
    resolved: crate::ResolvedConfig,
}

pub(super) fn prepare_spsa(
    command: &SpsaCommand,
    horizon: SpsaHorizon,
) -> Result<PreparedSpsa, String> {
    let SpsaHorizon {
        iterations,
        games_per_iteration,
        overlap,
        r_end,
        final_window_percent,
    } = horizon;
    let conditions = &command.conditions;
    let estimator = spsa_estimator_policy(final_window_percent);
    // The overlap rides in the settings, which the resolved configuration
    // records; at 0 it is not written, so a synchronous configuration and its
    // hash are what they always were.
    // A new run that names no overlap takes the smallest that keeps its
    // slots full, resolved here to a number: the run records that number and
    // resumes with it, whatever a later version would choose.
    let overlap = overlap
        .unwrap_or_else(|| spsa_default_overlap(games_per_iteration, conditions.concurrency));
    let settings = SpsaRunSettings::new(iterations, games_per_iteration)
        .map_err(|error| error.to_string())?
        .with_overlap(overlap);
    let shared = shared_flags!(conditions);
    shared.require_book_for_book_flags()?;
    let requested_tune = command
        .tune
        .as_deref()
        .map(load_spsa_tune)
        .transpose()
        .map_err(|error| error.to_string())?;
    let (tune, seeded_from) = match (&command.seed_from, requested_tune) {
        (Some(source), requested) => {
            let seed = seed_spsa_tune(source, requested)?;
            (seed.tune, Some(seed.source))
        }
        (None, Some(tune)) => (tune, None),
        (None, None) => {
            return Err("--tune or --seed-from is required for a live SPSA run".into());
        }
    };
    tune.audit_configuration()
        .map_err(|error| error.to_string())?;
    let (master_seed, master_seed_generated) = shared.master_seed()?;
    let mut engine = command
        .engine
        .resolve()
        .map_err(|error| error.to_string())?;
    if !matches!(
        engine.allocated_cpus,
        colosseum_application::CpuAllocation::Unrestricted
    ) {
        return Err(
            "SPSA --cores cannot describe two disjoint arms; use --placement with --cores-per-engine"
                .into(),
        );
    }
    let engine_time_control = resolve_time_control(
        "SPSA engine",
        TimeControlFlags {
            movetime_ms: conditions.movetime_ms,
            base_ms: conditions.base_ms,
            increment_ms: conditions.increment_ms,
            moves_per_period: conditions.moves_per_period,
            nodes: conditions.nodes,
            depth: conditions.depth,
            margin_ms: conditions.margin_ms,
        },
    )?;
    validate_ponder(conditions.ponder, &[engine_time_control])?;
    configure_ponder(&mut engine, conditions.ponder)?;
    let adjudication = shared.adjudication();
    let mut planning_engine = engine.clone();
    // A tuned Hash is planned at its largest value, and a tuned thread count
    // the same way: an arm may play at it, so the slots must suit it.
    for parameter in &tune.parameters {
        if colosseum_core::is_hash_option(&parameter.name)
            || colosseum_core::is_thread_option(&parameter.name)
        {
            planning_engine.options.insert(
                parameter.name.clone(),
                colosseum_application::UciOptionValue::Spin(parameter.max),
            );
        }
    }
    let execution = shared.execution(&planning_engine, &planning_engine)?;
    let total_games = settings
        .iterations
        .checked_mul(settings.games_per_iteration)
        .ok_or("SPSA game horizon is too large")?;
    // This is the only book parse in one SPSA process session. The resolved
    // in-memory entries are reused by every iteration and game worker.
    let openings = shared.openings(total_games.div_ceil(2), master_seed)?;
    let end_specs = tune
        .parameters
        .iter()
        .map(|parameter| SpsaEndSpec {
            name: parameter.name.clone(),
            min: parameter.min,
            max: parameter.max,
            c_end: parameter.c_end,
        })
        .collect::<Vec<_>>();
    let expected_schedule =
        SpsaScheduleArtifact::derive(settings.iterations, r_end, master_seed, &end_specs)
            .map_err(|error| error.to_string())?;
    let current_directory = current_directory()?;
    let mut path_pointers = vec!["/engine/executable".into()];
    if command.tune.is_some() {
        path_pointers.push("/tune/path".into());
    }
    if engine.working_directory.is_some() {
        path_pointers.push("/engine/working_directory".into());
    }
    if conditions.book.is_some() {
        path_pointers.push("/openings/path".into());
    }
    // A forfeit is scored as the loss it is and moves the gradient like any
    // other result; the tune is void only when faults outrun 0.5% of the
    // games played, and never fewer than three.
    let fault_policy = match_runner::FaultPolicy::sequential(
        conditions.max_engine_faults,
        conditions.max_time_losses,
    );
    let mut requested = json!({
        "command": "spsa",
        "engine": &engine,
        "engine_sha256": "computed-and-checked-before-live-launch",
        "tune": {
            "parameters": &tune.parameters,
            "live_schema": "verified-before-game-launch"
        },
        "settings": settings,
        "r_end": r_end,
        "final_window_percent": final_window_percent,
        "schedule": &expected_schedule,
        "engine_time_control": engine_time_control,
        "adjudication": adjudication,
        "ponder": conditions.ponder,
        "engine_processes": conditions.engine_processes,
        "execution": execution,
        "master_seed": master_seed,
        "master_seed_generated": master_seed_generated,
        "openings": openings.report(),
        "fault_policy": fault_policy,
    });
    // A budget in games is part of what was asked for; a run given its
    // iteration count directly keeps the configuration it always had.
    if let Some(total_games) = command.total_games {
        requested["total_games"] = json!(total_games);
    }
    // Where the vector came from: a tune file, a completed tune, or both.
    if let Some(path) = &command.tune {
        requested["tune"]["path"] = json!(path);
    }
    if let Some(source) = &seeded_from {
        requested["tune"]["seeded_from"] = json!(source);
    }
    let resolved = resolve_config(
        built_in_defaults(),
        None,
        requested,
        &[],
        &current_directory,
        &path_pointers,
    )
    .map_err(|error| error.to_string())?;
    Ok(PreparedSpsa {
        r_end,
        final_window_percent,
        estimator,
        settings,
        tune,
        seeded_from,
        master_seed,
        master_seed_generated,
        engine,
        engine_time_control,
        adjudication,
        execution,
        openings,
        expected_schedule,
        current_directory,
        fault_policy,
        resolved,
    })
}
