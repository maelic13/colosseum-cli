//! Host load: how busy each logical CPU is, and the share of a game slot's time
//! that went to work outside the run.
//!
//! No operating system gives a process's time per CPU without privileged
//! tracing. The share is therefore of a set of CPUs that the run's processes
//! are confined to: the set's busy time less theirs, over its total time. A
//! slot's set includes free SMT siblings, whose work shares a core with an
//! engine.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use colosseum_application::{CpuAllocation, LogicalCpuId};
use serde::{Deserialize, Serialize};
use thiserror::Error;

mod os;

pub use os::{OsCounters, pin_current_thread};

/// A shorter interval adds noise to the highest-interval figure; a longer one
/// blurs short games.
pub const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);

/// Share of CPU time from 0 to 1, held in hundredths of a per cent so that it
/// compares exactly, and serialized as a fraction with four decimals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct LoadShare(u16);

impl LoadShare {
    const SCALE: f64 = 10_000.0;

    /// Below zero is zero: the counters are not read at one moment, so the
    /// run's time can exceed the busy time.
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

/// An engine process of the run, registered when it is spawned. `cpus` is
/// `None` when it may use any allowed CPU.
pub struct RegisteredProcess {
    pub(crate) pid: u32,
    pub(crate) cpus: Option<Vec<LogicalCpuId>>,
    pub(crate) handle: os::ProcessIdentity,
    /// Whether the processes it starts count as the run too.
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
    /// `job` is the Windows job object holding the process and its descendants;
    /// it is duplicated. `None` when the process has already exited.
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

    /// This process without its children: the engines are registered on their
    /// own.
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

    /// For tests: the counter source supplies this process's time.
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

/// The engine processes the runner has spawned, until the sampler's next
/// reading takes them. Clones share the list.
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

/// CPUs measured as one set, and the game slots whose engines are confined to
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadGroup {
    pub covered_cpus: Vec<LogicalCpuId>,
    pub slots: Vec<usize>,
}

/// Cumulative counters, in the unit of the reading that holds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuCounter {
    pub busy: u64,
    pub total: u64,
}

/// Cumulative CPU time of a registered process and its descendants, in the
/// reading's unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeTime {
    pub id: u64,
    pub time: u64,
    /// The tree has exited and this is its last reading.
    pub ended: bool,
}

/// The requested CPUs' counters, in order, and every tracked tree's time, in
/// one unit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reading {
    pub cpus: Vec<CpuCounter>,
    pub trees: Vec<TreeTime>,
}

/// Where the sampler reads counters: the operating system, or a test's script.
pub trait CounterSource: Send + 'static {
    /// `id` names the process and its descendants in later readings.
    fn track(&mut self, id: u64, process: RegisteredProcess);
    /// The counters of `cpus`, in order, and of every tracked tree.
    fn read(&mut self, cpus: &[LogicalCpuId]) -> Result<Reading, HostLoadError>;
}

/// The share of the `covered` CPUs' time between two readings that was busy and
/// not `run_time`.
fn outside_share(
    before: &[CpuCounter],
    after: &[CpuCounter],
    covered: &[usize],
    run_time: u64,
) -> Option<LoadShare> {
    // Signed differences are right across a counter's wrap, and let an idle
    // CPU's busy count step back a little: its idle cycles are brought up to
    // date late.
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

/// Load over the intervals counted: the mean by time, the highest, and a
/// histogram for the 95th percentile. A resumed run merges it with the figures
/// from before.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LoadFigures {
    pub intervals: u64,
    pub seconds: f64,
    /// The sum of share × seconds, for the mean.
    pub weighted_share_seconds: f64,
    pub max: LoadShare,
    /// `[step, count]` in ascending order; a step is a tenth of a per cent.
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

    /// Weighted by time; `None` before any interval.
    #[must_use]
    pub fn mean(&self) -> Option<LoadShare> {
        (self.seconds > 0.0)
            .then(|| LoadShare::from_fraction(self.weighted_share_seconds / self.seconds))
    }

    /// Nearest-rank 95th percentile: the top of its histogram step, at most the
    /// highest interval. `None` before any interval.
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

    /// `None` before any interval.
    #[must_use]
    pub fn highest(&self) -> Option<LoadShare> {
        (self.intervals > 0).then_some(self.max)
    }
}

/// Figures over a window with nothing of the run running, so that all busy time
/// is outside it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowReading {
    pub cpus: Vec<(LogicalCpuId, LoadFigures)>,
    pub groups: Vec<LoadFigures>,
}

/// The allowed CPUs, or every logical CPU by number where the operating system
/// names none (macOS).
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

/// Reads every `interval` and blocks for `window`. A shorter window is one
/// interval, and a zero window reads nothing. The groups' CPUs must be among
/// `cpus`.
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

/// The positions in `cpus` of each group's covered CPUs.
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

#[derive(Debug, Default)]
struct SlotState {
    group: usize,
    /// A game holds the slot now.
    live: bool,
    /// A game held the slot at some moment of the interval in progress.
    live_this_interval: bool,
    /// The highest interval closed since the slot's game began.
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

/// The run's sampler, on its own thread so that no game waits for a reading:
/// starting or ending a game only takes its lock. Dropping it stops the thread.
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
    /// `pin` is where the sampler's thread runs: CPUs in no group, so that it
    /// takes no time from a game.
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

    #[must_use]
    pub fn registry(&self) -> EngineRegistry {
        self.registry.clone()
    }

    #[must_use]
    pub fn groups(&self) -> &[LoadGroup] {
        &self.groups
    }

    pub fn begin_game(&self, slot: usize) {
        if let Ok(mut state) = self.shared.state.lock()
            && let Some(slot) = state.slots.get_mut(slot)
        {
            slot.live = true;
            slot.live_this_interval = true;
            slot.game_max = None;
        }
    }

    /// The highest share outside the run over the intervals that closed during
    /// the slot's game; `None` when none did.
    pub fn end_game(&self, slot: usize) -> Option<LoadShare> {
        let mut state = self.shared.state.lock().ok()?;
        let slot = state.slots.get_mut(slot)?;
        slot.live = false;
        slot.game_max.take()
    }

    /// Each group's figures over the intervals in which one of its slots held a
    /// game, the number of failed readings, and the last error.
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
    // By tree: the groups it counts in, and its last time.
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
                // The interval around a failed reading cannot be attributed, so
                // the next one starts from the next good reading.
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

/// The groups that cover every CPU a process may use; `None` means any measured
/// CPU. Slots' groups are disjoint, but a group for the whole host also counts
/// a pinned engine.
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
