//! The `tournament` command and its `gauntlet` alias.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, Subcommand, ValueEnum};
use colosseum_application::{
    EngineLaunchSpec, PlanTournament, RateTournament, RuntimeParticipant, TournamentCompletedGame,
    TournamentDesign, TournamentFixedRating, TournamentParticipant, TournamentPlan,
};
use colosseum_core::{AdjudicationConfig, ParticipantId};
use serde_json::{Value, json};

use crate::cancellation::Cancellation;
use crate::composition::CANCELLED_EXIT_CODE;
use crate::composition::conditions::{current_directory, shared_flags};
use crate::composition::durable::{
    DurableOutput, DurableSession, ResultsFailure, ResumeFacts, RunAggregate, announce_resume,
    begin_host_load, log_stop, note_thread_warnings, open_run, publish_final, record_run_results,
    settle, with_progress,
};
use crate::composition::shared::{
    BookOrderArg, MachineOutput, TimeControlFlags, configure_ponder, forfeit_allowance,
    parse_indexed_values, preview_run_directory, print_json, print_output, publish_progress,
    resolve_time_control, validate_ponder, with_header_tags,
};
use crate::composition::stats::print_results_file;
use crate::progress::{ProgressBlock, ProgressSchedule, ProgressUnit};
use crate::run_writer::RunWriter;
use crate::stats_replay::{OFFICIAL_SAMPLE, UNSCORABLE_SAMPLE};
use crate::{
    EngineArgs, OfficialSample, RunStatus, built_in_defaults, match_runner, progress,
    resolve_config, tournament_driver,
};

#[derive(Debug, Args)]
pub(crate) struct TournamentCommand {
    #[command(subcommand)]
    pub(crate) action: TournamentAction,
}

#[derive(Debug, Subcommand)]
pub(crate) enum TournamentAction {
    /// Print the exact static schedule without launching engines.
    Plan(TournamentPlanCommand),
    /// Play the schedule, persist every game, and write ratings and CSV files.
    Run(Box<TournamentRunCommand>),
}

#[derive(Debug, Clone, Args)]
pub(crate) struct TournamentPlanCommand {
    /// UCI executable in selection/seed order; repeat at least twice.
    #[arg(long = "engine", required = true)]
    pub(crate) engines: Vec<PathBuf>,
    /// Round-robin or gauntlet schedule.
    #[arg(long, value_enum)]
    pub(crate) format: Option<TournamentFormatArg>,
    /// Leading engines treated as gauntlet seeds.
    #[arg(long, default_value_t = 1)]
    pub(crate) seeds: u32,
    /// Repetitions of the complete format schedule.
    #[arg(long, default_value_t = 1)]
    pub(crate) cycles: u32,
    /// Games per encounter, alternating colours.
    #[arg(long, default_value_t = 2)]
    pub(crate) games_per_pair: u32,
    /// Initial rating aligned with each --engine; defaults to 1500.
    #[arg(long = "rating", allow_hyphen_values = true)]
    pub(crate) ratings: Vec<f64>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum TournamentFormatArg {
    RoundRobin,
    Gauntlet,
}

#[derive(Debug, Args)]
pub(crate) struct TournamentRunCommand {
    #[command(flatten)]
    pub(crate) plan: TournamentPlanCommand,

    /// Display labels aligned with --engine; omit all to use file stems.
    #[arg(long = "label")]
    pub(crate) labels: Vec<String>,
    /// Argument passed to every engine process; repeat as needed.
    #[arg(long = "engine-arg", allow_hyphen_values = true)]
    pub(crate) arguments: Vec<OsString>,
    /// Argument for one engine as one-based INDEX:ARG.
    #[arg(
        long = "engine-arg-at",
        allow_hyphen_values = true,
        value_name = "INDEX:ARG"
    )]
    pub(crate) indexed_arguments: Vec<String>,
    /// Working directory used for every engine process.
    #[arg(long)]
    pub(crate) cwd: Option<PathBuf>,
    /// Working directory override for one engine as one-based INDEX:PATH.
    #[arg(long = "engine-cwd", value_name = "INDEX:PATH")]
    pub(crate) indexed_cwds: Vec<String>,
    /// Environment override applied to every engine as KEY=VALUE.
    #[arg(long = "env", value_name = "KEY=VALUE")]
    pub(crate) environment: Vec<String>,
    /// Environment override for one engine as INDEX:KEY=VALUE.
    #[arg(long = "engine-env", value_name = "INDEX:KEY=VALUE")]
    pub(crate) indexed_environment: Vec<String>,
    /// UCI option applied to every engine as NAME=VALUE.
    #[arg(long = "option", value_name = "NAME=VALUE")]
    pub(crate) options: Vec<String>,
    /// UCI option for one engine as INDEX:NAME=VALUE.
    #[arg(long = "engine-option", value_name = "INDEX:NAME=VALUE")]
    pub(crate) indexed_options: Vec<String>,
    /// Trigger this UCI button on every engine.
    #[arg(long = "button", value_name = "NAME")]
    pub(crate) buttons: Vec<String>,
    /// Trigger a UCI button on one engine as INDEX:NAME.
    #[arg(long = "engine-button", value_name = "INDEX:NAME")]
    pub(crate) indexed_buttons: Vec<String>,

    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) movetime_ms: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) base_ms: Option<u64>,
    #[arg(long)]
    pub(crate) increment_ms: Option<u64>,
    /// Add the base time again after every this many of an engine's moves.
    /// 40 with `--base-ms 10000` is 40 moves in 10 seconds, repeating;
    /// time left over carries into the next period.
    #[arg(long, value_name = "MOVES", value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) moves_per_period: Option<u32>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) nodes: Option<u64>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) depth: Option<u32>,
    #[arg(long, default_value_t = match_runner::DEFAULT_MARGIN_MS)]
    pub(crate) margin_ms: u64,
    /// Let engines think on the opponent's clock through the UCI ponder protocol.
    /// Both engines then search at once, so each needs its own cores.
    #[arg(long, requires = "cores_per_engine")]
    pub(crate) ponder: bool,
    /// Whether a slot keeps its engine processes from game to game
    /// (`per-slot`, restarting one after a fault or when the slot's next game
    /// needs a different engine) or starts fresh ones for every game
    /// (`per-game`).
    #[arg(long, value_enum, default_value = "per-slot")]
    pub(crate) engine_processes: match_runner::EngineProcesses,

    #[command(flatten)]
    pub(crate) host_load: crate::host_load::HostLoadArgs,

    /// Adjudicate a draw once both engines agree; off unless requested.
    #[arg(long)]
    pub(crate) draw_adjudication: bool,
    #[arg(long, default_value_t = 40, value_parser = clap::value_parser!(u32).range(1..), requires = "draw_adjudication")]
    pub(crate) draw_move: u32,
    #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u32).range(1..), requires = "draw_adjudication")]
    pub(crate) draw_moves: u32,
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(i32).range(0..), requires = "draw_adjudication")]
    pub(crate) draw_score_cp: i32,
    /// Adjudicate a resignation once both engines agree; off unless requested.
    #[arg(long)]
    pub(crate) resign_adjudication: bool,
    /// Use only the losing engine's evaluations for resignation adjudication.
    #[arg(long, requires = "resign_adjudication")]
    pub(crate) one_sided_resign_adjudication: bool,
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..), requires = "resign_adjudication")]
    pub(crate) resign_moves: u32,
    #[arg(long, default_value_t = 600, value_parser = clap::value_parser!(i32).range(1..), requires = "resign_adjudication")]
    pub(crate) resign_score_cp: i32,
    /// Draw after this many full moves; omitted means no maximum-move cap.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) max_moves: Option<u32>,

    /// Number of games allowed to run at once.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) concurrency: u32,
    /// Physical cores per game slot, shared by both of its engines. This is
    /// the default allocation, because without pondering only one engine of a
    /// game searches at a time.
    #[arg(
        long,
        value_parser = clap::value_parser!(u32).range(1..),
        conflicts_with = "cores_per_engine"
    )]
    pub(crate) cores_per_game: Option<u32>,
    /// Physical cores allocated separately to each engine in each game slot.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) cores_per_engine: Option<u32>,
    #[arg(long, default_value = "off")]
    pub(crate) placement: String,
    /// Whole physical cores left free for the harness and the operating system.
    #[arg(long, default_value_t = colosseum_engine::DEFAULT_AUTO_HEADROOM_PHYSICAL_CORES)]
    pub(crate) headroom_cores: usize,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) memory_budget_mb: Option<u64>,

    #[arg(long)]
    pub(crate) book: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = BookOrderArg::Sequential)]
    pub(crate) book_order: BookOrderArg,
    #[arg(long, default_value_t = 0)]
    pub(crate) book_start: usize,
    /// Reuse openings from the start of the book once they run out, instead of
    /// refusing a schedule the book cannot cover.
    #[arg(long, requires = "book")]
    pub(crate) book_wrap: bool,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) book_plies: Option<u32>,
    #[arg(long)]
    pub(crate) seed: Option<u64>,
    /// One-based --engine index whose prior rating fixes the Elo scale.
    #[arg(long)]
    pub(crate) anchor: Option<usize>,
    /// Pin a participant at a supplied rating as one-based INDEX:RATING;
    /// repeat for every member of an established field.
    #[arg(long = "fixed", value_name = "INDEX:RATING")]
    pub(crate) fixed_ratings: Vec<String>,
    /// Invalidate after more engine faults than this; a time loss is one.
    /// Omitted: 1% of the scheduled games, at least 5.
    #[arg(long)]
    pub(crate) max_engine_faults: Option<u32>,
    #[arg(long = "dir")]
    pub(crate) run_directory: Option<PathBuf>,
    #[arg(long, requires = "run_directory")]
    pub(crate) restart: bool,
    /// Games between progress blocks on standard error.
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) progress_every: u64,
    /// Shortest time between two progress blocks. A run whose games finish
    /// faster than this coalesces them instead of flooding the console.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) progress_min_secs: u64,
}

pub(crate) fn run_tournament_plan(
    command: TournamentPlanCommand,
    forced_format: Option<TournamentFormatArg>,
    machine: bool,
) -> ExitCode {
    let launches = command
        .engines
        .iter()
        .cloned()
        .map(EngineLaunchSpec::path_only)
        .collect();
    let report = match build_tournament_plan(command, forced_format, launches) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    if machine {
        print_json(&MachineOutput::TournamentPlan { report });
    } else {
        println!(
            "Tournament plan: {:?}; {} participants, {} games",
            report.design.format,
            report.participants.len(),
            report.schedule.len()
        );
        for game in &report.schedule {
            println!(
                "game {:>4}: round {:>3}, encounter {:>3}.{} - {} vs {}",
                game.number,
                game.round,
                game.encounter,
                game.game_in_encounter,
                game.white,
                game.black
            );
        }
    }
    ExitCode::SUCCESS
}

pub(crate) fn build_tournament_plan(
    command: TournamentPlanCommand,
    forced_format: Option<TournamentFormatArg>,
    launches: Vec<EngineLaunchSpec>,
) -> Result<TournamentPlan, String> {
    let format = match (forced_format, command.format) {
        (Some(forced), Some(requested))
            if std::mem::discriminant(&forced) != std::mem::discriminant(&requested) =>
        {
            return Err("the gauntlet alias cannot select round-robin".into());
        }
        (Some(forced), _) => forced,
        (None, Some(requested)) => requested,
        (None, None) => TournamentFormatArg::RoundRobin,
    };
    if launches.len() != command.engines.len() {
        return Err("resolved engine controls do not match --engine count".into());
    }
    if !command.ratings.is_empty() && command.ratings.len() != command.engines.len() {
        return Err("--rating must be omitted or repeated once for every --engine".into());
    }
    let ratings = if command.ratings.is_empty() {
        vec![1_500.0; command.engines.len()]
    } else {
        command.ratings
    };
    let participants = command
        .engines
        .into_iter()
        .zip(launches)
        .zip(ratings)
        .enumerate()
        .map(
            |(index, ((_executable, launch), initial_rating))| TournamentParticipant {
                participant: RuntimeParticipant {
                    id: ParticipantId::from_u128(index as u128 + 1),
                    launch,
                },
                initial_rating,
            },
        )
        .collect();
    let format = match format {
        TournamentFormatArg::RoundRobin => colosseum_core::Format::RoundRobin {
            cycles: command.cycles,
        },
        TournamentFormatArg::Gauntlet => colosseum_core::Format::Gauntlet {
            seeds: command.seeds,
            cycles: command.cycles,
        },
    };
    PlanTournament::execute(
        participants,
        TournamentDesign {
            format,
            games_per_pair: command.games_per_pair,
        },
    )
    .map_err(|error| error.to_string())
}

pub(crate) async fn run_tournament_command(
    command: TournamentRunCommand,
    machine: bool,
    dry_run: bool,
    cancellation: Cancellation,
) -> ExitCode {
    let prepared = match prepare_tournament(&command) {
        Ok(prepared) => prepared,
        Err(error) => return tournament_configuration_error(&error),
    };
    let PreparedTournament {
        plan,
        anchor,
        fixed_ratings,
        time_control,
        adjudication,
        execution,
        master_seed,
        master_seed_generated,
        openings,
        max_engine_faults,
        current_directory,
        resolved,
    } = prepared;
    if dry_run {
        let invocations = plan
            .participants
            .iter()
            .map(|participant| &participant.participant.launch)
            .collect();
        print_output(
            &MachineOutput::DryRun {
                command: "tournament",
                config_sha256: resolved.sha256(),
                resolved_configuration: resolved.value(),
                invocations,
                wave_shape: None,
                overlap_shape: None,
                rail_warnings: None,
                thread_warnings: &execution.threads_over_cpus,
                run_directory: preview_run_directory(
                    command.run_directory.as_deref(),
                    &resolved,
                    command.restart,
                ),
            },
            machine,
        );
        return ExitCode::SUCCESS;
    }
    let opened = match open_run(
        "tournament",
        command.run_directory.as_deref(),
        command.restart,
        &resolved,
        &current_directory,
    )
    .await
    {
        Ok(opened) => opened,
        Err(failure) => return failure.exit(),
    };
    let mut completed_games = Vec::with_capacity(opened.journal.records.len());
    for record in &opened.journal.records {
        match tournament_driver::TournamentGame::from_journal(record) {
            Some(game) => completed_games.push(game),
            None => {
                eprintln!(
                    "resume failed: journal game {} is not a tournament game",
                    record.number
                );
                return ExitCode::from(3);
            }
        }
    }
    let workflow = json!({
        "kind": "tournament",
        "progress": {"every": command.progress_every, "unit": "games", "min_secs": command.progress_min_secs},
        "pgn_annotation_writer": colosseum_engine::pgn::PGN_ANNOTATION_WRITER,
        "format": plan.design.format,
        "games_scheduled": plan.schedule.len(),
        "anchor": anchor,
        "fixed_ratings": &fixed_ratings,
        "ponder": command.ponder,
        "engine_processes": command.engine_processes,
        "fault_policy": {
            "mode": if command.max_engine_faults.is_some() { "explicit-limit" } else { "default-allowance" },
            "max_engine_faults": max_engine_faults,
        },
        "artifacts": ["checkpoint.json", "games.pgn", "standings.csv", "crosstable.csv", "result.json", "results.txt"],
    });
    let session = match opened.start("tournament", "tournament", workflow).await {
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
    let observer = Arc::new(DurableTournamentOutput::new(
        writer.clone(),
        &completed_games,
    ));
    let progress_observer = Arc::clone(&observer);
    let resumed_games = completed_games.len() as u64;
    let scheduled_games = plan.schedule.len() as u64;
    let resume = ResumeFacts::of(
        resumed,
        ProgressUnit::Games,
        resumed_games,
        Some(scheduled_games),
    );
    announce_resume(&writer, resume);
    if let Err(failure) = note_thread_warnings(&execution, &mut recorder) {
        return failure.exit();
    }
    let host_load =
        match begin_host_load(&command.host_load, &execution, &mut recorder, machine).await {
            Ok(run) => run,
            Err(failure) => return failure.exit(),
        };
    let rating_inputs = TournamentRatingInputs {
        plan: plan.clone(),
        anchor,
        fixed_ratings: fixed_ratings.clone(),
    };
    let request = tournament_driver::TournamentRunRequest {
        plan,
        anchor,
        fixed_ratings,
        cancellation: cancellation.clone(),
        time_control,
        adjudication,
        ponder: command.ponder,
        engine_processes: command.engine_processes,
        execution,
        master_seed,
        master_seed_generated,
        openings,
        max_engine_faults,
        completed_games,
        observer: Some(Arc::clone(&observer) as Arc<dyn tournament_driver::TournamentObserver>),
        host_load: Some(Arc::clone(&host_load)),
    };
    let mut schedule = ProgressSchedule::new(
        command.progress_every,
        command.progress_min_secs,
        resumed_games,
    )
    .on_clock(clock);
    let running = tournament_driver::run_tournament(request);
    tokio::pin!(running);
    let outcome = with_progress(
        running,
        &mut schedule,
        || progress_observer.units(),
        |schedule| {
            let block = tournament_progress_block(
                &progress_observer.evidence(),
                progress_observer.engine_faults(),
                schedule,
                &rating_inputs,
                scheduled_games,
                max_engine_faults,
            );
            publish_progress(&block, &writer, &mut recorder);
        },
    )
    .await;
    let final_block = tournament_progress_block(
        &progress_observer.evidence(),
        progress_observer.engine_faults(),
        &schedule,
        &rating_inputs,
        scheduled_games,
        max_engine_faults,
    );
    publish_final(&mut schedule, &final_block, |block| {
        publish_progress(block, &writer, &mut recorder);
    });
    match outcome {
        Ok(mut report) => {
            // Every game is on disk before the summary is read back from the
            // files `stats` replays; the standings' speeds come from the same
            // read.
            let results = match record_run_results(&writer, &mut recorder, None).await {
                Ok(results) => results,
                Err(ResultsFailure::Output(error)) => {
                    eprintln!("tournament output failed: {error}");
                    return ExitCode::from(3);
                }
                Err(ResultsFailure::Record(error)) => {
                    eprintln!("run record failed: {error}");
                    return ExitCode::from(3);
                }
            };
            report.results.standings_csv =
                standings_csv_with_speeds(&report.results.standings, &results.telemetry);
            if let Err(error) = observer.finish(&report) {
                eprintln!("tournament output failed: {error}");
                return ExitCode::from(3);
            }
            // A tournament's pairs are against different opponents, so its
            // colour pairs are counted but no pooled pentanomial is kept: each
            // pair's own is in the results.
            let (completed_pairs, unpaired_games) = results.tournament.as_ref().map_or(
                (0, report.results.games_scored as u64),
                |tournament| {
                    (
                        u64::from(tournament.colour_pairs),
                        u64::from(tournament.unpaired_games),
                    )
                },
            );
            if let Err(error) = recorder.update_sample(OfficialSample {
                committed_units: report.games.len() as u64,
                scored_games: report.results.games_scored as u64,
                completed_pairs,
                pentanomial: [0; 5],
                unpaired_games,
            }) {
                eprintln!("run record failed: {error}");
                return ExitCode::from(3);
            }
            let (run_status, exit_code) = match report.status {
                tournament_driver::TournamentRunStatus::Completed => (RunStatus::Completed, 0),
                tournament_driver::TournamentRunStatus::Cancelled => {
                    (RunStatus::Cancelled, CANCELLED_EXIT_CODE)
                }
                tournament_driver::TournamentRunStatus::Invalid => (RunStatus::Invalid, 1),
                tournament_driver::TournamentRunStatus::InfrastructureError => {
                    (RunStatus::Aborted, 3)
                }
            };
            if run_status == RunStatus::Cancelled {
                log_stop(
                    &writer,
                    ProgressUnit::Games,
                    report.games.len() as u64,
                    exit_code,
                );
            }
            if let Err(error) = recorder.finish(run_status) {
                eprintln!("run record failed: {error}");
                return ExitCode::from(3);
            }
            if let Err(error) = settle(&writer).await {
                eprintln!("tournament output failed: {error}");
                return ExitCode::from(3);
            }
            if machine {
                print_json(&MachineOutput::Tournament {
                    run_directory: directory.paths().root.clone(),
                    report,
                    resume,
                    results: Some(results),
                    host_load: Some(host_load.report()),
                });
            } else {
                print_tournament(&report);
                print_results_file(Some(&results), &directory.paths().root);
                println!("artifacts: {}", directory.paths().root.display());
            }
            ExitCode::from(exit_code)
        }
        Err(error) => {
            eprintln!("tournament failed: {error}");
            drop(recorder);
            let _ = settle(&writer).await;
            ExitCode::from(3)
        }
    }
}

/// Parse repeated `--fixed INDEX:RATING` values against the `--engine` order.
///
/// The index is one-based to match `--engine` and every other indexed option.
/// A malformed, duplicated or out-of-range entry is refused here rather than
/// silently dropped: a pinned rating is part of what the result means.
pub(crate) fn parse_fixed_ratings(
    values: &[String],
    participants: usize,
) -> Result<Vec<TournamentFixedRating>, String> {
    let mut seen = BTreeSet::new();
    let mut fixed = Vec::with_capacity(values.len());
    for value in values {
        let Some((index, rating)) = value.split_once(':') else {
            return Err(format!("--fixed {value:?} must use INDEX:RATING"));
        };
        let index = index
            .trim()
            .parse::<usize>()
            .map_err(|_| format!("--fixed {value:?} has an invalid engine index"))?;
        if !(1..=participants).contains(&index) {
            return Err(format!(
                "--fixed {value:?} is outside the --engine list of {participants}"
            ));
        }
        if !seen.insert(index) {
            return Err(format!("--fixed names engine {index} more than once"));
        }
        let rating = rating
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("--fixed {value:?} has an invalid rating"))?;
        if !rating.is_finite() {
            return Err(format!("--fixed {value:?} has a non-finite rating"));
        }
        fixed.push(TournamentFixedRating {
            participant: ParticipantId::from_u128(index as u128),
            rating,
        });
    }
    if !fixed.is_empty() && fixed.len() >= participants {
        return Err(
            "--fixed pins every participant, so nothing would be estimated; leave at least one free"
                .into(),
        );
    }
    Ok(fixed)
}
/// What `tournament run` resolves before it opens a run directory.
struct PreparedTournament {
    plan: TournamentPlan,
    anchor: Option<ParticipantId>,
    fixed_ratings: Vec<TournamentFixedRating>,
    time_control: match_runner::ConfiguredTimeControl,
    adjudication: AdjudicationConfig,
    execution: match_runner::MatchExecutionPlan,
    master_seed: u64,
    master_seed_generated: bool,
    openings: match_runner::MatchOpenings,
    max_engine_faults: u32,
    current_directory: PathBuf,
    resolved: crate::ResolvedConfig,
}

fn prepare_tournament(command: &TournamentRunCommand) -> Result<PreparedTournament, String> {
    if !command.labels.is_empty() && command.labels.len() != command.plan.engines.len() {
        return Err("--label must be omitted or repeated once for every --engine".into());
    }
    let shared = shared_flags!(command);
    shared.require_book_for_book_flags()?;
    let engine_count = command.plan.engines.len();
    let indexed_arguments =
        parse_indexed_values(&command.indexed_arguments, engine_count, "--engine-arg-at")?;
    let indexed_cwds = parse_indexed_values(&command.indexed_cwds, engine_count, "--engine-cwd")?;
    if indexed_cwds.iter().any(|values| values.len() > 1) {
        return Err("--engine-cwd may occur only once per engine".into());
    }
    let indexed_environment =
        parse_indexed_values(&command.indexed_environment, engine_count, "--engine-env")?;
    let indexed_options =
        parse_indexed_values(&command.indexed_options, engine_count, "--engine-option")?;
    let indexed_buttons =
        parse_indexed_values(&command.indexed_buttons, engine_count, "--engine-button")?;
    let mut launches = command
        .plan
        .engines
        .iter()
        .cloned()
        .enumerate()
        .map(|(index, executable)| {
            let mut arguments = command.arguments.clone();
            arguments.extend(indexed_arguments[index].iter().map(OsString::from));
            let mut environment = command.environment.clone();
            environment.extend(indexed_environment[index].iter().cloned());
            let mut options = command.options.clone();
            options.extend(indexed_options[index].iter().cloned());
            let mut buttons = command.buttons.clone();
            buttons.extend(indexed_buttons[index].iter().cloned());
            EngineArgs {
                executable,
                label: command.labels.get(index).cloned(),
                arguments,
                cwd: indexed_cwds[index]
                    .first()
                    .map(PathBuf::from)
                    .or_else(|| command.cwd.clone()),
                environment,
                options,
                buttons,
                cores: None,
            }
            .resolve()
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    launches
        .iter_mut()
        .try_for_each(|launch| configure_ponder(launch, command.ponder))?;
    let plan = build_tournament_plan(command.plan.clone(), None, launches)?;
    let anchor = match command.anchor {
        Some(index) if (1..=plan.participants.len()).contains(&index) => {
            Some(ParticipantId::from_u128(index as u128))
        }
        Some(_) => return Err("--anchor is outside the --engine list".into()),
        None => None,
    };
    let fixed_ratings = parse_fixed_ratings(&command.fixed_ratings, plan.participants.len())?;
    // --anchor pins a participant at its own --rating and --fixed pins one at
    // a rating you supply. Naming the same participant through both says two
    // different things about one rating, and resolving that silently would
    // decide for the user which one the result means.
    if let Some(anchor) = anchor
        && let Some(conflict) = fixed_ratings
            .iter()
            .find(|fixed| fixed.participant == anchor)
    {
        return Err(format!(
            "--anchor and --fixed both pin engine {}; --anchor uses its --rating while --fixed asks for {}, so name it once",
            command.anchor.unwrap_or_default(),
            conflict.rating
        ));
    }
    let time_control = resolve_time_control(
        "tournament",
        TimeControlFlags {
            movetime_ms: command.movetime_ms,
            base_ms: command.base_ms,
            increment_ms: command.increment_ms,
            moves_per_period: command.moves_per_period,
            nodes: command.nodes,
            depth: command.depth,
            margin_ms: command.margin_ms,
        },
    )?;
    validate_ponder(command.ponder, &[time_control])?;
    let adjudication = shared.adjudication();
    let hosted = plan
        .participants
        .iter()
        .map(|participant| &participant.participant.launch)
        .collect::<Vec<_>>();
    let execution = shared.execution_hosting(
        &plan.participants[0].participant.launch,
        &plan.participants[1].participant.launch,
        &hosted,
    )?;
    let (master_seed, master_seed_generated) = shared.master_seed()?;
    // A tournament plays every game of one encounter from the same opening, so
    // the schedule consumes one book entry per encounter rather than per pair.
    let encounters = plan
        .schedule
        .iter()
        .map(|game| game.encounter)
        .collect::<BTreeSet<_>>()
        .len();
    let encounters =
        u32::try_from(encounters).map_err(|_| "tournament schedule is too large".to_owned())?;
    let openings = shared.openings(encounters, master_seed)?;
    let max_engine_faults = command
        .max_engine_faults
        .unwrap_or_else(|| forfeit_allowance(plan.schedule.len() as u64));
    let current_directory = current_directory()?;
    let mut path_pointers = plan
        .participants
        .iter()
        .enumerate()
        .flat_map(|(index, participant)| {
            let mut paths = vec![format!(
                "/plan/participants/{index}/participant/launch/executable"
            )];
            if participant.participant.launch.working_directory.is_some() {
                paths.push(format!(
                    "/plan/participants/{index}/participant/launch/working_directory"
                ));
            }
            paths
        })
        .collect::<Vec<_>>();
    if command.book.is_some() {
        path_pointers.push("/openings/path".into());
    }
    let resolved = resolve_config(
        built_in_defaults(),
        None,
        json!({
            "command": "tournament",
            "plan": &plan,
            "anchor": anchor,
            "fixed_ratings": &fixed_ratings,
            "time_control": time_control,
            "adjudication": adjudication,
            "ponder": command.ponder,
            "engine_processes": command.engine_processes,
            "execution": &execution,
            "max_engine_faults": max_engine_faults,
            "master_seed": master_seed,
            "master_seed_generated": master_seed_generated,
            "openings": openings.report(),
        }),
        &[],
        &current_directory,
        &path_pointers,
    )
    .map_err(|error| error.to_string())?;
    Ok(PreparedTournament {
        plan,
        anchor,
        fixed_ratings,
        time_control,
        adjudication,
        execution,
        master_seed,
        master_seed_generated,
        openings,
        max_engine_faults,
        current_directory,
        resolved,
    })
}

pub(crate) fn tournament_configuration_error(error: &str) -> ExitCode {
    eprintln!("configuration error: {error}");
    ExitCode::from(2)
}

/// The standings CSV with each engine's search speed, total nodes over total
/// search time from the run's PGN, in `AvgNps`.
pub(crate) fn standings_csv_with_speeds(
    standings: &[colosseum_application::TournamentStanding],
    telemetry: &crate::pgn_telemetry::SearchTelemetryReport,
) -> String {
    let rows = standings
        .iter()
        .map(|row| colosseum_core::ExportRow {
            rank: row.rank,
            name: row.name.clone(),
            version: String::new(),
            elo: row.rating,
            elo_delta: (!row.fixed).then_some(row.rating - row.initial_rating),
            fixed: row.fixed,
            points: row.points,
            games: row.games,
            wins: row.wins,
            draws: row.draws,
            losses: row.losses,
            nps: telemetry
                .engines
                .iter()
                .find(|engine| engine.engine == row.name)
                .and_then(|engine| engine.nodes_per_second)
                .map(|nps| nps.round() as u64),
        })
        .collect::<Vec<_>>();
    colosseum_core::standings_csv(&rows)
}

pub(crate) fn print_tournament(report: &tournament_driver::TournamentReport) {
    println!(
        "Tournament {:?}: {}/{} games scored ({} attempted)",
        report.status,
        report.results.games_scored,
        report.results.games_scheduled,
        report.results.games_attempted
    );
    for row in &report.results.standings {
        // A pinned rating is an input, not a measurement: it has no error to
        // report, so it is marked rather than called unavailable.
        let error = if row.fixed {
            "[fixed]".to_owned()
        } else {
            row.error_95
                .map_or_else(|| "unavailable".into(), |value| format!("+/-{value:.1}"))
        };
        println!(
            "{}. {}: {:.1} {error}; {:.1}/{} ({}-{}-{})",
            row.rank, row.name, row.rating, row.points, row.games, row.wins, row.draws, row.losses
        );
    }
    println!(
        "faults: engine {}; {} allowed; infrastructure {}",
        report.engine_faults, report.max_engine_faults, report.infrastructure_faults
    );
}

/// Whether a game ended on a fault the engine is answerable for, a time loss
/// included.
fn is_engine_fault(game: &tournament_driver::TournamentGame) -> bool {
    matches!(game.fault, Some(colosseum_engine::GameFault::Engine { .. }))
}

/// The inputs the tournament's own rating step needs, kept so a progress
/// block can call exactly that step rather than estimate anything itself.
pub(crate) struct TournamentRatingInputs {
    pub(crate) plan: TournamentPlan,
    pub(crate) anchor: Option<ParticipantId>,
    pub(crate) fixed_ratings: Vec<TournamentFixedRating>,
}

/// What a tournament tells the operator: how far the schedule has run, who is
/// ahead and by how much, and when it will be over.
///
/// The standings are produced by the same joint recompute the final result
/// uses, on the games committed so far, so the header never disagrees with the
/// result that follows it. `evidence` and `engine_faults` are what
/// [`DurableTournamentOutput`] has committed so far.
pub(crate) fn tournament_progress_block(
    evidence: &[TournamentCompletedGame],
    engine_faults: u64,
    schedule: &ProgressSchedule,
    inputs: &TournamentRatingInputs,
    scheduled_games: u64,
    max_engine_faults: u32,
) -> ProgressBlock {
    let done = evidence.len() as u64;
    let mut block = ProgressBlock::new(
        "tournament",
        ProgressUnit::Games,
        done,
        Some(scheduled_games),
        schedule.run_elapsed(),
    );
    match RateTournament::execute_with_fixed_field(
        &inputs.plan,
        evidence,
        inputs.anchor,
        &inputs.fixed_ratings,
    ) {
        Ok(results) => {
            block.field("scored", format!("{} games", results.games_scored));
            // The header of the standings table: the label names the block
            // once and the rows line up under it. Every participant is
            // listed, so `status` shows the whole field.
            for (index, standing) in results.standings.iter().enumerate() {
                block.field(
                    if index == 0 { "standings" } else { "" },
                    format!(
                        "{}. {} {:.1}{} - {}/{} points",
                        standing.rank,
                        standing.name,
                        standing.rating,
                        match standing.error_95 {
                            Some(error) => format!(" +/- {error:.1}"),
                            None => " (fixed)".to_owned(),
                        },
                        standing.points,
                        standing.games
                    ),
                );
            }
        }
        Err(error) => {
            block.field("standings", format!("unavailable: {error}"));
        }
    }
    block.field(
        "faults",
        format!("engine {engine_faults}; {max_engine_faults} allowed"),
    );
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
            scheduled_games.saturating_sub(done),
        ) {
            Some(left) => progress::format_duration(left.as_secs_f64()),
            None => "unknown".to_owned(),
        },
    );
    block
}

/// What a tournament writes while it runs: each game as one journal line and
/// one appended PGN game, and a checkpoint of how many games are in. The
/// output keeps only each game's scoring evidence, which is what the live
/// standings header is recomputed from.
pub(crate) struct DurableTournamentOutput {
    output: DurableOutput<TournamentAggregate>,
}

struct TournamentAggregate {
    evidence: Vec<TournamentCompletedGame>,
    numbers: BTreeSet<u32>,
    scored: u64,
    faults: u64,
    engine_faults: u64,
}

impl RunAggregate for TournamentAggregate {
    fn checkpoint(&self) -> Value {
        json!({
            "command": "tournament",
            "games_attempted": self.evidence.len(),
            "games_scored": self.scored,
            "faulted_games": self.faults,
            "engine_faults": self.engine_faults,
        })
    }
}

impl DurableTournamentOutput {
    /// Start from the games a resume found in the journal.
    pub(crate) fn new(writer: RunWriter, games: &[tournament_driver::TournamentGame]) -> Self {
        let aggregate = TournamentAggregate {
            evidence: games
                .iter()
                .map(tournament_driver::TournamentGame::evidence)
                .collect(),
            numbers: games.iter().map(|game| game.number).collect(),
            scored: games.iter().filter(|game| game.scorable).count() as u64,
            faults: games.iter().filter(|game| game.fault.is_some()).count() as u64,
            engine_faults: games.iter().filter(|game| is_engine_fault(game)).count() as u64,
        };
        Self {
            output: DurableOutput::new(writer, "tournament", aggregate),
        }
    }

    /// Games committed, cheaply, for deciding whether a block is due.
    pub(crate) fn units(&self) -> u64 {
        self.output.read(0, |state| state.evidence.len() as u64)
    }

    /// Engine faults committed so far, for the progress block.
    pub(crate) fn engine_faults(&self) -> u64 {
        self.output.read(0, |state| state.engine_faults)
    }

    /// Every committed game's scoring evidence, for the standings header.
    pub(crate) fn evidence(&self) -> Vec<TournamentCompletedGame> {
        self.output.read(Vec::new(), |state| state.evidence.clone())
    }

    /// The final checkpoint and the artifacts, through the writer.
    pub(crate) fn finish(
        &self,
        report: &tournament_driver::TournamentReport,
    ) -> Result<(), String> {
        self.output.finish(
            |writer| {
                let root = writer.root();
                writer.replace(
                    root.join("standings.csv"),
                    report.results.standings_csv.clone().into_bytes(),
                )?;
                writer.replace(
                    root.join("crosstable.csv"),
                    report.results.crosstable_csv.clone().into_bytes(),
                )?;
                writer.replace(
                    root.join("result.json"),
                    serde_json::to_vec_pretty(report).map_err(|error| error.to_string())?,
                )
            },
            &json!({
                "event": "tournament-finished",
                "status": report.status,
                "attempted": report.results.games_attempted,
                "scored": report.results.games_scored,
            }),
        )
    }
}

impl tournament_driver::TournamentObserver for DurableTournamentOutput {
    fn game_completed(&self, game: &tournament_driver::TournamentGame) -> Result<(), String> {
        if !self
            .output
            .update(|state| state.numbers.insert(game.number))?
        {
            return Err(format!("duplicate tournament game {}", game.number));
        }
        // The journal files an unscorable game under the class it was played
        // in, marked `scorable: false`; the PGN tags it `unscorable`.
        let record = game.journal_record(OFFICIAL_SAMPLE);
        // A scorable game needs no class: an untagged game is part of the
        // sample, so the export of a run without faults is unchanged.
        let moves = if game.scorable {
            game.pgn.clone()
        } else {
            with_header_tags(
                game.pgn.trim_end(),
                &[("ColosseumSample", UNSCORABLE_SAMPLE)],
            )
        };
        self.output.append(record, moves)?;
        self.output.advance(|state| {
            state.evidence.push(game.evidence());
            state.scored += u64::from(game.scorable);
            state.faults += u64::from(game.fault.is_some());
            state.engine_faults += u64::from(is_engine_fault(game));
            (1, ())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Instant;

    use colosseum_application::{
        EngineLaunchSpec, PlanTournament, RuntimeParticipant, TournamentCompletedGame,
        TournamentDesign, TournamentParticipant,
    };
    use colosseum_core::{GameResult, ParticipantId, Termination};

    use crate::progress::ProgressSchedule;

    #[test]
    fn a_tournament_block_names_the_standings_header() {
        let participants = (1..=3)
            .map(|index: u128| TournamentParticipant {
                participant: RuntimeParticipant {
                    id: ParticipantId::from_u128(index),
                    launch: EngineLaunchSpec::path_only(format!("engine-{index}").into()),
                },
                initial_rating: 1_500.0,
            })
            .collect();
        let plan = PlanTournament::execute(
            participants,
            TournamentDesign {
                format: colosseum_core::Format::RoundRobin { cycles: 1 },
                games_per_pair: 2,
            },
        )
        .unwrap();
        // The first participant wins every game it plays; the others draw.
        let first = ParticipantId::from_u128(1);
        let evidence = plan
            .schedule
            .iter()
            .map(|game| TournamentCompletedGame {
                number: game.number,
                white: game.white,
                black: game.black,
                result: if game.white == first {
                    GameResult::WhiteWin
                } else if game.black == first {
                    GameResult::BlackWin
                } else {
                    GameResult::Draw
                },
                scorable: true,
                termination: Termination::Checkmate,
            })
            .collect::<Vec<_>>();
        let scheduled = evidence.len() as u64;
        let inputs = TournamentRatingInputs {
            plan,
            anchor: None,
            fixed_ratings: Vec::new(),
        };
        let block = tournament_progress_block(
            &evidence,
            1,
            &ProgressSchedule::started_at(4, 1, 0, Instant::now()),
            &inputs,
            scheduled,
            999,
        );
        let text = block.render();
        assert!(
            text.starts_with("progress [tournament]: 6/6 games (100%),"),
            "{text}"
        );
        assert!(text.contains("  scored          6 games\n"), "{text}");
        // One labelled header, then a ranked row per participant under it,
        // each with the error bar the rating step produced.
        let rows = block
            .fields
            .iter()
            .filter(|field| field.label == "standings" || field.label.is_empty())
            .map(|field| field.value.as_str())
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 3, "{text}");
        assert_eq!(block.fields[1].label, "standings", "{text}");
        assert!(rows[0].starts_with("1. engine-1 "), "{text}");
        assert!(rows[0].ends_with(" 4/4 points"), "{text}");
        for (rank, row) in rows.iter().enumerate() {
            assert!(row.starts_with(&format!("{}. ", rank + 1)), "{text}");
            assert!(row.contains(" +/- "), "no error bar in:\n{text}");
        }
        assert!(text.contains("engine 1; 999 allowed"), "{text}");
        assert!(text.contains("time remaining  0s"), "{text}");
    }
}
