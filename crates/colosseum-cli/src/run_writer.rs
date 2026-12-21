//! Single writer of a run directory, on its own blocking thread, so no runtime
//! worker that should read a game's clock waits on the disk. Group commit: the
//! journal, `games.pgn` and `run.log` are synced together every
//! [`SYNC_EVERY_GAMES`] games or [`SYNC_INTERVAL`] and at each checkpoint, so a
//! hard kill loses at most that window. The queue is bounded, so a slow disk
//! holds up commits instead of filling memory.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::RunDirectory;
use crate::digest::hex;
use crate::journal::{
    GameRecord, JOURNAL_FILE, JournalAnchor, JournalResume, PGN_FILE, PgnSpan, encode_line,
};
use crate::progress::RunClock;

/// Most games appended between two syncs.
pub const SYNC_EVERY_GAMES: u32 = 50;
/// Longest time between two syncs while anything is unsynced.
pub const SYNC_INTERVAL: Duration = Duration::from_secs(1);
/// The checkpoint field holding the run's elapsed seconds across invocations.
pub const RUN_ELAPSED_FIELD: &str = "run_elapsed_seconds";
/// Commands that may be queued before a committing task waits.
pub const WRITER_QUEUE_CAPACITY: usize = 256;

enum Command {
    Game {
        record: Box<GameRecord>,
        pgn: String,
    },
    Log(Vec<u8>),
    Checkpoint(Value),
    Replace {
        path: PathBuf,
        bytes: Vec<u8>,
    },
    /// A replace whose sender waits to learn whether it was written.
    ReplaceAndReport {
        path: PathBuf,
        bytes: Vec<u8>,
        reply: mpsc::SyncSender<Result<(), String>>,
    },
    /// Stop writing until the sender releases the writer, as a slow disk would.
    #[cfg(test)]
    Hold(mpsc::Receiver<()>),
    Barrier(tokio::sync::oneshot::Sender<Result<JournalAnchor, String>>),
}

/// Handle to the run's writer; clones share it.
#[derive(Clone)]
pub struct RunWriter {
    sender: mpsc::SyncSender<Command>,
    failure: Arc<Mutex<Option<String>>>,
    root: PathBuf,
    /// The run's clock. Every checkpoint records its total, so a resumed run
    /// continues its elapsed time.
    clock: RunClock,
}

impl RunWriter {
    /// Open the append-only files where a load left them, and start the writer.
    pub async fn start(
        directory: Arc<RunDirectory>,
        resume: JournalResume,
    ) -> Result<Self, String> {
        Self::start_with_capacity(directory, resume, WRITER_QUEUE_CAPACITY).await
    }

    async fn start_with_capacity(
        directory: Arc<RunDirectory>,
        resume: JournalResume,
        capacity: usize,
    ) -> Result<Self, String> {
        let root = directory.paths().root.clone();
        let run_root = root.clone();
        let log = directory.paths().log.clone();
        let files = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
            let append = |path: PathBuf| OpenOptions::new().create(true).append(true).open(path);
            Ok((
                append(root.join(JOURNAL_FILE))?,
                append(root.join(PGN_FILE))?,
                append(log)?,
            ))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("could not open the run directory's files: {error}"))?;
        let (sender, receiver) = mpsc::sync_channel(capacity);
        let failure = Arc::new(Mutex::new(None));
        let mut state = WriterState {
            directory,
            journal: files.0,
            pgn: files.1,
            log: files.2,
            records: resume.next_seq - 1,
            resume,
            dirty: false,
            unsynced_games: 0,
            last_sync: Instant::now(),
        };
        let shared = Arc::clone(&failure);
        tokio::task::spawn_blocking(move || state.run(&receiver, &shared));
        Ok(Self {
            sender,
            failure,
            root: run_root,
            clock: RunClock::resumed_after(Duration::ZERO),
        })
    }

    /// The same writer on the clock of a resumed run, which starts from the
    /// time its checkpoint recorded.
    #[must_use]
    pub fn on_clock(mut self, clock: RunClock) -> Self {
        self.clock = clock;
        self
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The first write that failed. The run stops on it at its next commit.
    #[must_use]
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().ok().and_then(|failure| failure.clone())
    }

    fn send(&self, command: Command) -> Result<(), String> {
        if let Some(failure) = self.failure() {
            return Err(failure);
        }
        let stopped = || "the run directory writer has stopped".to_owned();
        let command = match self.sender.try_send(command) {
            Ok(()) => return Ok(()),
            Err(TrySendError::Disconnected(_)) => return Err(stopped()),
            Err(TrySendError::Full(command)) => command,
        };
        // The disk is behind. Hand this worker to the other games' tasks while
        // this one waits for room.
        off_the_runtime(|| self.sender.send(command)).map_err(|_| stopped())
    }

    /// Replace a whole file and wait for the outcome. A failed writer writes
    /// nothing more, so on an error the caller must write a final record
    /// itself.
    pub fn replace_and_report(&self, path: PathBuf, bytes: Vec<u8>) -> Result<(), String> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.send(Command::ReplaceAndReport { path, bytes, reply })?;
        off_the_runtime(|| answer.recv())
            .unwrap_or_else(|_| Err("the run directory writer has stopped".to_owned()))
    }

    /// Append one game: its moves to `games.pgn`, its record to the journal.
    pub fn game(&self, record: GameRecord, pgn: String) -> Result<(), String> {
        self.send(Command::Game {
            record: Box::new(record),
            pgn,
        })
    }

    /// Append one line to `run.log`. The line must end in a newline.
    pub fn log(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.send(Command::Log(bytes))
    }

    /// Sync, then write a checkpoint: `aggregates`, the journal position they
    /// cover, and the run's elapsed time as [`RUN_ELAPSED_FIELD`].
    pub fn checkpoint(&self, mut aggregates: Value) -> Result<(), String> {
        if let Some(object) = aggregates.as_object_mut() {
            object.insert(
                RUN_ELAPSED_FIELD.into(),
                Value::from(self.clock.total().as_secs_f64()),
            );
        }
        self.send(Command::Checkpoint(aggregates))
    }

    /// Replace a whole file atomically, such as the run record.
    pub fn replace(&self, path: PathBuf, bytes: Vec<u8>) -> Result<(), String> {
        self.send(Command::Replace { path, bytes })
    }

    /// Stop the writer until `release` is dropped or sent to.
    #[cfg(test)]
    fn hold(&self, release: mpsc::Receiver<()>) {
        self.send(Command::Hold(release)).unwrap();
    }

    /// Wait until everything sent so far is written and synced.
    pub async fn barrier(&self) -> Result<JournalAnchor, String> {
        let (reply, receive) = tokio::sync::oneshot::channel();
        self.send(Command::Barrier(reply))?;
        receive
            .await
            .map_err(|_| "the run directory writer has stopped".to_owned())?
    }
}

struct WriterState {
    directory: Arc<RunDirectory>,
    journal: File,
    pgn: File,
    log: File,
    resume: JournalResume,
    records: u64,
    dirty: bool,
    unsynced_games: u32,
    last_sync: Instant,
}

impl WriterState {
    fn run(&mut self, receiver: &mpsc::Receiver<Command>, failure: &Mutex<Option<String>>) {
        let mut failed = false;
        loop {
            let wait = if self.dirty {
                SYNC_INTERVAL.saturating_sub(self.last_sync.elapsed())
            } else {
                Duration::from_secs(3600)
            };
            let outcome = match receiver.recv_timeout(wait) {
                Ok(Command::Barrier(reply)) => {
                    let result = if failed {
                        Err(failure
                            .lock()
                            .ok()
                            .and_then(|failure| failure.clone())
                            .unwrap_or_default())
                    } else {
                        self.sync().map(|()| self.anchor())
                    };
                    let _ = reply.send(result.clone());
                    result.map(|_| ())
                }
                Ok(Command::ReplaceAndReport { path, bytes, reply }) => {
                    let result = if failed {
                        Err(failure
                            .lock()
                            .ok()
                            .and_then(|failure| failure.clone())
                            .unwrap_or_default())
                    } else {
                        self.replace(&path, &bytes)
                    };
                    let _ = reply.send(result.clone());
                    result
                }
                // Nothing is written after a failure: a journal line must not
                // name moves that are missing.
                Ok(_) if failed => Ok(()),
                Ok(command) => self.handle(command),
                Err(RecvTimeoutError::Timeout) => self.sync(),
                Err(RecvTimeoutError::Disconnected) => {
                    let _ = self.sync();
                    return;
                }
            };
            if let Err(error) = outcome
                && !failed
            {
                failed = true;
                if let Ok(mut slot) = failure.lock() {
                    *slot = Some(error);
                }
            }
        }
    }

    fn handle(&mut self, command: Command) -> Result<(), String> {
        match command {
            Command::Game { record, pgn } => self.append_game(&record, &pgn),
            Command::Log(bytes) => {
                self.log
                    .write_all(&bytes)
                    .map_err(|error| format!("could not append to run.log: {error}"))?;
                self.dirty = true;
                Ok(())
            }
            Command::Checkpoint(mut aggregates) => {
                self.sync()?;
                let anchor =
                    serde_json::to_value(self.anchor()).expect("a journal anchor is serializable");
                if let Some(object) = aggregates.as_object_mut() {
                    object.insert("journal".into(), anchor);
                }
                self.directory
                    .write_checkpoint(&aggregates)
                    .map_err(|error| format!("could not write the checkpoint: {error}"))
            }
            Command::Replace { path, bytes } => self.replace(&path, &bytes),
            #[cfg(test)]
            Command::Hold(release) => {
                let _ = release.recv();
                Ok(())
            }
            Command::ReplaceAndReport { .. } | Command::Barrier(_) => {
                unreachable!("answered by the loop")
            }
        }
    }

    fn replace(&self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        crate::run_directory::replace_file(path, bytes)
            .map_err(|error| format!("could not write {}: {error}", path.display()))
    }

    fn append_game(&mut self, record: &GameRecord, pgn: &str) -> Result<(), String> {
        let mut moves = pgn.trim_end().as_bytes().to_vec();
        moves.extend_from_slice(b"\n\n");
        let span = PgnSpan {
            offset: self.resume.pgn_offset,
            length: moves.len() as u64,
            sha256: hex(&Sha256::digest(&moves)),
        };
        // Moves first, then the line that points at them: a resume trusts a
        // line only if its moves are there.
        self.pgn
            .write_all(&moves)
            .map_err(|error| format!("could not append to games.pgn: {error}"))?;
        self.resume.pgn_offset += moves.len() as u64;
        let line = encode_line(self.resume.next_seq, record, &span);
        self.journal
            .write_all(&line)
            .map_err(|error| format!("could not append to games.jsonl: {error}"))?;
        self.resume.hasher.update(&line);
        self.resume.offset += line.len() as u64;
        self.resume.next_seq += 1;
        self.records += 1;
        self.dirty = true;
        self.unsynced_games += 1;
        if self.unsynced_games >= SYNC_EVERY_GAMES || self.last_sync.elapsed() >= SYNC_INTERVAL {
            self.sync()?;
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<(), String> {
        if self.dirty {
            for (file, name) in [
                (&self.journal, JOURNAL_FILE),
                (&self.pgn, PGN_FILE),
                (&self.log, "run.log"),
            ] {
                file.sync_data()
                    .map_err(|error| format!("could not sync {name}: {error}"))?;
            }
        }
        self.dirty = false;
        self.unsynced_games = 0;
        self.last_sync = Instant::now();
        Ok(())
    }

    fn anchor(&self) -> JournalAnchor {
        JournalAnchor {
            offset: self.resume.offset,
            sha256: hex(&self.resume.hasher.clone().finalize()),
            records: self.records,
            pgn_offset: self.resume.pgn_offset,
        }
    }
}

/// Run a blocking wait without holding a runtime worker: a multi-threaded
/// runtime hands the worker to other tasks first. Elsewhere it just waits, as
/// the writer's own thread drains the queue.
fn off_the_runtime<T>(wait: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(wait)
        }
        _ => wait(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::journal::{LoadMode, load_journal};
    use crate::{built_in_defaults, resolve_config};
    use colosseum_core::{GameResult, Termination};
    use colosseum_engine::ClockAccountingReport;
    use serde_json::json;

    pub(crate) fn directory(root: &std::path::Path) -> Arc<RunDirectory> {
        let config = resolve_config(
            built_in_defaults(),
            None,
            json!({"command": "match"}),
            &[],
            root,
            &[],
        )
        .unwrap();
        Arc::new(
            RunDirectory::open_explicit(&root.join("run"), &config, false)
                .unwrap()
                .directory,
        )
    }

    pub(crate) fn record(number: u32) -> GameRecord {
        GameRecord {
            number,
            pair_number: number.div_ceil(2),
            pair_game: 2 - number % 2,
            white: "a".into(),
            black: "b".into(),
            result: GameResult::WhiteWin,
            scorable: true,
            termination: Termination::Checkmate,
            opening: crate::match_runner::OpeningAssignment {
                book_index: None,
                label: "startpos".into(),
            },
            fault: None,
            sample: "official".into(),
            clock: ClockAccountingReport {
                model: "test".into(),
                version: 1,
                white_margin_ms: 0,
                black_margin_ms: 0,
                monotonic_resolution_ns: 1,
                white_charged_elapsed: None,
                black_charged_elapsed: None,
                white_round_trip: None,
                black_round_trip: None,
                white_ponder: None,
                black_ponder: None,
                phases: None,
            },
            iteration: None,
            center_updates: None,
            round: None,
            error: None,
            slot: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_checkpoint_names_exactly_the_journal_it_covers() {
        let root = tempfile::tempdir().unwrap();
        let directory = directory(root.path());
        let writer = RunWriter::start(Arc::clone(&directory), JournalResume::fresh())
            .await
            .unwrap();
        for number in 1..=7 {
            writer
                .game(record(number), format!("[Round \"{number}\"]\n\n1-0"))
                .unwrap();
        }
        writer
            .checkpoint(json!({"command": "match", "games": 7}))
            .unwrap();
        let anchor = writer.barrier().await.unwrap();
        assert_eq!(anchor.records, 7);

        let payload: Value = directory.read_checkpoint().unwrap();
        assert_eq!(payload["games"], 7);
        let stored: JournalAnchor = serde_json::from_value(payload["journal"].clone()).unwrap();
        assert_eq!(stored, anchor);

        let loaded =
            load_journal(&directory.paths().root, Some(&stored), LoadMode::Repair).unwrap();
        assert_eq!(loaded.records.len(), 7);
        assert_eq!(loaded.covered, 7);
        let pgn = std::fs::read_to_string(directory.paths().root.join(PGN_FILE)).unwrap();
        assert_eq!(pgn.matches("[Round ").count(), 7);
        assert!(
            !std::fs::read_to_string(directory.paths().root.join(JOURNAL_FILE))
                .unwrap()
                .contains("[Round")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn appending_resumes_where_a_load_left_the_files() {
        let root = tempfile::tempdir().unwrap();
        let directory = directory(root.path());
        let writer = RunWriter::start(Arc::clone(&directory), JournalResume::fresh())
            .await
            .unwrap();
        for number in 1..=3 {
            writer.game(record(number), "1-0".into()).unwrap();
        }
        writer.checkpoint(json!({})).unwrap();
        writer.barrier().await.unwrap();
        drop(writer);

        let payload: Value = directory.read_checkpoint().unwrap();
        let anchor: JournalAnchor = serde_json::from_value(payload["journal"].clone()).unwrap();
        let loaded =
            load_journal(&directory.paths().root, Some(&anchor), LoadMode::Repair).unwrap();
        let writer = RunWriter::start(Arc::clone(&directory), loaded.resume)
            .await
            .unwrap();
        for number in 4..=5 {
            writer.game(record(number), "1-0".into()).unwrap();
        }
        let anchor = writer.barrier().await.unwrap();
        let loaded =
            load_journal(&directory.paths().root, Some(&anchor), LoadMode::ReadOnly).unwrap();
        assert_eq!(
            loaded
                .records
                .iter()
                .map(|game| game.number)
                .collect::<Vec<_>>(),
            [1, 2, 3, 4, 5]
        );
    }

    /// A full queue stalls the committing task, not the runtime. The writer is
    /// held, and the committing task keeps the only worker until it waits, so
    /// another task can run only if that wait gave the worker up.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_full_queue_waits_off_the_runtime_and_the_other_tasks_keep_running() {
        // Bounds a hang; it measures nothing.
        const HANG: Duration = Duration::from_secs(60);
        let root = tempfile::tempdir().unwrap();
        let directory = directory(root.path());
        let writer = RunWriter::start_with_capacity(directory, JournalResume::fresh(), 2)
            .await
            .unwrap();
        let (release, held) = mpsc::channel();
        writer.hold(held);

        let (started, committer_started) = mpsc::channel();
        let committer = {
            let writer = writer.clone();
            tokio::spawn(async move {
                started.send(()).unwrap();
                for line in 0..6 {
                    writer
                        .log(
                            format!(
                                "line {line}
"
                            )
                            .into_bytes(),
                        )
                        .unwrap();
                }
            })
        };
        // The test body is not on the worker and waits on plain channels: a
        // runtime timer would not fire if the worker were blocked.
        committer_started.recv_timeout(HANG).unwrap();

        let (answer, answered) = mpsc::channel();
        tokio::spawn(async move { answer.send(()).unwrap() });
        answered
            .recv_timeout(HANG)
            .expect("the runtime stopped while a task waited for the writer");
        assert!(
            !committer.is_finished(),
            "six commands went into a queue of two while the writer was held"
        );

        release.send(()).unwrap();
        committer.await.unwrap();
        writer.barrier().await.unwrap();
        let log = std::fs::read_to_string(root.path().join("run").join("run.log")).unwrap();
        assert_eq!(log.matches("line ").count(), 6, "{log}");
    }

    /// A failed writer writes nothing more, so the terminal record is written
    /// directly.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_writer_still_leaves_a_terminal_run_record() {
        use crate::{RunRecord, RunRecorder, RunStatus};
        let root = tempfile::tempdir().unwrap();
        let directory = directory(root.path());
        let run = directory.paths().root.clone();
        let writer = RunWriter::start(Arc::clone(&directory), JournalResume::fresh())
            .await
            .unwrap();
        let mut finished = RunRecorder::begin(&directory, "match").unwrap();
        finished.write_through(writer.clone());
        // A write the writer cannot make: it latches the failure.
        writer
            .replace(run.join("no-such-directory").join("file"), b"x".to_vec())
            .unwrap();
        assert!(writer.barrier().await.is_err());
        assert!(finished.update_progress(progress_block()).is_err());

        finished.finish(RunStatus::Completed).unwrap();
        let record = RunRecord::read(&run).unwrap();
        assert_eq!(record.status, RunStatus::Completed);
        assert!(
            record
                .anomalies
                .iter()
                .any(|anomaly| anomaly.code == "writer-failed"),
            "{record:?}"
        );

        // A run abandoned by its owner is recorded the same way.
        let other = root.path().join("other");
        let config = resolve_config(
            built_in_defaults(),
            None,
            json!({"command": "match"}),
            &[],
            root.path(),
            &[],
        )
        .unwrap();
        let other_directory = Arc::new(
            RunDirectory::open_explicit(&other, &config, false)
                .unwrap()
                .directory,
        );
        let other_writer = RunWriter::start(Arc::clone(&other_directory), JournalResume::fresh())
            .await
            .unwrap();
        let mut abandoned = RunRecorder::begin(&other_directory, "match").unwrap();
        abandoned.write_through(other_writer.clone());
        other_writer
            .replace(other.join("no-such-directory").join("file"), b"x".to_vec())
            .unwrap();
        assert!(other_writer.barrier().await.is_err());
        drop(abandoned);
        let record = RunRecord::read(&other).unwrap();
        assert_eq!(record.status, RunStatus::Aborted);
        assert!(
            record
                .anomalies
                .iter()
                .any(|anomaly| anomaly.code == "writer-failed")
        );
    }

    fn progress_block() -> crate::progress::ProgressBlock {
        crate::progress::ProgressBlock::new(
            "match",
            crate::progress::ProgressUnit::Games,
            1,
            Some(2),
            Duration::from_secs(1),
        )
    }
}
