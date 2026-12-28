//! What every durable command shares: resuming from the journal, the checkpoint
//! cadence, progress and the end-of-run results.

use std::time::Instant;

use crate::composition::shared::{PROGRESS_POLL, log_event, print_thread_warnings};
use crate::composition::stats::{RESULTS_FILE, run_results_lines};
use crate::host_load::{HostLoadArgs, HostLoadRun};
use crate::journal::{self, GameRecord, JournalAnchor, JournalResume, LoadMode, LoadedJournal};
use crate::progress::RunClock;
use crate::progress::{ProgressBlock, ProgressSchedule, ProgressUnit};
use crate::run_analysis::EnginePondering;
use crate::run_writer::{RUN_ELAPSED_FIELD, RunWriter};
use crate::stats_replay::OFFICIAL_SAMPLE;
use crate::{RunDirectory, RunRecorder, match_runner};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use colosseum_application::CompletePair;
use colosseum_engine::PonderReport;
use serde::Serialize;
use serde_json::{Value, json};

/// Most units committed between two checkpoints.
pub(crate) const CHECKPOINT_EVERY_UNITS: u64 = 50;
/// Longest time between two checkpoints while units are being committed.
pub(crate) const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(5);

/// Checkpoint cadence: due every [`CHECKPOINT_EVERY_UNITS`] units or every
/// [`CHECKPOINT_INTERVAL`], whichever comes first.
#[derive(Debug)]
pub(crate) struct CheckpointCadence {
    since: u64,
    last: Instant,
}

impl CheckpointCadence {
    pub(crate) fn new() -> Self {
        Self {
            since: 0,
            last: Instant::now(),
        }
    }

    /// Adds `units` committed; true when a checkpoint is due now.
    pub(crate) fn record(&mut self, units: u64) -> bool {
        self.since += units;
        if self.since >= CHECKPOINT_EVERY_UNITS || self.last.elapsed() >= CHECKPOINT_INTERVAL {
            self.since = 0;
            self.last = Instant::now();
            true
        } else {
            false
        }
    }
}

/// The games a run directory already holds, and where appending continues.
pub(crate) struct OpenedJournal {
    pub(crate) records: Vec<GameRecord>,
    pub(crate) resume: JournalResume,
    /// Time spent by earlier invocations of the run.
    pub(crate) prior_elapsed: Duration,
}

impl OpenedJournal {
    /// The run's clock, continued from the earlier invocations.
    pub(crate) fn clock(&self) -> RunClock {
        RunClock::resumed_after(self.prior_elapsed)
    }
}

/// Reads a resumed run's journal, verified against its checkpoint. A torn last
/// line and games whose moves never reached `games.pgn` are cut off and played
/// again; a journal that does not match its checkpoint is refused.
pub(crate) async fn open_journal(
    directory: &Arc<RunDirectory>,
    resumed: bool,
) -> Result<OpenedJournal, String> {
    if !resumed {
        return Ok(OpenedJournal {
            records: Vec::new(),
            resume: JournalResume::fresh(),
            prior_elapsed: Duration::ZERO,
        });
    }
    let root = directory.paths().root.clone();
    let loaded = tokio::task::spawn_blocking(move || -> Result<LoadedJournal, String> {
        let anchor = read_anchor(&root)?;
        journal::load_journal(&root, anchor.as_ref(), LoadMode::Repair)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())??;
    let discarded = loaded.discarded;
    if discarded.torn_bytes > 0 {
        eprintln!(
            "resume: dropped an unfinished last journal line ({} bytes); its game is played again",
            discarded.torn_bytes
        );
    }
    if discarded.games_without_moves > 0 {
        eprintln!(
            "resume: {} journalled game(s) had not reached games.pgn when the run stopped; they are played again",
            discarded.games_without_moves
        );
    }
    let prior_elapsed = run_elapsed(&directory.paths().root, &loaded.records);
    Ok(OpenedJournal {
        records: loaded.records,
        resume: loaded.resume,
        prior_elapsed,
    })
}

/// How far a resumed run had got, in its own unit: printed, logged and put in
/// the `--json` output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct ResumeFacts {
    pub(crate) unit: ProgressUnit,
    pub(crate) completed_units: u64,
    /// Set for a run with a fixed horizon or a cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) remaining_units: Option<u64>,
}

impl ResumeFacts {
    /// `None` for a fresh run.
    pub(crate) fn of(
        resumed: bool,
        unit: ProgressUnit,
        completed: u64,
        total: Option<u64>,
    ) -> Option<Self> {
        resumed.then(|| Self {
            unit,
            completed_units: completed,
            remaining_units: total.map(|total| total.saturating_sub(completed)),
        })
    }

    pub(crate) fn note(&self) -> String {
        let unit = self.unit.plural();
        match self.remaining_units {
            Some(remaining) => format!(
                "resuming: {} of {} {unit} complete, {remaining} to play",
                self.completed_units,
                self.completed_units + remaining
            ),
            None => format!("resuming: {} {unit} complete", self.completed_units),
        }
    }
}

/// Prints the resume note on standard error, in every output mode, and logs it
/// in `run.log`.
pub(crate) fn announce_resume(writer: &RunWriter, facts: Option<ResumeFacts>) {
    if let Some(facts) = facts {
        eprintln!("{}", facts.note());
        log_event(
            writer,
            &json!({
                "event": "resumed",
                "unit": facts.unit,
                "completed_units": facts.completed_units,
                "remaining_units": facts.remaining_units,
            }),
        );
    }
}

/// Logs a clean stop in `run.log`, which shows where one invocation ended and
/// the next began.
pub(crate) fn log_stop(writer: &RunWriter, unit: ProgressUnit, completed: u64, exit_code: u8) {
    log_event(
        writer,
        &json!({
            "event": "stopped",
            "unit": unit,
            "completed_units": completed,
            "exit_code": exit_code,
        }),
    );
}

/// The time earlier invocations spent. When no checkpoint recorded it, the time
/// covered by the games stands in, which leaves out the gaps between
/// invocations.
pub(crate) fn run_elapsed(root: &Path, records: &[GameRecord]) -> Duration {
    recorded_run_elapsed(root).unwrap_or_else(|| played_time(records))
}

/// The elapsed time in the newest readable checkpoint.
pub(crate) fn recorded_run_elapsed(root: &Path) -> Option<Duration> {
    RunDirectory::read_checkpoint_snapshot::<Value>(root)
        .ok()
        .and_then(|payload| payload.get(RUN_ELAPSED_FIELD)?.as_f64())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(Duration::from_secs_f64)
}

/// The union of the games' time spans: overlapping games count once.
fn played_time(records: &[GameRecord]) -> Duration {
    let mut spans = records
        .iter()
        .filter_map(|record| record.slot.as_ref())
        .map(|slot| {
            (
                slot.started_unix_us,
                slot.ended_unix_us.max(slot.started_unix_us),
            )
        })
        .collect::<Vec<_>>();
    spans.sort_unstable();
    let mut total = 0_u64;
    let mut current: Option<(u64, u64)> = None;
    for (start, end) in spans {
        current = match current {
            Some((open, close)) if start <= close => Some((open, close.max(end))),
            Some((open, close)) => {
                total += close - open;
                Some((start, end))
            }
            None => Some((start, end)),
        };
    }
    if let Some((open, close)) = current {
        total += close - open;
    }
    Duration::from_micros(total)
}

/// The journal position the newest valid checkpoint covers. `None` when a run
/// was killed before its first checkpoint; every journal line is then verified
/// on its own.
pub(crate) fn read_anchor(root: &Path) -> Result<Option<JournalAnchor>, String> {
    if !root.join("checkpoint.json").exists() && !root.join("checkpoint.previous.json").exists() {
        return Ok(None);
    }
    let payload: Value =
        RunDirectory::read_checkpoint_snapshot(root).map_err(|error| error.to_string())?;
    let anchor = payload.get("journal").cloned().ok_or(
        "the checkpoint names no journal position; this run directory was written by an earlier Colosseum version and cannot be resumed; run the same command with --restart, which archives this directory and starts afresh",
    )?;
    serde_json::from_value(anchor)
        .map(Some)
        .map_err(|error| format!("the checkpoint's journal position is unreadable: {error}"))
}

/// Logs in `run.log` which game faulted, who faulted and how. The journal holds
/// the game itself.
pub(crate) fn log_fault(writer: &RunWriter, record: &GameRecord) {
    if let Some(fault) = &record.fault {
        log_event(
            writer,
            &json!({
                "event": "fault",
                "game": record.number,
                "white": record.white,
                "black": record.black,
                "termination": record.termination,
                "fault": fault,
            }),
        );
    }
}

/// Logs in `run.log` a game in which an engine answered a ponder search before
/// `ponderhit` or `stop`, with each side's count.
pub(crate) fn log_early_bestmoves(writer: &RunWriter, record: &GameRecord) {
    let count =
        |report: &Option<PonderReport>| report.as_ref().map_or(0, |ponder| ponder.early_bestmoves);
    let white = count(&record.clock.white_ponder);
    let black = count(&record.clock.black_ponder);
    if white + black > 0 {
        log_event(
            writer,
            &json!({
                "event": "early-bestmove",
                "game": record.number,
                "white": record.white,
                "black": record.black,
                "white_early_bestmoves": white,
                "black_early_bestmoves": black,
            }),
        );
    }
}

/// Each engine's pondering, read back from the journal for `result.json`, so
/// that games of earlier invocations count. `None` without `--ponder`.
pub(crate) async fn journal_pondering(
    writer: &RunWriter,
    ponder: bool,
    names: Option<[String; 2]>,
) -> Result<Option<Vec<EnginePondering>>, String> {
    if !ponder {
        return Ok(None);
    }
    settle(writer).await?;
    let root = writer.root().to_path_buf();
    tokio::task::spawn_blocking(move || {
        let names = names
            .as_ref()
            .map(|names| [names[0].as_str(), names[1].as_str()]);
        match crate::run_analysis::analyse_directory(&root, names) {
            Some(analysis) => analysis.map(|analysis| analysis.pondering),
            None => Ok(None),
        }
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The complete colour-reversed pairs of one sample class, in pair order. A
/// kill can leave only the first game of the last pair; that half pair is
/// dropped and played again.
pub(crate) fn pairs_from_journal(
    records: &[GameRecord],
    class: &str,
) -> Vec<CompletePair<match_runner::MatchGame>> {
    let mut halves = BTreeMap::<u32, match_runner::MatchGame>::new();
    let mut pairs = Vec::new();
    for record in records.iter().filter(|record| record.sample == class) {
        let Some(game) = match_runner::MatchGame::from_journal(record) else {
            continue;
        };
        let pair_id = record.pair_number;
        match halves.remove(&pair_id) {
            Some(other) => {
                let (first, second) = if other.number < game.number {
                    (other, game)
                } else {
                    (game, other)
                };
                pairs.push(CompletePair {
                    pair_id,
                    first,
                    second,
                });
            }
            None => {
                halves.insert(pair_id, game);
            }
        }
    }
    pairs.sort_by_key(|pair| pair.pair_id);
    pairs
}

/// A tune's complete pairs, by iteration.
pub(crate) fn iterations_from_journal(
    records: &[GameRecord],
) -> BTreeMap<u32, Vec<CompletePair<match_runner::MatchGame>>> {
    let mut by_iteration = BTreeMap::<u32, Vec<GameRecord>>::new();
    for record in records
        .iter()
        .filter(|record| record.sample == OFFICIAL_SAMPLE)
    {
        if let Some(iteration) = record.iteration {
            by_iteration
                .entry(iteration)
                .or_default()
                .push(record.clone());
        }
    }
    by_iteration
        .into_iter()
        .map(|(iteration, records)| (iteration, pairs_from_journal(&records, OFFICIAL_SAMPLE)))
        .collect()
}

/// A run's running totals, as its checkpoint records them.
pub(crate) trait RunAggregate {
    /// The checkpoint payload. Its size is constant, so its cost does not grow
    /// with the run.
    fn checkpoint(&self) -> Value;
}

/// The observer behind every durable command. It writes each committed game to
/// the journal and the PGN, its fault and early bestmoves to `run.log`, and
/// a checkpoint when one is due.
pub(crate) struct DurableOutput<A> {
    pub(crate) writer: RunWriter,
    /// Names the command in the error of a poisoned lock.
    name: &'static str,
    state: Mutex<(A, CheckpointCadence)>,
}

impl<A: RunAggregate> DurableOutput<A> {
    pub(crate) fn new(writer: RunWriter, name: &'static str, aggregate: A) -> Self {
        Self {
            writer,
            name,
            state: Mutex::new((aggregate, CheckpointCadence::new())),
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, (A, CheckpointCadence)>, String> {
        self.state
            .lock()
            .map_err(|_| format!("{} state lock poisoned", self.name))
    }

    /// A figure of the aggregate, or `default` when its lock is poisoned.
    pub(crate) fn read<T>(&self, default: T, read: impl FnOnce(&A) -> T) -> T {
        self.state.lock().map_or(default, |state| read(&state.0))
    }

    /// Changes the aggregate without writing a checkpoint.
    pub(crate) fn update<T>(&self, update: impl FnOnce(&mut A) -> T) -> Result<T, String> {
        Ok(update(&mut self.lock()?.0))
    }

    pub(crate) fn append(&self, record: GameRecord, moves: String) -> Result<(), String> {
        log_fault(&self.writer, &record);
        log_early_bestmoves(&self.writer, &record);
        self.writer.game(record, moves)
    }

    /// Adds what was just committed to the aggregate and writes a checkpoint
    /// when one is due. `update` returns the units it added.
    pub(crate) fn advance<T>(&self, update: impl FnOnce(&mut A) -> (u64, T)) -> Result<T, String> {
        let mut state = self.lock()?;
        let (units, value) = update(&mut state.0);
        if state.1.record(units) {
            self.writer.checkpoint(state.0.checkpoint())?;
        }
        Ok(value)
    }

    /// Like [`Self::advance`], with a checkpoint at once.
    pub(crate) fn advance_and_checkpoint<T>(
        &self,
        update: impl FnOnce(&mut A) -> T,
    ) -> Result<T, String> {
        let mut state = self.lock()?;
        let value = update(&mut state.0);
        self.writer.checkpoint(state.0.checkpoint())?;
        Ok(value)
    }

    /// The final writes, in order: a checkpoint, the result files through
    /// `write`, then `event` in `run.log`.
    pub(crate) fn finish(
        &self,
        write: impl FnOnce(&RunWriter) -> Result<(), String>,
        event: &Value,
    ) -> Result<(), String> {
        let state = self.lock()?;
        self.writer.checkpoint(state.0.checkpoint())?;
        drop(state);
        write(&self.writer)?;
        log_event(&self.writer, event);
        Ok(())
    }
}

/// Why a durable run could not start: the line to print and the exit code.
pub(crate) struct StartFailure {
    message: String,
    code: u8,
}

impl StartFailure {
    /// A run directory that cannot hold this configuration: exit 2.
    pub(crate) fn configuration(error: impl std::fmt::Display) -> Self {
        Self {
            message: format!("configuration error: {error}"),
            code: 2,
        }
    }

    pub(crate) fn resume(error: impl std::fmt::Display, code: u8) -> Self {
        Self {
            message: format!("resume failed: {error}"),
            code,
        }
    }

    /// An engine that cannot be started or does not answer: exit 3.
    pub(crate) fn engine(error: impl std::fmt::Display) -> Self {
        Self {
            message: format!("engine check failed: {error}"),
            code: 3,
        }
    }

    pub(crate) fn record(error: impl std::fmt::Display) -> Self {
        Self {
            message: format!("run record failed: {error}"),
            code: 3,
        }
    }

    pub(crate) fn exit(self) -> ExitCode {
        eprintln!("{}", self.message);
        ExitCode::from(self.code)
    }
}

/// An opened run directory and its journal.
pub(crate) struct OpenedRun {
    pub(crate) directory: Arc<RunDirectory>,
    pub(crate) resumed: bool,
    pub(crate) journal: OpenedJournal,
}

/// A started run, ready to commit games.
pub(crate) struct DurableSession {
    pub(crate) directory: Arc<RunDirectory>,
    pub(crate) resumed: bool,
    pub(crate) clock: RunClock,
    pub(crate) writer: RunWriter,
    pub(crate) recorder: RunRecorder,
}

/// Opens `--dir`, or a fresh directory named after `command`, and reads a
/// resumed run's journal. `--restart` archives the earlier run.
pub(crate) async fn open_run(
    command: &str,
    run_directory: Option<&Path>,
    restart: bool,
    resolved: &crate::ResolvedConfig,
    current_directory: &Path,
) -> Result<OpenedRun, StartFailure> {
    let opened = match run_directory {
        Some(path) => RunDirectory::open_explicit(path, resolved, restart),
        None => RunDirectory::create_unique(current_directory, command, resolved),
    }
    .map_err(StartFailure::configuration)?;
    if let Some(archived) = &opened.archived {
        eprintln!("archived previous run at {}", archived.display());
    }
    let directory = Arc::new(opened.directory);
    let journal = open_journal(&directory, opened.resumed)
        .await
        .map_err(|error| StartFailure::resume(error, 3))?;
    Ok(OpenedRun {
        directory,
        resumed: opened.resumed,
        journal,
    })
}

impl OpenedRun {
    /// Starts the writer where the journal ends, then begins or resumes the run
    /// record through it. Failed-game incidents go into the run directory.
    pub(crate) async fn start(
        self,
        command: &str,
        output: &str,
        workflow: Value,
    ) -> Result<DurableSession, StartFailure> {
        let clock = self.journal.clock();
        let writer = RunWriter::start(Arc::clone(&self.directory), self.journal.resume)
            .await
            .map_err(|error| StartFailure {
                message: format!("{output} output failed: {error}"),
                code: 3,
            })?
            .on_clock(clock);
        colosseum_engine::incidents::set_dir(self.directory.paths().root.join("failed-games"));
        let record_failed = |error: crate::run_record::RunRecordError| StartFailure {
            message: format!("run record failed: {error}"),
            code: 3,
        };
        let mut recorder = if self.resumed {
            RunRecorder::resume(&self.directory)
        } else {
            RunRecorder::begin(&self.directory, command)
        }
        .map_err(record_failed)?;
        recorder.write_through(writer.clone());
        recorder.set_workflow(workflow).map_err(record_failed)?;
        Ok(DurableSession {
            directory: self.directory,
            resumed: self.resumed,
            clock,
            writer,
            recorder,
        })
    }
}

/// Prints which engines have more threads than their slot has logical CPUs, and
/// keeps each in the run record as an anomaly.
pub(crate) fn note_thread_warnings(
    execution: &match_runner::MatchExecutionPlan,
    recorder: &mut RunRecorder,
) -> Result<(), StartFailure> {
    print_thread_warnings(&execution.threads_over_cpus);
    for warning in &execution.threads_over_cpus {
        recorder
            .add_anomaly(
                match_runner::ThreadsOverCpus::ANOMALY_CODE,
                warning.message(),
            )
            .map_err(|error| StartFailure {
                message: format!("run record failed: {error}"),
                code: 3,
            })?;
    }
    Ok(())
}

/// Reads the game CPUs' load over the start window and starts the run's
/// host-load sampler. An unreadable host is recorded and the run goes on; only
/// a failed record write ends it.
pub(crate) async fn begin_host_load(
    args: &HostLoadArgs,
    execution: &match_runner::MatchExecutionPlan,
    recorder: &mut RunRecorder,
    machine: bool,
) -> Result<Arc<HostLoadRun>, StartFailure> {
    let run = HostLoadRun::begin(execution, args.window(), recorder.earlier_host_load()).await;
    if !machine && let Some(line) = run.start_line() {
        eprintln!("{line}");
    }
    recorder
        .attach_host_load(Arc::clone(&run))
        .map_err(|error| StartFailure {
            message: format!("run record failed: {error}"),
            code: 3,
        })?;
    Ok(run)
}

/// Drives `run` to its end, calling `publish` whenever a progress block is due.
/// The caller pins `run`, because moving such a large future in would hold it
/// on the stack twice.
pub(crate) async fn with_progress<F: std::future::Future>(
    mut run: std::pin::Pin<&mut F>,
    schedule: &mut ProgressSchedule,
    units: impl Fn() -> u64,
    mut publish: impl FnMut(&ProgressSchedule),
) -> F::Output {
    let mut poll =
        tokio::time::interval_at(tokio::time::Instant::now() + PROGRESS_POLL, PROGRESS_POLL);
    loop {
        tokio::select! {
            result = run.as_mut() => return result,
            _ = poll.tick() => {
                if schedule.due(units()) {
                    publish(schedule);
                }
            }
        }
    }
}

/// Publishes the final block unless the last one already showed that point.
pub(crate) fn publish_final(
    schedule: &mut ProgressSchedule,
    block: &ProgressBlock,
    publish: impl FnOnce(&ProgressBlock),
) {
    if schedule.needs_final(block.done) {
        schedule.mark(block.done);
        publish(block);
    }
}

/// Waits for every write the run has made and returns the error if one failed.
pub(crate) async fn settle(writer: &RunWriter) -> Result<(), String> {
    writer.barrier().await.map(|_| ())
}

/// Why a run's end-of-run results could not be kept.
pub(crate) enum ResultsFailure {
    /// A write failed, so the run's files cannot be read back.
    Output(String),
    /// The run record refused the results.
    Record(String),
}

/// Reads the results back from the run's files, as `stats` does, so both report
/// the same figures. Keeps them in the run record, which must still be running,
/// and as text in [`RESULTS_FILE`]. `names` are engines A and B; a tournament
/// passes `None`.
pub(crate) async fn record_run_results(
    writer: &RunWriter,
    recorder: &mut RunRecorder,
    names: Option<[String; 2]>,
) -> Result<crate::stats_replay::RunResults, ResultsFailure> {
    settle(writer).await.map_err(ResultsFailure::Output)?;
    let root = writer.root().to_path_buf();
    let results = tokio::task::spawn_blocking(move || {
        crate::stats_replay::run_results(
            &root,
            names
                .as_ref()
                .map(|names| [names[0].as_str(), names[1].as_str()]),
        )
    })
    .await
    .map_err(|error| ResultsFailure::Output(error.to_string()))?;
    let mut text = run_results_lines(&results).join("\n");
    text.push('\n');
    writer
        .replace(writer.root().join(RESULTS_FILE), text.into_bytes())
        .map_err(ResultsFailure::Output)?;
    let value = serde_json::to_value(&results)
        .map_err(|error| ResultsFailure::Record(error.to_string()))?;
    recorder
        .set_results(value)
        .map_err(|error| ResultsFailure::Record(error.to_string()))?;
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::json;

    use crate::match_runner::SlotOccupancy;
    use crate::run_writer::tests::{directory, record};

    const SECOND: u64 = 1_000_000;

    fn played(number: u32, from: u64, to: u64) -> GameRecord {
        GameRecord {
            slot: Some(SlotOccupancy {
                index: 0,
                started_unix_us: from * SECOND,
                ended_unix_us: to * SECOND,
                outside_share_max: None,
            }),
            ..record(number)
        }
    }

    #[test]
    fn played_time_counts_overlapping_games_once_and_the_gaps_between_invocations_not_at_all() {
        let records = [
            played(1, 100, 110),
            played(2, 105, 115),
            // A stop, then a resumed invocation twenty minutes later.
            played(3, 1_300, 1_310),
            record(4),
        ];
        assert_eq!(played_time(&records), Duration::from_secs(25));
        assert_eq!(played_time(&[]), Duration::ZERO);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_checkpoint_carries_the_run_time_into_the_next_invocation() {
        let root = tempfile::tempdir().unwrap();
        let directory = directory(root.path());
        let run = directory.paths().root.clone();
        let records = [played(1, 100, 110)];

        // No checkpoint yet, so the games' own spans count.
        assert_eq!(run_elapsed(&run, &records), Duration::from_secs(10));

        let earlier = Duration::from_secs(3_600);
        let writer = RunWriter::start(Arc::clone(&directory), JournalResume::fresh())
            .await
            .unwrap()
            .on_clock(RunClock::resumed_after(earlier));
        writer.checkpoint(json!({"command": "match"})).unwrap();
        writer.barrier().await.unwrap();

        let carried = run_elapsed(&run, &records);
        assert!(carried >= earlier, "{carried:?}");
        assert!(carried < earlier + Duration::from_secs(60), "{carried:?}");
        assert_eq!(recorded_run_elapsed(&run), Some(carried));
    }
}
