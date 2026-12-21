//! Durable cohort NPS read: `nps --dir`. Every search is journaled in
//! `searches.jsonl` as it completes, but a cycle counts only once all its
//! searches are in. An interrupted cycle is run again whole, and its earlier
//! searches count nowhere. A completed read is extended by asking for more
//! cycles.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use colosseum_application::{
    ApplicationError, CpuAllocation, LogicalCpuId, NpsEngineCycle, NpsExperimentDesign,
    NpsExperimentParticipant, NpsExperimentReport, NpsMeasuredSample, NpsProgress, PortFuture,
    RunNps, nps_pass_schedule, summarize_nps,
};
use colosseum_engine::host_load::{
    EngineRegistry, LoadFigures, LoadGroup, LoadShare, RegisteredProcess,
};
use colosseum_uci::AffinityUciSessionFactory;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::composition::shared::{MachineOutput, executable_sha256, print_json};
use crate::digest::hex;
use crate::host_load::{HostLoadReport, HostLoadRun, load_groups};
use crate::run_directory::{RunDirectoryOutcome, RunDirectoryPreview};
use crate::{Cancellation, OfficialSample, ResolvedConfig, RunDirectory, RunRecorder, RunStatus};

/// Journal of every search, one JSON object per line.
pub(crate) const SEARCH_JOURNAL: &str = "searches.jsonl";
const LINE_VERSION: u32 = 1;

/// One journal line; `sha256` covers its other fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct JournalLine {
    v: u32,
    seq: u64,
    session: u32,
    sample: NpsMeasuredSample,
    sha256: String,
}

#[derive(Serialize)]
struct LineBody<'a> {
    v: u32,
    seq: u64,
    session: u32,
    sample: &'a NpsMeasuredSample,
}

fn line_sha256(seq: u64, session: u32, sample: &NpsMeasuredSample) -> String {
    hex(&Sha256::digest(
        serde_json::to_vec(&LineBody {
            v: LINE_VERSION,
            seq,
            session,
            sample,
        })
        .expect("a journal line is serializable"),
    ))
}

/// Busy share outside the run during one cycle: of the whole host, and of the
/// engines' pinned CPUs when they are pinned.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub(crate) struct NpsCycleLoad {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) max: Option<LoadShare>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) mean: Option<LoadShare>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pinned_max: Option<LoadShare>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pinned_mean: Option<LoadShare>,
}

/// A complete cycle: which session ran it, when, and the host's load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct NpsCycleRecord {
    pub(crate) cycle: u32,
    pub(crate) session: u32,
    pub(crate) started_unix_ms: u64,
    pub(crate) ended_unix_ms: u64,
    pub(crate) searches: u64,
    pub(crate) host_load: NpsCycleLoad,
    /// The engines of a loaded read's cycle, with their CPU and wall time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) engines: Vec<NpsEngineCycle>,
}

/// The engines of every complete cycle of a loaded read.
fn cycle_engines(cycles: &[NpsCycleRecord]) -> Vec<NpsEngineCycle> {
    cycles
        .iter()
        .flat_map(|cycle| cycle.engines.iter().cloned())
        .collect()
}

/// One invocation of the read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct NpsSessionRecord {
    pub(crate) session: u32,
    pub(crate) started_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ended_unix_ms: Option<u64>,
    /// The total number of cycles the session was asked to reach.
    pub(crate) cycles_target: u32,
    /// Each build's SHA-256 at the session's end, in participant order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) sha256_end: Vec<String>,
    /// A build's bytes changed during the session.
    #[serde(default)]
    pub(crate) bytes_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
struct NpsCheckpoint {
    sessions: Vec<NpsSessionRecord>,
    cycles: Vec<NpsCycleRecord>,
    /// The journal lines this checkpoint covers.
    journal_lines: u64,
}

struct LoadedJournal {
    lines: Vec<JournalLine>,
    /// Bytes after the last complete line, left by a hard stop.
    torn_bytes: u64,
}

fn load_journal(root: &Path) -> Result<LoadedJournal, String> {
    let path = root.join(SEARCH_JOURNAL);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    let complete = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |last| last + 1);
    let mut lines = Vec::new();
    for (index, text) in bytes[..complete]
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .enumerate()
    {
        let line: JournalLine = serde_json::from_slice(text).map_err(|error| {
            format!("{SEARCH_JOURNAL} line {} is unreadable: {error}", index + 1)
        })?;
        if line.v != LINE_VERSION
            || line.seq != index as u64 + 1
            || line.sha256 != line_sha256(line.seq, line.session, &line.sample)
        {
            return Err(format!(
                "{SEARCH_JOURNAL} line {} fails its sequence or checksum",
                index + 1
            ));
        }
        lines.push(line);
    }
    Ok(LoadedJournal {
        lines,
        torn_bytes: (bytes.len() - complete) as u64,
    })
}

/// The searches that count, each from the session that completed its cycle, and
/// the number of searches that do not.
fn counted_samples(
    journal: &LoadedJournal,
    checkpoint: &NpsCheckpoint,
    participants: &[NpsExperimentParticipant],
    design: &NpsExperimentDesign,
) -> Result<(Vec<NpsMeasuredSample>, usize), String> {
    if (journal.lines.len() as u64) < checkpoint.journal_lines {
        return Err(format!(
            "{SEARCH_JOURNAL} holds {} searches; its checkpoint covers {}",
            journal.lines.len(),
            checkpoint.journal_lines
        ));
    }
    let mut counted = Vec::new();
    let mut abandoned = 0;
    for line in &journal.lines {
        let complete = checkpoint.cycles.iter().any(|cycle| {
            cycle.cycle == line.sample.schedule.cycle && cycle.session == line.session
        });
        if line.sample.schedule.warmup {
            continue;
        }
        if complete {
            counted.push(line.sample.clone());
        } else {
            abandoned += 1;
        }
    }
    for cycle in &checkpoint.cycles {
        let expected = nps_pass_schedule(participants, design, false, cycle.cycle)
            .map_err(|error| error.to_string())?
            .len();
        let found = counted
            .iter()
            .filter(|sample| sample.schedule.cycle == cycle.cycle)
            .count();
        if found != expected {
            return Err(format!(
                "cycle {} is complete in the checkpoint, but {SEARCH_JOURNAL} holds {found} of its {expected} searches",
                cycle.cycle + 1
            ));
        }
    }
    Ok((counted, abandoned))
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

pub(crate) struct DurableRead {
    pub(crate) root: PathBuf,
    pub(crate) restart: bool,
    pub(crate) resolved: ResolvedConfig,
    pub(crate) participants: Vec<NpsExperimentParticipant>,
    pub(crate) design: NpsExperimentDesign,
    pub(crate) cycles: u32,
    pub(crate) bootstrap_samples: u32,
    pub(crate) self_tolerance_percent: Option<f64>,
    pub(crate) idle_window: Duration,
    pub(crate) positions_file: Option<PathBuf>,
    pub(crate) machine: bool,
    pub(crate) cancellation: Cancellation,
}

/// A durable read as `--json` and `status` report it.
#[derive(Debug, Serialize)]
pub(crate) struct NpsReadOutput {
    pub(crate) run_directory: PathBuf,
    pub(crate) cycles_target: u32,
    pub(crate) report: NpsExperimentReport,
    pub(crate) cycles: Vec<NpsCycleRecord>,
    pub(crate) sessions: Vec<NpsSessionRecord>,
    /// Searches of cycles no session completed; no figure includes them.
    pub(crate) abandoned_searches: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) host_load: Option<HostLoadReport>,
}

struct CycleStart {
    unix_ms: u64,
    figures: Vec<LoadFigures>,
}

struct DurableProgress {
    directory: Arc<RunDirectory>,
    journal: Mutex<(File, u64)>,
    checkpoint: Mutex<NpsCheckpoint>,
    recorder: Mutex<Option<RunRecorder>>,
    host_load: Arc<HostLoadRun>,
    pinned_group: bool,
    session: u32,
    started: Mutex<Option<CycleStart>>,
    /// The searches of completed cycles; `pending` holds the current cycle's.
    counted: Mutex<Vec<NpsMeasuredSample>>,
    pending: Mutex<Vec<NpsMeasuredSample>>,
    participants: Vec<NpsExperimentParticipant>,
    design: NpsExperimentDesign,
    cycles_target: u32,
    machine: bool,
    cancellation: Cancellation,
}

fn infrastructure(operation: &str, error: impl std::fmt::Display) -> ApplicationError {
    ApplicationError::InfrastructureFault {
        operation: operation.into(),
        message: error.to_string(),
    }
}

impl DurableProgress {
    fn write_checkpoint(&self, checkpoint: &NpsCheckpoint) -> Result<(), ApplicationError> {
        self.directory
            .write_checkpoint(checkpoint)
            .map_err(|error| infrastructure("write nps checkpoint", error))
    }

    fn cycle_line(&self, record: &NpsCycleRecord, report: &NpsExperimentReport) -> String {
        let row = report
            .cycle_table
            .iter()
            .find(|row| row.cycle == record.cycle);
        let arms = row.map_or_else(String::new, |row| {
            row.arms
                .iter()
                .map(|arm| {
                    format!(
                        "{} {} NPS ({:+.2}%)",
                        arm.arm,
                        thousands(arm.rate_nps),
                        100.0 * arm.deviation
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        });
        let unconfirmed = row.map_or(0, |row| {
            row.builds
                .iter()
                .map(|build| build.node_reports.unconfirmed())
                .sum::<u64>()
        });
        let divergence = report
            .divergence
            .arms
            .iter()
            .map(|arm| format!("{} {}", arm.arm, arm.repeats_differing))
            .chain(
                report
                    .contrasts
                    .first()
                    .map(|contrast| format!("between arms {}", contrast.positions_differing)),
            )
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "cycle {} of {}: {arms}; host outside the run {}; node counts short or missing {unconfirmed}; differing searches {divergence}",
            record.cycle + 1,
            self.cycles_target,
            load_text(&record.host_load)
        )
    }
}

impl NpsProgress for DurableProgress {
    fn pass_started(
        &self,
        warmup: bool,
        _cycle: u32,
    ) -> PortFuture<'_, Result<(), ApplicationError>> {
        Box::pin(async move {
            if !warmup {
                self.host_load.begin_game(0);
                if self.pinned_group {
                    self.host_load.begin_game(1);
                }
                *self.started.lock().map_err(|_| lock_poisoned())? = Some(CycleStart {
                    unix_ms: unix_ms(),
                    figures: self.host_load.current_figures(),
                });
                self.pending.lock().map_err(|_| lock_poisoned())?.clear();
            }
            Ok(())
        })
    }

    fn search_completed(
        &self,
        sample: &NpsMeasuredSample,
    ) -> PortFuture<'_, Result<(), ApplicationError>> {
        let sample = sample.clone();
        Box::pin(async move {
            {
                let mut journal = self.journal.lock().map_err(|_| lock_poisoned())?;
                let seq = journal.1 + 1;
                let line = JournalLine {
                    v: LINE_VERSION,
                    seq,
                    session: self.session,
                    sha256: line_sha256(seq, self.session, &sample),
                    sample: sample.clone(),
                };
                let mut bytes = serde_json::to_vec(&line).expect("a journal line is serializable");
                bytes.push(b'\n');
                journal
                    .0
                    .write_all(&bytes)
                    .and_then(|()| journal.0.flush())
                    .map_err(|error| infrastructure("append nps journal", error))?;
                journal.1 = seq;
            }
            if !sample.schedule.warmup {
                self.pending
                    .lock()
                    .map_err(|_| lock_poisoned())?
                    .push(sample);
            }
            self.cancellation.record_committed_unit();
            Ok(())
        })
    }

    fn pass_completed(
        &self,
        warmup: bool,
        cycle: u32,
        engines: &[NpsEngineCycle],
    ) -> PortFuture<'_, Result<(), ApplicationError>> {
        let engines = engines.to_vec();
        Box::pin(async move {
            if warmup {
                return Ok(());
            }
            let start = self
                .started
                .lock()
                .map_err(|_| lock_poisoned())?
                .take()
                .ok_or_else(|| infrastructure("nps cycle", "a cycle ended that never began"))?;
            let now = self.host_load.current_figures();
            let mean = |group: usize| {
                let (before, after) = (start.figures.get(group), now.get(group)?);
                let seconds = after.seconds - before.map_or(0.0, |figures| figures.seconds);
                let weighted = after.weighted_share_seconds
                    - before.map_or(0.0, |figures| figures.weighted_share_seconds);
                (seconds > 0.0).then(|| LoadShare::from_fraction(weighted / seconds))
            };
            let host_load = NpsCycleLoad {
                max: self.host_load.end_game(0),
                mean: mean(0),
                pinned_max: if self.pinned_group {
                    self.host_load.end_game(1)
                } else {
                    None
                },
                pinned_mean: if self.pinned_group { mean(1) } else { None },
            };
            let pending = std::mem::take(&mut *self.pending.lock().map_err(|_| lock_poisoned())?);
            let record = NpsCycleRecord {
                cycle,
                session: self.session,
                started_unix_ms: start.unix_ms,
                ended_unix_ms: unix_ms(),
                searches: pending.len() as u64,
                host_load,
                engines,
            };
            let counted = {
                let mut counted = self.counted.lock().map_err(|_| lock_poisoned())?;
                counted.extend(pending);
                counted.clone()
            };
            let (completed, engines) = {
                let mut checkpoint = self.checkpoint.lock().map_err(|_| lock_poisoned())?;
                checkpoint.cycles.push(record.clone());
                checkpoint.journal_lines = self.journal.lock().map_err(|_| lock_poisoned())?.1;
                self.write_checkpoint(&checkpoint)?;
                (
                    checkpoint.cycles.len() as u64,
                    cycle_engines(&checkpoint.cycles),
                )
            };
            if let Some(recorder) = self.recorder.lock().map_err(|_| lock_poisoned())?.as_mut() {
                recorder
                    .update_sample(OfficialSample {
                        committed_units: completed,
                        ..OfficialSample::default()
                    })
                    .map_err(|error| infrastructure("update nps run record", error))?;
            }
            // One bootstrap resample, as this line prints no interval.
            if let Ok(report) =
                summarize_nps(&self.design, &self.participants, &counted, &engines, 1)
            {
                let line = self.cycle_line(&record, &report);
                if self.machine {
                    eprintln!("{line}");
                } else {
                    println!("{line}");
                }
            }
            Ok(())
        })
    }

    fn stop_requested(&self) -> bool {
        self.cancellation.stopping()
    }
}

fn lock_poisoned() -> ApplicationError {
    infrastructure("nps read state", "a lock is poisoned")
}

/// A whole number with separators: `1,234,567`.
pub(crate) fn thousands(value: f64) -> String {
    let digits = format!("{:.0}", value.abs());
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if value < 0.0 && digits != "0" {
        format!("-{grouped}")
    } else {
        grouped
    }
}

fn share_text(share: Option<LoadShare>) -> String {
    share.map_or_else(
        || "n/a".into(),
        |share| format!("{:.1}%", 100.0 * share.fraction()),
    )
}

fn load_text(load: &NpsCycleLoad) -> String {
    let mut text = format!(
        "max {}, mean {}",
        share_text(load.max),
        share_text(load.mean)
    );
    if load.pinned_max.is_some() || load.pinned_mean.is_some() {
        text.push_str(&format!(
            " (pinned CPUs max {}, mean {})",
            share_text(load.pinned_max),
            share_text(load.pinned_mean)
        ));
    }
    text
}

/// The engines' pinned CPUs, when every build is pinned.
fn pinned_cpus(participants: &[NpsExperimentParticipant]) -> Option<Vec<LogicalCpuId>> {
    let mut cpus = Vec::new();
    for participant in participants {
        match &participant.participant.launch.allocated_cpus {
            CpuAllocation::Enforced(list) => cpus.extend(list.iter().copied()),
            CpuAllocation::Unrestricted | CpuAllocation::Advisory(_) => return None,
        }
    }
    cpus.sort_unstable();
    cpus.dedup();
    Some(cpus)
}

fn configuration(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("configuration error: {message}");
    ExitCode::from(2)
}

fn infrastructure_exit(operation: &str, error: impl std::fmt::Display) -> ExitCode {
    eprintln!("infrastructure error: {operation}: {error}");
    ExitCode::from(3)
}

/// What `--dir` would do with this read, for a dry run. With the same
/// configuration, `--cycles` resumes the read, extends it, only reports it, or
/// is refused because it would drop completed cycles.
pub(crate) fn preview_durable(
    root: &Path,
    resolved: &ResolvedConfig,
    restart: bool,
    cycles: u32,
) -> RunDirectoryPreview {
    let preview = RunDirectory::preview(root, resolved, restart);
    let Some(status) = preview
        .status
        .filter(|status| *status != RunStatus::Invalid)
    else {
        return preview;
    };
    let checkpoint = if root.join("checkpoint.json").exists()
        || root.join("checkpoint.previous.json").exists()
    {
        match RunDirectory::read_checkpoint_snapshot::<NpsCheckpoint>(root) {
            Ok(checkpoint) => checkpoint,
            Err(error) => {
                return RunDirectoryPreview {
                    outcome: RunDirectoryOutcome::Refused,
                    reason: Some(format!("its checkpoint cannot be read: {error}")),
                    ..preview
                };
            }
        }
    } else {
        NpsCheckpoint::default()
    };
    let completed = checkpoint.cycles.len() as u32;
    let (outcome, reason) = if cycles < completed {
        (
            RunDirectoryOutcome::Refused,
            format!(
                "the read already holds {completed} complete cycles; --cycles {cycles} would drop some"
            ),
        )
    } else if status != RunStatus::Completed {
        (
            RunDirectoryOutcome::Resume,
            format!(
                "the read holds {completed} of {cycles} complete cycles; an interrupted cycle is run again whole"
            ),
        )
    } else if cycles > completed {
        (
            RunDirectoryOutcome::Extend,
            format!(
                "the completed read holds {completed} cycles; {} more are run",
                cycles - completed
            ),
        )
    } else {
        (
            RunDirectoryOutcome::Report,
            format!(
                "the read already holds its {completed} cycles; nothing runs and its figures are reported"
            ),
        )
    };
    RunDirectoryPreview {
        outcome,
        reason: Some(reason),
        ..preview
    }
}

pub(crate) async fn run_durable(read: DurableRead) -> ExitCode {
    let opened = match RunDirectory::open_explicit(&read.root, &read.resolved, read.restart) {
        Ok(opened) => opened,
        Err(error) => return configuration(error),
    };
    if let Some(archived) = &opened.archived {
        eprintln!("archived previous run at {}", archived.display());
    }
    let resumed = opened.resumed;
    let directory = Arc::new(opened.directory);
    let root = directory.paths().root.clone();

    let mut checkpoint = if resumed
        && (root.join("checkpoint.json").exists() || root.join("checkpoint.previous.json").exists())
    {
        match directory.read_checkpoint::<NpsCheckpoint>() {
            Ok(checkpoint) => checkpoint,
            Err(error) => return infrastructure_exit("read nps checkpoint", error),
        }
    } else {
        NpsCheckpoint::default()
    };
    let journal = match load_journal(&root) {
        Ok(journal) => journal,
        Err(error) => return infrastructure_exit("read nps journal", error),
    };
    let (counted, _) =
        match counted_samples(&journal, &checkpoint, &read.participants, &read.design) {
            Ok(counted) => counted,
            Err(error) => return infrastructure_exit("read nps journal", error),
        };
    let completed = checkpoint.cycles.len() as u32;
    if read.cycles < completed {
        return configuration(format!(
            "the read already holds {completed} complete cycles; --cycles {} would drop some",
            read.cycles
        ));
    }

    let mut recorder = match if resumed {
        RunRecorder::extend(&directory)
    } else {
        RunRecorder::begin(&directory, "nps")
    } {
        Ok(recorder) => recorder,
        Err(error) => return infrastructure_exit("nps run record", error),
    };
    let session = checkpoint.sessions.len() as u32 + 1;
    if let Err(error) = recorder.set_workflow(json!({
        "positions_file": read.positions_file,
        "positions": read.design.positions.len(),
        "cycles_target": read.cycles,
        "cycles_complete": completed,
        "bootstrap_samples": read.bootstrap_samples,
        "session": session,
        "builds": read.participants.iter().map(|participant| json!({
            "arm": participant.arm,
            "build": participant.build,
            "sha256": participant.sha256,
        })).collect::<Vec<_>>(),
    })) {
        return infrastructure_exit("nps run record", error);
    }

    // Cut a torn last line before this session appends after it.
    let journal_path = root.join(SEARCH_JOURNAL);
    let journal_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&journal_path)
        .and_then(|file| {
            if journal.torn_bytes > 0 {
                let length = file.metadata()?.len() - journal.torn_bytes;
                file.set_len(length)?;
            }
            Ok(file)
        });
    let journal_file = match journal_file {
        Ok(file) => file,
        Err(error) => return infrastructure_exit("open nps journal", error),
    };

    checkpoint.sessions.push(NpsSessionRecord {
        session,
        started_unix_ms: unix_ms(),
        ended_unix_ms: None,
        cycles_target: read.cycles,
        sha256_end: Vec::new(),
        bytes_changed: false,
    });
    if let Err(error) = directory.write_checkpoint(&checkpoint) {
        return infrastructure_exit("write nps checkpoint", error);
    }

    let to_run = completed..read.cycles;
    // A read that already has its cycles runs nothing, so it needs no host
    // load.
    let pinned = pinned_cpus(&read.participants);
    let host_load = if to_run.is_empty() {
        None
    } else {
        let pinned_for_groups = pinned.clone();
        Some(
            HostLoadRun::begin_groups(
                move |topology, host| {
                    let mut groups = vec![LoadGroup {
                        covered_cpus: host.to_vec(),
                        slots: vec![0],
                    }];
                    if let Some(cpus) = pinned_for_groups {
                        let mut pinned = load_groups(&[Some(cpus)], topology, host);
                        if let Some(group) = pinned.pop() {
                            groups.push(LoadGroup {
                                covered_cpus: group.covered_cpus,
                                slots: vec![1],
                            });
                        }
                    }
                    groups
                },
                read.idle_window,
                recorder.earlier_host_load(),
                true,
            )
            .await,
        )
    };
    if let Some(host_load) = &host_load {
        if let Some(line) = host_load.start_line() {
            eprintln!("{line}");
        }
        if let Err(error) = recorder.attach_host_load(Arc::clone(host_load)) {
            return infrastructure_exit("nps run record", error);
        }
    }

    let registry = host_load
        .as_ref()
        .and_then(|host_load| host_load.registry());
    let factory = AffinityUciSessionFactory::new(crate::composition::nps::apply_nps_affinity)
        .with_spawn_observer(Arc::new(move |process, cpus| {
            if let Some(registry) = &registry {
                register(registry, process, cpus);
            }
        }));
    // The host is measured by now, and the engines are not started yet.
    if let Some(load) = &read.design.loaded
        && !to_run.is_empty()
    {
        crate::composition::nps::leave_measured_cores(load);
    }
    let checkpoint = Mutex::new(checkpoint);
    let progress = DurableProgress {
        directory: Arc::clone(&directory),
        journal: Mutex::new((journal_file, journal.lines.len() as u64)),
        checkpoint,
        recorder: Mutex::new(Some(recorder)),
        host_load: host_load
            .clone()
            .unwrap_or_else(|| Arc::new(HostLoadRun::not_measured())),
        pinned_group: pinned.is_some(),
        session,
        started: Mutex::new(None),
        counted: Mutex::new(counted),
        pending: Mutex::new(Vec::new()),
        participants: read.participants.clone(),
        design: read.design.clone(),
        cycles_target: read.cycles,
        machine: read.machine,
        cancellation: read.cancellation.clone(),
    };
    let outcome = RunNps::execute(
        &factory,
        &read.participants,
        &read.design,
        to_run.clone(),
        &progress,
    )
    .await;

    // Hash each build again: one that changed during the session is recorded.
    let sha256_end = read
        .participants
        .iter()
        .map(|participant| {
            executable_sha256(&participant.participant.launch.executable).unwrap_or_default()
        })
        .collect::<Vec<_>>();
    let bytes_changed = read
        .participants
        .iter()
        .zip(&sha256_end)
        .any(|(participant, now)| participant.sha256.as_deref() != Some(now.as_str()));
    let checkpoint = match progress.checkpoint.lock() {
        Ok(mut checkpoint) => {
            if let Some(last) = checkpoint.sessions.last_mut() {
                last.ended_unix_ms = Some(unix_ms());
                last.sha256_end = sha256_end;
                last.bytes_changed = bytes_changed;
            }
            checkpoint.journal_lines = progress.journal.lock().map_or(0, |journal| journal.1);
            checkpoint.clone()
        }
        Err(_) => return infrastructure_exit("nps read state", "a lock is poisoned"),
    };
    if let Err(error) = directory.write_checkpoint(&checkpoint) {
        return infrastructure_exit("write nps checkpoint", error);
    }
    let Some(mut recorder) = progress
        .recorder
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    else {
        return infrastructure_exit("nps run record", "the recorder is unavailable");
    };

    let counted = progress
        .counted
        .lock()
        .map(|counted| counted.clone())
        .unwrap_or_default();
    let (status, failure) = match &outcome {
        Err(error) => (
            RunStatus::Aborted,
            Some(format!("nps measurement failed: {error}")),
        ),
        Ok(_) if bytes_changed => (
            RunStatus::Invalid,
            Some(
                "a build's bytes changed during the read: its searches are not one build's".into(),
            ),
        ),
        Ok(outcome) if outcome.stopped => (RunStatus::Cancelled, None),
        Ok(_) => (RunStatus::Completed, None),
    };
    let report = match summarize_nps(
        &read.design,
        &read.participants,
        &counted,
        &cycle_engines(&checkpoint.cycles),
        read.bootstrap_samples,
    ) {
        Ok(report) => report,
        Err(error) => return infrastructure_exit("summarise nps read", error),
    };
    if let Err(error) = write_result(&root.join("result.json"), &report) {
        return infrastructure_exit("write nps result", error);
    }
    if let Err(error) = recorder.set_results(compact(&report)) {
        return infrastructure_exit("nps run record", error);
    }
    if let Err(error) = recorder.finish(status) {
        return infrastructure_exit("finish nps run record", error);
    }
    // After the record is closed, so that both hold the same figures.
    let host_report = host_load.as_ref().map(|host_load| host_load.report());
    let abandoned = load_journal(&root)
        .and_then(|journal| {
            counted_samples(&journal, &checkpoint, &read.participants, &read.design)
        })
        .map_or(0, |(_, abandoned)| abandoned);
    let output = NpsReadOutput {
        run_directory: root.clone(),
        cycles_target: read.cycles,
        report,
        cycles: checkpoint.cycles.clone(),
        sessions: checkpoint.sessions.clone(),
        abandoned_searches: abandoned,
        host_load: host_report,
    };
    if let Some(failure) = &failure {
        eprintln!("{failure}");
    }
    crate::composition::nps::self_pair_notes(&output.report, read.self_tolerance_percent);
    if read.machine {
        print_json(&MachineOutput::NpsRead { read: output });
    } else {
        println!("run directory: {}", root.display());
        for line in summary_lines(&output) {
            println!("{line}");
        }
    }
    match status {
        RunStatus::Cancelled => ExitCode::from(crate::composition::CANCELLED_EXIT_CODE),
        RunStatus::Completed => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

fn register(
    registry: &EngineRegistry,
    process: &colosseum_uci::EngineProcess,
    cpus: &CpuAllocation,
) {
    let Some(pid) = process.id() else {
        return;
    };
    if let Some(registered) = RegisteredProcess::open(
        pid,
        cpus,
        #[cfg(windows)]
        Some(process.job()),
    ) {
        registry.register(registered);
    }
}

/// The run record's results: figures only. The searches are in the journal and
/// the cycle table in `result.json`.
fn compact(report: &NpsExperimentReport) -> Value {
    json!({
        "cycles": report.cycles,
        "arms": report.arms,
        "contrasts": report.contrasts,
        "node_reports": report.node_reports,
        "divergence": report.divergence,
    })
}

fn write_result(path: &Path, report: &NpsExperimentReport) -> std::io::Result<()> {
    let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    file.write_all(&serde_json::to_vec_pretty(report).expect("an nps report is serializable"))?;
    file.sync_all()?;
    std::fs::rename(temporary, path)
}

/// A read's figures from its run directory alone, for `status`. Nothing is
/// written.
pub(crate) fn read_status(root: &Path) -> Result<NpsReadOutput, String> {
    let config: Value = serde_json::from_slice(
        &std::fs::read(root.join("resolved-config.json"))
            .map_err(|error| format!("cannot read the read's configuration: {error}"))?,
    )
    .map_err(|error| format!("the read's configuration is unreadable: {error}"))?;
    let participants: Vec<NpsExperimentParticipant> =
        serde_json::from_value(config["participants"].clone())
            .map_err(|error| format!("the read's participants are unreadable: {error}"))?;
    let design: NpsExperimentDesign = serde_json::from_value(config["design"].clone())
        .map_err(|error| format!("the read's design is unreadable: {error}"))?;
    let has_checkpoint =
        root.join("checkpoint.json").exists() || root.join("checkpoint.previous.json").exists();
    let checkpoint = if has_checkpoint {
        RunDirectory::read_checkpoint_snapshot::<NpsCheckpoint>(root)
            .map_err(|error| error.to_string())?
    } else {
        NpsCheckpoint::default()
    };
    let journal = load_journal(root)?;
    let (counted, abandoned) = counted_samples(&journal, &checkpoint, &participants, &design)?;
    let record = crate::RunRecord::read(root).map_err(|error| error.to_string())?;
    let bootstrap = record.workflow["bootstrap_samples"]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .unwrap_or(10_000);
    let cycles_target = record.workflow["cycles_target"]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(checkpoint.cycles.len() as u32);
    let engines = cycle_engines(&checkpoint.cycles);
    let report = summarize_nps(&design, &participants, &counted, &engines, bootstrap)
        .map_err(|error| error.to_string())?;
    Ok(NpsReadOutput {
        run_directory: root.to_path_buf(),
        cycles_target,
        report,
        cycles: checkpoint.cycles,
        sessions: checkpoint.sessions,
        abandoned_searches: abandoned,
        host_load: record
            .host_load
            .and_then(|value| serde_json::from_value(value).ok()),
    })
}

pub(crate) fn summary_lines(output: &NpsReadOutput) -> Vec<String> {
    let mut lines = crate::composition::nps::report_lines(&output.report);
    lines.push(format!(
        "cycles: {} complete of {}{}",
        output.report.cycles,
        output.cycles_target,
        if output.abandoned_searches > 0 {
            format!(
                "; {} searches of interrupted cycles count nowhere",
                output.abandoned_searches
            )
        } else {
            String::new()
        }
    ));
    for record in &output.cycles {
        let arms = output
            .report
            .cycle_table
            .iter()
            .find(|row| row.cycle == record.cycle)
            .map_or_else(String::new, |row| {
                row.arms
                    .iter()
                    .map(|arm| {
                        format!(
                            "{} {} ({:+.2}%)",
                            arm.arm,
                            thousands(arm.rate_nps),
                            100.0 * arm.deviation
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            });
        lines.push(format!(
            "  cycle {} (session {}): {arms}; host outside the run {}",
            record.cycle + 1,
            record.session,
            load_text(&record.host_load)
        ));
    }
    if output.sessions.iter().any(|session| session.bytes_changed) {
        lines.push("a build's bytes changed during a session: the read is invalid".into());
    }
    lines
}
