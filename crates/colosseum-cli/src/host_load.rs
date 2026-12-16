//! A run's host load: the reading of its game CPUs before the first game,
//! the sampler while it plays, and the figures its run record and `--json`
//! output keep. Numbers only: nothing here changes the run's pace or
//! judges a game (`docs/architecture/host-load-measurement.md`).

use std::sync::Arc;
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

/// The environment variable that gives `--idle-window` when the command
/// line and run file do not.
pub(crate) const IDLE_WINDOW_ENV: &str = "COLOSSEUM_IDLE_WINDOW";

/// The longest start reading a run accepts, in seconds.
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

/// The reading before one invocation's first game: each covered CPU's busy
/// share, which is its share outside the run as nothing of the run runs
/// yet, and each group's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct StartReading {
    pub(crate) unix_ms: u64,
    pub(crate) window_secs: f64,
    pub(crate) cpus: Vec<CpuShare>,
    pub(crate) groups: Vec<GroupShare>,
}

/// One group's figures over the intervals in which one of its slots held
/// a game, over the whole run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct GroupReport {
    pub(crate) slots: Vec<usize>,
    pub(crate) covered_cpus: Vec<LogicalCpuId>,
    pub(crate) intervals: u64,
    pub(crate) mean: Option<LoadShare>,
    pub(crate) p95: Option<LoadShare>,
    pub(crate) max: Option<LoadShare>,
    /// What the figures are computed from, so that a resumed run's are the
    /// whole run's.
    pub(crate) figures: LoadFigures,
}

/// What a run keeps of its host load: in the run record, `status` and the
/// `--json` output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct HostLoadReport {
    pub(crate) interval_ms: u64,
    /// One reading per invocation, the first at the run's start and one at
    /// every resume.
    pub(crate) starts: Vec<StartReading>,
    pub(crate) groups: Vec<GroupReport>,
    /// Readings the operating system refused; their intervals are not in
    /// the figures.
    #[serde(default)]
    pub(crate) unreadable_intervals: u64,
    /// Why nothing is measured, where nothing is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) unavailable: Option<String>,
}

/// The sampler of one invocation of a run, with what earlier invocations
/// recorded.
pub(crate) struct HostLoadRun {
    monitor: Option<HostLoadMonitor>,
    groups: Vec<LoadGroup>,
    earlier: Vec<LoadFigures>,
    starts: Vec<StartReading>,
    unavailable: Option<String>,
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
    /// Read the run's covered CPUs over `window`, then start the sampler.
    /// `earlier` is what a resumed run's record holds. A host that cannot be
    /// read gives a run that records why; the run itself goes on.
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

    /// Read the CPUs of the groups `groups` makes from the host's topology
    /// and measurable CPUs over `window`, then start the sampler. With
    /// `harness_is_run`, this process's own time counts as the run's, not as
    /// load outside it: a read whose groups cover the CPUs it runs on.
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
        })
    }

    /// A run that measures nothing: nothing of it runs.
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

    /// The highest share outside the run the game's slot reached in an
    /// interval that overlapped the game and had closed by its end.
    pub(crate) fn end_game(&self, slot: usize) -> Option<LoadShare> {
        self.monitor.as_ref()?.end_game(slot)
    }

    /// This invocation's figures of each group so far: what a span's mean is
    /// read from, as the difference of two of them.
    pub(crate) fn current_figures(&self) -> Vec<LoadFigures> {
        self.monitor
            .as_ref()
            .map(|monitor| monitor.figures().0)
            .unwrap_or_default()
    }

    pub(crate) fn report(&self) -> HostLoadReport {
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
                // Every reading refused: say why.
                (unreadable > 0 && figures.iter().all(|figures| figures.intervals == 0))
                    .then_some(error)
                    .flatten()
            }),
        }
    }

    /// The line a person reads before the first game: the covered CPUs'
    /// busy share over the start reading and the busiest of them.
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

/// Logical CPUs as ranges, a group other than 0 named before its own.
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

/// The host read before a run: its groups, the start reading and the CPUs
/// the sampler may run on (`None`: no CPU outside the groups).
struct MeasuredStart {
    groups: Vec<LoadGroup>,
    reading: WindowReading,
    pin: Option<Vec<LogicalCpuId>>,
}

/// Read the host and the start window: the groups, the start reading and
/// the CPUs the sampler may run on.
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

/// The sets of CPUs measured as one. When every slot's engines are
/// confined, each slot is one, covering its CPUs and every SMT sibling of
/// them that is in no slot; otherwise the one group is every allowed CPU,
/// with every slot.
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

/// An earlier invocation's figures, group by group, where it measured the
/// same groups; a run whose groups changed starts its figures afresh.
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
mod tests {
    use super::*;
    use colosseum_engine::{PhysicalCore, SiblingMapping, TopologySource};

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
        // Two sibling-free slots of two cores, and one slot of both siblings.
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

        // A sibling outside the allowed CPUs is not the run's to measure.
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
