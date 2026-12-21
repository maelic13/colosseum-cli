//! The game runner: plays one complete game between two UCI engines. `shakmaty`
//! checks legality and natural endings, and scores are turned to White's point
//! of view for [`adjudicate`]. Dropping the game's future kills its engines.

use std::collections::HashMap;
use std::time::Duration;

use colosseum_application::CpuAllocation;
use colosseum_core::{
    AdjudicationConfig, EngineId, GameId, GameResult, GameStats, Termination, TimeControl,
    adjudicate,
};
use colosseum_uci::{EngineProcess, GoLimits, SpawnOptions, UciError, UciPosition};
use serde::{Deserialize, Serialize};
use shakmaty::san::SanPlus;
use shakmaty::uci::UciMove;
use shakmaty::zobrist::Zobrist64;
use shakmaty::{CastlingMode, Chess, Color, EnPassantMode, Position};

use crate::host_load::{EngineRegistry, RegisteredProcess};
use crate::live::{EvalPoint, LiveGameHandle, SEARCH_LOG_CAP, SearchLine, to_white_pov};
use crate::pgn::{
    AnnotationScore, GamePairIdentity, MoveAnnotation, PgnTags, SearchAnnotation, build_pgn,
};
use crate::round_trip::{FORENSIC_LEGEND, RoundTripMaxima, RoundTripRecorder};

/// Centipawns that stand for a mate score in adjudication.
const ADJ_MATE_CP: i32 = 100_000;
/// Safety cap; the natural draw rules end games far sooner.
const MAX_PLIES: usize = 6000;
/// Deadline of a node- or depth-limited search, which has no clock. A search
/// that passes it is taken for hung and forfeits.
const FIXED_SEARCH_DEADLINE: Duration = Duration::from_secs(600);
/// How long an engine has to answer `stop` to a ponder search.
const PONDER_STOP_DEADLINE: Duration = Duration::from_secs(5);
/// How long to wait for the `bestmove` of a search that already forfeited, only
/// to learn when it came.
const LATE_BESTMOVE_WINDOW: Duration = Duration::from_secs(1);

/// Charged time: from the start of the `go` write to the arrival of `bestmove`
/// on the pipe, as the reader thread stamps it. A delay in the game's own task
/// is therefore not charged to the engine.
pub const CLOCK_MODEL_ID: &str = "go-write-to-bestmove-arrival";
pub const CLOCK_MODEL_VERSION: u32 = 2;

/// Halves round away from zero.
fn round_ns_to_ms(nanos: i64) -> i64 {
    let half = if nanos < 0 { -500_000 } else { 500_000 };
    nanos.saturating_add(half) / 1_000_000
}

fn color_idx(color: Color) -> usize {
    if color == Color::White { 0 } else { 1 }
}

/// Writes one side's `info` lines to the live state. An engine can send
/// hundreds a second, so only a new depth is always written, and the rest at
/// most ten times a second. `begin` times log lines that report no `time`.
fn live_info_sink<'a>(
    live: &'a LiveGameHandle,
    is_white: bool,
    begin: std::time::Instant,
) -> impl FnMut(&colosseum_uci::InfoLine) + 'a {
    let mut last_publish: Option<std::time::Instant> = None;
    // A `ponderhit` continues the ponder's log, so its new sink must not log
    // the last depth again.
    let mut last_log_depth: u32 = live.lock().map_or(0, |lg| {
        let log = if is_white {
            &lg.white_log
        } else {
            &lg.black_log
        };
        log.last().map_or(0, |l| l.depth)
    });
    move |info| {
        let now = std::time::Instant::now();
        let new_depth_line = !info.pv.is_empty() && info.depth.is_some_and(|d| d > last_log_depth);
        let throttled =
            last_publish.is_some_and(|t| now.duration_since(t) < Duration::from_millis(100));
        if throttled && !new_depth_line {
            return;
        }
        last_publish = Some(now);
        let Ok(mut lg) = live.lock() else { return };
        // Reborrow, so that two fields can be borrowed at once.
        let lg = &mut *lg;
        let white_pov_score = info.score.map(|s| to_white_pov(s, is_white));
        let (side, log) = if is_white {
            (&mut lg.white_search, &mut lg.white_log)
        } else {
            (&mut lg.black_search, &mut lg.black_log)
        };
        if white_pov_score.is_some() {
            side.score = white_pov_score;
        }
        if info.depth.is_some() {
            side.depth = info.depth;
        }
        if info.seldepth.is_some() {
            side.seldepth = info.seldepth;
        }
        if info.nodes.is_some() {
            side.nodes = info.nodes;
        }
        if let Some(n) = info.nps
            && n > 0
        {
            side.nps = Some(n);
        }
        if !info.pv.is_empty() {
            side.pv = info.pv.clone();
        }
        if new_depth_line {
            last_log_depth = info.depth.unwrap_or(0);
            log.push(SearchLine {
                score: white_pov_score.or(side.score),
                depth: last_log_depth,
                seldepth: info.seldepth,
                nodes: info.nodes,
                elapsed_ms: info
                    .time_ms
                    .unwrap_or_else(|| begin.elapsed().as_millis() as u64),
                pv: info.pv.iter().take(16).cloned().collect(),
            });
            if log.len() > SEARCH_LOG_CAP {
                let overflow = log.len() - SEARCH_LOG_CAP;
                log.drain(0..overflow);
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct EngineGameSpec {
    pub id: EngineId,
    pub name: String,
    pub spawn: SpawnOptions,
    /// `setoption` commands; the value is `None` for a button.
    pub options: Vec<(String, Option<String>)>,
    pub allocated_cpus: CpuAllocation,
}

#[derive(Debug, Clone)]
pub struct GameSpec {
    pub game_id: GameId,
    pub event: String,
    pub site: String,
    pub date: String,
    pub round: u32,
    pub white: EngineGameSpec,
    pub black: EngineGameSpec,
    /// `None` is the standard start position.
    pub start_fen: Option<String>,
    /// UCI moves played from `start_fen` before the engines take over.
    pub opening_moves: Vec<String>,
    pub white_time_control: TimeControl,
    pub black_time_control: TimeControl,
    /// Both controls, as an incident report names them.
    pub time_control_label: String,
    pub adjudication: AdjudicationConfig,
    /// Engines think on the opponent's time (`go ponder`, `ponderhit`, `stop`).
    pub ponder: bool,
    /// A `bestmove` sent while pondering, before `ponderhit` or `stop`, loses
    /// the game as a protocol fault. Otherwise it is only counted.
    pub fault_early_bestmove: bool,
    pub white_time_margin: Duration,
    pub black_time_margin: Duration,
    pub handshake_timeout: Duration,
    /// The game's place in its schedule, for the PGN; `None` when games are not
    /// paired.
    pub identity: Option<GamePairIdentity>,
    /// The CPU slot the game holds, from zero; `None` without slots.
    pub slot: Option<usize>,
    /// Where spawned engines are registered for the host-load sampler; `None`
    /// when nothing samples.
    pub host_load: Option<EngineRegistry>,
}

#[derive(Debug, Clone)]
pub struct GameReport {
    pub game_id: GameId,
    pub white: EngineId,
    pub black: EngineId,
    pub result: GameResult,
    pub scorable: bool,
    pub termination: Termination,
    pub stats: GameStats,
    pub san_moves: Vec<String>,
    pub uci_moves: Vec<String>,
    pub pgn: String,
    pub clock_accounting: ClockAccountingReport,
    pub fault: Option<GameFault>,
    /// Set when an engine or the harness failed.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GameSide {
    White,
    Black,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EngineFaultKind {
    Timeout,
    Crash,
    Disconnect,
    Protocol,
    IllegalMove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cause", rename_all = "kebab-case")]
pub enum GameFault {
    Engine {
        side: GameSide,
        kind: EngineFaultKind,
        message: String,
    },
    Infrastructure {
        operation: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargedElapsedSummary {
    pub samples: u32,
    pub min_ns: u64,
    pub median_ns: u64,
    pub max_ns: u64,
}

/// One side's pondering over a game.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PonderReport {
    /// Ponder searches that sent `bestmove` before the command that ends one:
    /// `ponderhit`, `stop`, or `quit` after the game.
    #[serde(default)]
    pub early_bestmoves: u32,
    /// For each `ponderhit` in the order sent, the time from the write of its
    /// `go ponder` to its own. One for each ponder search that was hit and had
    /// not answered early.
    #[serde(default)]
    pub ponderhit_gaps_ns: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockAccountingReport {
    pub model: String,
    pub version: u32,
    pub white_margin_ms: u64,
    pub black_margin_ms: u64,
    pub monotonic_resolution_ns: u64,
    pub white_charged_elapsed: Option<ChargedElapsedSummary>,
    pub black_charged_elapsed: Option<ChargedElapsedSummary>,
    /// The largest value each phase of White's searches reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub white_round_trip: Option<RoundTripMaxima>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub black_round_trip: Option<RoundTripMaxima>,
    /// `None` in a game played without pondering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub white_ponder: Option<PonderReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub black_ponder: Option<PonderReport>,
    /// Wall time by phase; `None` when the game never reached its first search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phases: Option<GamePhases>,
}

/// A game's wall time by phase: start-up until the first search, play until the
/// last one ends, teardown until both engines have exited. Play is the charged
/// time plus the uncharged, which includes the runner's work between searches,
/// writing `position`, and handing over each `bestmove` that arrived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamePhases {
    pub startup_ns: u64,
    pub play_ns: u64,
    pub charged_ns: u64,
    pub uncharged_play_ns: u64,
    pub between_searches_ns: u64,
    pub position_write_ns: u64,
    pub after_bestmove_ns: u64,
    pub teardown_ns: u64,
}

#[derive(Debug, Default)]
struct PhaseClock {
    first_search: Option<std::time::Instant>,
    last_return: Option<std::time::Instant>,
    charged: std::time::Duration,
    between_searches: std::time::Duration,
    position_write: std::time::Duration,
    after_bestmove: std::time::Duration,
}

impl PhaseClock {
    fn search_begins(&mut self, begin: std::time::Instant) {
        self.first_search.get_or_insert(begin);
        if let Some(returned) = self.last_return {
            self.between_searches += begin.saturating_duration_since(returned);
        }
    }

    fn search_returned(
        &mut self,
        begin: std::time::Instant,
        returned: std::time::Instant,
        timing: Option<&colosseum_uci::SearchTiming>,
    ) {
        self.last_return = Some(returned);
        let Some(timing) = timing else {
            return;
        };
        self.position_write += timing.go_stamped.saturating_duration_since(begin);
        if let Some(arrived) = timing.bestmove_arrived {
            self.charged += arrived.saturating_duration_since(timing.go_stamped);
            self.after_bestmove += returned.saturating_duration_since(arrived);
        }
    }

    fn phases(
        &self,
        game_start: std::time::Instant,
        play_end: std::time::Instant,
        exited: std::time::Instant,
    ) -> Option<GamePhases> {
        let first = self.first_search?;
        let ns =
            |duration: std::time::Duration| u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        let play = play_end.saturating_duration_since(first);
        Some(GamePhases {
            startup_ns: ns(first.saturating_duration_since(game_start)),
            play_ns: ns(play),
            charged_ns: ns(self.charged),
            uncharged_play_ns: ns(play.saturating_sub(self.charged)),
            between_searches_ns: ns(self.between_searches),
            position_write_ns: ns(self.position_write),
            after_bestmove_ns: ns(self.after_bestmove),
            teardown_ns: ns(exited.saturating_duration_since(play_end)),
        })
    }
}

#[derive(Default)]
struct NpsAccumulator {
    total: u128,
    samples: u64,
}

impl NpsAccumulator {
    fn add(&mut self, nps: Option<u64>) {
        if let Some(nps) = nps {
            self.total += u128::from(nps);
            self.samples += 1;
        }
    }

    fn average(&self) -> Option<u64> {
        if self.samples == 0 {
            None
        } else {
            Some((self.total / u128::from(self.samples)) as u64)
        }
    }
}

#[derive(Default)]
struct DepthAccumulator {
    total: u64,
    samples: u64,
}

impl DepthAccumulator {
    fn add(&mut self, depth: Option<u32>) {
        if let Some(depth) = depth {
            self.total += u64::from(depth);
            self.samples += 1;
        }
    }

    fn average(&self) -> Option<f64> {
        if self.samples == 0 {
            None
        } else {
            Some(self.total as f64 / self.samples as f64)
        }
    }
}

/// Charged time per move, for the average and the run record's summary.
#[derive(Default)]
struct MoveTimeAccumulator {
    total_ms: u128,
    samples: u64,
    elapsed_ns: Vec<u64>,
}

impl MoveTimeAccumulator {
    fn add(&mut self, elapsed: std::time::Duration) {
        self.total_ms += elapsed.as_millis();
        self.samples += 1;
        self.elapsed_ns
            .push(elapsed.as_nanos().min(u128::from(u64::MAX)) as u64);
    }

    fn average_ms(&self) -> Option<f64> {
        if self.samples == 0 {
            None
        } else {
            Some(self.total_ms as f64 / self.samples as f64)
        }
    }

    fn summary(&self) -> Option<ChargedElapsedSummary> {
        let mut values = self.elapsed_ns.clone();
        if values.is_empty() {
            return None;
        }
        values.sort_unstable();
        let middle = values.len() / 2;
        let median_ns = if values.len().is_multiple_of(2) {
            ((u128::from(values[middle - 1]) + u128::from(values[middle])) / 2) as u64
        } else {
            values[middle]
        };
        Some(ChargedElapsedSummary {
            samples: values.len().min(u32::MAX as usize) as u32,
            min_ns: values[0],
            median_ns,
            max_ns: *values.last().expect("nonempty elapsed sample"),
        })
    }
}

fn monotonic_resolution_ns() -> u64 {
    let mut previous = std::time::Instant::now();
    let mut minimum = u64::MAX;
    for _ in 0..1_024 {
        let now = std::time::Instant::now();
        let elapsed = now.saturating_duration_since(previous).as_nanos();
        if elapsed > 0 {
            minimum = minimum.min(elapsed.min(u128::from(u64::MAX)) as u64);
        }
        previous = now;
    }
    if minimum == u64::MAX { 1 } else { minimum }
}

fn clock_accounting_report(
    spec: &GameSpec,
    monotonic_resolution_ns: u64,
    white: Option<&MoveTimeAccumulator>,
    black: Option<&MoveTimeAccumulator>,
    round_trips: Option<&[RoundTripRecorder; 2]>,
    pondering: Option<[PonderReport; 2]>,
    phases: Option<GamePhases>,
) -> ClockAccountingReport {
    let [white_ponder, black_ponder] = pondering.map_or([None, None], |sides| sides.map(Some));
    ClockAccountingReport {
        model: CLOCK_MODEL_ID.to_owned(),
        version: CLOCK_MODEL_VERSION,
        white_margin_ms: spec.white_time_margin.as_millis().min(u128::from(u64::MAX)) as u64,
        black_margin_ms: spec.black_time_margin.as_millis().min(u128::from(u64::MAX)) as u64,
        monotonic_resolution_ns,
        white_charged_elapsed: white.and_then(MoveTimeAccumulator::summary),
        black_charged_elapsed: black.and_then(MoveTimeAccumulator::summary),
        white_round_trip: round_trips.and_then(|sides| sides[0].maxima()),
        black_round_trip: round_trips.and_then(|sides| sides[1].maxima()),
        white_ponder,
        black_ponder,
        phases,
    }
}

/// An engine prepared for a game, or why not. It is matched at once, so the
/// size of `Ready` does not matter.
#[allow(clippy::large_enum_variant)]
enum Prepared {
    Ready(EngineProcess),
    /// Setup failed after the process started; it is kept for its transcript
    /// and stderr.
    Failed(UciError, Box<EngineProcess>),
    /// The process never started, so there is only the error.
    NoSpawn(UciError),
    /// The process started, but its CPU affinity could not be applied or
    /// verified. That is the harness's fault, so it is not a forfeit.
    Infrastructure(String, Box<EngineProcess>),
}

async fn init_engine(
    engine: &mut EngineProcess,
    spec: &EngineGameSpec,
    handshake_timeout: Duration,
) -> Result<(), UciError> {
    engine.handshake(handshake_timeout).await?;
    for (name, value) in &spec.options {
        engine.set_option(name, value.as_deref()).await?;
    }
    engine.is_ready(handshake_timeout).await?;
    engine.new_game().await?;
    engine.is_ready(handshake_timeout).await?;
    Ok(())
}

/// Registers `engine` for the host-load sampler, right after its spawn so that
/// all its time counts as the run's.
fn register_engine(registry: &EngineRegistry, engine: &EngineProcess, cpus: &CpuAllocation) {
    let Some(pid) = engine.id() else {
        return;
    };
    if let Some(process) = RegisteredProcess::open(
        pid,
        cpus,
        #[cfg(windows)]
        Some(engine.job()),
    ) {
        registry.register(process);
    }
}

/// A process that fails its setup is kept for the incident report.
async fn prepare(
    spec: &EngineGameSpec,
    handshake_timeout: Duration,
    host_load: Option<&EngineRegistry>,
) -> Prepared {
    let mut engine = match EngineProcess::spawn(spec.spawn.clone()).await {
        Ok(engine) => engine,
        Err(err) => return Prepared::NoSpawn(err),
    };
    if let Some(registry) = host_load {
        register_engine(registry, &engine, &spec.allocated_cpus);
    }
    if !matches!(spec.allocated_cpus, CpuAllocation::Unrestricted) {
        let Some(process_id) = engine.id() else {
            return Prepared::Infrastructure(
                "spawned engine has no process identifier".into(),
                Box::new(engine),
            );
        };
        if let Err(error) =
            crate::affinity::apply_process_affinity(process_id, &spec.allocated_cpus)
        {
            return Prepared::Infrastructure(error.to_string(), Box::new(engine));
        }
    }
    match init_engine(&mut engine, spec, handshake_timeout).await {
        Ok(()) => Prepared::Ready(engine),
        Err(err) => Prepared::Failed(err, Box::new(engine)),
    }
}

/// How long an engine has to answer `isready` after a game in order to be kept.
const KEEP_READY_DEADLINE: Duration = Duration::from_secs(2);

/// An engine process kept for the slot's next game. Process start-up and
/// one-time work, such as tables built on first use, are then paid once per run
/// and not inside a game's search. Only an engine that did not fault and
/// answers `isready` is kept.
pub struct KeptEngine {
    process: EngineProcess,
    spawn: SpawnOptions,
    cpus: CpuAllocation,
    options: Vec<(String, Option<String>)>,
}

impl KeptEngine {
    pub async fn quit(self) {
        let _ = self.process.quit(Duration::from_millis(500)).await;
    }

    /// Whether this process can play `spec`: its launch settings, CPUs and
    /// option names must match. Option values may differ, and the changed ones
    /// are sent.
    fn fits(&self, spec: &EngineGameSpec) -> bool {
        self.spawn == spec.spawn
            && self.cpus == spec.allocated_cpus
            && self.options.len() == spec.options.len()
            && self
                .options
                .iter()
                .zip(&spec.options)
                .all(|(kept, wanted)| kept.0 == wanted.0)
    }
}

/// Reuses the kept engine when it fits, and otherwise quits it and starts a
/// fresh process.
async fn prepare_or_reuse(
    spec: &EngineGameSpec,
    kept: Option<KeptEngine>,
    handshake_timeout: Duration,
    host_load: Option<&EngineRegistry>,
) -> Prepared {
    match kept {
        Some(kept) if kept.fits(spec) => {
            let KeptEngine {
                mut process,
                options,
                ..
            } = kept;
            match refresh_engine(&mut process, &options, spec, handshake_timeout).await {
                Ok(()) => Prepared::Ready(process),
                Err(err) => Prepared::Failed(err, Box::new(process)),
            }
        }
        Some(kept) => {
            kept.quit().await;
            prepare(spec, handshake_timeout, host_load).await
        }
        None => prepare(spec, handshake_timeout, host_load).await,
    }
}

/// Sets up a kept engine: sends the changed options, presses the buttons again
/// and starts a new game. An unchanged `Hash` is not sent, since that would
/// reallocate the table.
async fn refresh_engine(
    engine: &mut EngineProcess,
    previous: &[(String, Option<String>)],
    spec: &EngineGameSpec,
    handshake_timeout: Duration,
) -> Result<(), UciError> {
    for ((name, value), (_, before)) in spec.options.iter().zip(previous) {
        if value.is_none() || value != before {
            engine.set_option(name, value.as_deref()).await?;
        }
    }
    engine.is_ready(handshake_timeout).await?;
    engine.new_game().await?;
    engine.is_ready(handshake_timeout).await
}

/// Quits the engine, or keeps it if it can play again. A running ponder search
/// is stopped first. Also returns whether that search had already answered.
async fn finish_engine(
    mut engine: EngineProcess,
    spec: &EngineGameSpec,
    keep: bool,
    pondering: bool,
) -> (Option<KeptEngine>, bool) {
    if !keep {
        let early = pondering && engine.ponder_answered();
        let _ = engine.quit(Duration::from_millis(500)).await;
        return (None, early);
    }
    let settled = if pondering {
        engine.stop_ponder(PONDER_STOP_DEADLINE).await.is_ok()
    } else {
        true
    };
    let early = engine.take_early_bestmove();
    if settled && engine.is_ready(KEEP_READY_DEADLINE).await.is_ok() {
        let kept = KeptEngine {
            process: engine,
            spawn: spec.spawn.clone(),
            cpus: spec.allocated_cpus.clone(),
            options: spec.options.clone(),
        };
        return (Some(kept), early);
    }
    let _ = engine.quit(Duration::from_millis(500)).await;
    (None, early)
}

/// Plays one game, starting and ending its own engine processes. An engine's
/// fault is in the report.
pub async fn run_game(spec: GameSpec, live: LiveGameHandle) -> GameReport {
    play(spec, live, [None, None], false).await.0
}

/// Plays one game with the engines kept from the slot's last one, White's
/// first, and returns those fit for the next. A missing or unfitting engine is
/// started fresh.
pub async fn run_game_keeping(
    spec: GameSpec,
    live: LiveGameHandle,
    kept: [Option<KeptEngine>; 2],
) -> (GameReport, [Option<KeptEngine>; 2]) {
    play(spec, live, kept, true).await
}

async fn play(
    spec: GameSpec,
    live: LiveGameHandle,
    kept: [Option<KeptEngine>; 2],
    keep: bool,
) -> (GameReport, [Option<KeptEngine>; 2]) {
    let game_start = std::time::Instant::now();
    let monotonic_resolution_ns = monotonic_resolution_ns();

    // An invalid start position is refused before any engine starts: the
    // engines and the harness could otherwise play from different positions.
    let mut pos = match initial_position(spec.start_fen.as_deref()) {
        Ok(pos) => pos,
        Err(message) => {
            for engine in kept.into_iter().flatten() {
                engine.quit().await;
            }
            let mut report = refused_start(&spec, monotonic_resolution_ns, message);
            report.stats.duration_ms = Some(game_start.elapsed().as_millis() as u64);
            if let Ok(mut lg) = live.lock() {
                lg.finished = Some((report.result, report.termination));
            }
            return (report, [None, None]);
        }
    };

    // Both engines are set up at once, so that one's slow start does not add to
    // the other's. Each side keeps its own outcome for the incident report.
    let [kept_white, kept_black] = kept;
    let (white, black) = tokio::join!(
        prepare_or_reuse(
            &spec.white,
            kept_white,
            spec.handshake_timeout,
            spec.host_load.as_ref()
        ),
        prepare_or_reuse(
            &spec.black,
            kept_black,
            spec.handshake_timeout,
            spec.host_load.as_ref()
        )
    );

    let (mut white, mut black) = match (white, black) {
        (Prepared::Ready(w), Prepared::Ready(b)) => (w, b),
        (white, black) => {
            let mut report =
                handle_setup_failure(&spec, white, black, monotonic_resolution_ns).await;
            report.stats.duration_ms = Some(game_start.elapsed().as_millis() as u64);
            if let Ok(mut lg) = live.lock() {
                lg.finished = Some((report.result, report.termination));
            }
            return (report, [None, None]);
        }
    };

    let mut clocks = Clocks::new(&spec.white_time_control, &spec.black_time_control);

    let mut san_moves: Vec<String> = Vec::new();
    let mut uci_moves: Vec<String> = Vec::new();
    // One per half-move, parallel to `san_moves`.
    let mut annotations: Vec<MoveAnnotation> = Vec::new();
    let mut white_pov: Vec<i32> = Vec::new();
    let mut last_white_pov = 0i32;
    let mut repetitions: HashMap<Zobrist64, u8> = HashMap::new();
    let mut white_nps = NpsAccumulator::default();
    let mut black_nps = NpsAccumulator::default();
    let mut white_depth = DepthAccumulator::default();
    let mut black_depth = DepthAccumulator::default();
    let mut white_move_time = MoveTimeAccumulator::default();
    let mut black_move_time = MoveTimeAccumulator::default();
    let mut round_trips = [RoundTripRecorder::default(), RoundTripRecorder::default()];
    // The search that lost on time. It played no move, but its overhead belongs
    // in the PGN.
    let mut forfeited_search: Option<SearchAnnotation> = None;
    let mut phase_clock = PhaseClock::default();
    // Per colour, the reply (canonical UCI) an engine is pondering on and when
    // that search started. `Some` is a `go ponder` that must be resolved before
    // the engine's next search.
    let mut ponder_pred: [Option<(String, std::time::Instant)>; 2] = [None, None];
    let mut pondering = [PonderReport::default(), PonderReport::default()];

    // The start position is its own first occurrence, so its third is a
    // threefold.
    *repetitions
        .entry(pos.zobrist_hash::<Zobrist64>(EnPassantMode::Legal))
        .or_insert(0) += 1;

    // The book loader has already checked these moves; an illegal one would end
    // the opening here.
    for uci in &spec.opening_moves {
        let Some(legal) = uci
            .parse::<UciMove>()
            .ok()
            .and_then(|m| m.to_move(&pos).ok())
        else {
            break;
        };
        san_moves.push(SanPlus::from_move(pos.clone(), legal).to_string());
        uci_moves.push(uci.clone());
        annotations.push(MoveAnnotation::Book);
        white_pov.push(last_white_pov); // no engine eval for opening plies
        pos.play_unchecked(legal);
        let key = pos.zobrist_hash::<Zobrist64>(EnPassantMode::Legal);
        *repetitions.entry(key).or_insert(0) += 1;
    }

    if let Ok(mut lg) = live.lock() {
        lg.san_moves = san_moves.clone();
        lg.uci_moves = uci_moves.clone();
        lg.opening_plies = san_moves.len() as u32;
        lg.white_clock_ms = clock_ms(&spec, &clocks, Color::White);
        lg.black_clock_ms = clock_ms(&spec, &clocks, Color::Black);
        lg.white_to_move = pos.turn() == Color::White;
    }

    let outcome = loop {
        if san_moves.len() >= MAX_PLIES {
            break Outcome::natural(GameResult::Draw, Termination::MaxMoves);
        }

        let mover = pos.turn();
        let (engine, opponent) = if mover == Color::White {
            (&mut white, &mut black)
        } else {
            (&mut black, &mut white)
        };
        let position = build_uci_position(spec.start_fen.as_deref(), &uci_moves);

        let (limits, deadline) = move_limits(
            &spec.white_time_control,
            &spec.black_time_control,
            &clocks,
            mover,
            time_margin_for(&spec, mover),
        );

        // Resolve the mover's ponder search: `ponderhit` when the prediction
        // was right, else stop it.
        let predicted = ponder_pred[color_idx(mover)].take();
        let hit = predicted
            .as_ref()
            .is_some_and(|(m, _)| Some(m.as_str()) == uci_moves.last().map(String::as_str));
        if predicted.is_some()
            && !hit
            && let Err(err) = engine.stop_ponder(PONDER_STOP_DEADLINE).await
        {
            break Outcome::engine_loss(
                mover,
                Termination::EngineCrash,
                fault_kind_for_uci(&err),
                Some(format!("failed to abort ponder search: {err}")),
            );
        }
        if engine.take_early_bestmove() {
            pondering[color_idx(mover)].early_bestmoves += 1;
            if spec.fault_early_bestmove {
                break Outcome::early_bestmove(mover);
            }
        }

        if let Ok(mut lg) = live.lock() {
            lg.white_to_move = mover == Color::White;
            lg.search_started = Some(std::time::Instant::now());
            if mover == Color::White {
                lg.white_pondering = false;
            } else {
                lg.black_pondering = false;
            }
            // The log is of the current search. A `ponderhit` continues the
            // ponder search, so its log is kept.
            if !hit {
                if mover == Color::White {
                    lg.white_log.clear();
                } else {
                    lg.black_log.clear();
                }
            }
        }
        let search_begin = std::time::Instant::now();
        phase_clock.search_begins(search_begin);
        let mover_search = async {
            let sink = live_info_sink(&live, mover == Color::White, search_begin);
            if hit {
                engine.ponderhit(deadline, sink).await
            } else {
                engine.search(&position, &limits, deadline, sink).await
            }
        };
        // Drain the pondering opponent's output so that its pipe does not fill
        // up. `drain_ponder` never completes, and is safe to drop when the
        // mover's search ends. The last score is kept for the evaluation
        // history.
        let mut opp_ponder_score: Option<colosseum_uci::Score> = None;
        let opp_is_white = mover != Color::White;
        let search = match &ponder_pred[color_idx(mover.other())] {
            Some((_, ponder_begin)) => {
                let mut opp_sink = live_info_sink(&live, opp_is_white, *ponder_begin);
                tokio::select! {
                    result = mover_search => result,
                    () = opponent.drain_ponder(|info| {
                        if let Some(s) = info.score {
                            opp_ponder_score = Some(to_white_pov(s, opp_is_white));
                        }
                        opp_sink(info);
                    }) => {
                        unreachable!("drain_ponder never completes")
                    }
                }
            }
            None => mover_search.await,
        };
        let search_returned = std::time::Instant::now();

        // A search past its deadline gets a moment more, to show when its
        // answer came.
        if matches!(search, Err(UciError::MoveTimeout)) {
            engine.await_late_bestmove(LATE_BESTMOVE_WINDOW).await;
        }
        let timing = engine.take_search_timing();
        phase_clock.search_returned(search_begin, search_returned, timing.as_ref());
        // The PGN gets whole milliseconds, the journal the same value in
        // nanoseconds.
        let overhead_ms = timing
            .as_ref()
            .and_then(colosseum_uci::SearchTiming::overhead_ns)
            .map(round_ns_to_ms);
        if let Some(timing) = timing {
            let movestogo = match limits {
                GoLimits::Clock { movestogo, .. } => movestogo,
                _ => None,
            };
            round_trips[color_idx(mover)].record(san_moves.len() + 1, timing, movestogo);
            if let Some(gap) = timing.ponder_gap {
                pondering[color_idx(mover)]
                    .ponderhit_gaps_ns
                    .push(u64::try_from(gap.as_nanos()).unwrap_or(u64::MAX));
            }
        }

        if engine.take_early_bestmove() {
            pondering[color_idx(mover)].early_bestmoves += 1;
            if spec.fault_early_bestmove {
                break Outcome::early_bestmove(mover);
            }
        }

        let output = match search {
            Ok(output) => output,
            Err(UciError::MoveTimeout) => {
                forfeited_search = Some(SearchAnnotation {
                    time_ms: timing
                        .and_then(|timing| timing.charged())
                        .and_then(|charged| u64::try_from(charged.as_millis()).ok()),
                    overhead_ms,
                    ..SearchAnnotation::default()
                });
                break Outcome::engine_loss(
                    mover,
                    Termination::TimeForfeit,
                    EngineFaultKind::Timeout,
                    Some("move deadline exceeded".into()),
                );
            }
            Err(err) => {
                break Outcome::engine_loss(
                    mover,
                    Termination::EngineCrash,
                    fault_kind_for_uci(&err),
                    Some(err.to_string()),
                );
            }
        };

        if mover == Color::White {
            white_nps.add(output.nps);
            white_depth.add(output.depth);
            white_move_time.add(output.elapsed);
        } else {
            black_nps.add(output.nps);
            black_depth.add(output.depth);
            black_move_time.add(output.elapsed);
        }

        // A move is accepted within the remaining time plus the margin. The
        // margin is not part of the clock values sent to the engine.
        if !clocks.accept_and_charge(
            time_control_for(&spec, mover),
            mover,
            output.elapsed,
            time_margin_for(&spec, mover),
        ) {
            forfeited_search = Some(SearchAnnotation {
                score: output.score.map(|score| match score {
                    colosseum_uci::Score::Cp(cp) => AnnotationScore::Centipawns(cp),
                    colosseum_uci::Score::Mate(moves) => AnnotationScore::MateIn(moves),
                }),
                depth: output.depth,
                time_ms: u64::try_from(output.elapsed.as_millis()).ok(),
                overhead_ms,
                nodes: output.reported_nodes,
                clock_ms: None,
            });
            break Outcome::engine_loss(
                mover,
                Termination::TimeForfeit,
                EngineFaultKind::Timeout,
                Some("charged elapsed time exceeded remaining time plus margin".into()),
            );
        }

        let Some((legal_move, leniency)) = parse_engine_move(&output.best_move, &pos) else {
            break Outcome::engine_loss(
                mover,
                Termination::IllegalMove,
                EngineFaultKind::IllegalMove,
                Some(format!("illegal move: {}", output.best_move)),
            );
        };
        if let Some(note) = leniency {
            tracing::warn!(
                target: "runner",
                "{} sent '{}' - accepted leniently ({note})",
                if mover == Color::White { &spec.white.name } else { &spec.black.name },
                output.best_move,
            );
        }

        san_moves.push(SanPlus::from_move(pos.clone(), legal_move).to_string());
        // What the mover reported, from its own point of view, with its charged
        // time.
        annotations.push(MoveAnnotation::Search(SearchAnnotation {
            score: output.score.map(|score| match score {
                colosseum_uci::Score::Cp(cp) => AnnotationScore::Centipawns(cp),
                colosseum_uci::Score::Mate(moves) => AnnotationScore::MateIn(moves),
            }),
            depth: output.depth,
            time_ms: u64::try_from(output.elapsed.as_millis()).ok(),
            overhead_ms,
            nodes: output.reported_nodes,
            clock_ms: clock_ms(&spec, &clocks, mover),
        }));
        // Store the canonical form: this list is replayed to the opponent,
        // which may not accept a nonstandard one.
        uci_moves.push(legal_move.to_uci(CastlingMode::Standard).to_string());

        let white_pov_cp = match output.score {
            Some(score) => {
                let cp = score.to_cp(ADJ_MATE_CP);
                if mover == Color::White { cp } else { -cp }
            }
            None => last_white_pov,
        };
        last_white_pov = white_pov_cp;
        white_pov.push(white_pov_cp);

        pos.play_unchecked(legal_move);

        if let Ok(mut lg) = live.lock() {
            lg.san_moves
                .push(san_moves.last().cloned().unwrap_or_default());
            lg.uci_moves
                .push(uci_moves.last().cloned().unwrap_or_default());
            lg.white_clock_ms = clock_ms(&spec, &clocks, Color::White);
            lg.black_clock_ms = clock_ms(&spec, &clocks, Color::Black);
            lg.white_to_move = pos.turn() == Color::White;
            lg.search_started = None;
            if let Some(score) = output.score {
                lg.evals.push(EvalPoint {
                    ply: san_moves.len() as u32,
                    by_white: mover == Color::White,
                    score: to_white_pov(score, mover == Color::White),
                });
            }
            // The opponent pondered meanwhile: record its latest score at the
            // same ply.
            if let Some(score) = opp_ponder_score {
                lg.evals.push(EvalPoint {
                    ply: san_moves.len() as u32,
                    by_white: opp_is_white,
                    score,
                });
            }
        }

        // Natural endings take precedence over adjudication.
        if pos.is_checkmate() {
            break Outcome::win(mover, Termination::Checkmate);
        }
        if pos.is_stalemate() {
            break Outcome::natural(GameResult::Draw, Termination::Stalemate);
        }
        if pos.is_insufficient_material() {
            break Outcome::natural(GameResult::Draw, Termination::InsufficientMaterial);
        }
        if pos.halfmoves() >= 100 {
            break Outcome::natural(GameResult::Draw, Termination::FiftyMove);
        }
        let key = pos.zobrist_hash::<Zobrist64>(EnPassantMode::Legal);
        let count = repetitions.entry(key).or_insert(0);
        *count += 1;
        if *count >= 3 {
            break Outcome::natural(GameResult::Draw, Termination::Threefold);
        }

        if let Some(adjudication) = adjudicate(&white_pov, &spec.adjudication) {
            break Outcome::natural(adjudication.result, adjudication.termination);
        }

        // Ponder on the reply the engine itself predicted, if it is legal here.
        // An illegal hint means no ponder search this move.
        if spec.ponder
            && let Some(hint) = output
                .ponder
                .as_deref()
                .and_then(|h| h.parse::<UciMove>().ok())
                .and_then(|m| m.to_move(&pos).ok())
        {
            let hint_uci = hint.to_uci(CastlingMode::Standard).to_string();
            let mut ponder_moves = uci_moves.clone();
            ponder_moves.push(hint_uci.clone());
            let ponder_pos = build_uci_position(spec.start_fen.as_deref(), &ponder_moves);
            let (ponder_limits, _) = move_limits(
                &spec.white_time_control,
                &spec.black_time_control,
                &clocks,
                mover,
                time_margin_for(&spec, mover),
            );
            if engine
                .start_ponder(&ponder_pos, &ponder_limits)
                .await
                .is_ok()
            {
                ponder_pred[color_idx(mover)] = Some((hint_uci, std::time::Instant::now()));
                if let Ok(mut lg) = live.lock() {
                    // A ponder is a new search, so its log starts empty.
                    if mover == Color::White {
                        lg.white_pondering = true;
                        lg.white_log.clear();
                    } else {
                        lg.black_pondering = true;
                        lg.black_log.clear();
                    }
                }
            }
        }
    };

    let play_end = std::time::Instant::now();

    let mut outcome = outcome;
    // An engine still pondering when the game ended may have answered before
    // that. The fault came first, so it replaces the result, but not another
    // fault.
    if spec.fault_early_bestmove && outcome.fault.is_none() {
        for (side, engine) in [(Color::White, &mut white), (Color::Black, &mut black)] {
            if ponder_pred[color_idx(side)].is_some() && engine.ponder_answered() {
                outcome = Outcome::early_bestmove(side);
                break;
            }
        }
    }

    // Write the incident report while the engines' transcripts are still there.
    if matches!(
        outcome.termination,
        Termination::TimeForfeit | Termination::EngineCrash | Termination::IllegalMove
    ) {
        let text = incident_report(
            &spec,
            &uci_moves,
            &clocks,
            &outcome,
            [&white, &black],
            &round_trips,
        );
        let stub = format!(
            "{:?}-{}-vs-{}-r{}",
            outcome.termination, spec.white.name, spec.black.name, spec.round
        );
        if let Some(file) = crate::incidents::write(&stub, &text) {
            let detail = outcome.error.take().unwrap_or_default();
            outcome.error = Some(if detail.is_empty() {
                format!("see logs/incidents/{file}")
            } else {
                format!("{detail} - see logs/incidents/{file}")
            });
        }
    }

    if let Ok(mut lg) = live.lock() {
        lg.finished = Some((outcome.result, outcome.termination));
        lg.search_started = None;
        lg.white_pondering = false;
        lg.black_pondering = false;
    }

    // Keep the engines that can play the slot's next game. One that faulted is
    // quit, and after an infrastructure fault both are.
    let faulted = match &outcome.fault {
        Some(GameFault::Engine { side, .. }) => Some(*side),
        Some(GameFault::Infrastructure { .. }) => None,
        None => None,
    };
    let infrastructure = matches!(outcome.fault, Some(GameFault::Infrastructure { .. }));
    let keep_side = |side: GameSide| keep && !infrastructure && faulted != Some(side);
    let ((white_kept, white_early), (black_kept, black_early)) = tokio::join!(
        finish_engine(
            white,
            &spec.white,
            keep_side(GameSide::White),
            ponder_pred[0].is_some()
        ),
        finish_engine(
            black,
            &spec.black,
            keep_side(GameSide::Black),
            ponder_pred[1].is_some()
        )
    );
    let exited = std::time::Instant::now();
    for (side, early) in pondering.iter_mut().zip([white_early, black_early]) {
        side.early_bestmoves += u32::from(early);
    }

    let stats = GameStats {
        plies: san_moves.len() as u32,
        white_nps: white_nps.average(),
        black_nps: black_nps.average(),
        white_depth: white_depth.average(),
        black_depth: black_depth.average(),
        white_move_ms: white_move_time.average_ms(),
        black_move_ms: black_move_time.average_ms(),
        duration_ms: Some(game_start.elapsed().as_millis() as u64),
    };
    let pgn = render_pgn(
        &spec,
        &san_moves,
        &annotations,
        outcome.result,
        outcome.termination,
        forfeited_search,
    );

    let report = GameReport {
        game_id: spec.game_id,
        white: spec.white.id,
        black: spec.black.id,
        result: outcome.result,
        scorable: outcome.scorable,
        termination: outcome.termination,
        stats,
        san_moves,
        uci_moves,
        pgn,
        clock_accounting: clock_accounting_report(
            &spec,
            monotonic_resolution_ns,
            Some(&white_move_time),
            Some(&black_move_time),
            Some(&round_trips),
            spec.ponder.then_some(pondering),
            phase_clock.phases(game_start, play_end, exited),
        ),
        fault: outcome.fault,
        error: outcome.error,
    };
    (report, [white_kept, black_kept])
}

/// Parses a `bestmove`, accepting two nonstandard forms when they give a legal
/// move: uppercase text, and a promotion without its piece, taken as a queen.
/// Returns a note when one was used. Castling as king takes rook (`e1h1`) also
/// parses, and the caller re-encodes it.
fn parse_engine_move(text: &str, pos: &Chess) -> Option<(shakmaty::Move, Option<&'static str>)> {
    let try_uci = |s: &str| {
        s.parse::<UciMove>()
            .ok()
            .and_then(|uci| uci.to_move(pos).ok())
    };
    let trimmed = text.trim();
    if let Some(mv) = try_uci(trimmed) {
        return Some((mv, None));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower != trimmed
        && let Some(mv) = try_uci(&lower)
    {
        return Some((mv, Some("uppercase notation")));
    }
    if lower.len() == 4
        && let Some(mv) = try_uci(&format!("{lower}q"))
    {
        return Some((mv, Some("promotion piece omitted - assumed queen")));
    }
    None
}

fn incident_report(
    spec: &GameSpec,
    uci_moves: &[String],
    clocks: &Clocks,
    outcome: &Outcome,
    [white, black]: [&EngineProcess; 2],
    round_trips: &[RoundTripRecorder; 2],
) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(8 * 1024);
    let _ = writeln!(s, "event:       {} (round {})", spec.event, spec.round);
    let _ = writeln!(
        s,
        "white:       {}  [{}]",
        spec.white.name,
        spec.white.spawn.path.display()
    );
    let _ = writeln!(
        s,
        "black:       {}  [{}]",
        spec.black.name,
        spec.black.spawn.path.display()
    );
    let _ = writeln!(s, "time control: {}", spec.time_control_label);
    if let Some(slot) = spec.slot {
        let _ = writeln!(s, "slot:        {slot}");
    }
    let _ = writeln!(s, "termination: {:?}", outcome.termination);
    let _ = writeln!(s, "result:      {}", outcome.result.pgn());
    if let Some(err) = &outcome.error {
        let _ = writeln!(s, "detail:      {err}");
    }
    let _ = writeln!(
        s,
        "clocks at end: white {:?}, black {:?}",
        clocks.remaining(Color::White),
        clocks.remaining(Color::Black)
    );
    let _ = writeln!(
        s,
        "start fen:   {}",
        spec.start_fen.as_deref().unwrap_or("startpos")
    );
    let _ = writeln!(s, "opening plies: {}", spec.opening_moves.len());
    let _ = writeln!(s, "moves ({}): {}", uci_moves.len(), uci_moves.join(" "));
    for (label, recorder) in [("white", &round_trips[0]), ("black", &round_trips[1])] {
        s.push_str(&recorder.forensic(label));
    }
    s.push_str(FORENSIC_LEGEND);
    for (label, engine) in [("white", white), ("black", black)] {
        let _ = writeln!(
            s,
            "\n-- {label} UCI transcript (last lines; > sent, < received; info collapsed) --"
        );
        for line in engine.transcript() {
            let _ = writeln!(s, "{line}");
        }
        let stderr = engine.stderr_tail();
        if !stderr.is_empty() {
            let _ = writeln!(s, "-- {label} stderr --");
            for line in stderr {
                let _ = writeln!(s, "{line}");
            }
        }
    }
    s
}

/// Each side's clock; unused when its time control has none.
struct Clocks {
    white: Duration,
    black: Duration,
    /// Moves made on the clock, White first, without book moves.
    played: [u32; 2],
}

fn time_control_for(spec: &GameSpec, side: Color) -> &TimeControl {
    match side {
        Color::White => &spec.white_time_control,
        Color::Black => &spec.black_time_control,
    }
}

fn time_margin_for(spec: &GameSpec, side: Color) -> Duration {
    match side {
        Color::White => spec.white_time_margin,
        Color::Black => spec.black_time_margin,
    }
}

/// Rounded down; `None` when the time control has no clock.
fn clock_ms(spec: &GameSpec, clocks: &Clocks, side: Color) -> Option<u64> {
    let tc = time_control_for(spec, side);
    tc.is_clock()
        .then(|| clocks.remaining(side).as_millis() as u64)
}

impl Clocks {
    fn new(white_tc: &TimeControl, black_tc: &TimeControl) -> Self {
        Self {
            white: white_tc.initial_clock().unwrap_or(Duration::ZERO),
            black: black_tc.initial_clock().unwrap_or(Duration::ZERO),
            played: [0, 0],
        }
    }

    fn remaining(&self, side: Color) -> Duration {
        match side {
            Color::White => self.white,
            Color::Black => self.black,
        }
    }

    /// Accepts up to the budget plus the margin, equality included. A clock
    /// then holds max(0, R - E) + I + P: remaining less elapsed, plus the
    /// increment and, at a period's end, the next period's time.
    fn accept_and_charge(
        &mut self,
        tc: &TimeControl,
        side: Color,
        used: Duration,
        margin: Duration,
    ) -> bool {
        let budget = match tc {
            TimeControl::PerMove { ms } => Some(Duration::from_millis(*ms)),
            TimeControl::SuddenDeath { .. }
            | TimeControl::Increment { .. }
            | TimeControl::MovesPerPeriod { .. } => Some(self.remaining(side)),
            TimeControl::Nodes { .. } | TimeControl::Depth { .. } => None,
        };
        if budget.is_some_and(|budget| used > budget.saturating_add(margin)) {
            return false;
        }
        if tc.is_clock() {
            let played = &mut self.played[color_idx(side)];
            *played += 1;
            let credit = tc.credit_after(*played);
            let clock = match side {
                Color::White => &mut self.white,
                Color::Black => &mut self.black,
            };
            *clock = clock.saturating_sub(used).saturating_add(credit);
        }
        true
    }
}

/// The `go` limits and the deadline for the side to move. Its own control gives
/// the kind of limit and the moves to go; each side's time and increment come
/// from that side's control.
fn move_limits(
    white_tc: &TimeControl,
    black_tc: &TimeControl,
    clocks: &Clocks,
    mover: Color,
    tolerance: Duration,
) -> (GoLimits, Duration) {
    let tc = match mover {
        Color::White => white_tc,
        Color::Black => black_tc,
    };
    match tc {
        TimeControl::PerMove { ms } => {
            let mt = Duration::from_millis(*ms);
            (GoLimits::MoveTime(mt), mt + tolerance)
        }
        TimeControl::SuddenDeath { .. }
        | TimeControl::Increment { .. }
        | TimeControl::MovesPerPeriod { .. } => {
            let limits = GoLimits::Clock {
                wtime: clocks.white,
                btime: clocks.black,
                winc: white_tc.increment(),
                binc: black_tc.increment(),
                movestogo: tc.moves_to_go(clocks.played[color_idx(mover)]),
            };
            (limits, clocks.remaining(mover) + tolerance)
        }
        TimeControl::Nodes { nodes } => (GoLimits::Nodes(*nodes), FIXED_SEARCH_DEADLINE),
        TimeControl::Depth { depth } => (GoLimits::Depth(*depth), FIXED_SEARCH_DEADLINE),
    }
}

struct Outcome {
    result: GameResult,
    scorable: bool,
    termination: Termination,
    error: Option<String>,
    fault: Option<GameFault>,
}

impl Outcome {
    fn natural(result: GameResult, termination: Termination) -> Self {
        Self {
            result,
            scorable: true,
            termination,
            error: None,
            fault: None,
        }
    }

    fn win(mover: Color, termination: Termination) -> Self {
        Self {
            result: if mover == Color::White {
                GameResult::WhiteWin
            } else {
                GameResult::BlackWin
            },
            scorable: true,
            termination,
            error: None,
            fault: None,
        }
    }

    fn engine_loss(
        mover: Color,
        termination: Termination,
        kind: EngineFaultKind,
        error: Option<String>,
    ) -> Self {
        let message = error.clone().unwrap_or_else(|| format!("{kind:?}"));
        Self {
            result: if mover == Color::White {
                GameResult::BlackWin
            } else {
                GameResult::WhiteWin
            },
            scorable: true,
            termination,
            error,
            fault: Some(GameFault::Engine {
                side: if mover == Color::White {
                    GameSide::White
                } else {
                    GameSide::Black
                },
                kind,
                message,
            }),
        }
    }

    /// The loss of an engine that answered a ponder search before it was told
    /// to end it.
    fn early_bestmove(side: Color) -> Self {
        Self::engine_loss(
            side,
            Termination::EngineCrash,
            EngineFaultKind::Protocol,
            Some("bestmove sent while pondering, before ponderhit or stop".into()),
        )
    }

    fn infrastructure(operation: impl Into<String>, message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            // The report and the PGN need a result; `scorable` keeps it out of
            // the statistics.
            result: GameResult::Draw,
            scorable: false,
            termination: Termination::Aborted,
            error: Some(message.clone()),
            fault: Some(GameFault::Infrastructure {
                operation: operation.into(),
                message,
            }),
        }
    }
}

fn fault_kind_for_uci(error: &UciError) -> EngineFaultKind {
    match error {
        UciError::MoveTimeout | UciError::HandshakeTimeout => EngineFaultKind::Timeout,
        UciError::Terminated | UciError::TerminatedWithStatus(_) | UciError::Io(_) => {
            EngineFaultKind::Disconnect
        }
        UciError::Protocol(_) => EngineFaultKind::Protocol,
        UciError::ShutdownTimeout => EngineFaultKind::Crash,
    }
}

fn build_uci_position(start_fen: Option<&str>, moves: &[String]) -> UciPosition {
    match start_fen {
        Some(fen) => UciPosition::Fen {
            fen: fen.to_string(),
            moves: moves.to_vec(),
        },
        None => UciPosition::StartPos {
            moves: moves.to_vec(),
        },
    }
}

fn initial_position(start_fen: Option<&str>) -> Result<Chess, String> {
    let Some(fen) = start_fen else {
        return Ok(Chess::default());
    };
    fen.parse::<shakmaty::fen::Fen>()
        .map_err(|error| error.to_string())
        .and_then(|parsed| {
            parsed
                .into_position(CastlingMode::Standard)
                .map_err(|error| error.to_string())
        })
        .map_err(|error| format!("the start position `{fen}` is not a legal position: {error}"))
}

/// The report of a game with an invalid start position: unscorable, and an
/// infrastructure fault so that the run stops.
fn refused_start(spec: &GameSpec, monotonic_resolution_ns: u64, message: String) -> GameReport {
    let message = format!("game {}: {message}", spec.round);
    let outcome = Outcome::infrastructure("start-position", message);
    GameReport {
        game_id: spec.game_id,
        white: spec.white.id,
        black: spec.black.id,
        result: outcome.result,
        scorable: outcome.scorable,
        termination: outcome.termination,
        stats: GameStats::default(),
        san_moves: Vec::new(),
        uci_moves: Vec::new(),
        pgn: render_pgn(spec, &[], &[], outcome.result, outcome.termination, None),
        clock_accounting: clock_accounting_report(
            spec,
            monotonic_resolution_ns,
            None,
            None,
            None,
            None,
            None,
        ),
        fault: outcome.fault,
        error: outcome.error,
    }
}

/// Reports a game whose engine failed to set up, with an incident report from
/// its transcript and stderr. The other engine is quit. White is named when
/// both failed.
async fn handle_setup_failure(
    spec: &GameSpec,
    white: Prepared,
    black: Prepared,
    monotonic_resolution_ns: u64,
) -> GameReport {
    // Quits a ready engine; a failed one gives its transcript and stderr.
    async fn consume(
        prepared: Prepared,
    ) -> (Option<(UciError, bool)>, Option<(Vec<String>, Vec<String>)>) {
        match prepared {
            Prepared::Ready(engine) => {
                let _ = engine.quit(Duration::from_millis(500)).await;
                (None, None)
            }
            // Killed before the game returns, so that nothing still runs on its
            // slot.
            Prepared::Failed(err, mut engine) => {
                let forensics = (engine.transcript(), engine.stderr_tail());
                let _ = engine.kill().await;
                (Some((err, false)), Some(forensics))
            }
            Prepared::NoSpawn(err) => (Some((err, true)), None),
            Prepared::Infrastructure(message, mut engine) => {
                let forensics = (engine.transcript(), engine.stderr_tail());
                let _ = engine.kill().await;
                (Some((UciError::Protocol(message), true)), Some(forensics))
            }
        }
    }

    let (white_err, white_forensics) = consume(white).await;
    let (black_err, black_forensics) = consume(black).await;

    let (failed, err, spawn_failed, forensics) = if let Some((err, spawn_failed)) = white_err {
        (Color::White, err, spawn_failed, white_forensics)
    } else {
        let (err, spawn_failed) = black_err.expect("a setup failure occurred");
        (Color::Black, err, spawn_failed, black_forensics)
    };

    let outcome = if spawn_failed {
        Outcome::infrastructure("engine-spawn", err.to_string())
    } else {
        Outcome::engine_loss(
            failed,
            Termination::EngineCrash,
            fault_kind_for_uci(&err),
            Some(err.to_string()),
        )
    };
    let mut report = GameReport {
        game_id: spec.game_id,
        white: spec.white.id,
        black: spec.black.id,
        result: outcome.result,
        scorable: outcome.scorable,
        termination: outcome.termination,
        stats: GameStats::default(),
        san_moves: Vec::new(),
        uci_moves: Vec::new(),
        pgn: render_pgn(spec, &[], &[], outcome.result, outcome.termination, None),
        clock_accounting: clock_accounting_report(
            spec,
            monotonic_resolution_ns,
            None,
            None,
            None,
            None,
            None,
        ),
        fault: outcome.fault,
        error: outcome.error,
    };

    // The report after the game loop is never reached here, so write one now.
    let side_spec = if failed == Color::White {
        &spec.white
    } else {
        &spec.black
    };
    let text = setup_incident_report(spec, failed, side_spec, &err, forensics.as_ref());
    let stub = format!("SetupCrash-{}-r{}", side_spec.name, spec.round);
    if let Some(file) = crate::incidents::write(&stub, &text) {
        let detail = report.error.take().unwrap_or_default();
        report.error = Some(format!("{detail} - see logs/incidents/{file}"));
    }
    report
}

fn setup_incident_report(
    spec: &GameSpec,
    failed: Color,
    side_spec: &EngineGameSpec,
    err: &UciError,
    forensics: Option<&(Vec<String>, Vec<String>)>,
) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(4 * 1024);
    let _ = writeln!(s, "event:       {} (round {})", spec.event, spec.round);
    let _ = writeln!(
        s,
        "failed side: {} - {}  [{}]",
        if failed == Color::White {
            "white"
        } else {
            "black"
        },
        side_spec.name,
        side_spec.spawn.path.display()
    );
    let _ = writeln!(
        s,
        "opponent:    {}",
        if failed == Color::White {
            &spec.black.name
        } else {
            &spec.white.name
        }
    );
    let _ = writeln!(s, "termination: EngineCrash (during setup)");
    let _ = writeln!(s, "detail:      {err}");
    let _ = writeln!(s, "handshake timeout: {:?}", spec.handshake_timeout);
    let _ = writeln!(
        s,
        "options sent: {}",
        side_spec
            .options
            .iter()
            .map(|(n, v)| match v {
                Some(v) => format!("{n}={v}"),
                None => n.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
    match forensics {
        Some((transcript, stderr)) => {
            let _ = writeln!(s, "\n-- UCI transcript (> sent, < received) --");
            for line in transcript {
                let _ = writeln!(s, "{line}");
            }
            if stderr.is_empty() {
                let _ = writeln!(s, "-- stderr: (none captured) --");
            } else {
                let _ = writeln!(s, "-- stderr --");
                for line in stderr {
                    let _ = writeln!(s, "{line}");
                }
            }
        }
        None => {
            let _ = writeln!(
                s,
                "\n(process never spawned - check the executable path, its DLLs, \
                 and the working directory)"
            );
        }
    }
    s
}

fn render_pgn(
    spec: &GameSpec,
    san_moves: &[String],
    annotations: &[MoveAnnotation],
    result: GameResult,
    termination: Termination,
    forfeited_search: Option<SearchAnnotation>,
) -> String {
    let tags = PgnTags {
        event: spec.event.clone(),
        site: spec.site.clone(),
        date: spec.date.clone(),
        round: spec.round,
        white: spec.white.name.clone(),
        black: spec.black.name.clone(),
        result,
        time_controls: [&spec.white_time_control, &spec.black_time_control]
            .map(TimeControl::pgn_value),
        termination: Some(termination),
        fen: spec.start_fen.clone(),
        opening_plies: spec.opening_moves.len() as u32,
        identity: spec.identity.clone(),
        time_margins_ms: Some([
            u64::try_from(spec.white_time_margin.as_millis()).unwrap_or(u64::MAX),
            u64::try_from(spec.black_time_margin.as_millis()).unwrap_or(u64::MAX),
        ]),
        node_budgets: [&spec.white_time_control, &spec.black_time_control].map(|control| {
            match control {
                TimeControl::Nodes { nodes } => Some(*nodes),
                _ => None,
            }
        }),
        depth_limits: [&spec.white_time_control, &spec.black_time_control].map(|control| {
            match control {
                TimeControl::Depth { depth } => Some(*depth),
                _ => None,
            }
        }),
        slot: spec.slot,
        forfeited_search,
    };
    build_pgn(&tags, san_moves, annotations)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOL: Duration = Duration::from_millis(50);

    fn pos_from(fen: &str) -> Chess {
        fen.parse::<shakmaty::fen::Fen>()
            .unwrap()
            .into_position(CastlingMode::Standard)
            .unwrap()
    }

    #[test]
    fn lenient_parsing_defaults_bare_promotion_to_queen() {
        let pos = pos_from("k7/3P4/8/8/8/8/8/K7 w - - 0 1");
        let (mv, note) = parse_engine_move("d7d8", &pos).expect("accepted");
        assert!(note.is_some());
        assert_eq!(mv.to_uci(CastlingMode::Standard).to_string(), "d7d8q");
        // A complete promotion needs no leniency.
        let (mv, note) = parse_engine_move("d7d8n", &pos).expect("accepted");
        assert!(note.is_none());
        assert_eq!(mv.to_uci(CastlingMode::Standard).to_string(), "d7d8n");
    }

    #[test]
    fn king_onto_rook_castling_is_canonicalized() {
        // The parser accepts Chess960 castling notation in a standard game. The
        // move list sent to the opponent must hold the standard form.
        let pos = pos_from("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
        let (mv, _) = parse_engine_move("e1h1", &pos).expect("accepted");
        assert_eq!(mv.to_uci(CastlingMode::Standard).to_string(), "e1g1");
        let (mv, _) = parse_engine_move("e1a1", &pos).expect("accepted");
        assert_eq!(mv.to_uci(CastlingMode::Standard).to_string(), "e1c1");
    }

    #[test]
    fn lenient_parsing_accepts_uppercase() {
        let pos = Chess::default();
        let (mv, note) = parse_engine_move("E2E4", &pos).expect("accepted");
        assert!(note.is_some());
        assert_eq!(mv.to_uci(CastlingMode::Standard).to_string(), "e2e4");
    }

    #[test]
    fn lenient_parsing_still_rejects_garbage_and_illegal() {
        let pos = Chess::default();
        assert!(parse_engine_move("(none)", &pos).is_none());
        assert!(parse_engine_move("0000", &pos).is_none());
        assert!(parse_engine_move("e2e5", &pos).is_none()); // illegal push
        assert!(parse_engine_move("d3c2", &pos).is_none()); // no piece there
    }

    #[test]
    fn per_move_limits_are_constant_per_move() {
        let tc = TimeControl::PerMove { ms: 200 };
        let clocks = Clocks::new(&tc, &tc);
        let (limits, deadline) = move_limits(&tc, &tc, &clocks, Color::White, TOL);
        assert_eq!(limits, GoLimits::MoveTime(Duration::from_millis(200)));
        assert_eq!(deadline, Duration::from_millis(250));
    }

    #[test]
    fn sudden_death_clock_decrements_without_increment() {
        let tc = TimeControl::SuddenDeath { base_ms: 1000 };
        let mut clocks = Clocks::new(&tc, &tc);
        assert_eq!(clocks.white, Duration::from_millis(1000));

        let (limits, deadline) = move_limits(&tc, &tc, &clocks, Color::White, TOL);
        assert_eq!(
            limits,
            GoLimits::Clock {
                wtime: Duration::from_millis(1000),
                btime: Duration::from_millis(1000),
                winc: Duration::ZERO,
                binc: Duration::ZERO,
                movestogo: None,
            }
        );
        assert_eq!(deadline, Duration::from_millis(1050));

        assert!(clocks.accept_and_charge(&tc, Color::White, Duration::from_millis(300), TOL));
        assert_eq!(clocks.white, Duration::from_millis(700));
        assert_eq!(clocks.black, Duration::from_millis(1000));
    }

    #[test]
    fn increment_is_credited_after_each_move() {
        let tc = TimeControl::Increment {
            base_ms: 1000,
            inc_ms: 100,
        };
        let mut clocks = Clocks::new(&tc, &tc);
        assert!(clocks.accept_and_charge(&tc, Color::Black, Duration::from_millis(400), TOL));
        // 1000 - 400 + 100 = 700
        assert_eq!(clocks.black, Duration::from_millis(700));

        // An overrun past the margin forfeits before the increment is added.
        assert!(!clocks.accept_and_charge(&tc, Color::Black, Duration::from_millis(751), TOL));
        assert_eq!(clocks.black, Duration::from_millis(700));
    }

    #[test]
    fn unequal_clocks_send_each_side_its_own_increment() {
        let white = TimeControl::Increment {
            base_ms: 10_000,
            inc_ms: 100,
        };
        let black = TimeControl::Increment {
            base_ms: 11_270,
            inc_ms: 113,
        };
        let clocks = Clocks::new(&white, &black);
        let expected = GoLimits::Clock {
            wtime: Duration::from_millis(10_000),
            btime: Duration::from_millis(11_270),
            winc: Duration::from_millis(100),
            binc: Duration::from_millis(113),
            movestogo: None,
        };
        // Both sides are told both increments; the deadline is the mover's own
        // time.
        let (limits, deadline) = move_limits(&white, &black, &clocks, Color::White, TOL);
        assert_eq!(
            (limits, deadline),
            (expected, Duration::from_millis(10_050))
        );
        let (limits, deadline) = move_limits(&white, &black, &clocks, Color::Black, TOL);
        assert_eq!(
            (limits, deadline),
            (expected, Duration::from_millis(11_320))
        );

        // Colours reversed, the increments follow the controls.
        let clocks = Clocks::new(&black, &white);
        let (limits, _) = move_limits(&black, &white, &clocks, Color::White, TOL);
        assert_eq!(
            limits,
            GoLimits::Clock {
                wtime: Duration::from_millis(11_270),
                btime: Duration::from_millis(10_000),
                winc: Duration::from_millis(113),
                binc: Duration::from_millis(100),
                movestogo: None,
            }
        );
    }

    /// The count runs from ten to one, and the eleventh move has the time left
    /// over plus the next period's.
    #[test]
    fn a_period_counts_down_and_its_end_adds_the_next_periods_time() {
        let tc = TimeControl::MovesPerPeriod {
            moves: 10.try_into().unwrap(),
            period_ms: 5_000,
            inc_ms: 0,
        };
        let mut clocks = Clocks::new(&tc, &tc);
        for played in 0..10_u32 {
            for side in [Color::White, Color::Black] {
                let remaining = Duration::from_millis(5_000 - 400 * u64::from(played));
                let (limits, deadline) = move_limits(&tc, &tc, &clocks, side, TOL);
                let GoLimits::Clock { movestogo, .. } = limits else {
                    panic!("{limits:?}");
                };
                assert_eq!(movestogo, Some(10 - played));
                assert_eq!(deadline, remaining + TOL);
                assert!(clocks.accept_and_charge(&tc, side, Duration::from_millis(400), TOL));
            }
        }
        let (limits, _) = move_limits(&tc, &tc, &clocks, Color::White, TOL);
        assert_eq!(
            limits,
            GoLimits::Clock {
                wtime: Duration::from_millis(6_000),
                btime: Duration::from_millis(6_000),
                winc: Duration::ZERO,
                binc: Duration::ZERO,
                movestogo: Some(10),
            }
        );
    }

    /// A move that overruns the period forfeits, and earns no new time.
    #[test]
    fn running_out_on_the_move_that_completes_a_period_forfeits() {
        let tc = TimeControl::MovesPerPeriod {
            moves: 2.try_into().unwrap(),
            period_ms: 1_000,
            inc_ms: 100,
        };
        let mut clocks = Clocks::new(&tc, &tc);
        assert!(clocks.accept_and_charge(&tc, Color::White, Duration::from_millis(600), TOL));
        assert_eq!(clocks.white, Duration::from_millis(500));
        assert!(!clocks.accept_and_charge(&tc, Color::White, Duration::from_millis(551), TOL));
        assert_eq!(clocks.white, Duration::from_millis(500));
        // Exactly at the margin nothing is left, and the increment and the next
        // period are added.
        assert!(clocks.accept_and_charge(&tc, Color::White, Duration::from_millis(550), TOL));
        assert_eq!(clocks.white, Duration::from_millis(1_100));
        assert_eq!(clocks.black, Duration::from_millis(1_000));
    }

    /// Only a mover whose own clock has periods is told its moves to go.
    #[test]
    fn moves_to_go_is_the_movers_own() {
        let white = TimeControl::MovesPerPeriod {
            moves: 40.try_into().unwrap(),
            period_ms: 10_000,
            inc_ms: 0,
        };
        let black = TimeControl::Increment {
            base_ms: 3_000,
            inc_ms: 30,
        };
        let clocks = Clocks::new(&white, &black);
        let go = |mover| {
            move_limits(&white, &black, &clocks, mover, TOL)
                .0
                .to_command()
        };
        assert_eq!(
            go(Color::White),
            "go wtime 10000 btime 3000 winc 0 binc 30 movestogo 40"
        );
        assert_eq!(go(Color::Black), "go wtime 10000 btime 3000 winc 0 binc 30");
    }

    #[test]
    fn increment_margin_boundaries_deduct_before_credit_and_accept_equality() {
        let tc = TimeControl::Increment {
            base_ms: 1000,
            inc_ms: 100,
        };
        for (elapsed_ms, accepted) in [(1049, true), (1050, true), (1051, false)] {
            let mut clocks = Clocks::new(&tc, &tc);
            assert_eq!(
                clocks.accept_and_charge(
                    &tc,
                    Color::White,
                    Duration::from_millis(elapsed_ms),
                    Duration::from_millis(50),
                ),
                accepted
            );
            assert_eq!(
                clocks.white,
                if accepted {
                    Duration::from_millis(100)
                } else {
                    Duration::from_millis(1000)
                }
            );
        }
    }

    #[test]
    fn nodes_and_depth_use_fixed_limits_and_safety_deadline() {
        let nodes = TimeControl::Nodes { nodes: 50_000 };
        let clocks = Clocks::new(&nodes, &nodes);
        let (limits, deadline) = move_limits(&nodes, &nodes, &clocks, Color::White, TOL);
        assert_eq!(limits, GoLimits::Nodes(50_000));
        assert_eq!(deadline, FIXED_SEARCH_DEADLINE);

        let depth = TimeControl::Depth { depth: 12 };
        let (limits, deadline) = move_limits(&depth, &depth, &clocks, Color::Black, TOL);
        assert_eq!(limits, GoLimits::Depth(12));
        assert_eq!(deadline, FIXED_SEARCH_DEADLINE);
    }

    #[test]
    fn charging_is_a_noop_for_non_clock_controls() {
        let tc = TimeControl::PerMove { ms: 100 };
        let mut clocks = Clocks::new(&tc, &tc);
        assert!(clocks.accept_and_charge(
            &tc,
            Color::White,
            Duration::from_millis(50),
            Duration::ZERO
        ));
        assert_eq!(clocks.white, Duration::ZERO);
        assert_eq!(clocks.black, Duration::ZERO);
    }

    #[test]
    fn overhead_rounds_to_the_nearest_millisecond_both_ways() {
        assert_eq!(round_ns_to_ms(3_499_999), 3);
        assert_eq!(round_ns_to_ms(3_500_000), 4);
        assert_eq!(round_ns_to_ms(-1_499_999), -1);
        assert_eq!(round_ns_to_ms(-1_500_000), -2);
        assert_eq!(round_ns_to_ms(0), 0);
    }

    #[test]
    fn charged_elapsed_summary_uses_the_ordered_middle() {
        let mut samples = MoveTimeAccumulator::default();
        for ms in [9, 1, 5, 3] {
            samples.add(Duration::from_millis(ms));
        }
        let summary = samples.summary().unwrap();
        assert_eq!(summary.samples, 4);
        assert_eq!(summary.min_ns, 1_000_000);
        assert_eq!(summary.median_ns, 4_000_000);
        assert_eq!(summary.max_ns, 9_000_000);
    }

    #[test]
    fn the_phase_clock_puts_each_stretch_of_a_game_in_its_own_phase() {
        let origin = std::time::Instant::now();
        let at = |ms: u64| origin + Duration::from_millis(ms);
        let timing = |begin: u64, go: u64, arrived: Option<u64>| colosseum_uci::SearchTiming {
            go_stamped: at(go),
            write_returned: at(go),
            deadline: at(begin + 10_000),
            first_info: None,
            last_info: None,
            last_info_time_ms: None,
            engine_time_ms: None,
            bestmove_arrived: arrived.map(at),
            consumed: None,
            late: false,
            earlier_origin: false,
            ponder_gap: None,
            process_at_go: None,
            process_at_answer: None,
        };

        let mut clock = PhaseClock::default();
        // Before the first search there are no phases.
        assert_eq!(clock.phases(at(0), at(0), at(0)), None);

        // Start-up takes 150 ms. Search one: position written 150–152, charged
        // 152–172, returned at 175.
        clock.search_begins(at(150));
        clock.search_returned(at(150), at(175), Some(&timing(150, 152, Some(172))));
        // 4 ms of the runner's work, then search two: written 179–180, charged
        // 180–220, returned at 221.
        clock.search_begins(at(179));
        clock.search_returned(at(179), at(221), Some(&timing(179, 180, Some(220))));
        // 2 ms, then a search without timing: it is play, but neither charged
        // nor divided into parts.
        clock.search_begins(at(223));
        clock.search_returned(at(223), at(230), None);
        // Play ends at 230, and both engines have exited by 350.
        let phases = clock.phases(at(0), at(230), at(350)).unwrap();

        let ms = |value: u64| value * 1_000_000;
        assert_eq!(
            phases,
            GamePhases {
                startup_ns: ms(150),
                play_ns: ms(80),
                charged_ns: ms(20 + 40),
                uncharged_play_ns: ms(80 - 60),
                between_searches_ns: ms(4 + 2),
                position_write_ns: ms(2 + 1),
                after_bestmove_ns: ms(3 + 1),
                teardown_ns: ms(120),
            }
        );
        assert_eq!(phases.play_ns, phases.charged_ns + phases.uncharged_play_ns);
        assert!(
            phases.between_searches_ns + phases.position_write_ns + phases.after_bestmove_ns
                <= phases.uncharged_play_ns
        );

        // An unanswered search is not charged, and stamps out of order
        // saturate.
        let mut clock = PhaseClock::default();
        clock.search_begins(at(10));
        clock.search_returned(at(10), at(5), Some(&timing(10, 12, None)));
        let phases = clock.phases(at(20), at(8), at(8)).unwrap();
        assert_eq!(phases.startup_ns, 0);
        assert_eq!(phases.play_ns, 0);
        assert_eq!(phases.charged_ns, 0);
        assert_eq!(phases.position_write_ns, ms(2));
        assert_eq!(phases.after_bestmove_ns, 0);
    }
}
