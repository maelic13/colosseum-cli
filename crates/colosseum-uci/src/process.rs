//! An async handle to a running UCI engine: spawn, handshake, options, searches
//! under a deadline and shutdown. Each engine has its own kill-on-close Job
//! Object on Windows, or process group on Unix, so its descendants end with it.
//! `kill_on_drop` is a second guard for the engine itself. When this process is
//! killed, the job ends the engines on Windows, a parent-death signal on Linux
//! and a guard process on macOS.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use colosseum_application::{CpuAllocation, ProcessCpuTime};
use colosseum_core::UciOption;

use crate::cpu_time::ProcessSample;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::error::UciError;
use crate::parse;
use crate::position::{GoLimits, UciPosition};
use crate::score::Score;
use crate::timing::SearchTiming;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpawnOptions {
    pub path: PathBuf,
    pub args: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
}

impl SpawnOptions {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HandshakeInfo {
    pub name: Option<String>,
    pub author: Option<String>,
    pub options: Vec<UciOption>,
}

#[derive(Debug, Clone)]
pub struct SearchOutput {
    /// UCI long algebraic, or `(none)` or `0000`.
    pub best_move: String,
    /// Last reported, from the side to move.
    pub score: Option<Score>,
    /// Last reported, or derived from the nodes when the engine reports none.
    pub nps: Option<u64>,
    pub reported_nodes: Option<u64>,
    pub reported_time_ms: Option<u64>,
    /// Last reported, without the derived value of `nps`.
    pub reported_nps: Option<u64>,
    /// Last reported.
    pub depth: Option<u32>,
    /// The reply the engine predicts (`bestmove … ponder <move>`).
    pub ponder: Option<String>,
    /// Charged time: from the search command to the arrival of the `bestmove`.
    pub elapsed: Duration,
}

/// How long an engine may take to exit after its stdout closes, before the
/// error is given without its exit status.
const TERMINATION_REAP_GRACE: Duration = Duration::from_millis(100);
/// Recent protocol lines kept for an incident report.
const TRANSCRIPT_CAP: usize = 120;
/// Recent stderr lines kept, where engines print crash messages.
const STDERR_CAP: usize = 40;
/// Longest accepted UCI line, without its newline.
pub const MAX_PROTOCOL_LINE_BYTES: usize = 64 * 1024;
/// Bytes kept of one stderr line.
pub const MAX_STDERR_LINE_BYTES: usize = 16 * 1024;

/// Whether a process still runs, for the self-test's check that engines are
/// reaped.
#[must_use]
pub fn process_is_alive(pid: u32) -> bool {
    process_alive_platform(pid)
}

/// Put this process and all its later descendants in one kill-on-close job, so
/// they end with it even before an engine has a job of its own. Does nothing
/// outside Windows, where each engine is guarded as it starts.
pub fn install_process_tree_guard() -> Result<(), UciError> {
    install_process_tree_guard_platform()
}

/// Why [`EngineProcess::spawn_with`] gave no engine.
#[derive(Debug)]
pub enum SpawnError {
    Process(UciError),
    /// The caller's step before the start failed.
    BeforeStart(String),
}

impl From<UciError> for SpawnError {
    fn from(error: UciError) -> Self {
        Self::Process(error)
    }
}

impl From<std::io::Error> for SpawnError {
    fn from(error: std::io::Error) -> Self {
        Self::Process(error.into())
    }
}

pub struct EngineProcess {
    containment: ProcessContainment,
    child: Child,
    /// Engine input. A writer thread owns the pipe, so sending a command costs
    /// the game task one hand-off.
    stdin: PipeWriter,
    /// Engine output, line by line. A reader thread owns the pipe and stamps
    /// each line as it arrives, so a busy harness does not add to the engine's
    /// time.
    lines: mpsc::UnboundedReceiver<PipeEvent>,
    info: HandshakeInfo,
    /// Recent traffic, `> sent` and `< received`, for incident reports. A run
    /// of `info` lines keeps only its last.
    transcript: VecDeque<String>,
    /// Recent stderr lines, filled by a background task.
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    /// A `bestmove` sent during `go ponder`, kept for `ponderhit` or
    /// `stop_ponder`.
    ponder_early: Option<(String, Option<String>)>,
    /// The last ponder search ended with a `bestmove` that nobody had asked
    /// for, until the caller takes this.
    early_bestmove: bool,
    /// When the last `go ponder` was written.
    ponder_written: WriteStamp,
    /// Stamps of the last search, answered or not, until the caller takes them.
    last_timing: Option<SearchTiming>,
    /// When the game task last took a line from the reader thread.
    last_consumed: Instant,
    /// A line that came after its deadline. It is no answer, but when it came
    /// is evidence.
    late_line: Option<ArrivedLine>,
    /// The process's counters, where the platform has them. Set against charged
    /// time, its CPU time shows how long the engine was not running.
    cpu: Option<crate::cpu_time::ProcessCpu>,
}

impl EngineProcess {
    pub async fn spawn(options: SpawnOptions) -> Result<Self, UciError> {
        Self::spawn_with(options, &CpuAllocation::Unrestricted, |_| Ok(()))
            .await
            .map_err(|error| match error {
                SpawnError::Process(error) => error,
                SpawnError::BeforeStart(message) => UciError::Protocol(message),
            })
    }

    /// Spawns the engine and calls `before_start` with its process identifier,
    /// to apply and verify the CPU mask of `cpus`. The engine's first
    /// instruction already runs under that mask: on Windows it is suspended
    /// until `before_start` returns, and on Linux the mask is set before exec.
    pub async fn spawn_with(
        options: SpawnOptions,
        cpus: &CpuAllocation,
        before_start: impl FnOnce(u32) -> Result<(), String>,
    ) -> Result<Self, SpawnError> {
        let mut std_cmd = std::process::Command::new(&options.path);
        std_cmd
            .args(&options.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &options.working_dir {
            std_cmd.current_dir(dir);
        }
        for (key, value) in &options.env {
            std_cmd.env(key, value);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            std_cmd.process_group(0);
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            let parent = unsafe { libc::getpid() };
            let mask = start_mask(cpus);
            // SAFETY: pre_exec performs only async-signal-safe libc calls.
            unsafe {
                std_cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != parent {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::Interrupted,
                            "engine owner exited during spawn",
                        ));
                    }
                    if let Some(mask) = &mask {
                        // A refused mask is not an error here: `before_start`
                        // requests the same one and reports why it fails.
                        libc::sched_setaffinity(
                            0,
                            std::mem::size_of_val(mask.as_slice()),
                            mask.as_ptr().cast(),
                        );
                    }
                    Ok(())
                });
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = cpus;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window, and suspended until the engine is in its job.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const CREATE_SUSPENDED: u32 = 0x0000_0004;
            std_cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        }

        let mut command = Command::from(std_cmd);
        command.kill_on_drop(true);

        // Before the first engine, which could inherit the guard's pipe.
        #[cfg(target_os = "macos")]
        engine_guard()?;
        let mut child = command.spawn()?;
        let containment = ProcessContainment::attach(&child)?;
        before_start(child.id().ok_or(UciError::Terminated)?).map_err(SpawnError::BeforeStart)?;
        #[cfg(windows)]
        containment.resume(&child)?;
        let stdin = spawn_pipe_writer(child.stdin.take().ok_or(UciError::Terminated)?)?;
        let stdout = child.stdout.take().ok_or(UciError::Terminated)?;
        let lines = spawn_pipe_reader(stdout)?;
        let cpu = child.id().and_then(crate::cpu_time::ProcessCpu::open);

        // Drain stderr into a short tail: engines print crash and assert
        // messages there.
        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(stderr) = child.stderr.take() {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                drain_stderr(stderr, tail).await;
            });
        }

        Ok(Self {
            containment,
            child,
            stdin,
            lines,
            info: HandshakeInfo::default(),
            transcript: VecDeque::new(),
            stderr_tail,
            ponder_early: None,
            early_bestmove: false,
            ponder_written: WriteStamp::default(),
            last_timing: None,
            cpu,
            last_consumed: Instant::now(),
            late_line: None,
        })
    }

    /// Recent protocol lines, oldest first.
    #[must_use]
    pub fn transcript(&self) -> Vec<String> {
        self.transcript.iter().cloned().collect()
    }

    /// Recent stderr lines, oldest first.
    #[must_use]
    pub fn stderr_tail(&self) -> Vec<String> {
        self.stderr_tail
            .lock()
            .map(|t| t.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn record(&mut self, prefix: &str, line: &str) {
        // A run of `info` lines keeps only its last.
        if prefix == "<"
            && line.starts_with("info ")
            && self
                .transcript
                .back()
                .is_some_and(|last| last.starts_with("< info "))
        {
            self.transcript.pop_back();
        }
        if self.transcript.len() >= TRANSCRIPT_CAP {
            self.transcript.pop_front();
        }
        self.transcript.push_back(format!("{prefix} {line}"));
    }

    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.info.name.as_deref()
    }

    #[must_use]
    pub fn author(&self) -> Option<&str> {
        self.info.author.as_deref()
    }

    #[must_use]
    pub fn options(&self) -> &[UciOption] {
        &self.info.options
    }

    /// The `uci` handshake: read `id` and `option` lines until `uciok`.
    pub async fn handshake(&mut self, deadline: Duration) -> Result<(), UciError> {
        self.send("uci").await?;
        let until = Instant::now() + deadline;
        let mut info = HandshakeInfo::default();
        loop {
            let line = self
                .read_line_until(until, UciError::HandshakeTimeout)
                .await?
                .text;
            let line = line.trim();
            if line == "uciok" {
                break;
            } else if let Some(rest) = line.strip_prefix("id name ") {
                info.name = Some(rest.trim().to_string());
            } else if let Some(rest) = line.strip_prefix("id author ") {
                info.author = Some(rest.trim().to_string());
            } else if line.starts_with("option ")
                && let Some(option) = parse::parse_option_line(line)
            {
                info.options.push(option);
            }
        }
        self.info = info;
        Ok(())
    }

    /// Send `isready` and wait for `readyok`.
    pub async fn is_ready(&mut self, deadline: Duration) -> Result<(), UciError> {
        self.send("isready").await?;
        let until = Instant::now() + deadline;
        loop {
            let line = self
                .read_line_until(until, UciError::HandshakeTimeout)
                .await?
                .text;
            if line.trim() == "readyok" {
                return Ok(());
            }
        }
    }

    /// `value` is `None` for a button option.
    pub async fn set_option(&mut self, name: &str, value: Option<&str>) -> Result<(), UciError> {
        let command = match value {
            Some(value) => format!("setoption name {name} value {value}"),
            None => format!("setoption name {name}"),
        };
        self.send(&command).await
    }

    pub async fn new_game(&mut self) -> Result<(), UciError> {
        self.send("ucinewgame").await
    }

    /// Set the position, send `go` and read to `bestmove`. `on_info` sees every
    /// parsed `info` line as it comes. An engine that misses `deadline` gives
    /// [`UciError::MoveTimeout`].
    pub async fn search(
        &mut self,
        position: &UciPosition,
        limits: &GoLimits,
        deadline: Duration,
        on_info: impl FnMut(&parse::InfoLine),
    ) -> Result<SearchOutput, UciError> {
        self.send(&position.to_command()).await?;
        // The charged time starts before the `go` is written, because a fast
        // engine's answer can arrive before the write returns. Setting the
        // position is not charged.
        let process_at_go = self.process_sample();
        let charged_from = Instant::now();
        self.send(&limits.to_command()).await?;
        let write_returned = Instant::now();
        self.await_bestmove(
            charged_from,
            process_at_go,
            write_returned,
            deadline,
            on_info,
        )
        .await
    }

    /// Send the position and `go` without waiting; [`Self::stop_search`]
    /// collects the `bestmove`.
    pub async fn start_search(
        &mut self,
        position: &UciPosition,
        limits: &GoLimits,
    ) -> Result<(), UciError> {
        self.send(&position.to_command()).await?;
        self.send(&limits.to_command()).await
    }

    /// Send `stop` and read the `bestmove`, due within `deadline`.
    pub async fn stop_search(
        &mut self,
        deadline: Duration,
        on_info: impl FnMut(&parse::InfoLine),
    ) -> Result<SearchOutput, UciError> {
        let process_at_go = self.process_sample();
        let charged_from = Instant::now();
        self.send("stop").await?;
        let write_returned = Instant::now();
        let result = self
            .await_bestmove(
                charged_from,
                process_at_go,
                write_returned,
                deadline,
                on_info,
            )
            .await;
        self.mark_earlier_origin();
        result
    }

    /// Send the position, predicted reply included, and `go ponder`. Read it
    /// with [`Self::drain_ponder`] and end it with [`Self::ponderhit`] or
    /// [`Self::stop_ponder`].
    pub async fn start_ponder(
        &mut self,
        position: &UciPosition,
        limits: &GoLimits,
    ) -> Result<(), UciError> {
        self.send(&position.to_command()).await?;
        let go = limits.to_command();
        let go_ponder = format!("go ponder{}", go.strip_prefix("go").unwrap_or_default());
        self.send(&go_ponder).await?;
        self.ponder_written = Arc::clone(&self.stdin.last);
        self.ponder_early = None;
        self.early_bestmove = false;
        Ok(())
    }

    /// Feed a pondering engine's `info` lines to `on_info`. The future never
    /// finishes: race it against the opponent's search and drop it. A premature
    /// `bestmove` is kept for [`Self::ponderhit`] or [`Self::stop_ponder`].
    pub async fn drain_ponder(&mut self, mut on_info: impl FnMut(&parse::InfoLine)) {
        loop {
            // No real deadline: pondering lasts as long as the opponent thinks.
            let far = Instant::now() + Duration::from_secs(24 * 3600);
            match self.read_line_until(far, UciError::MoveTimeout).await {
                Ok(line) => {
                    let line = line.text.trim();
                    if let Some(best) = parse::parse_bestmove_ponder(line) {
                        self.ponder_early = Some(best);
                        break;
                    }
                    if line.starts_with("info ")
                        && let Some(info) = parse::parse_info_line(line)
                    {
                        on_info(&info);
                    }
                }
                Err(_) => break, // the next command reports it
            }
        }
        std::future::pending::<()>().await;
    }

    /// Whether the running ponder search has already sent its `bestmove`. Takes
    /// only the lines that have arrived, so it never waits.
    pub fn ponder_answered(&mut self) -> bool {
        while self.ponder_early.is_none() {
            match self.lines.try_recv() {
                Ok(PipeEvent::Line(line)) => {
                    self.record("<", &line.text);
                    self.ponder_early = parse::parse_bestmove_ponder(line.text.trim());
                }
                Ok(PipeEvent::Overlong { bytes }) => {
                    self.record("<", &format!("[{bytes}-byte line discarded]"));
                }
                Ok(PipeEvent::Eof | PipeEvent::Failed(_)) | Err(_) => return false,
            }
        }
        true
    }

    /// Whether the ponder search that [`Self::ponderhit`] or
    /// [`Self::stop_ponder`] just ended had sent its `bestmove` before that
    /// command. UCI lets a pondering engine answer only after one of the two.
    pub fn take_early_bestmove(&mut self) -> bool {
        std::mem::take(&mut self.early_bestmove)
    }

    /// The predicted move was played: send `ponderhit` and await the move. The
    /// engine's time is charged from here.
    pub async fn ponderhit(
        &mut self,
        deadline: Duration,
        on_info: impl FnMut(&parse::InfoLine),
    ) -> Result<SearchOutput, UciError> {
        if let Some((best_move, ponder)) = self.ponder_early.take() {
            // It answered while pondering, so there was no round trip to time.
            self.early_bestmove = true;
            self.last_timing = None;
            return Ok(SearchOutput {
                best_move,
                score: None,
                nps: None,
                reported_nodes: None,
                reported_time_ms: None,
                reported_nps: None,
                depth: None,
                ponder,
                elapsed: Duration::ZERO,
            });
        }
        let process_at_go = self.process_sample();
        let charged_from = Instant::now();
        self.send("ponderhit").await?;
        let write_returned = Instant::now();
        let result = self
            .await_bestmove(
                charged_from,
                process_at_go,
                write_returned,
                deadline,
                on_info,
            )
            .await;
        self.mark_earlier_origin();
        // The answer was already in the pipe, unread, when the command went.
        self.early_bestmove = self
            .last_timing
            .and_then(|timing| timing.bestmove_arrived)
            .is_some_and(|arrived| arrived < charged_from);
        if let Some(timing) = self.last_timing.as_mut()
            && !self.early_bestmove
        {
            // An engine can answer before the writer thread has stamped the
            // command. The moment it was queued then stands in.
            let written = self
                .stdin
                .last_written()
                .or_else(|| result.is_ok().then_some(write_returned));
            timing.ponder_gap = self
                .ponder_written
                .get()
                .zip(written)
                .map(|(from, to)| to.saturating_duration_since(*from));
        }
        result
    }

    /// The engine's clock started at an earlier command than the charge did.
    fn mark_earlier_origin(&mut self) {
        if let Some(timing) = self.last_timing.as_mut() {
            timing.earlier_origin = true;
        }
    }

    /// The prediction missed: send `stop` and discard the answer.
    pub async fn stop_ponder(&mut self, deadline: Duration) -> Result<(), UciError> {
        if self.ponder_early.take().is_some() {
            self.early_bestmove = true;
            return Ok(());
        }
        let stopped = Instant::now();
        self.send("stop").await?;
        let until = Instant::now() + deadline;
        loop {
            let line = self.read_line_until(until, UciError::MoveTimeout).await?;
            if parse::parse_bestmove(line.text.trim()).is_some() {
                self.early_bestmove = line.arrived < stopped;
                return Ok(());
            }
        }
    }

    /// CPU time the process has used so far, where a search's can be read.
    #[must_use]
    pub fn cpu_time(&self) -> Option<ProcessCpuTime> {
        self.process_sample().map(ProcessSample::cpu_time)
    }

    /// CPU time over the last answered search.
    #[must_use]
    pub fn search_cpu_time(&self) -> Option<ProcessCpuTime> {
        let timing = self.last_timing.as_ref()?;
        Some(
            timing
                .process_at_answer?
                .cpu_time()
                .since(timing.process_at_go?.cpu_time()),
        )
    }

    fn process_sample(&self) -> Option<ProcessSample> {
        self.cpu.as_ref()?.sample()
    }

    /// The last search's stamps; `None` when the move needed no round trip.
    pub fn take_search_timing(&mut self) -> Option<SearchTiming> {
        self.last_timing.take()
    }

    /// After a missed deadline, read for at most `window` longer to learn when
    /// the `bestmove` came, for the incident report. The result does not
    /// change.
    pub async fn await_late_bestmove(&mut self, window: Duration) {
        let Some(mut timing) = self.last_timing.take() else {
            return;
        };
        if timing.bestmove_arrived.is_none() {
            if let Some(line) = self.late_line.take()
                && parse::parse_bestmove(line.text.trim()).is_some()
            {
                timing.bestmove_arrived = Some(line.arrived);
                timing.consumed = Some(self.last_consumed);
                timing.process_at_answer = self.process_sample();
                timing.late = true;
            } else {
                let until = Instant::now() + window;
                loop {
                    match self.read_line_until(until, UciError::MoveTimeout).await {
                        Ok(line) if parse::parse_bestmove(line.text.trim()).is_some() => {
                            timing.bestmove_arrived = Some(line.arrived);
                            timing.consumed = Some(self.last_consumed);
                            timing.process_at_answer = self.process_sample();
                            timing.late = true;
                            break;
                        }
                        Ok(_) => {}
                        // The answer may still come behind an unreadable line.
                        Err(UciError::Protocol(_)) => {}
                        Err(_) => break,
                    }
                }
            }
        }
        self.last_timing = Some(timing);
    }

    /// Read to `bestmove`, keeping the search's stamps for
    /// [`Self::take_search_timing`] whether or not it came in time.
    async fn await_bestmove(
        &mut self,
        start: Instant,
        process_at_go: Option<ProcessSample>,
        write_returned: Instant,
        deadline: Duration,
        on_info: impl FnMut(&parse::InfoLine),
    ) -> Result<SearchOutput, UciError> {
        let mut timing = SearchTiming::new(start, write_returned, start + deadline);
        timing.process_at_go = process_at_go;
        self.late_line = None;
        let result = self.read_search(&mut timing, on_info).await;
        self.last_timing = Some(timing);
        result
    }

    async fn read_search(
        &mut self,
        timing: &mut SearchTiming,
        mut on_info: impl FnMut(&parse::InfoLine),
    ) -> Result<SearchOutput, UciError> {
        let start = timing.go_stamped;
        let until = timing.deadline;
        let mut score = None;
        let mut reported_nps = None;
        let mut nodes = None;
        let mut time_ms = None;
        let mut depth = None;

        loop {
            let line = self.read_line_until(until, UciError::MoveTimeout).await?;
            // The charged time ends when the line arrived on the pipe, so the
            // harness's own delays are not the engine's.
            let arrived = line.arrived;
            let line = line.text.trim();
            if let Some((best_move, ponder)) = parse::parse_bestmove_ponder(line) {
                // The engine has answered, so the writer thread's last stamp is
                // that of the command.
                if let Some(written) = self.stdin.last_written() {
                    timing.write_returned = written;
                }
                timing.bestmove_arrived = Some(arrived);
                timing.consumed = Some(self.last_consumed);
                timing.process_at_answer = self.process_sample();
                let elapsed = charged_elapsed(start, arrived);
                // An engine may report `nps 0` on every line. That counts as
                // unreported, and the speed is derived from the nodes.
                let nps = reported_nps.or_else(|| {
                    nodes.map(|n: u64| (n as f64 / elapsed.as_secs_f64().max(0.001)).round() as u64)
                });
                return Ok(SearchOutput {
                    best_move,
                    score,
                    nps,
                    reported_nodes: nodes,
                    reported_time_ms: time_ms,
                    reported_nps,
                    depth,
                    ponder,
                    elapsed,
                });
            }
            if line.starts_with("info ")
                && let Some(info) = parse::parse_info_line(line)
            {
                timing.info(arrived, info.time_ms);
                if info.score.is_some() {
                    score = info.score;
                }
                if let Some(n) = info.nps
                    && n > 0
                {
                    reported_nps = Some(n);
                }
                if info.nodes.is_some() {
                    nodes = info.nodes;
                }
                if info.time_ms.is_some() {
                    time_ms = info.time_ms;
                }
                if info.depth.is_some() {
                    depth = info.depth;
                }
                on_info(&info);
            }
        }
    }

    /// Send `quit`; an engine still running at `deadline` is killed.
    pub async fn quit(mut self, deadline: Duration) -> Result<(), UciError> {
        let _ = self.send("quit").await;
        match timeout(deadline, self.child.wait()).await {
            Ok(Ok(_status)) => Ok(()),
            Ok(Err(err)) => Err(UciError::Io(err)),
            Err(_elapsed) => {
                self.containment.terminate();
                let _ = self.child.start_kill();
                let _ = self.child.wait().await;
                Err(UciError::ShutdownTimeout)
            }
        }
    }

    /// Kill the engine and its descendants, and reap it.
    pub async fn kill(&mut self) -> Result<(), UciError> {
        self.containment.terminate();
        let _ = self.child.start_kill();
        self.child.wait().await.map(|_| ()).map_err(UciError::Io)
    }

    #[must_use]
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// The job object of this engine and every process it starts, for reading
    /// their CPU time.
    #[cfg(windows)]
    #[must_use]
    pub fn job(&self) -> std::os::windows::io::BorrowedHandle<'_> {
        // SAFETY: the containment owns the job handle until it is dropped with
        // this process, which the borrow cannot outlive.
        unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(self.containment.job) }
    }

    /// The line and its newline go in one write, so the engine never sees half
    /// a command.
    async fn send(&mut self, line: &str) -> Result<(), UciError> {
        tracing::trace!(target: "uci", direction = "send", "{line}");
        self.record(">", line);
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        self.stdin.send(bytes)
    }

    /// Read the next line. The deadline `until` is judged by when the line
    /// arrived: one that came in time is in time however late the harness reads
    /// it. At end of stream the error names the exit status, if the engine is
    /// reaped in time.
    async fn read_line_until(
        &mut self,
        until: Instant,
        timeout_err: UciError,
    ) -> Result<ArrivedLine, UciError> {
        let event = match self.lines.try_recv() {
            Ok(event) => event,
            Err(mpsc::error::TryRecvError::Disconnected) => {
                return Err(self.terminated_error().await);
            }
            Err(mpsc::error::TryRecvError::Empty) => {
                let Some(remaining) = until.checked_duration_since(Instant::now()) else {
                    return Err(timeout_err);
                };
                match timeout(remaining, self.lines.recv()).await {
                    Err(_elapsed) => return Err(timeout_err),
                    Ok(None) => return Err(self.terminated_error().await),
                    Ok(Some(event)) => event,
                }
            }
        };
        self.last_consumed = Instant::now();
        match event {
            PipeEvent::Line(line) => {
                if line.arrived > until {
                    self.record("<", &line.text);
                    self.late_line = Some(line);
                    return Err(timeout_err);
                }
                tracing::trace!(target: "uci", direction = "recv", "{}", line.text);
                self.record("<", &line.text);
                Ok(line)
            }
            PipeEvent::Overlong { bytes } => {
                // One bad line fails one read. The reader thread has skipped it
                // and reads on, so the engine still answers `stop`, `isready`
                // and `quit`.
                self.record("<", &format!("[{bytes}-byte line discarded]"));
                Err(overlong_error())
            }
            PipeEvent::Eof => Err(self.terminated_error().await),
            PipeEvent::Failed(error) => Err(error),
        }
    }

    /// Stdout closes when the engine exits, so wait briefly for its exit
    /// status. The wait is short because a stuck engine must not stall the
    /// harness.
    async fn terminated_error(&mut self) -> UciError {
        match timeout(TERMINATION_REAP_GRACE, self.child.wait()).await {
            Ok(Ok(status)) => UciError::TerminatedWithStatus(status.to_string()),
            Ok(Err(error)) => UciError::Io(error),
            Err(_elapsed) => UciError::Terminated,
        }
    }
}

fn overlong_error() -> UciError {
    UciError::Protocol(format!(
        "protocol line exceeds {MAX_PROTOCOL_LINE_BYTES} bytes"
    ))
}

fn charged_elapsed(start: Instant, arrived: Instant) -> Duration {
    arrived.saturating_duration_since(start)
}

/// A protocol line and the instant its newline arrived.
#[derive(Debug)]
struct ArrivedLine {
    text: String,
    arrived: Instant,
}

#[derive(Debug)]
enum PipeEvent {
    Line(ArrivedLine),
    /// A line over [`MAX_PROTOCOL_LINE_BYTES`], skipped to its newline.
    Overlong {
        bytes: usize,
    },
    Eof,
    /// The pipe cannot be read; nothing more follows.
    Failed(UciError),
}

/// When one command's write completed; empty until then. Each command has its
/// own, because the next one can be queued before this one is written.
type WriteStamp = Arc<OnceLock<Instant>>;

/// The game task's end of the engine's stdin; a writer thread has the pipe.
struct PipeWriter {
    commands: std::sync::mpsc::Sender<(Vec<u8>, WriteStamp)>,
    /// The stamp of the last command queued.
    last: WriteStamp,
    /// The failed write that ended the writer thread.
    failed: Arc<Mutex<Option<(std::io::ErrorKind, String)>>>,
}

impl PipeWriter {
    /// Queue one command. Once a write has failed, every send returns its
    /// error.
    fn send(&mut self, bytes: Vec<u8>) -> Result<(), UciError> {
        if let Some(error) = self.failure() {
            return Err(error);
        }
        self.last = WriteStamp::default();
        self.commands
            .send((bytes, Arc::clone(&self.last)))
            .map_err(|_| {
                self.failure().unwrap_or_else(|| {
                    UciError::Io(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
                })
            })
    }

    fn failure(&self) -> Option<UciError> {
        let failed = self.failed.lock().ok()?;
        let (kind, message) = failed.as_ref()?;
        Some(UciError::Io(std::io::Error::new(*kind, message.clone())))
    }

    /// When the last command's write completed, if it has.
    fn last_written(&self) -> Option<Instant> {
        self.last.get().copied()
    }
}

/// Writer thread for the engine's stdin. A pipe write blocks while the engine
/// does not read. On Windows the async runtime would also pass every write and
/// flush to its thread pool, one more wake-up before the engine sees its
/// command.
fn spawn_pipe_writer(stdin: ChildStdin) -> Result<PipeWriter, UciError> {
    #[cfg(unix)]
    let mut file = std::fs::File::from(stdin.into_owned_fd()?);
    #[cfg(windows)]
    let mut file = std::fs::File::from(stdin.into_owned_handle()?);
    let (commands, receiver) = std::sync::mpsc::channel::<(Vec<u8>, WriteStamp)>();
    let failed = Arc::new(Mutex::new(None));
    let thread_failed = Arc::clone(&failed);
    std::thread::Builder::new()
        .name("uci-stdin".into())
        .spawn(move || {
            use std::io::Write;
            for (bytes, written) in receiver {
                if let Err(error) = file.write_all(&bytes) {
                    if let Ok(mut failed) = thread_failed.lock() {
                        *failed = Some((error.kind(), error.to_string()));
                    }
                    return;
                }
                let _ = written.set(Instant::now());
            }
        })?;
    Ok(PipeWriter {
        commands,
        last: WriteStamp::default(),
        failed,
    })
}

/// Reader thread for the engine's stdout. Blocked in `read`, it wakes when the
/// engine writes, whatever the async runtime is doing, so its stamp is the
/// line's arrival. It ends when the pipe closes.
fn spawn_pipe_reader(stdout: ChildStdout) -> Result<mpsc::UnboundedReceiver<PipeEvent>, UciError> {
    #[cfg(unix)]
    let file = std::fs::File::from(stdout.into_owned_fd()?);
    #[cfg(windows)]
    let file = std::fs::File::from(stdout.into_owned_handle()?);
    let (sender, receiver) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("uci-stdout".into())
        .spawn(move || read_pipe(std::io::BufReader::new(file), &sender))?;
    Ok(receiver)
}

fn read_pipe(mut reader: impl std::io::BufRead, sender: &mpsc::UnboundedSender<PipeEvent>) {
    loop {
        let event = match read_bounded_line(&mut reader) {
            Ok(Some(RawLine::Text(text))) => PipeEvent::Line(ArrivedLine {
                text,
                arrived: Instant::now(),
            }),
            Ok(Some(RawLine::Overlong(bytes))) => PipeEvent::Overlong { bytes },
            Ok(None) => PipeEvent::Eof,
            Err(error) => PipeEvent::Failed(error.into()),
        };
        let last = matches!(event, PipeEvent::Eof | PipeEvent::Failed(_));
        // A closed receiver means the engine handle is gone.
        if sender.send(event).is_err() || last {
            return;
        }
    }
}

#[derive(Debug)]
enum RawLine {
    Text(String),
    /// Too long; this many bytes were skipped.
    Overlong(usize),
}

/// Read one line without its newline; `None` is the end of the stream. A line
/// over [`MAX_PROTOCOL_LINE_BYTES`] is consumed but not kept.
fn read_bounded_line(reader: &mut impl std::io::BufRead) -> std::io::Result<Option<RawLine>> {
    let mut bytes = Vec::new();
    // Once the line is too long, its bytes are counted, not kept.
    let mut skipped: Option<usize> = None;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(match skipped {
                Some(count) => Some(RawLine::Overlong(count)),
                None if bytes.is_empty() => None,
                None => Some(RawLine::Text(String::from_utf8_lossy(&bytes).into_owned())),
            });
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map_or(available.len(), |index| index + 1);
        let content = if newline.is_some() { take - 1 } else { take };
        if skipped.is_none() && bytes.len().saturating_add(content) > MAX_PROTOCOL_LINE_BYTES {
            skipped = Some(bytes.len());
            bytes = Vec::new();
        }
        match &mut skipped {
            Some(count) => *count = count.saturating_add(content),
            None => bytes.extend_from_slice(&available[..content]),
        }
        reader.consume(take);
        if newline.is_some() {
            if let Some(count) = skipped {
                return Ok(Some(RawLine::Overlong(count)));
            }
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
            return Ok(Some(RawLine::Text(
                String::from_utf8_lossy(&bytes).into_owned(),
            )));
        }
    }
}

async fn drain_stderr(mut stderr: tokio::process::ChildStderr, tail: Arc<Mutex<VecDeque<String>>>) {
    let mut buffer = [0_u8; 4096];
    let mut line = Vec::new();
    let mut truncated = false;
    while let Ok(count) = stderr.read(&mut buffer).await {
        if count == 0 {
            if !line.is_empty() || truncated {
                push_stderr(&tail, &line, truncated);
            }
            break;
        }
        for byte in &buffer[..count] {
            if *byte == b'\n' {
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                push_stderr(&tail, &line, truncated);
                line.clear();
                truncated = false;
            } else if line.len() < MAX_STDERR_LINE_BYTES {
                line.push(*byte);
            } else {
                truncated = true;
            }
        }
    }
}

fn push_stderr(tail: &Arc<Mutex<VecDeque<String>>>, line: &[u8], truncated: bool) {
    if let Ok(mut tail) = tail.lock() {
        if tail.len() >= STDERR_CAP {
            tail.pop_front();
        }
        let mut text = String::from_utf8_lossy(line).into_owned();
        if truncated {
            text.push_str("...[truncated]");
        }
        tail.push_back(text);
    }
}

/// The kernel's CPU bit mask for an enforced allocation, built before the fork
/// because the child may not allocate. `None` leaves the inherited mask.
#[cfg(target_os = "linux")]
fn start_mask(cpus: &CpuAllocation) -> Option<Vec<libc::c_ulong>> {
    let CpuAllocation::Enforced(cpus) = cpus else {
        return None;
    };
    const BITS: usize = libc::c_ulong::BITS as usize;
    let highest = cpus.iter().map(|cpu| cpu.number as usize).max()?;
    let mut mask = vec![0; highest / BITS + 1];
    for cpu in cpus {
        mask[cpu.number as usize / BITS] |= 1 << (cpu.number as usize % BITS);
    }
    Some(mask)
}

#[cfg(unix)]
struct ProcessContainment {
    process_group: i32,
}

#[cfg(unix)]
impl ProcessContainment {
    fn attach(child: &Child) -> Result<Self, UciError> {
        let process_group = child.id().ok_or(UciError::Terminated)? as i32;
        #[cfg(target_os = "macos")]
        engine_guard()?.watch(process_group)?;
        Ok(Self { process_group })
    }

    fn terminate(&self) {
        // SAFETY: a negative PID targets this engine's process group.
        unsafe { libc::kill(-self.process_group, libc::SIGKILL) };
    }
}

#[cfg(unix)]
impl Drop for ProcessContainment {
    fn drop(&mut self) {
        self.terminate();
        #[cfg(target_os = "macos")]
        if let Ok(guard) = engine_guard() {
            guard.release(self.process_group);
        }
    }
}

/// The guard of all engines, started with the first one.
#[cfg(target_os = "macos")]
fn engine_guard() -> Result<&'static crate::engine_guard::EngineGuard, UciError> {
    static GUARD: OnceLock<Result<crate::engine_guard::EngineGuard, std::io::ErrorKind>> =
        OnceLock::new();
    GUARD
        .get_or_init(|| crate::engine_guard::EngineGuard::start().map_err(|error| error.kind()))
        .as_ref()
        .map_err(|kind| UciError::Io(std::io::Error::from(*kind)))
}

#[cfg(unix)]
fn process_alive_platform(pid: u32) -> bool {
    // SAFETY: signal zero performs existence/permission checking only.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[cfg(windows)]
struct ProcessContainment {
    job: windows_sys::Win32::Foundation::HANDLE,
}

// SAFETY: the job handle has no thread affinity, and Drop closes it once.
#[cfg(windows)]
unsafe impl Send for ProcessContainment {}

#[cfg(windows)]
impl ProcessContainment {
    fn attach(child: &Child) -> Result<Self, UciError> {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };

        // SAFETY: handles are checked and closed on every branch.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(UciError::Io(std::io::Error::last_os_error()));
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of!(limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) == 0
            {
                windows_sys::Win32::Foundation::CloseHandle(job);
                return Err(UciError::Io(std::io::Error::last_os_error()));
            }
            let process = OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_TERMINATE,
                0,
                child.id().ok_or(UciError::Terminated)?,
            );
            if process.is_null() {
                windows_sys::Win32::Foundation::CloseHandle(job);
                return Err(UciError::Io(std::io::Error::last_os_error()));
            }
            let assigned = AssignProcessToJobObject(job, process);
            windows_sys::Win32::Foundation::CloseHandle(process);
            if assigned == 0 {
                windows_sys::Win32::Foundation::CloseHandle(job);
                return Err(UciError::Io(std::io::Error::last_os_error()));
            }
            Ok(Self { job })
        }
    }

    fn resume(&self, child: &Child) -> Result<(), UciError> {
        // The runtime does not expose the suspended thread, so ntdll resumes
        // the whole process.
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn NtResumeProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
        }
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
        // SAFETY: the process handle is checked, used once and closed.
        unsafe {
            let process = OpenProcess(
                PROCESS_SUSPEND_RESUME,
                0,
                child.id().ok_or(UciError::Terminated)?,
            );
            if process.is_null() {
                return Err(UciError::Io(std::io::Error::last_os_error()));
            }
            let status = NtResumeProcess(process);
            windows_sys::Win32::Foundation::CloseHandle(process);
            if status < 0 {
                return Err(UciError::Io(std::io::Error::from_raw_os_error(status)));
            }
            Ok(())
        }
    }

    fn terminate(&self) {
        // SAFETY: this object owns the job until Drop.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessContainment {
    fn drop(&mut self) {
        // KILL_ON_JOB_CLOSE ends every descendant still in the job.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.job) };
    }
}

#[cfg(windows)]
fn process_alive_platform(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
    const SYNCHRONIZE: u32 = 0x0010_0000;
    // SAFETY: handle is checked and closed exactly once.
    unsafe {
        let process = OpenProcess(SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return false;
        }
        let result = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
        CloseHandle(process);
        result
    }
}

#[cfg(windows)]
fn install_process_tree_guard_platform() -> Result<(), UciError> {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: the job is configured before this process joins it, and its
    // handle is closed on every failure.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(UciError::Io(std::io::Error::last_os_error()));
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::addr_of!(limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(job, GetCurrentProcess()) == 0
        {
            windows_sys::Win32::Foundation::CloseHandle(job);
            return Err(UciError::Io(std::io::Error::last_os_error()));
        }
        // The handle stays open: closing it would kill this process. The system
        // closes it at exit, which ends every descendant.
        Ok(())
    }
}

#[cfg(not(windows))]
fn install_process_tree_guard_platform() -> Result<(), UciError> {
    Ok(())
}

#[cfg(test)]
mod clock_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn a_line_is_stamped_when_it_arrives_not_when_it_is_read() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let before = Instant::now();
        read_pipe(
            std::io::Cursor::new(b"info depth 1\nbestmove e2e4\r\n".to_vec()),
            &sender,
        );
        let after = Instant::now();
        // The events are taken later than `after`, so a stamp made then would
        // fail.
        let mut lines = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            lines.push(event);
        }
        let PipeEvent::Line(bestmove) = &lines[1] else {
            panic!("{lines:?}");
        };
        assert_eq!(bestmove.text, "bestmove e2e4");
        assert!(bestmove.arrived >= before && bestmove.arrived <= after);
        assert!(matches!(lines[2], PipeEvent::Eof));
    }

    #[test]
    fn an_overlong_line_is_a_protocol_error_not_a_hang() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        read_pipe(
            std::io::Cursor::new(vec![b'x'; MAX_PROTOCOL_LINE_BYTES + 1]),
            &sender,
        );
        assert!(matches!(
            receiver.try_recv(),
            Ok(PipeEvent::Overlong { bytes }) if bytes == MAX_PROTOCOL_LINE_BYTES + 1
        ));
        assert!(matches!(receiver.try_recv(), Ok(PipeEvent::Eof)));
    }

    #[test]
    fn the_reader_skips_an_overlong_line_and_keeps_delivering_the_next_ones() {
        // A small buffer, so that the long line spans many refills.
        let mut input = b"info depth 1\n".to_vec();
        input.extend(vec![b'x'; MAX_PROTOCOL_LINE_BYTES * 2]);
        input.extend(b"\r\nbestmove e2e4\n");
        let (sender, mut receiver) = mpsc::unbounded_channel();
        read_pipe(
            std::io::BufReader::with_capacity(4096, std::io::Cursor::new(input)),
            &sender,
        );
        let mut events = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            events.push(event);
        }
        assert!(
            matches!(&events[..], [
                PipeEvent::Line(first),
                PipeEvent::Overlong { .. },
                PipeEvent::Line(last),
                PipeEvent::Eof,
            ] if first.text == "info depth 1" && last.text == "bestmove e2e4"),
            "{events:?}"
        );
        assert!(overlong_error().to_string().contains("exceeds"));
    }

    #[test]
    fn charged_search_time_is_independent_of_a_mid_search_wall_clock_jump() {
        let start = Instant::now();
        let read_finished = start + Duration::from_millis(42);
        let wall_before = UNIX_EPOCH + Duration::from_secs(2_000_000_000);
        let wall_after = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        assert!(
            wall_after < wall_before,
            "fixture represents a backward jump"
        );
        assert_eq!(
            charged_elapsed(start, read_finished),
            Duration::from_millis(42)
        );
    }
}

#[cfg(test)]
mod ponder_tests {
    use super::*;

    /// A process whose output is one `bestmove`, stamped `arrived`. `sort`
    /// reads until its input closes, so it takes every command it is sent.
    async fn answering(arrived: Instant) -> EngineProcess {
        let mut engine = EngineProcess::spawn(SpawnOptions::new("sort"))
            .await
            .unwrap();
        let (sender, lines) = mpsc::unbounded_channel();
        let text = "bestmove e2e4 ponder e7e5".to_owned();
        sender
            .send(PipeEvent::Line(ArrivedLine { text, arrived }))
            .unwrap();
        engine.lines = lines;
        engine
    }

    /// Whether the answer was early is a matter of when it arrived, not of
    /// whether the harness had read it when it sent the command.
    #[tokio::test]
    async fn a_bestmove_is_early_when_it_arrived_before_the_command() {
        const DEADLINE: Duration = Duration::from_secs(60);
        // (seconds from now, read before the command, early)
        for (offset, read, early) in [(0, true, true), (0, false, true), (30, false, false)] {
            let arrived = Instant::now() + Duration::from_secs(offset);
            let case = format!("arrived in {offset} s, read before: {read}");

            let mut engine = answering(arrived).await;
            assert!(!read || engine.ponder_answered());
            let output = engine.ponderhit(DEADLINE, |_| {}).await.unwrap();
            assert_eq!(output.best_move, "e2e4", "{case}");
            assert_eq!(output.elapsed.is_zero(), early, "{case}");
            assert_eq!(engine.take_early_bestmove(), early, "hit, {case}");
            assert!(!engine.take_early_bestmove(), "taken once");

            let mut engine = answering(arrived).await;
            assert!(!read || engine.ponder_answered());
            engine.stop_ponder(DEADLINE).await.unwrap();
            assert_eq!(engine.take_early_bestmove(), early, "miss, {case}");
        }
    }

    /// The gap runs from one write to the other. An engine that misses its
    /// deadline keeps it, and one that had already answered has none.
    #[tokio::test]
    async fn a_ponderhit_keeps_its_gap_from_the_write_of_go_ponder() {
        let position = UciPosition::StartPos { moves: Vec::new() };
        let go = GoLimits::MoveTime(Duration::from_secs(1));
        let far = Instant::now() + Duration::from_secs(30);
        for (arrived, deadline, answers) in [
            (Some(far), Duration::from_secs(60), true),
            (None, Duration::from_millis(50), false),
        ] {
            let mut engine = answering(far).await;
            let (sender, silent) = mpsc::unbounded_channel();
            if arrived.is_none() {
                engine.lines = silent;
            }
            engine.start_ponder(&position, &go).await.unwrap();
            let written = Arc::clone(&engine.ponder_written);
            while written.get().is_none() {
                tokio::task::yield_now().await;
            }
            let written = *written.get().unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
            let before = Instant::now();
            let result = engine.ponderhit(deadline, |_| {}).await;
            let after = Instant::now();
            assert_eq!(result.is_ok(), answers);
            let gap = engine.take_search_timing().unwrap().ponder_gap.unwrap();
            assert!(gap >= before - written && gap <= after - written, "{gap:?}");
            drop(sender);
        }

        let mut engine = answering(Instant::now()).await;
        engine.start_ponder(&position, &go).await.unwrap();
        engine
            .ponderhit(Duration::from_secs(60), |_| {})
            .await
            .unwrap();
        assert_eq!(engine.take_search_timing().unwrap().ponder_gap, None);
    }
}

#[cfg(test)]
mod termination_tests {
    use super::*;

    /// The exit status tells an engine that failed from a pipe that closed for
    /// another reason.
    #[tokio::test]
    async fn eof_reports_the_child_exit_status() {
        #[cfg(windows)]
        let options = SpawnOptions {
            path: std::path::PathBuf::from("cmd.exe"),
            args: vec![
                "/D".into(),
                "/S".into(),
                "/C".into(),
                "set /p line= & exit /b 7".into(),
            ],
            ..SpawnOptions::default()
        };
        #[cfg(not(windows))]
        let options = SpawnOptions {
            path: std::path::PathBuf::from("sh"),
            args: vec!["-c".into(), "read line; exit 7".into()],
            ..SpawnOptions::default()
        };

        let mut engine = EngineProcess::spawn(options).await.expect("spawn fixture");
        let error = engine
            .handshake(Duration::from_secs(5))
            .await
            .expect_err("the fixture exits during the handshake");
        match error {
            UciError::TerminatedWithStatus(status) => {
                assert!(status.contains('7'), "exit status not reported: {status}");
            }
            other => panic!("expected the exit status, got: {other}"),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod start_tests {
    use super::*;

    /// The last CPU this process may use.
    fn last_allowed_cpu() -> u32 {
        // SAFETY: a zeroed set is empty, and the call fills a live, sized one.
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::cpu_set_t>();
        assert_eq!(unsafe { libc::sched_getaffinity(0, size, &mut set) }, 0);
        (0..libc::CPU_SETSIZE as usize)
            .rev()
            .find(|cpu| unsafe { libc::CPU_ISSET(*cpu, &set) })
            .expect("some CPU is allowed") as u32
    }

    /// The engine prints its own mask as its first act, and nothing but the
    /// spawn itself has set one.
    #[tokio::test]
    async fn an_engine_starts_under_its_mask() {
        let mut options = SpawnOptions::new("/bin/sh");
        options.args = vec![
            "-c".into(),
            "grep Cpus_allowed_list /proc/$$/status; echo uciok; cat >/dev/null".into(),
        ];
        let cpu = last_allowed_cpu();
        let cpus = CpuAllocation::Enforced(vec![cpu.into()]);
        let Ok(mut engine) = EngineProcess::spawn_with(options, &cpus, |_| Ok(())).await else {
            panic!("the engine did not start");
        };
        engine.handshake(Duration::from_secs(10)).await.unwrap();
        let expected = format!("< Cpus_allowed_list:\t{cpu}");
        assert!(
            engine.transcript().contains(&expected),
            "{expected:?} is not in {:?}",
            engine.transcript()
        );
        let _ = engine.kill().await;
    }

    /// The kernel refuses a mask without a CPU of this host. The step that
    /// applies the mask names the reason, not the spawn.
    #[tokio::test]
    async fn a_refused_mask_is_left_to_the_step_before_the_start() {
        let mut options = SpawnOptions::new("/bin/sh");
        options.args = vec!["-c".into(), "cat >/dev/null".into()];
        let cpus = CpuAllocation::Enforced(vec![100_000.into()]);
        let refused = EngineProcess::spawn_with(options, &cpus, |_| Err("no such CPU".into()));
        assert!(matches!(
            refused.await,
            Err(SpawnError::BeforeStart(reason)) if reason == "no such CPU"
        ));
    }
}
