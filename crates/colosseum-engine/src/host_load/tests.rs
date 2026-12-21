use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use colosseum_application::LogicalCpuId;

use super::*;

fn cpu(number: u32) -> LogicalCpuId {
    LogicalCpuId { group: 0, number }
}

fn share(fraction: f64) -> LoadShare {
    LoadShare::from_fraction(fraction)
}

#[test]
fn a_share_is_a_fraction_with_four_decimals_clamped_to_zero_and_one() {
    assert_eq!(share(0.052_34).basis_points(), 523);
    assert_eq!(serde_json::to_string(&share(0.052_34)).unwrap(), "0.0523");
    assert_eq!(
        serde_json::from_str::<LoadShare>("0.0523").unwrap(),
        share(0.0523)
    );
    assert_eq!(share(-0.2), LoadShare::default());
    assert_eq!(share(f64::NAN), LoadShare::default());
    assert_eq!(share(1.7).fraction(), 1.0);
}

#[test]
fn an_interval_share_is_the_busy_time_less_the_runs_over_the_covered_time() {
    let before = [CpuCounter { busy: 0, total: 0 }; 3];
    let after = [
        CpuCounter {
            busy: 1_000,
            total: 1_000,
        },
        CpuCounter {
            busy: 500,
            total: 1_000,
        },
        CpuCounter {
            busy: 0,
            total: 1_000,
        },
    ];
    // All three CPUs: 1,500 busy of 3,000, of which the run used 1,000.
    assert_eq!(
        outside_share(&before, &after, &[0, 1, 2], 1_000),
        Some(share(500.0 / 3_000.0))
    );
    assert_eq!(
        outside_share(&before, &after, &[0], 1_000),
        Some(share(0.0))
    );
    // More run time than busy time is zero.
    assert_eq!(outside_share(&before, &after, &[2], 300), Some(share(0.0)));
    // No time passed, so there is no share.
    assert_eq!(outside_share(&before, &before, &[0], 0), None);
    // Both counters wrap between the readings.
    let wrapped_before = [CpuCounter {
        busy: u64::MAX - 99,
        total: u64::MAX - 199,
    }];
    let wrapped_after = [CpuCounter {
        busy: 150,
        total: 800,
    }];
    assert_eq!(
        outside_share(&wrapped_before, &wrapped_after, &[0], 0),
        Some(share(250.0 / 1_000.0))
    );
    // An idle CPU's busy count steps back a little; taken as a wrap it would
    // read as wholly busy.
    let idle_before = [CpuCounter {
        busy: 5_000_000,
        total: 10_000_000,
    }];
    let idle_after = [CpuCounter {
        busy: 4_300_000,
        total: 700_000_000,
    }];
    assert_eq!(
        outside_share(&idle_before, &idle_after, &[0], 0),
        Some(share(0.0))
    );
}

#[test]
fn figures_keep_a_time_weighted_mean_the_highest_and_a_percentile_and_merge() {
    let mut figures = LoadFigures::default();
    assert_eq!(
        (figures.mean(), figures.p95(), figures.highest()),
        (None, None, None)
    );
    for _ in 0..95 {
        figures.add(share(0.01), 0.5);
    }
    for _ in 0..5 {
        figures.add(share(0.5), 0.5);
    }
    assert_eq!(figures.intervals, 100);
    assert_eq!(
        figures.mean(),
        Some(share((95.0 * 0.01 + 5.0 * 0.5) / 100.0))
    );
    // The 95th interval of 100 in order is the last at 1%.
    assert_eq!(figures.p95(), Some(share(0.0109)));
    assert_eq!(figures.highest(), Some(share(0.5)));

    // A longer interval weighs more in the mean.
    let mut weighted = LoadFigures::default();
    weighted.add(share(0.0), 1.0);
    weighted.add(share(0.3), 3.0);
    assert_eq!(weighted.mean(), Some(share(0.225)));
    // A constant share's percentile is the share, not its step's top.
    let mut constant = LoadFigures::default();
    constant.add(share(0.0523), 0.5);
    assert_eq!(constant.p95(), Some(share(0.0523)));

    let mut merged = figures.clone();
    merged.merge(&weighted);
    assert_eq!(merged.intervals, 102);
    assert_eq!(merged.seconds, 54.0);
    assert_eq!(merged.highest(), Some(share(0.5)));
    let round_trip: LoadFigures =
        serde_json::from_value(serde_json::to_value(&merged).unwrap()).unwrap();
    assert_eq!(round_trip, merged);
}

/// Scripted counters: each reading adds `TICKS` to a CPU's total, and `TICKS`
/// times the set rate to its busy time and to each process's time.
#[derive(Default)]
struct Script {
    busy: HashMap<u32, f64>,
    process_rates: HashMap<u32, f64>,
    counters: HashMap<u32, CpuCounter>,
    trees: HashMap<u64, (u32, u64)>,
    reads: u64,
}

const TICKS: u64 = 10_000;

#[derive(Clone, Default)]
struct ScriptHandle(Arc<(Mutex<Script>, Condvar)>);

impl ScriptHandle {
    fn set(&self, change: impl FnOnce(&mut Script)) {
        change(&mut self.0.0.lock().unwrap());
    }

    fn wait_reads(&self, count: u64) {
        let (lock, read) = &*self.0;
        let mut script = lock.lock().unwrap();
        let target = script.reads + count;
        while script.reads < target {
            script = read.wait(script).unwrap();
        }
    }
}

impl CounterSource for ScriptHandle {
    fn track(&mut self, id: u64, process: RegisteredProcess) {
        self.set(|script| {
            script.trees.insert(id, (process.pid(), 0));
        });
    }

    fn read(&mut self, cpus: &[LogicalCpuId]) -> Result<Reading, HostLoadError> {
        let (lock, read) = &*self.0;
        let mut script = lock.lock().unwrap();
        let script = &mut *script;
        let mut counters = Vec::new();
        for cpu in cpus {
            let busy = script.busy.get(&cpu.number).copied().unwrap_or(0.0);
            let counter = script.counters.entry(cpu.number).or_default();
            counter.total += TICKS;
            counter.busy += (busy * TICKS as f64) as u64;
            counters.push(*counter);
        }
        let mut trees = Vec::new();
        for (&id, (pid, time)) in &mut script.trees {
            *time += (script.process_rates.get(pid).copied().unwrap_or(0.0) * TICKS as f64) as u64;
            trees.push(TreeTime {
                id,
                time: *time,
                ended: false,
            });
        }
        script.reads += 1;
        read.notify_all();
        Ok(Reading {
            cpus: counters,
            trees,
        })
    }
}

/// The highest interval of one game on `slot`, with the script unchanged.
fn game(monitor: &HostLoadMonitor, script: &ScriptHandle, slot: usize) -> Option<LoadShare> {
    // Let the interval begun before the script's last change close.
    script.wait_reads(2);
    monitor.begin_game(slot);
    script.wait_reads(4);
    monitor.end_game(slot)
}

#[test]
fn a_slots_figures_show_work_on_its_cpus_and_free_siblings_and_not_the_runs_own() {
    // Slot 0 has one CPU of each of two cores, so its group covers their free
    // siblings 1 and 3. Slot 1 has both CPUs of one core.
    let groups = vec![
        LoadGroup {
            covered_cpus: vec![cpu(0), cpu(1), cpu(2), cpu(3)],
            slots: vec![0],
        },
        LoadGroup {
            covered_cpus: vec![cpu(4), cpu(5)],
            slots: vec![1],
        },
    ];
    let script = ScriptHandle::default();
    let monitor = HostLoadMonitor::start(
        groups,
        Box::new(script.clone()),
        Duration::from_millis(5),
        None,
    )
    .unwrap();
    let registry = monitor.registry();
    // Each slot's searching engine keeps both of its CPUs busy.
    registry.register(RegisteredProcess::scripted(10, Some(vec![cpu(0), cpu(2)])));
    registry.register(RegisteredProcess::scripted(11, Some(vec![cpu(4), cpu(5)])));
    script.set(|script| {
        script.busy.extend([(0, 1.0), (2, 1.0), (4, 1.0), (5, 1.0)]);
        script.process_rates.extend([(10, 2.0), (11, 2.0)]);
    });

    // Undisturbed: the engines' own time is not outside the run.
    assert_eq!(game(&monitor, &script, 0), Some(share(0.0)));
    assert_eq!(game(&monitor, &script, 1), Some(share(0.0)));

    // A process takes half of CPU 2 from slot 0's engine: half a CPU of the
    // four covered.
    script.set(|script| {
        script.process_rates.insert(10, 1.5);
    });
    assert_eq!(game(&monitor, &script, 0), Some(share(0.125)));
    assert_eq!(game(&monitor, &script, 1), Some(share(0.0)));

    // Work on the free sibling CPU 1 shows in slot 0 only.
    script.set(|script| {
        script.process_rates.insert(10, 2.0);
        script.busy.insert(1, 1.0);
    });
    assert_eq!(game(&monitor, &script, 0), Some(share(0.25)));
    assert_eq!(game(&monitor, &script, 1), Some(share(0.0)));

    // CPU 6 is in no group.
    script.set(|script| {
        script.busy.insert(1, 0.0);
        script.busy.insert(6, 1.0);
    });
    assert_eq!(game(&monitor, &script, 0), Some(share(0.0)));

    // The run's figures count only intervals in which a game held the slot, so
    // slot 1's busy CPUs are left out while it is idle.
    script.set(|script| {
        script.busy.insert(5, 1.0);
        script.busy.insert(4, 1.0);
        script.process_rates.insert(11, 0.0);
    });
    script.wait_reads(5);
    let (figures, unreadable, _) = monitor.figures();
    assert_eq!(unreadable, 0);
    assert_eq!(figures[0].highest(), Some(share(0.25)));
    assert_eq!(figures[1].highest(), Some(share(0.0)));
    assert!(figures[0].intervals >= 12, "{:?}", figures[0]);

    // No interval closes during this game.
    monitor.begin_game(1);
    assert_eq!(monitor.end_game(1), None);
}

#[test]
fn with_engines_not_confined_one_group_takes_every_engine_and_every_cpu() {
    let groups = vec![LoadGroup {
        covered_cpus: vec![cpu(0), cpu(1)],
        slots: vec![0, 1],
    }];
    let script = ScriptHandle::default();
    let monitor = HostLoadMonitor::start(
        groups,
        Box::new(script.clone()),
        Duration::from_millis(5),
        None,
    )
    .unwrap();
    monitor
        .registry()
        .register(RegisteredProcess::scripted(10, None));
    monitor
        .registry()
        .register(RegisteredProcess::scripted(11, None));
    script.set(|script| {
        script.busy.extend([(0, 1.0), (1, 1.0)]);
        script.process_rates.extend([(10, 1.0), (11, 0.5)]);
    });
    // Two CPUs busy, one and a half of them with the run: a quarter is outside.
    assert_eq!(game(&monitor, &script, 1), Some(share(0.25)));
}

/// The pinned engine counts as the run in both overlapping groups; the harness,
/// which may run anywhere, only in the whole host's.
#[test]
fn overlapping_groups_count_a_pinned_engine_in_each_and_the_harness_in_the_whole() {
    let groups = vec![
        LoadGroup {
            covered_cpus: vec![cpu(0), cpu(1), cpu(2), cpu(3)],
            slots: vec![0],
        },
        LoadGroup {
            covered_cpus: vec![cpu(2)],
            slots: vec![1],
        },
    ];
    let script = ScriptHandle::default();
    let monitor = HostLoadMonitor::start(
        groups,
        Box::new(script.clone()),
        Duration::from_millis(5),
        None,
    )
    .unwrap();
    // Process 10 is the engine on CPU 2, and 20 the harness on CPU 0.
    monitor
        .registry()
        .register(RegisteredProcess::scripted(10, Some(vec![cpu(2)])));
    monitor
        .registry()
        .register(RegisteredProcess::scripted(20, None));
    script.set(|script| {
        script.busy.extend([(0, 0.5), (2, 1.0)]);
        script.process_rates.extend([(10, 1.0), (20, 0.5)]);
    });
    script.wait_reads(2);
    monitor.begin_game(0);
    monitor.begin_game(1);
    script.wait_reads(4);
    assert_eq!(monitor.end_game(0), Some(share(0.0)));
    assert_eq!(monitor.end_game(1), Some(share(0.0)));

    // Other work on CPU 3: a quarter of the host, none of CPU 2.
    script.set(|script| {
        script.busy.insert(3, 1.0);
    });
    script.wait_reads(2);
    monitor.begin_game(0);
    monitor.begin_game(1);
    script.wait_reads(4);
    assert_eq!(monitor.end_game(0), Some(share(0.25)));
    assert_eq!(monitor.end_game(1), Some(share(0.0)));
}

#[test]
fn a_window_reads_each_cpus_busy_share_and_each_groups() {
    let mut script = ScriptHandle::default();
    script.set(|script| {
        script.busy.extend([(0, 1.0), (1, 0.5)]);
    });
    let groups = [LoadGroup {
        covered_cpus: vec![cpu(1), cpu(2)],
        slots: vec![0],
    }];
    let reading = measure_window(
        &mut script,
        &[cpu(0), cpu(1), cpu(2)],
        &groups,
        Duration::from_millis(40),
        Duration::from_millis(10),
    )
    .unwrap();
    let means = reading
        .cpus
        .iter()
        .map(|(_, figures)| figures.mean())
        .collect::<Vec<_>>();
    assert_eq!(
        means,
        [Some(share(1.0)), Some(share(0.5)), Some(share(0.0))]
    );
    assert_eq!(reading.groups[0].highest(), Some(share(0.25)));
    assert!(reading.cpus[0].1.intervals >= 3);

    let skipped = measure_window(
        &mut script,
        &[cpu(0)],
        &groups,
        Duration::ZERO,
        Duration::from_millis(10),
    )
    .unwrap();
    assert_eq!(skipped.cpus[0].1.intervals, 0);
    // A window shorter than the interval is one interval of its length.
    let short = measure_window(
        &mut script,
        &[cpu(0)],
        &[],
        Duration::from_millis(5),
        Duration::from_millis(500),
    )
    .unwrap();
    assert_eq!(short.cpus[0].1.intervals, 1);
}

/// Spins on one CPU for a set time, as a child process of the next test.
#[test]
#[ignore = "a helper the planted-load test starts in a child process"]
fn spin_helper() {
    let Ok(plan) = std::env::var("COLOSSEUM_HOST_LOAD_SPIN") else {
        return;
    };
    let (cpu_number, millis) = plan.split_once(',').unwrap();
    let cpu_number: u32 = cpu_number.parse().unwrap();
    let millis: u64 = millis.parse().unwrap();
    #[cfg(any(windows, target_os = "linux"))]
    crate::apply_process_affinity(
        std::process::id(),
        &colosseum_application::CpuAllocation::Enforced(vec![cpu(cpu_number)]),
    )
    .unwrap();
    let _ = cpu_number;
    let until = std::time::Instant::now() + Duration::from_millis(millis);
    let mut spins = 0_u64;
    while std::time::Instant::now() < until {
        spins = std::hint::black_box(spins.wrapping_add(1));
    }
}

#[test]
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn a_planted_spinner_reads_busy_on_its_cpu_and_counts_as_the_run_once_registered() {
    let topology = crate::detect_cpu_topology().unwrap();
    let allowed = crate::detect_allowed_cpu_set(&topology).unwrap();
    let cpus = measurable_cpus(&topology, &allowed);
    let target = *cpus.last().unwrap();
    let spin = |millis: u64| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "host_load::tests::spin_helper",
                "--ignored",
                "--test-threads=1",
            ])
            .env(
                "COLOSSEUM_HOST_LOAD_SPIN",
                format!("{},{millis}", target.number),
            )
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };

    // macOS cannot pin the spinner, so there the whole host must show one CPU's
    // worth of busy time.
    let mut spinner = spin(20_000);
    std::thread::sleep(Duration::from_millis(300));
    let mut source = OsCounters::new().unwrap();
    let reading = measure_window(
        &mut source,
        &cpus,
        &[],
        Duration::from_millis(600),
        Duration::from_millis(200),
    )
    .unwrap();
    spinner.kill().unwrap();
    spinner.wait().unwrap();
    let busy = |number: u32| {
        reading
            .cpus
            .iter()
            .find(|(cpu, _)| cpu.number == number)
            .and_then(|(_, figures)| figures.mean())
            .unwrap()
            .fraction()
    };
    if cfg!(target_os = "macos") {
        let host = cpus.iter().map(|cpu| busy(cpu.number)).sum::<f64>();
        assert!(host >= 0.8, "the host's busy CPUs {host}");
    } else {
        assert!(
            busy(target.number) >= 0.8,
            "CPU {} busy {}",
            target.number,
            busy(target.number)
        );
    }

    // Two samplers watch the same CPUs and only one counts the spinner as the
    // run. Other load reads alike in both, so they differ by the spinner's 0.8
    // CPU-seconds.
    let group = if cfg!(target_os = "macos") {
        cpus.clone()
    } else {
        vec![target]
    };
    let sampler = || {
        HostLoadMonitor::start(
            vec![LoadGroup {
                covered_cpus: group.clone(),
                slots: vec![0],
            }],
            Box::new(OsCounters::new().unwrap()),
            Duration::from_millis(200),
            None,
        )
        .unwrap()
    };
    let (told, untold) = (sampler(), sampler());
    told.begin_game(0);
    untold.begin_game(0);
    let mut spinner = spin(800);
    let allocation = if cfg!(target_os = "macos") {
        colosseum_application::CpuAllocation::Unrestricted
    } else {
        colosseum_application::CpuAllocation::Enforced(vec![target])
    };
    let registered = RegisteredProcess::open(
        spinner.id(),
        &allocation,
        #[cfg(windows)]
        None,
    )
    .unwrap();
    told.registry().register(registered);
    spinner.wait().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    told.end_game(0);
    untold.end_game(0);
    // CPU-seconds outside the run, over the sampler's intervals.
    let outside = |monitor: &HostLoadMonitor| {
        let (figures, unreadable, error) = monitor.figures();
        assert_eq!(unreadable, 0, "{error:?}");
        assert!(figures[0].intervals >= 3, "{figures:?}");
        figures[0].weighted_share_seconds * group.len() as f64
    };
    let (told, untold) = (outside(&told), outside(&untold));
    let spinner_seconds = untold - told;
    assert!(
        (0.35..=1.4).contains(&spinner_seconds),
        "registering the spinner removed {spinner_seconds:.3} CPU-seconds from outside the run \
         (told {told:.3}, untold {untold:.3}); it spun for 0.8"
    );
}

#[test]
#[cfg(windows)]
fn the_tick_based_windows_counters_read_too() {
    let topology = crate::detect_cpu_topology().unwrap();
    let allowed = crate::detect_allowed_cpu_set(&topology).unwrap();
    let cpus = measurable_cpus(&topology, &allowed);
    let mut source = OsCounters::windows_ticks();
    let reading = measure_window(
        &mut source,
        &cpus,
        &[],
        Duration::from_millis(200),
        Duration::from_millis(100),
    )
    .unwrap();
    assert!(
        reading
            .cpus
            .iter()
            .all(|(_, figures)| figures.intervals >= 1)
    );
}
