//! The `spsa` command's arguments and its subcommands'.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use colosseum_application::DEFAULT_SPSA_GAMES_PER_ITERATION;
use colosseum_application::EngineLaunchSpec;

use crate::composition::shared::BookOrderArg;
use crate::composition::shared::parse_positive_seconds;
use crate::composition::spsa::SpsaReadCommand;
use crate::{EngineArgs, match_runner};

#[derive(Debug, Args)]
#[command(subcommand_precedence_over_arg = true, subcommand_negates_reqs = true)]
pub(crate) struct SpsaCommand {
    #[command(subcommand)]
    pub(crate) action: Option<SpsaAction>,

    #[command(flatten)]
    pub(crate) engine: SpsaEngineArgs,

    /// Ordered TOML parameter vector to tune against the live UCI schema.
    #[arg(long)]
    pub(crate) tune: Option<PathBuf>,
    /// Start from a completed tune's final rounded values, in its run
    /// directory: its parameters, bounds and c_end are reused unless --tune
    /// names the same parameters with new ones. The schedule, seed and horizon
    /// are this command's.
    #[arg(long, value_name = "RUN_DIR")]
    pub(crate) seed_from: Option<PathBuf>,
    /// Terminal SPSA gain ratio shared by every tuned parameter.
    #[arg(long)]
    pub(crate) r_end: Option<f64>,
    /// Number of SPSA centre updates in the tune horizon.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) iterations: Option<u32>,
    /// The tune's budget in games; the iteration count is derived from it for
    /// the chosen games per iteration, which must divide it.
    #[arg(long, conflicts_with = "iterations", value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) total_games: Option<u64>,
    /// Complete games in each pair-atomic mini-match.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) games_per_iteration: Option<u32>,
    /// Average this percent of the fixed horizon instead of taking the final
    /// centre vector, which is the default estimator.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=100))]
    pub(crate) final_window_percent: Option<u32>,
    /// Stop cleanly after this many completed iterations without changing the
    /// stored horizon; the run can be resumed from its own directory.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) stop_after_iteration: Option<u32>,
    /// Let the games of the next L iterations start while an iteration is
    /// still playing, so no slot waits for an iteration's slowest game. The
    /// arms of iteration k stand on the centres after k - L updates; updates
    /// are still applied whole and in order. Without it a new tune takes the
    /// smallest overlap that keeps its slots full: 1 when games per iteration
    /// is at least twice the concurrency, more for a smaller mini-match (the
    /// dry run shows it). 0 is the synchronous tune, in which each iteration
    /// finishes before the next starts. A run keeps the overlap it was
    /// started with.
    #[arg(long, value_name = "L")]
    pub(crate) overlap: Option<u32>,

    #[command(flatten)]
    pub(crate) conditions: SpsaConditions,
}

/// SPSA supports read-only nested commands that need no executable. The live
/// run path validates the executable before resolving the shared engine args.
#[derive(Debug, Args)]
pub(crate) struct SpsaEngineArgs {
    /// Path to the UCI engine executable; omitted only for a nested read-only command.
    pub(crate) executable: Option<PathBuf>,
    #[arg(long)]
    pub(crate) label: Option<String>,
    #[arg(long = "engine-arg", allow_hyphen_values = true)]
    pub(crate) arguments: Vec<OsString>,
    #[arg(long)]
    pub(crate) cwd: Option<PathBuf>,
    #[arg(long = "env", value_name = "KEY=VALUE")]
    pub(crate) environment: Vec<String>,
    #[arg(long = "option", value_name = "NAME=VALUE")]
    pub(crate) options: Vec<String>,
    #[arg(long = "button", value_name = "NAME")]
    pub(crate) buttons: Vec<String>,
    #[arg(long, value_name = "LIST")]
    pub(crate) cores: Option<String>,
}

impl SpsaEngineArgs {
    pub(crate) fn resolve(&self) -> Result<EngineLaunchSpec, String> {
        let executable = self
            .executable
            .clone()
            .ok_or_else(|| "an engine executable is required for a live SPSA run".to_owned())?;
        EngineArgs {
            executable,
            label: self.label.clone(),
            arguments: self.arguments.clone(),
            cwd: self.cwd.clone(),
            environment: self.environment.clone(),
            options: self.options.clone(),
            buttons: self.buttons.clone(),
            cores: self.cores.clone(),
        }
        .resolve()
        .map_err(|error| error.to_string())
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum SpsaAction {
    /// Report the exact gain schedule and factual workload without launching an engine.
    Plan(SpsaPlanCommand),
    /// Read the last durable tune snapshot and report each knob's trajectory.
    Status {
        /// Self-contained SPSA run directory to inspect without mutation.
        run_directory: PathBuf,
    },
    /// Print the centre vector after every completed iteration, rebuilt from
    /// the journal without changing the run; works while the tune runs.
    History(SpsaHistoryCommand),
    /// Report the figures that say whether the tune still has gradient: each
    /// knob's z over a window, the excess, the cross-fitted gain with its
    /// sign-randomised null, and each knob's push toward its nearer bound;
    /// no verdict. Read-only, safe while the tune runs.
    Read(SpsaReadCommand),
}

#[derive(Debug, Args)]
pub(crate) struct SpsaHistoryCommand {
    /// Self-contained SPSA run directory to read without mutation.
    pub(crate) run_directory: PathBuf,
    /// Print comma-separated values: a header of knob names, then one row per
    /// iteration. Not with `--json`.
    #[arg(long)]
    pub(crate) csv: bool,
    /// Keep every Nth iteration, and always the initial centres and the
    /// latest iteration.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) every: Option<u64>,
}

#[derive(Debug, Args)]
pub(crate) struct SpsaPlanCommand {
    /// Ordered TOML parameter vector whose schedule should be planned.
    #[arg(long)]
    pub(crate) tune: PathBuf,
    /// Terminal SPSA gain ratio shared by every tuned parameter.
    #[arg(long)]
    pub(crate) r_end: f64,
    /// Number of SPSA centre updates in the primary horizon (default 5000).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) iterations: Option<u32>,
    /// The tune's budget in games; the iteration count is derived from it for
    /// the chosen games per iteration, which must divide it.
    #[arg(long, conflicts_with = "iterations", value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) total_games: Option<u64>,
    /// Complete games in each pair-atomic mini-match.
    #[arg(long, default_value_t = DEFAULT_SPSA_GAMES_PER_ITERATION, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) games_per_iteration: u32,
    /// Number of games expected to run concurrently within each iteration.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) concurrency: u32,
    /// Plan a tune run with this overlap; without it, with the one a tune
    /// of these games per iteration and this concurrency takes by default.
    /// The games it keeps in flight stand in place of the wave shape, which
    /// describes overlap 0.
    #[arg(long, value_name = "L")]
    pub(crate) overlap: Option<u32>,
    /// Compare cost and first/final gain values at another horizon; repeatable.
    #[arg(long = "compare-iterations", value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) comparison_horizons: Vec<u32>,
    /// Lower end-to-end seconds-per-game assumption for a wall-time range.
    #[arg(
        long,
        requires = "seconds_per_game_high",
        conflicts_with = "pilot_game_seconds",
        value_parser = parse_positive_seconds
    )]
    pub(crate) seconds_per_game_low: Option<f64>,
    /// Upper end-to-end seconds-per-game assumption for a wall-time range.
    #[arg(
        long,
        requires = "seconds_per_game_low",
        conflicts_with = "pilot_game_seconds",
        value_parser = parse_positive_seconds
    )]
    pub(crate) seconds_per_game_high: Option<f64>,
    /// Observed end-to-end duration of one pilot game; repeat for a sample range.
    #[arg(long, value_parser = parse_positive_seconds)]
    pub(crate) pilot_game_seconds: Vec<f64>,
}

#[derive(Debug, Args)]
pub(crate) struct SpsaConditions {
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
    /// Let both perturbation arms think on the opponent's clock. Both then
    /// search at once, so each needs its own cores.
    #[arg(long, requires = "cores_per_engine")]
    pub(crate) ponder: bool,
    /// Score a `bestmove` sent while pondering, before `ponderhit` or `stop`,
    /// as a loss by a protocol fault, also when the game ended while the engine
    /// pondered. Without this flag it is only counted.
    #[arg(long, requires = "ponder")]
    pub(crate) fault_early_bestmove: bool,

    /// Whether a slot keeps its two engine processes from game to game
    /// (`per-slot`, restarting one after a fault or an option set that
    /// changes by name) or starts fresh ones for every game (`per-game`).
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

    /// Invalidate the tune after more engine faults than this; a time loss is
    /// one. Omitted: 0.5% of the games played so far, at least 3.
    #[arg(long)]
    pub(crate) max_engine_faults: Option<u32>,
    /// Invalidate the tune after more time losses than this. Omitted: the
    /// engine-fault allowance, which already counts them.
    #[arg(long)]
    pub(crate) max_time_losses: Option<u32>,

    /// Number of games allowed to run at once.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) concurrency: u32,
    /// Internal: play every game in-process as an instant result, so a scale
    /// test can run a tune of thousands of iterations. Not a public interface.
    #[arg(long = "__synthetic-games", hide = true)]
    pub(crate) synthetic_games: bool,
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

    /// Optional EPD or PGN opening book; it is parsed once per process session.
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

    #[arg(long = "dir")]
    pub(crate) run_directory: Option<PathBuf>,
    #[arg(long, requires = "run_directory")]
    pub(crate) restart: bool,
    /// Committed iterations between progress blocks on standard error.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) progress_every: u64,
    /// Shortest time between two progress blocks. A run whose iterations
    /// finish faster than this coalesces them instead of flooding the console.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) progress_min_secs: u64,
}
