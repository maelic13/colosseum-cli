//! Host load: how busy the game CPUs are outside the run, read before the first
//! game and sampled while games are played. These are figures only; no game's
//! pace or validity depends on them.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use clap::Args;
use colosseum_application::CpuAllocation;
use colosseum_engine::host_load::{
    EngineRegistry, HostLoadMonitor, LoadFigures, LoadGroup, LoadShare, OsCounters,
    RegisteredProcess, SAMPLE_INTERVAL, WindowReading, measurable_cpus, measure_window,
};
use colosseum_engine::{CpuTopology, LogicalCpuId, detect_allowed_cpu_set, detect_cpu_topology};
use serde::{Deserialize, Serialize};

use crate::match_runner::MatchExecutionPlan;

/// Gives `--idle-window` when the command line and run file do not.
pub(crate) const IDLE_WINDOW_ENV: &str = "COLOSSEUM_IDLE_WINDOW";

const MAX_IDLE_WINDOW_SECS: f64 = 600.0;

#[derive(Debug, Clone, Args)]
pub(crate) struct HostLoadArgs {
    /// Seconds to read the game CPUs' load before the first game, long
    /// enough to absorb a desktop application's bursts; 0 skips the
    /// reading. Not part of the run's identity.
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = 3.0,
        env = IDLE_WINDOW_ENV,
        hide_env_values = true,
        value_parser = parse_window
    )]
    pub(crate) idle_window: f64,
}

impl HostLoadArgs {
    pub(crate) fn window(&self) -> Duration {
        Duration::from_secs_f64(self.idle_window)
    }
}

pub(crate) fn parse_window(text: &str) -> Result<f64, String> {
    let seconds = text
        .trim()
        .parse::<f64>()
        .map_err(|_| format!("{text:?} is not a number of seconds"))?;
    if !seconds.is_finite() || !(0.0..=MAX_IDLE_WINDOW_SECS).contains(&seconds) {
        return Err(format!("must be from 0 to {MAX_IDLE_WINDOW_SECS} seconds"));
    }
    Ok(seconds)
}

/// One logical CPU's busy share over a window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct CpuShare {
    pub(crate) cpu: LogicalCpuId,
    pub(crate) mean: Option<LoadShare>,
    pub(crate) max: Option<LoadShare>,
}

/// A group of CPUs' share outside the run over a window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct GroupShare {
    pub(crate) slots: Vec<usize>,
    pub(crate) mean: Option<LoadShare>,
    pub(crate) max: Option<LoadShare>,
}

/// The reading before an invocation's first game. Nothing of the run is running
/// yet, so a CPU's whole busy share is load outside the run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct StartReading {
    pub(crate) unix_ms: u64,
    pub(crate) window_secs: f64,
    pub(crate) cpus: Vec<CpuShare>,
    pub(crate) groups: Vec<GroupShare>,
}

/// One group's figures over the whole run, from the intervals in which one of
/// its slots held a game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct GroupReport {
    pub(crate) slots: Vec<usize>,
    pub(crate) covered_cpus: Vec<LogicalCpuId>,
    pub(crate) intervals: u64,
    pub(crate) mean: Option<LoadShare>,
    pub(crate) p95: Option<LoadShare>,
    pub(crate) max: Option<LoadShare>,
    /// What the shares are computed from, kept so a resumed run can continue
    /// them.
    pub(crate) figures: LoadFigures,
}

/// A run's host load as the run record, `status` and `--json` give it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct HostLoadReport {
    pub(crate) interval_ms: u64,
    /// One reading per invocation: the start and every resume.
    pub(crate) starts: Vec<StartReading>,
    pub(crate) groups: Vec<GroupReport>,
    /// Readings the operating system refused; no figure includes them.
    #[serde(default)]
    pub(crate) unreadable_intervals: u64,
    /// Why nothing was measured, if nothing was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) unavailable: Option<String>,
}

/// The load sampler of one invocation, with what earlier ones recorded.
pub(crate) struct HostLoadRun {
    monitor: Option<HostLoadMonitor>,
    groups: Vec<LoadGroup>,
    earlier: Vec<LoadFigures>,
    starts: Vec<StartReading>,
    unavailable: Option<String>,
    /// The report of a run whose record is closed.
    closed: OnceLock<HostLoadReport>,
}

impl std::fmt::Debug for HostLoadRun {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostLoadRun")
            .field("groups", &self.groups)
            .field("unavailable", &self.unavailable)
            .finish_non_exhaustive()
    }
}

impl HostLoadRun {
    /// Read the run's CPUs over `window`, then start the sampler. `earlier`
    /// comes from a resumed run's record. On a host that cannot be read the run
    /// goes on, and the report says why there are no figures.
    pub(crate) async fn begin(
        execution: &MatchExecutionPlan,
        window: Duration,
        earlier: Option<HostLoadReport>,
    ) -> Arc<Self> {
        let slots = execution.slots.iter().map(slot_cpus).collect::<Vec<_>>();
        Self::begin_groups(
            move |topology, host| load_groups(&slots, topology, host),
            window,
            earlier,
            false,
        )
        .await
    }

    /// [`Self::begin`] for the groups that `groups` makes from the topology and
    /// the measurable CPUs. With `harness_is_run`, this process's own time
    /// counts as the run's, for groups that cover the CPUs it runs on.
    pub(crate) async fn begin_groups(
        groups: impl FnOnce(&CpuTopology, &[LogicalCpuId]) -> Vec<LoadGroup> + Send + 'static,
        window: Duration,
        earlier: Option<HostLoadReport>,
        harness_is_run: bool,
    ) -> Arc<Self> {
        let measured = tokio::task::spawn_blocking(move || measure_start(groups, window))
            .await
            .map_err(|error| error.to_string())
            .and_then(|measured| measured);
        let unix_ms = unix_ms();
        let MeasuredStart {
            groups,
            reading: start,
            pin,
        } = match measured {
            Ok(measured) => measured,
            Err(reason) => return Arc::new(Self::unavailable(reason, earlier)),
        };
        let monitor = OsCounters::new().and_then(|source| {
            HostLoadMonitor::start(groups.clone(), Box::new(source), SAMPLE_INTERVAL, pin)
        });
        let monitor = match monitor {
            Ok(monitor) => monitor,
            Err(error) => return Arc::new(Self::unavailable(error.to_string(), earlier)),
        };
        if harness_is_run && let Some(own) = RegisteredProcess::own() {
            monitor.registry().register(own);
        }
        let mut starts = earlier
            .as_ref()
            .map(|report| report.starts.clone())
            .unwrap_or_default();
        starts.push(StartReading {
            unix_ms,
            window_secs: window.as_secs_f64(),
            cpus: start
                .cpus
                .iter()
                .map(|(cpu, figures)| CpuShare {
                    cpu: *cpu,
                    mean: figures.mean(),
                    max: figures.highest(),
                })
                .collect(),
            groups: groups
                .iter()
                .zip(&start.groups)
                .map(|(group, figures)| GroupShare {
                    slots: group.slots.clone(),
                    mean: figures.mean(),
                    max: figures.highest(),
                })
                .collect(),
        });
        let earlier = earlier_figures(earlier.as_ref(), &groups);
        Arc::new(Self {
            monitor: Some(monitor),
            groups,
            earlier,
            starts,
            unavailable: None,
            closed: OnceLock::new(),
        })
    }

    /// For a command that runs nothing.
    pub(crate) fn not_measured() -> Self {
        Self::unavailable("nothing ran".into(), None)
    }

    fn unavailable(reason: String, earlier: Option<HostLoadReport>) -> Self {
        Self {
            monitor: None,
            groups: Vec::new(),
            earlier: Vec::new(),
            starts: earlier.map(|report| report.starts).unwrap_or_default(),
            unavailable: Some(reason),
            closed: OnceLock::new(),
        }
    }

    /// Where the runner registers the engines it spawns.
    pub(crate) fn registry(&self) -> Option<EngineRegistry> {
        self.monitor.as_ref().map(HostLoadMonitor::registry)
    }

    pub(crate) fn begin_game(&self, slot: usize) {
        if let Some(monitor) = &self.monitor {
            monitor.begin_game(slot);
        }
    }

    /// The highest share outside the run in any interval that overlapped the
    /// slot's game and closed before its end.
    pub(crate) fn end_game(&self, slot: usize) -> Option<LoadShare> {
        self.monitor.as_ref()?.end_game(slot)
    }

    /// Each group's figures of this invocation so far. The difference of two of
    /// them gives the mean over the span between.
    pub(crate) fn current_figures(&self) -> Vec<LoadFigures> {
        self.monitor
            .as_ref()
            .map(|monitor| monitor.figures().0)
            .unwrap_or_default()
    }

    /// Fix the report. The sampler still runs, and an interval that closes
    /// after the final record must not reach the command's output.
    pub(crate) fn close(&self) {
        self.closed.get_or_init(|| self.figures_so_far());
    }

    pub(crate) fn report(&self) -> HostLoadReport {
        self.closed
            .get()
            .cloned()
            .unwrap_or_else(|| self.figures_so_far())
    }

    fn figures_so_far(&self) -> HostLoadReport {
        let (figures, unreadable, error) = self
            .monitor
            .as_ref()
            .map_or_else(|| (Vec::new(), 0, None), HostLoadMonitor::figures);
        let groups = self
            .groups
            .iter()
            .enumerate()
            .map(|(index, group)| {
                let mut merged = self.earlier.get(index).cloned().unwrap_or_default();
                if let Some(now) = figures.get(index) {
                    merged.merge(now);
                }
                GroupReport {
                    slots: group.slots.clone(),
                    covered_cpus: group.covered_cpus.clone(),
                    intervals: merged.intervals,
                    mean: merged.mean(),
                    p95: merged.p95(),
                    max: merged.highest(),
                    figures: merged,
                }
            })
            .collect();
        HostLoadReport {
            interval_ms: SAMPLE_INTERVAL.as_millis() as u64,
            starts: self.starts.clone(),
            groups,
            unreadable_intervals: unreadable,
            unavailable: self.unavailable.clone().or_else(|| {
                // Every reading was refused: say why.
                (unreadable > 0 && figures.iter().all(|figures| figures.intervals == 0))
                    .then_some(error)
                    .flatten()
            }),
        }
    }

    /// The console line before the first game: the game CPUs' mean busy share
    /// and the busiest of them.
    pub(crate) fn start_line(&self) -> Option<String> {
        if let Some(reason) = &self.unavailable {
            return Some(format!("host load: not measured ({reason})"));
        }
        let summary = self.starts.last()?.summary()?;
        Some(format!("host load before the first game {summary}"))
    }
}

impl StartReading {
    /// `(3.0 s): game CPUs 1.2% busy, busiest CPU 4 at 9.6%`; `None` for a
    /// skipped reading.
    fn summary(&self) -> Option<String> {
        let means = self
            .cpus
            .iter()
            .filter_map(|cpu| Some((cpu.cpu, cpu.mean?)))
            .collect::<Vec<_>>();
        let (busiest, busiest_share) = means.iter().max_by_key(|(_, share)| *share)?;
        let mean =
            means.iter().map(|(_, share)| share.fraction()).sum::<f64>() / means.len() as f64;
        Some(format!(
            "({:.1} s): game CPUs {:.1}% busy, busiest CPU {} at {:.1}%",
            self.window_secs,
            100.0 * mean,
            cpu_list(std::slice::from_ref(busiest)),
            100.0 * busiest_share.fraction()
        ))
    }
}

/// What `status` prints of a run's host load.
pub(crate) fn status_lines(report: &HostLoadReport) -> Vec<String> {
    let percent = |share: Option<LoadShare>| {
        share.map_or_else(
            || "-".to_owned(),
            |share| format!("{:.1}%", 100.0 * share.fraction()),
        )
    };
    let mut lines = Vec::new();
    if let Some(reason) = &report.unavailable {
        lines.push(format!("host load: not measured ({reason})"));
    }
    if !report.groups.is_empty() {
        lines.push(format!(
            "host load outside the run, over each slot's CPUs and their free SMT siblings ({} ms intervals while it held a game):",
            report.interval_ms
        ));
        for group in &report.groups {
            lines.push(format!(
                "  {} on CPUs {}: mean {}, p95 {}, highest {} over {} intervals",
                slot_names(&group.slots),
                cpu_list(&group.covered_cpus),
                percent(group.mean),
                percent(group.p95),
                percent(group.max),
                group.intervals
            ));
        }
        if report.unreadable_intervals > 0 {
            lines.push(format!(
                "  {} readings refused by the operating system are not in these figures",
                report.unreadable_intervals
            ));
        }
    }
    match report.starts.last().and_then(StartReading::summary) {
        Some(summary) => lines.push(format!(
            "host load before the first game of the last of {} starts {summary}",
            report.starts.len()
        )),
        None if !report.starts.is_empty() => {
            lines.push("host load before the first game: not read (--idle-window 0)".into());
        }
        None => {}
    }
    lines
}

fn slot_names(slots: &[usize]) -> String {
    match slots {
        [slot] => format!("slot {slot}"),
        _ => format!("slots {}", ranges(slots.iter().map(|slot| *slot as u64))),
    }
}

/// Numbers as ascending ranges: `2-5,8`.
pub(crate) fn ranges(numbers: impl IntoIterator<Item = u64>) -> String {
    let mut numbers = numbers.into_iter().collect::<Vec<_>>();
    numbers.sort_unstable();
    numbers.dedup();
    let mut parts = Vec::new();
    let mut index = 0;
    while index < numbers.len() {
        let start = numbers[index];
        let mut end = start;
        while index + 1 < numbers.len() && numbers[index + 1] == end + 1 {
            index += 1;
            end = numbers[index];
        }
        parts.push(if start == end {
            start.to_string()
        } else {
            format!("{start}-{end}")
        });
        index += 1;
    }
    parts.join(",")
}

/// Logical CPUs as ranges; a processor group other than 0 is named first.
pub(crate) fn cpu_list(cpus: &[LogicalCpuId]) -> String {
    let mut groups = std::collections::BTreeMap::<u16, Vec<u64>>::new();
    for cpu in cpus {
        groups
            .entry(cpu.group)
            .or_default()
            .push(u64::from(cpu.number));
    }
    groups
        .into_iter()
        .map(|(group, numbers)| {
            if group == 0 {
                ranges(numbers)
            } else {
                format!("{group}:{}", ranges(numbers))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The CPUs a slot's engines may use: `None` when they are not confined.
fn slot_cpus(slot: &colosseum_engine::GameSlotCpuAllocation) -> Option<Vec<LogicalCpuId>> {
    let mut cpus = Vec::new();
    for allocation in [&slot.engine_a.allocation, &slot.engine_b.allocation] {
        match allocation {
            CpuAllocation::Enforced(list) => cpus.extend(list.iter().copied()),
            CpuAllocation::Unrestricted | CpuAllocation::Advisory(_) => return None,
        }
    }
    cpus.sort_unstable();
    cpus.dedup();
    Some(cpus)
}

/// The host as read before a run. `pin` holds the CPUs the sampler may run on,
/// `None` when every CPU is in a group.
struct MeasuredStart {
    groups: Vec<LoadGroup>,
    reading: WindowReading,
    pin: Option<Vec<LogicalCpuId>>,
}

fn measure_start(
    groups: impl FnOnce(&CpuTopology, &[LogicalCpuId]) -> Vec<LoadGroup>,
    window: Duration,
) -> Result<MeasuredStart, String> {
    let topology = detect_cpu_topology().map_err(|error| error.to_string())?;
    let allowed = detect_allowed_cpu_set(&topology).map_err(|error| error.to_string())?;
    let host = measurable_cpus(&topology, &allowed);
    let groups = groups(&topology, &host);
    let mut covered = groups
        .iter()
        .flat_map(|group| group.covered_cpus.iter().copied())
        .collect::<Vec<_>>();
    covered.sort_unstable();
    covered.dedup();
    let pin = host
        .iter()
        .copied()
        .filter(|cpu| !covered.contains(cpu))
        .collect::<Vec<_>>();
    let mut source = OsCounters::new().map_err(|error| error.to_string())?;
    let reading = measure_window(&mut source, &covered, &groups, window, SAMPLE_INTERVAL)
        .map_err(|error| error.to_string())?;
    Ok(MeasuredStart {
        groups,
        reading,
        pin: (!pin.is_empty()).then_some(pin),
    })
}

/// The sets of CPUs measured as one. If every slot is confined, each slot is a
/// set: its CPUs and those of their SMT siblings that are in no slot. Otherwise
/// all allowed CPUs are one set for every slot.
pub(crate) fn load_groups(
    slots: &[Option<Vec<LogicalCpuId>>],
    topology: &CpuTopology,
    host: &[LogicalCpuId],
) -> Vec<LoadGroup> {
    let Some(slot_cpus) = slots.iter().cloned().collect::<Option<Vec<_>>>() else {
        return vec![LoadGroup {
            covered_cpus: host.to_vec(),
            slots: (0..slots.len()).collect(),
        }];
    };
    let in_slots = slot_cpus.iter().flatten().copied().collect::<Vec<_>>();
    slot_cpus
        .iter()
        .enumerate()
        .map(|(index, cpus)| {
            let mut covered = cpus.clone();
            for core in topology.cores().unwrap_or_default() {
                if core.logical_cpus.iter().any(|cpu| cpus.contains(cpu)) {
                    covered.extend(
                        core.logical_cpus
                            .iter()
                            .filter(|cpu| !in_slots.contains(cpu) && host.contains(cpu)),
                    );
                }
            }
            covered.sort_unstable();
            covered.dedup();
            LoadGroup {
                covered_cpus: covered,
                slots: vec![index],
            }
        })
        .collect()
}

/// The figures of earlier invocations, or none if they measured other groups:
/// those cannot be added to.
fn earlier_figures(earlier: Option<&HostLoadReport>, groups: &[LoadGroup]) -> Vec<LoadFigures> {
    let Some(earlier) = earlier else {
        return Vec::new();
    };
    let same = earlier.groups.len() == groups.len()
        && earlier.groups.iter().zip(groups).all(|(before, now)| {
            before.slots == now.slots && before.covered_cpus == now.covered_cpus
        });
    if same {
        earlier
            .groups
            .iter()
            .map(|group| group.figures.clone())
            .collect()
    } else {
        Vec::new()
    }
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use colosseum_engine::host_load::{CounterSource, CpuCounter, HostLoadError, Reading};
    use colosseum_engine::{PhysicalCore, SiblingMapping, TopologySource};

    /// One CPU, half of it busy at every reading.
    struct HalfBusy(u64);

    impl CounterSource for HalfBusy {
        fn track(&mut self, _: u64, _: RegisteredProcess) {}

        fn read(&mut self, _: &[LogicalCpuId]) -> Result<Reading, HostLoadError> {
            self.0 += 1;
            Ok(Reading {
                cpus: vec![CpuCounter {
                    busy: self.0 * 50,
                    total: self.0 * 100,
                }],
                trees: Vec::new(),
            })
        }
    }

    /// A run whose slot 0 holds a game, sampled every millisecond.
    pub(crate) fn sampled_run() -> Arc<HostLoadRun> {
        let groups = vec![LoadGroup {
            covered_cpus: vec![cpu(0)],
            slots: vec![0],
        }];
        let interval = Duration::from_millis(1);
        let monitor =
            HostLoadMonitor::start(groups.clone(), Box::new(HalfBusy(0)), interval, None).unwrap();
        monitor.begin_game(0);
        Arc::new(HostLoadRun {
            monitor: Some(monitor),
            groups,
            earlier: Vec::new(),
            starts: Vec::new(),
            unavailable: None,
            closed: OnceLock::new(),
        })
    }

    fn cpu(number: u32) -> LogicalCpuId {
        LogicalCpuId { group: 0, number }
    }

    fn topology(cores: &[&[u32]]) -> CpuTopology {
        CpuTopology {
            source: TopologySource::WindowsLogicalProcessorInformation,
            physical_core_count: cores.len(),
            logical_cpu_count: cores.iter().map(|core| core.len()).sum(),
            sibling_mapping: SiblingMapping::Known {
                cores: cores
                    .iter()
                    .map(|core| PhysicalCore {
                        logical_cpus: core.iter().copied().map(cpu).collect(),
                    })
                    .collect(),
            },
        }
    }

    #[test]
    fn a_slot_covers_its_cpus_and_their_free_siblings_and_nothing_in_another_slot() {
        let host = (0..12).map(cpu).collect::<Vec<_>>();
        let topology = topology(&[&[0, 1], &[2, 3], &[4, 5], &[6, 7], &[8, 9], &[10, 11]]);
        // Two slots with a CPU on each of two cores, one with both siblings.
        let slots = [
            Some(vec![cpu(2), cpu(4)]),
            Some(vec![cpu(6), cpu(8)]),
            Some(vec![cpu(10), cpu(11)]),
        ];
        let groups = load_groups(&slots, &topology, &host);
        let covered = groups
            .iter()
            .map(|group| {
                group
                    .covered_cpus
                    .iter()
                    .map(|cpu| cpu.number)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(covered, [vec![2, 3, 4, 5], vec![6, 7, 8, 9], vec![10, 11]]);
        assert_eq!(groups[1].slots, [1]);

        // A sibling in another slot stays that slot's.
        let split = [Some(vec![cpu(2)]), Some(vec![cpu(3)])];
        let groups = load_groups(&split, &topology, &host);
        assert_eq!(groups[0].covered_cpus, [cpu(2)]);
        assert_eq!(groups[1].covered_cpus, [cpu(3)]);

        // A sibling outside the allowed CPUs is not measured.
        let groups = load_groups(&[Some(vec![cpu(2)])], &topology, &[cpu(2)]);
        assert_eq!(groups[0].covered_cpus, [cpu(2)]);
    }

    #[test]
    fn engines_not_confined_make_one_group_of_every_allowed_cpu_and_every_slot() {
        let host = (0..4).map(cpu).collect::<Vec<_>>();
        let groups = load_groups(
            &[None, None, Some(vec![cpu(1)])],
            &topology(&[&[0, 1], &[2, 3]]),
            &host,
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].covered_cpus, host);
        assert_eq!(groups[0].slots, [0, 1, 2]);
    }

    #[test]
    fn cpu_lists_read_as_ranges() {
        assert_eq!(ranges([5, 2, 3, 4, 8, 10, 11]), "2-5,8,10-11");
        assert_eq!(ranges([]), "");
        let cpus = [
            cpu(2),
            cpu(3),
            LogicalCpuId {
                group: 1,
                number: 0,
            },
        ];
        assert_eq!(cpu_list(&cpus), "2-3 1:0");
    }

    #[test]
    fn a_window_is_zero_to_ten_minutes_of_seconds() {
        assert_eq!(parse_window("0"), Ok(0.0));
        assert_eq!(parse_window("2.5"), Ok(2.5));
        assert!(parse_window("-1").is_err());
        assert!(parse_window("601").is_err());
        assert!(parse_window("soon").is_err());
    }

    #[test]
    fn earlier_figures_carry_over_only_for_the_same_groups() {
        let group = LoadGroup {
            covered_cpus: vec![cpu(2), cpu(3)],
            slots: vec![0],
        };
        let figures = LoadFigures {
            intervals: 4,
            seconds: 2.0,
            ..LoadFigures::default()
        };
        let report = HostLoadReport {
            interval_ms: 500,
            starts: Vec::new(),
            groups: vec![GroupReport {
                slots: vec![0],
                covered_cpus: vec![cpu(2), cpu(3)],
                intervals: 4,
                mean: None,
                p95: None,
                max: None,
                figures: figures.clone(),
            }],
            unreadable_intervals: 0,
            unavailable: None,
        };
        assert_eq!(
            earlier_figures(Some(&report), std::slice::from_ref(&group)),
            [figures]
        );
        let moved = LoadGroup {
            covered_cpus: vec![cpu(4), cpu(5)],
            slots: vec![0],
        };
        assert!(earlier_figures(Some(&report), &[moved]).is_empty());
    }
}
