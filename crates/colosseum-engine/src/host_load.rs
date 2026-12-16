//! Host load: how busy each logical CPU is, and how much of a game slot's
//! time went to work outside the run.
//!
//! No operating system splits a process's CPU time per CPU without
//! privileged tracing, and the scheduler moves an engine's threads between
//! the CPUs its slot allows, so a share outside the run exists only for a
//! set of CPUs the run's processes are confined to: a slot under enforced
//! placement, or every allowed CPU when engines are not confined. Over an
//! interval it is that set's busy time less the time of the run's processes
//! confined to it, over the set's time. A slot's set covers its own CPUs and
//! every SMT sibling of them that belongs to no slot: such a sibling carries
//! no engine of the run, so its whole busy time is outside the run, and
//! what runs there shares a core with an engine. The definitions and the
//! evidence are in `docs/architecture/host-load-measurement.md`.
//!
//! The figures are numbers only. Nothing here changes a run's pace or
//! decides whether a game counts; that is a client's to judge.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use colosseum_application::{CpuAllocation, LogicalCpuId};
use serde::{Deserialize, Serialize};
use thiserror::Error;

mod os;

pub use os::{OsCounters, pin_current_thread};

/// How often the sampler reads: every figure is over intervals of this
/// length. Shorter intervals add only noise to a highest-interval figure;
/// longer ones blur short games (the measurement note, finding 8).
pub const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);

/// A share of CPU time, from 0 to 1, held in hundredths of a per cent so
/// that it is exact and comparable; it reads and writes as a fraction with
/// four decimals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct LoadShare(u16);

impl LoadShare {
    const SCALE: f64 = 10_000.0;

    /// The share nearest `fraction`, clamped to 0..=1; a share below zero
    /// (readings are not simultaneous) is zero.
    #[must_use]
    pub fn from_fraction(fraction: f64) -> Self {
        if !fraction.is_finite() || fraction <= 0.0 {
            return Self(0);
        }
        Self((fraction.min(1.0) * Self::SCALE).round() as u16)
    }

    #[must_use]
    pub fn fraction(self) -> f64 {
        f64::from(self.0) / Self::SCALE
    }

    /// The share in hundredths of a per cent, 0 to 10,000.
    #[must_use]
    pub fn basis_points(self) -> u16 {
        self.0
    }
}

impl Serialize for LoadShare {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.fraction())
    }
}

impl<'de> Deserialize<'de> for LoadShare {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_fraction(f64::deserialize(deserializer)?))
    }
}

#[derive(Debug, Error)]
pub enum HostLoadError {
    #[error("host load is not measured on this platform")]
    Unsupported,
    #[error("{operation}: {source}")]
    Platform {
        operation: &'static str,
        source: std::io::Error,
    },
    #[error("{0}")]
    Unreadable(String),
}

/// An engine process of the run, registered when it is spawned, with the
/// CPUs it may use (`None`: any allowed CPU). The process and every process
/// it starts count as the run.
pub struct RegisteredProcess {
    pub(crate) pid: u32,
    pub(crate) cpus: Option<Vec<LogicalCpuId>>,
    pub(crate) handle: os::ProcessIdentity,
    /// Whether the processes it starts count with it.
    pub(crate) descendants: bool,
}

impl std::fmt::Debug for RegisteredProcess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RegisteredProcess")
            .field("pid", &self.pid)
            .field("cpus", &self.cpus)
            .finish_non_exhaustive()
    }
}

impl RegisteredProcess {
    /// Identify a live process for measurement. `job` is the Windows job
    /// object that holds it and its descendants, when there is one; it is
    /// duplicated, not taken. `None` when the process can no longer be
    /// identified (it has already exited).
    #[must_use]
    pub fn open(
        pid: u32,
        allocation: &CpuAllocation,
        #[cfg(windows)] job: Option<std::os::windows::io::BorrowedHandle<'_>>,
    ) -> Option<Self> {
        let cpus = match allocation {
            CpuAllocation::Enforced(cpus) => Some(cpus.clone()),
            CpuAllocation::Unrestricted | CpuAllocation::Advisory(_) => None,
        };
        let handle = os::ProcessIdentity::open(
            pid,
            #[cfg(windows)]
            job,
        )?;
        Some(Self {
            pid,
            cpus,
            handle,
            descendants: true,
        })
    }

    /// This process alone, without the processes it starts: a harness that
    /// counts as the run, whose engines are registered on their own.
    #[must_use]
    pub fn own() -> Option<Self> {
        let pid = std::process::id();
        let handle = os::ProcessIdentity::open(
            pid,
            #[cfg(windows)]
            None,
        )?;
        Some(Self {
            pid,
            cpus: None,
            handle,
            descendants: false,
        })
    }

    /// A process a test's counter source will account for itself.
    #[must_use]
    pub fn scripted(pid: u32, cpus: Option<Vec<LogicalCpuId>>) -> Self {
        Self {
            pid,
            cpus,
            handle: os::ProcessIdentity::Scripted,
            descendants: true,
        }
    }

    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }
}

/// Where the runner registers the engine processes it spawns, for the
/// sampler to pick up at its next reading. Cloning shares the registry.
#[derive(Debug, Clone, Default)]
pub struct EngineRegistry {
    pending: Arc<Mutex<Vec<RegisteredProcess>>>,
}

impl EngineRegistry {
    pub fn register(&self, process: RegisteredProcess) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.push(process);
        }
    }

    fn drain(&self) -> Vec<RegisteredProcess> {
        self.pending
            .lock()
            .map(|mut pending| std::mem::take(&mut *pending))
            .unwrap_or_default()
    }
}

/// One set of CPUs measured as a whole: the CPUs it covers and the game
/// slots whose engines are confined to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadGroup {
    pub covered_cpus: Vec<LogicalCpuId>,
    pub slots: Vec<usize>,
}

/// A CPU's cumulative busy and total counters, in the unit of the reading
/// that holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuCounter {
    pub busy: u64,
    pub total: u64,
}

/// A registered process tree's cumulative CPU time, in the reading's unit:
/// every time the source has counted for it, from its start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeTime {
    pub id: u64,
    pub time: u64,
    /// The tree has exited and been read for the last time.
    pub ended: bool,
}

/// One reading: the requested CPUs' counters, in order, and every tracked
/// tree's time, all in one unit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reading {
    pub cpus: Vec<CpuCounter>,
    pub trees: Vec<TreeTime>,
}

/// What the sampler reads counters from: the operating system, or a test's
/// script.
pub trait CounterSource: Send + 'static {
    /// Start accounting for a registered process tree under `id`.
    fn track(&mut self, id: u64, process: RegisteredProcess);
    /// Read the counters of `cpus`, in order, and of every tracked tree.
    fn read(&mut self, cpus: &[LogicalCpuId]) -> Result<Reading, HostLoadError>;
}

/// The share of `covered` CPUs' time between two readings that was busy
/// outside `run_time`.
fn outside_share(
    before: &[CpuCounter],
    after: &[CpuCounter],
    covered: &[usize],
    run_time: u64,
) -> Option<LoadShare> {
    // Cumulative counters, differenced as signed amounts: right across a
    // wrap, and a busy count that steps back a little (an idle CPU's idle
    // cycles are brought up to date late) is a small negative, not a wrap.
    let (mut busy, mut total) = (0_i128, 0_i128);
    for &index in covered {
        let (a, b) = (before.get(index)?, after.get(index)?);
        busy += i128::from(b.busy.wrapping_sub(a.busy) as i64);
        total += i128::from((b.total.wrapping_sub(a.total) as i64).max(0));
    }
    if total == 0 {
        return None;
    }
    Some(LoadShare::from_fraction(
        (busy - i128::from(run_time)) as f64 / total as f64,
    ))
}

/// A set of CPUs' figures over the intervals counted: how many, how long,
/// the time-weighted mean, the highest and the distribution, in steps of a
/// tenth of a per cent, from which the 95th percentile is read. It merges
/// with an earlier invocation's figures, so a resumed run's are the whole
/// run's.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LoadFigures {
    pub intervals: u64,
    pub seconds: f64,
    /// The sum over intervals of share × seconds.
    pub weighted_share_seconds: f64,
    pub max: LoadShare,
    /// Intervals per tenth of a per cent: `[step, count]`, ascending.
    pub histogram: Vec<[u64; 2]>,
}

impl LoadFigures {
    fn add(&mut self, share: LoadShare, seconds: f64) {
        self.intervals += 1;
        self.seconds += seconds;
        self.weighted_share_seconds += share.fraction() * seconds;
        self.max = self.max.max(share);
        let step = u64::from(share.basis_points() / 10);
        match self.histogram.binary_search_by_key(&step, |entry| entry[0]) {
            Ok(position) => self.histogram[position][1] += 1,
            Err(position) => self.histogram.insert(position, [step, 1]),
        }
    }

    /// These figures and `other`'s, as one set of intervals.
    pub fn merge(&mut self, other: &Self) {
        self.intervals += other.intervals;
        self.seconds += other.seconds;
        self.weighted_share_seconds += other.weighted_share_seconds;
        self.max = self.max.max(other.max);
        let mut steps = self
            .histogram
            .iter()
            .map(|entry| (entry[0], entry[1]))
            .collect::<BTreeMap<_, _>>();
        for entry in &other.histogram {
            *steps.entry(entry[0]).or_default() += entry[1];
        }
        self.histogram = steps
            .into_iter()
            .map(|(step, count)| [step, count])
            .collect();
    }

    /// The time-weighted mean share; `None` before any interval.
    #[must_use]
    pub fn mean(&self) -> Option<LoadShare> {
        (self.seconds > 0.0)
            .then(|| LoadShare::from_fraction(self.weighted_share_seconds / self.seconds))
    }

    /// The share at or below which 95% of the intervals lie (the
    /// nearest-rank percentile), to a tenth of a per cent: the top of its
    /// step, never above the highest interval; `None` before any interval.
    #[must_use]
    pub fn p95(&self) -> Option<LoadShare> {
        if self.intervals == 0 {
            return None;
        }
        let rank = (self.intervals * 95).div_ceil(100).max(1);
        let mut seen = 0;
        for entry in &self.histogram {
            seen += entry[1];
            if seen >= rank {
                let top = u16::try_from(entry[0] * 10 + 9).unwrap_or(10_000);
                return Some(LoadShare(top.min(self.max.0)));
            }
        }
        Some(self.max)
    }

    /// The highest interval; `None` before any interval.
    #[must_use]
    pub fn highest(&self) -> Option<LoadShare> {
        (self.intervals > 0).then_some(self.max)
    }
}

/// Each CPU's and each group's figures over a window with nothing of a run
/// running: a CPU's busy share is then its share outside the run.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowReading {
    pub cpus: Vec<(LogicalCpuId, LoadFigures)>,
    pub groups: Vec<LoadFigures>,
}

/// The logical CPUs a run may use: the allowed set where the operating
/// system names it, and otherwise every logical CPU by number (macOS names
/// none).
#[must_use]
pub fn measurable_cpus(
    topology: &crate::CpuTopology,
    allowed: &crate::AllowedCpuSet,
) -> Vec<LogicalCpuId> {
    match allowed.cpus() {
        Some(cpus) => cpus.to_vec(),
        None => (0..topology.logical_cpu_count)
            .filter_map(|number| u32::try_from(number).ok())
            .map(|number| LogicalCpuId { group: 0, number })
            .collect(),
    }
}

/// Read `cpus` over `window`, in intervals of `interval`, and the busy share
/// of each of `groups` (whose covered CPUs are among `cpus`). A window
/// shorter than one interval is one interval of the window's length; a zero
/// window reads nothing. Blocks for the window.
pub fn measure_window(
    source: &mut dyn CounterSource,
    cpus: &[LogicalCpuId],
    groups: &[LoadGroup],
    window: Duration,
    interval: Duration,
) -> Result<WindowReading, HostLoadError> {
    let mut reading = WindowReading {
        cpus: cpus
            .iter()
            .map(|cpu| (*cpu, LoadFigures::default()))
            .collect(),
        groups: vec![LoadFigures::default(); groups.len()],
    };
    if window.is_zero() {
        return Ok(reading);
    }
    let positions = group_positions(cpus, groups);
    let step = interval.min(window);
    let started = Instant::now();
    let mut before = (Instant::now(), source.read(cpus)?.cpus);
    let mut next = started + step;
    while next <= started + window + Duration::from_millis(1) {
        sleep_until(next);
        let after = (Instant::now(), source.read(cpus)?.cpus);
        let seconds = after.0.duration_since(before.0).as_secs_f64();
        for (index, (_, figures)) in reading.cpus.iter_mut().enumerate() {
            if let Some(share) = outside_share(&before.1, &after.1, &[index], 0) {
                figures.add(share, seconds);
            }
        }
        for (group, figures) in positions.iter().zip(&mut reading.groups) {
            if let Some(share) = outside_share(&before.1, &after.1, group, 0) {
                figures.add(share, seconds);
            }
        }
        before = after;
        next += step;
    }
    Ok(reading)
}

fn sleep_until(deadline: Instant) {
    let now = Instant::now();
    if deadline > now {
        std::thread::sleep(deadline - now);
    }
}

/// Each group's covered CPUs as positions in `cpus`.
fn group_positions(cpus: &[LogicalCpuId], groups: &[LoadGroup]) -> Vec<Vec<usize>> {
    let index = cpus
        .iter()
        .enumerate()
        .map(|(position, cpu)| (*cpu, position))
        .collect::<BTreeMap<_, _>>();
    groups
        .iter()
        .map(|group| {
            group
                .covered_cpus
                .iter()
                .filter_map(|cpu| index.get(cpu).copied())
                .collect()
        })
        .collect()
}

/// What the sampler knows of one slot.
#[derive(Debug, Default)]
struct SlotState {
    group: usize,
    /// A game holds the slot now.
    live: bool,
    /// A game held the slot at some moment of the interval in progress.
    live_this_interval: bool,
    /// The highest closed interval since the slot's game began.
    game_max: Option<LoadShare>,
}

#[derive(Debug, Default)]
struct MonitorState {
    slots: Vec<SlotState>,
    groups: Vec<LoadFigures>,
    unreadable: u64,
    last_error: Option<String>,
}

struct Shared {
    state: Mutex<MonitorState>,
    stop: Mutex<bool>,
    wake: Condvar,
}

/// The run's sampler: a thread of its own that reads the host every
/// [`SAMPLE_INTERVAL`] and keeps each group's figures and each slot's game's
/// highest interval. Nothing on a game's path waits for it: a game's start
/// and end take its lock for a moment, never for a reading. Dropping it
/// stops the thread.
pub struct HostLoadMonitor {
    shared: Arc<Shared>,
    registry: EngineRegistry,
    groups: Vec<LoadGroup>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for HostLoadMonitor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostLoadMonitor")
            .field("groups", &self.groups)
            .finish_non_exhaustive()
    }
}

impl HostLoadMonitor {
    /// Start sampling `groups` from `source`. `pin`, when given, is where
    /// the sampler's thread runs: CPUs that no group covers, so that it
    /// never takes a game CPU's time.
    pub fn start(
        groups: Vec<LoadGroup>,
        source: Box<dyn CounterSource>,
        interval: Duration,
        pin: Option<Vec<LogicalCpuId>>,
    ) -> Result<Self, HostLoadError> {
        let slot_count = groups
            .iter()
            .flat_map(|group| group.slots.iter().map(|slot| slot + 1))
            .max()
            .unwrap_or(0);
        let mut slots = (0..slot_count)
            .map(|_| SlotState::default())
            .collect::<Vec<_>>();
        for (index, group) in groups.iter().enumerate() {
            for &slot in &group.slots {
                slots[slot].group = index;
            }
        }
        let shared = Arc::new(Shared {
            state: Mutex::new(MonitorState {
                slots,
                groups: vec![LoadFigures::default(); groups.len()],
                unreadable: 0,
                last_error: None,
            }),
            stop: Mutex::new(false),
            wake: Condvar::new(),
        });
        let registry = EngineRegistry::default();
        let thread = {
            let shared = Arc::clone(&shared);
            let registry = registry.clone();
            let groups = groups.clone();
            std::thread::Builder::new()
                .name("host-load".into())
                .spawn(move || {
                    if let Some(cpus) = pin {
                        let _ = pin_current_thread(&cpus);
                    }
                    sample(&shared, &registry, &groups, source, interval);
                })
                .map_err(|source| HostLoadError::Platform {
                    operation: "start the host-load sampler",
                    source,
                })?
        };
        Ok(Self {
            shared,
            registry,
            groups,
            thread: Some(thread),
        })
    }

    /// Where the runner registers the engine processes it spawns.
    #[must_use]
    pub fn registry(&self) -> EngineRegistry {
        self.registry.clone()
    }

    #[must_use]
    pub fn groups(&self) -> &[LoadGroup] {
        &self.groups
    }

    /// A game begins on `slot`.
    pub fn begin_game(&self, slot: usize) {
        if let Ok(mut state) = self.shared.state.lock()
            && let Some(slot) = state.slots.get_mut(slot)
        {
            slot.live = true;
            slot.live_this_interval = true;
            slot.game_max = None;
        }
    }

    /// The game on `slot` has ended: the highest share outside the run its
    /// slot reached in the intervals that overlapped it and had closed.
    /// `None` when none had (a game shorter than what remained of one
    /// interval).
    pub fn end_game(&self, slot: usize) -> Option<LoadShare> {
        let mut state = self.shared.state.lock().ok()?;
        let slot = state.slots.get_mut(slot)?;
        slot.live = false;
        slot.game_max.take()
    }

    /// Each group's figures so far, in group order, over the intervals in
    /// which one of its slots held a game; and how many readings failed.
    #[must_use]
    pub fn figures(&self) -> (Vec<LoadFigures>, u64, Option<String>) {
        self.shared.state.lock().map_or_else(
            |_| (Vec::new(), 0, None),
            |state| {
                (
                    state.groups.clone(),
                    state.unreadable,
                    state.last_error.clone(),
                )
            },
        )
    }
}

impl Drop for HostLoadMonitor {
    fn drop(&mut self) {
        if let Ok(mut stop) = self.shared.stop.lock() {
            *stop = true;
        }
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The sampler's loop: read, then fold the interval into the figures, until
/// told to stop.
fn sample(
    shared: &Shared,
    registry: &EngineRegistry,
    groups: &[LoadGroup],
    mut source: Box<dyn CounterSource>,
    interval: Duration,
) {
    let mut cpus = groups
        .iter()
        .flat_map(|group| group.covered_cpus.iter().copied())
        .collect::<Vec<_>>();
    cpus.sort_unstable();
    cpus.dedup();
    let positions = group_positions(&cpus, groups);
    // Each tracked tree's groups and last time.
    let mut trees: HashMap<u64, (Vec<usize>, u64)> = HashMap::new();
    let mut next_id = 0_u64;
    let mut previous: Option<(Instant, Vec<CpuCounter>)> = None;
    let mut next = Instant::now();
    loop {
        for process in registry.drain() {
            let member_of = groups_of(groups, &cpus, process.cpus.as_deref());
            trees.insert(next_id, (member_of, 0));
            source.track(next_id, process);
            next_id += 1;
        }
        let reading = source.read(&cpus);
        let now = Instant::now();
        match reading {
            Ok(reading) => {
                let mut run_time = vec![0_u64; groups.len()];
                for tree in &reading.trees {
                    if let Some((member_of, last)) = trees.get_mut(&tree.id) {
                        let delta = tree.time.saturating_sub(*last);
                        *last = tree.time;
                        for &group in member_of.iter() {
                            run_time[group] = run_time[group].saturating_add(delta);
                        }
                    }
                    if tree.ended {
                        trees.remove(&tree.id);
                    }
                }
                if let Some((then, before)) = &previous {
                    let seconds = now.duration_since(*then).as_secs_f64();
                    let shares = positions
                        .iter()
                        .zip(&run_time)
                        .map(|(covered, run)| outside_share(before, &reading.cpus, covered, *run))
                        .collect::<Vec<_>>();
                    fold_interval(shared, &shares, seconds);
                }
                previous = Some((now, reading.cpus));
            }
            Err(error) => {
                if let Ok(mut state) = shared.state.lock() {
                    state.unreadable += 1;
                    state.last_error = Some(error.to_string());
                }
                // The interval cannot be attributed; the next one starts
                // from the next good reading.
                previous = None;
            }
        }
        next += interval;
        let now = Instant::now();
        if next < now {
            next = now + interval;
        }
        let stop = shared.stop.lock();
        let Ok(stop) = stop else { return };
        if *stop {
            return;
        }
        let Ok((stop, _)) = shared.wake.wait_timeout(stop, next - now) else {
            return;
        };
        if *stop {
            return;
        }
    }
}

/// The groups whose covered CPUs hold every CPU a process may use; a
/// process that may use any CPU belongs only to a group that covers every
/// measured CPU (engines not confined). Game slots' groups are disjoint, so
/// a process is in one at most; a read that measures the whole host and its
/// engines' CPUs as well counts a pinned engine in both.
fn groups_of(
    groups: &[LoadGroup],
    measured: &[LogicalCpuId],
    cpus: Option<&[LogicalCpuId]>,
) -> Vec<usize> {
    let cpus = cpus.unwrap_or(measured);
    groups
        .iter()
        .enumerate()
        .filter(|(_, group)| cpus.iter().all(|cpu| group.covered_cpus.contains(cpu)))
        .map(|(index, _)| index)
        .collect()
}

fn fold_interval(shared: &Shared, shares: &[Option<LoadShare>], seconds: f64) {
    let Ok(mut state) = shared.state.lock() else {
        return;
    };
    let MonitorState { slots, groups, .. } = &mut *state;
    let mut live_groups = vec![false; groups.len()];
    for slot in slots.iter_mut() {
        if slot.live_this_interval {
            live_groups[slot.group] = true;
            if slot.live
                && let Some(share) = shares.get(slot.group).copied().flatten()
            {
                slot.game_max = Some(slot.game_max.map_or(share, |max| max.max(share)));
            }
        }
        slot.live_this_interval = slot.live;
    }
    for ((figures, share), live) in groups.iter_mut().zip(shares).zip(live_groups) {
        if live && let Some(share) = share {
            figures.add(*share, seconds);
        }
    }
}

#[cfg(test)]
mod tests;
