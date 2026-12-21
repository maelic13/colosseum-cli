//! The conditions every game-playing command resolves alike: the book and the
//! flags that need it, the master seed, adjudication, CPU placement with the
//! execution plan, and the openings. Each command keeps its own arguments —
//! their help texts differ — and lends these resolvers a view of the flags
//! they share, under the same names.

use crate::composition::shared::{
    BookOrderArg, MatchConditions, TimeControlFlags, configure_ponder, read_stored_seed,
    resolve_master_seed, resolve_placement, resolve_slot_allocation, resolve_time_control,
    validate_ponder,
};
use crate::{EngineArgs, match_runner};
use std::path::{Path, PathBuf};

use colosseum_application::EngineLaunchSpec;
use colosseum_core::{
    AdjudicationConfig, DrawAdjudication, OpeningBook, OpeningOrder, ResignAdjudication,
};

/// The flags `match`, `sprt`, `calibrate`, `spsa` and `tournament run` share.
pub(crate) struct SharedFlags<'a> {
    pub(crate) book: Option<&'a Path>,
    pub(crate) book_order: BookOrderArg,
    pub(crate) book_start: usize,
    pub(crate) book_wrap: bool,
    pub(crate) book_plies: Option<u32>,
    pub(crate) seed: Option<u64>,
    pub(crate) run_directory: Option<&'a Path>,
    pub(crate) restart: bool,
    pub(crate) max_moves: Option<u32>,
    pub(crate) draw_adjudication: bool,
    pub(crate) draw_move: u32,
    pub(crate) draw_moves: u32,
    pub(crate) draw_score_cp: i32,
    pub(crate) resign_adjudication: bool,
    pub(crate) one_sided_resign_adjudication: bool,
    pub(crate) resign_moves: u32,
    pub(crate) resign_score_cp: i32,
    pub(crate) concurrency: u32,
    pub(crate) cores_per_game: Option<u32>,
    pub(crate) cores_per_engine: Option<u32>,
    pub(crate) placement: &'a str,
    pub(crate) headroom_cores: usize,
    pub(crate) memory_budget_mb: Option<u64>,
}

/// The [`SharedFlags`] view of a command's arguments, which name them alike.
macro_rules! shared_flags {
    ($flags:expr) => {
        $crate::composition::conditions::SharedFlags {
            book: $flags.book.as_deref(),
            book_order: $flags.book_order,
            book_start: $flags.book_start,
            book_wrap: $flags.book_wrap,
            book_plies: $flags.book_plies,
            seed: $flags.seed,
            run_directory: $flags.run_directory.as_deref(),
            restart: $flags.restart,
            max_moves: $flags.max_moves,
            draw_adjudication: $flags.draw_adjudication,
            draw_move: $flags.draw_move,
            draw_moves: $flags.draw_moves,
            draw_score_cp: $flags.draw_score_cp,
            resign_adjudication: $flags.resign_adjudication,
            one_sided_resign_adjudication: $flags.one_sided_resign_adjudication,
            resign_moves: $flags.resign_moves,
            resign_score_cp: $flags.resign_score_cp,
            concurrency: $flags.concurrency,
            cores_per_game: $flags.cores_per_game,
            cores_per_engine: $flags.cores_per_engine,
            placement: &$flags.placement,
            headroom_cores: $flags.headroom_cores,
            memory_budget_mb: $flags.memory_budget_mb,
        }
    };
}
pub(crate) use shared_flags;

impl SharedFlags<'_> {
    /// Book order, start and plies mean nothing without a book.
    pub(crate) fn require_book_for_book_flags(&self) -> Result<(), String> {
        if self.book.is_none()
            && (self.book_start != 0
                || self.book_plies.is_some()
                || self.book_order != BookOrderArg::Sequential)
        {
            return Err("book order/start/plies require --book".into());
        }
        Ok(())
    }

    /// The master seed and whether it was generated: the stored one when an
    /// existing run directory resumes and no seed is given, else the given
    /// one, else a fresh one.
    pub(crate) fn master_seed(&self) -> Result<(u64, bool), String> {
        let resumed = self
            .run_directory
            .filter(|path| path.exists() && !self.restart)
            .and_then(read_stored_seed);
        match resumed {
            Some(seed) if self.seed.is_none() => Ok(seed),
            _ => resolve_master_seed(self.seed),
        }
    }

    pub(crate) fn adjudication(&self) -> AdjudicationConfig {
        AdjudicationConfig {
            max_moves: self.max_moves,
            draw: self.draw_adjudication.then_some(DrawAdjudication {
                min_ply: self.draw_move.saturating_mul(2),
                move_count: self.draw_moves,
                score_cp: self.draw_score_cp,
            }),
            resign: self.resign_adjudication.then_some(ResignAdjudication {
                move_count: self.resign_moves,
                score_cp: self.resign_score_cp,
                two_sided: !self.one_sided_resign_adjudication,
            }),
        }
    }

    /// The placement policy, then the execution plan for engines planned as
    /// `a` and `b`.
    pub(crate) fn execution(
        &self,
        a: &EngineLaunchSpec,
        b: &EngineLaunchSpec,
    ) -> Result<match_runner::MatchExecutionPlan, String> {
        self.execution_hosting(a, b, &[a, b])
    }

    /// The same, for slots that host every engine in `hosted` in turn, as a
    /// tournament's do: the placement policy follows any of them that runs
    /// more than one thread, and each is checked against its slot's CPUs.
    pub(crate) fn execution_hosting(
        &self,
        a: &EngineLaunchSpec,
        b: &EngineLaunchSpec,
        hosted: &[&EngineLaunchSpec],
    ) -> Result<match_runner::MatchExecutionPlan, String> {
        let placement = match_runner::placement_for_engines(
            resolve_placement(self.placement, self.headroom_cores)?,
            hosted.iter().copied(),
        );
        match_runner::plan_execution(
            a,
            b,
            self.concurrency as usize,
            resolve_slot_allocation(self.cores_per_game, self.cores_per_engine),
            placement,
            self.memory_budget_mb,
        )
        .map(|plan| plan.hosting(hosted))
        .map_err(|error| error.to_string())
    }

    /// The openings for `required` book entries: startpos without a book.
    pub(crate) fn openings(
        &self,
        required: u32,
        master_seed: u64,
    ) -> Result<match_runner::MatchOpenings, String> {
        let book = self.book.map(|path| {
            let mut book = OpeningBook::new(path.to_path_buf());
            book.order = match self.book_order {
                BookOrderArg::Sequential => OpeningOrder::Sequential,
                BookOrderArg::Random => OpeningOrder::Random,
            };
            book.plies = self.book_plies.unwrap_or(8);
            book
        });
        match_runner::resolve_openings(book, self.book_start, required, self.book_wrap, master_seed)
            .map_err(|error| error.to_string())
    }
}

impl MatchConditions {
    pub(crate) fn shared(&self) -> SharedFlags<'_> {
        shared_flags!(self)
    }

    /// Engine A's and engine B's controls, A's checked first, and pondering
    /// checked against both.
    pub(crate) fn time_controls(
        &self,
    ) -> Result<
        (
            match_runner::ConfiguredTimeControl,
            match_runner::ConfiguredTimeControl,
        ),
        String,
    > {
        let a = resolve_time_control(
            "engine A",
            TimeControlFlags {
                movetime_ms: self.a_movetime_ms,
                base_ms: self.a_base_ms,
                increment_ms: self.a_increment_ms,
                moves_per_period: self.a_moves_per_period,
                nodes: self.a_nodes,
                depth: self.a_depth,
                margin_ms: self.a_margin_ms,
            },
        )?;
        let b = resolve_time_control(
            "engine B",
            TimeControlFlags {
                movetime_ms: self.b_movetime_ms,
                base_ms: self.b_base_ms,
                increment_ms: self.b_increment_ms,
                moves_per_period: self.b_moves_per_period,
                nodes: self.b_nodes,
                depth: self.b_depth,
                margin_ms: self.b_margin_ms,
            },
        )?;
        validate_ponder(self.ponder, &[a, b])?;
        Ok((a, b))
    }

    /// One side's engine from its executable and that side's flags.
    pub(crate) fn engine(
        &self,
        side: match_runner::MatchSide,
        executable: PathBuf,
    ) -> Result<EngineLaunchSpec, String> {
        let arguments = match side {
            match_runner::MatchSide::A => EngineArgs {
                executable,
                label: self.a_label.clone(),
                arguments: self.a_arguments.clone(),
                cwd: self.a_cwd.clone(),
                environment: self.a_environment.clone(),
                options: self.a_options.clone(),
                buttons: self.a_buttons.clone(),
                cores: self.a_cores.clone(),
            },
            match_runner::MatchSide::B => EngineArgs {
                executable,
                label: self.b_label.clone(),
                arguments: self.b_arguments.clone(),
                cwd: self.b_cwd.clone(),
                environment: self.b_environment.clone(),
                options: self.b_options.clone(),
                buttons: self.b_buttons.clone(),
                cores: self.b_cores.clone(),
            },
        };
        arguments.resolve().map_err(|error| error.to_string())
    }

    /// Both engines, A's first, each resolved before either is configured to
    /// ponder.
    pub(crate) fn engines(
        &self,
        a: PathBuf,
        b: PathBuf,
    ) -> Result<(EngineLaunchSpec, EngineLaunchSpec), String> {
        let mut a = self.engine(match_runner::MatchSide::A, a)?;
        let mut b = self.engine(match_runner::MatchSide::B, b)?;
        self.configure_ponder(&mut a, &mut b)?;
        Ok((a, b))
    }

    /// `--ponder` on both engines, A's first.
    pub(crate) fn configure_ponder(
        &self,
        a: &mut EngineLaunchSpec,
        b: &mut EngineLaunchSpec,
    ) -> Result<(), String> {
        configure_ponder(a, self.ponder)?;
        configure_ponder(b, self.ponder)
    }
}

/// The directory relative paths in a configuration resolve against.
pub(crate) fn current_directory() -> Result<PathBuf, String> {
    std::env::current_dir().map_err(|error| error.to_string())
}

/// The paths a two-engine configuration resolves: both executables, and the
/// book when there is one.
pub(crate) fn paired_path_pointers(book: bool) -> Vec<String> {
    let mut pointers = vec!["/engine_a/executable".into(), "/engine_b/executable".into()];
    if book {
        pointers.push("/openings/path".into());
    }
    pointers
}
