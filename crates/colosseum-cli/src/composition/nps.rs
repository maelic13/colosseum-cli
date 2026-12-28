//! The `nps` command: fixed-node speed, A/B comparison and thread scaling.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, ValueEnum};
use colosseum_application::{
    CompareNps, CpuAllocation, EngineLaunchSpec, LogicalCpuId, MeasureNps,
    NPS_LOADED_SCHEDULE_VERSION, NPS_SCHEDULE_VERSION, NodeReport, NpsEngineFigures,
    NpsExperimentDesign, NpsExperimentParticipant, NpsExperimentReport, NpsHashPolicy, NpsLoad,
    NpsReport, NpsRequest, NpsScalingInput, NpsStatePolicy, RuntimeParticipant, SuiteEntry,
    UciOptionValue, efficiency_core_share, nps_pass_schedule, scaling_hash_mb,
    summarize_nps_scaling,
};
use colosseum_core::ParticipantId;
use colosseum_engine::{
    CpuCharacteristics, CpuPlacementPlan, CpuPlacementPolicy, CpuTopology, PhysicalCore,
    PhysicalCoreCharacteristics, SuiteInputFormat, cpu_list_text, detect_allowed_cpu_set,
    detect_cpu_characteristics, detect_cpu_topology, parse_suite_input, plan_cpu_placement,
};
use colosseum_uci::AffinityUciSessionFactory;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::composition::read_host::ReadHost;
use crate::composition::shared::{MachineOutput, executable_sha256, print_json, print_output};
use crate::digest::hex;
use crate::host_load::HostLoadArgs;
use crate::nps_driver::thousands;
use crate::{Cancellation, EngineArgs, built_in_defaults, resolve_config};

#[derive(Debug, Args)]
pub(crate) struct NpsCommand {
    #[command(flatten)]
    pub(crate) engine: EngineArgs,
    /// Fixed number of nodes requested from the engine.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) nodes: u64,
    /// Primary executable for arm B; enables A/B comparison.
    #[arg(long)]
    pub(crate) against: Option<PathBuf>,
    /// Additional executable in arm A; repeat for pooled builds.
    #[arg(long = "a-build")]
    pub(crate) a_builds: Vec<PathBuf>,
    /// Additional executable in arm B; repeat for pooled builds.
    #[arg(long = "b-build")]
    pub(crate) b_builds: Vec<PathBuf>,
    /// UCI option NAME=VALUE for every build of arm A; repeat for several.
    #[arg(long = "a-option", value_name = "NAME=VALUE")]
    pub(crate) a_options: Vec<String>,
    /// UCI option NAME=VALUE for every build of arm B; repeat for several.
    #[arg(long = "b-option", value_name = "NAME=VALUE")]
    pub(crate) b_options: Vec<String>,
    /// Compare the primary executable with itself instead of using --against.
    #[arg(long, conflicts_with = "against")]
    pub(crate) self_pair: bool,
    /// UCI FEN to search; repeat for a suite. Omit to use startpos.
    #[arg(long)]
    pub(crate) positions: Vec<String>,
    /// Positions from a file: .epd, .fen, or .jsonl with a `fen` field.
    #[arg(long, value_name = "FILE", conflicts_with = "positions")]
    pub(crate) positions_file: Option<PathBuf>,
    /// Move following the selected position; repeat to provide a move list.
    #[arg(long = "move")]
    pub(crate) moves: Vec<String>,
    /// Measured cycles: each build searches each position once a cycle. With
    /// --dir, the read's total; more than it holds extends it.
    #[arg(
        long,
        alias = "repetitions",
        default_value_t = 5,
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    pub(crate) cycles: u32,
    /// Unmeasured passes run before the first cycle of each session.
    #[arg(long, default_value_t = 1)]
    pub(crate) warmup: u32,
    /// A fresh process per search (cold), one per build kept (warm), or one
    /// per build per cycle searching the positions in order (session).
    #[arg(long, value_enum, default_value_t = NpsStateArg::Warm)]
    pub(crate) state: NpsStateArg,
    /// Under --state cold, a `go depth D` before the charged search, between
    /// two ucinewgame, outside the timed interval.
    #[arg(long, value_name = "D", value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) cold_init_depth: Option<u32>,
    /// Loaded read: this many one-thread engines search at once, half of them
    /// for each arm, each pinned to a physical core of its own from --cores and
    /// timed by its process's CPU time. Needs --state session. macOS cannot
    /// pin: leave --cores out there.
    #[arg(long, value_name = "ENGINES", value_parser = clap::value_parser!(u32).range(2..))]
    pub(crate) loaded: Option<u32>,
    /// In a loaded read, how many positions count, from the first. An engine
    /// that has searched them goes on with later ones, uncounted, until the
    /// last engine is done. Omitted: all of them count.
    #[arg(long, value_name = "N", requires = "loaded")]
    pub(crate) count_positions: Option<usize>,
    /// Master seed for position, pair and warm-up scheduling.
    #[arg(long, default_value_t = 0)]
    pub(crate) seed: u64,
    /// Bootstrap resamples used for each arm's median confidence interval.
    #[arg(long, default_value_t = 10_000, value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) bootstrap_samples: u32,
    /// Warn when a self pair's median difference exceeds this many per cent.
    #[arg(long)]
    pub(crate) self_tolerance_percent: Option<f64>,
    /// A durable read: an existing matching directory resumes or extends.
    #[arg(long = "dir")]
    pub(crate) run_directory: Option<PathBuf>,
    /// Archive an existing --dir and start a fresh read there.
    #[arg(long, requires = "run_directory")]
    pub(crate) restart: bool,
    #[command(flatten)]
    pub(crate) host_load: HostLoadArgs,
    /// Comma-separated search-thread counts; enables a pinned scaling sweep.
    #[arg(long, value_name = "1,2,4,8")]
    pub(crate) scale_threads: Option<String>,
    /// Advertised UCI spin option controlling engine search threads.
    #[arg(long, requires = "scale_threads")]
    pub(crate) threads_option: Option<String>,
    /// Whole physical cores a scaling sweep leaves free for the harness and
    /// the operating system, counted from the lowest-numbered. With --cores,
    /// the sweep uses the cores listed, one CPU of each, in their order.
    #[arg(
        long,
        requires = "scale_threads",
        default_value_t = colosseum_engine::DEFAULT_AUTO_HEADROOM_PHYSICAL_CORES
    )]
    pub(crate) headroom_cores: usize,
    /// Hash allocation rule used by a scaling sweep.
    #[arg(long, value_enum, default_value_t = NpsHashPolicyArg::FixedTotal)]
    pub(crate) hash_policy: NpsHashPolicyArg,
    /// Hash MiB: total under fixed-total, or per thread under per-thread.
    #[arg(long, default_value_t = 16, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) hash_mb: u64,
    /// Advertised UCI spin option controlling hash size.
    #[arg(long, default_value = "Hash")]
    pub(crate) hash_option: String,
    /// Treat the host as one that cannot pin processes, for a test.
    #[arg(long = "__without-pinning", hide = true)]
    pub(crate) without_pinning: bool,
    /// Maximum wall time allowed for the fixed-node search.
    #[arg(long, default_value_t = 60_000, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) deadline_ms: u64,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum NpsStateArg {
    Cold,
    Warm,
    Session,
}

impl From<NpsStateArg> for NpsStatePolicy {
    fn from(value: NpsStateArg) -> Self {
        match value {
            NpsStateArg::Cold => Self::Cold,
            NpsStateArg::Warm => Self::Warm,
            NpsStateArg::Session => Self::Session,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum NpsHashPolicyArg {
    FixedTotal,
    PerThread,
}

impl From<NpsHashPolicyArg> for NpsHashPolicy {
    fn from(value: NpsHashPolicyArg) -> Self {
        match value {
            NpsHashPolicyArg::FixedTotal => Self::FixedTotal,
            NpsHashPolicyArg::PerThread => Self::PerThread,
        }
    }
}

/// A positions file as part of the read's identity: its content counts, its
/// path does not.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PositionsFile {
    pub(crate) format: String,
    pub(crate) sha256: String,
    pub(crate) count: usize,
}

/// The FENs of a positions file, in the format its extension names. Every
/// position must parse.
pub(crate) fn read_positions_file(path: &Path) -> Result<(Vec<String>, PositionsFile), String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("cannot read positions file {}: {error}", path.display()))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|error| format!("positions file is not UTF-8: {error}"))?;
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let (format, lines) = match extension.as_str() {
        "epd" => (SuiteInputFormat::Epd, text.to_owned()),
        "fen" => (SuiteInputFormat::Fen, text.to_owned()),
        "jsonl" => {
            let mut fens = Vec::new();
            for (index, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let value: serde_json::Value = serde_json::from_str(line).map_err(|error| {
                    format!("positions file line {} is not JSON: {error}", index + 1)
                })?;
                let fen = value["fen"].as_str().ok_or_else(|| {
                    format!("positions file line {} has no `fen` string", index + 1)
                })?;
                fens.push(fen.to_owned());
            }
            (SuiteInputFormat::Fen, fens.join("\n"))
        }
        _ => {
            return Err(format!(
                "positions file {} must end in .epd, .fen or .jsonl",
                path.display()
            ));
        }
    };
    let mut fens = Vec::new();
    for entry in parse_suite_input(&lines, format) {
        match entry {
            SuiteEntry::Position(position) => fens.push(position.fen),
            SuiteEntry::Malformed(malformed) => {
                return Err(format!(
                    "positions file entry {} is not a position: {}",
                    malformed.index, malformed.reason
                ));
            }
        }
    }
    if fens.is_empty() {
        return Err(format!(
            "positions file {} holds no position",
            path.display()
        ));
    }
    let count = fens.len();
    Ok((
        fens,
        PositionsFile {
            format: extension,
            sha256: hex(&Sha256::digest(&bytes)),
            count,
        },
    ))
}

fn configuration_error(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("configuration error: {message}");
    ExitCode::from(2)
}

pub(crate) async fn run_nps(
    command: NpsCommand,
    machine: bool,
    dry_run: bool,
    cancellation: Cancellation,
) -> ExitCode {
    let base_launch = match command.engine.resolve() {
        Ok(launch) => launch,
        Err(error) => return configuration_error(error),
    };
    if let Some(tolerance) = command.self_tolerance_percent
        && (!tolerance.is_finite() || tolerance < 0.0)
    {
        return configuration_error("--self-tolerance-percent must be finite and non-negative");
    }
    if command.cold_init_depth.is_some() && !matches!(command.state, NpsStateArg::Cold) {
        return configuration_error("--cold-init-depth applies to --state cold only");
    }
    if command.loaded.is_some() && command.scale_threads.is_some() {
        return configuration_error("--loaded and --scale-threads are two different reads");
    }
    let host = || {
        let host = ReadHost::detect();
        if command.without_pinning {
            host.without_pinning()
        } else {
            host
        }
    };
    if command.scale_threads.is_some() {
        let host = host();
        return run_nps_scaling(command, base_launch, &host, machine, dry_run).await;
    }
    let comparison = command.against.is_some()
        || command.self_pair
        || !command.a_builds.is_empty()
        || !command.b_builds.is_empty();
    if comparison && command.against.is_none() && !command.self_pair {
        return configuration_error("NPS comparison requires --against or --self-pair");
    }
    if comparison && !command.moves.is_empty() {
        return configuration_error("--move is currently limited to single-sample nps");
    }
    if !comparison
        && (command.run_directory.is_some()
            || command.positions_file.is_some()
            || command.loaded.is_some()
            || !command.a_options.is_empty()
            || !command.b_options.is_empty())
    {
        return configuration_error(
            "--dir, --positions-file, --loaded and per-arm options apply to an A/B read (--against or --self-pair)",
        );
    }
    let (positions, positions_file) = match &command.positions_file {
        Some(path) => match read_positions_file(path) {
            Ok((positions, file)) => (positions, Some(file)),
            Err(error) => return configuration_error(error),
        },
        None if command.positions.is_empty() => (vec!["startpos".to_owned()], None),
        None => (command.positions.clone(), None),
    };
    let loaded = match command.loaded {
        Some(engines) => {
            let counted = command.count_positions.unwrap_or(positions.len());
            match nps_load(engines, counted, &base_launch.allocated_cpus, &host()) {
                Ok(load) => Some(load),
                Err(error) => return configuration_error(error),
            }
        }
        None => None,
    };
    let schedule = if loaded.is_some() {
        NPS_LOADED_SCHEDULE_VERSION
    } else {
        NPS_SCHEDULE_VERSION
    };
    let design = NpsExperimentDesign {
        nodes: command.nodes,
        positions,
        warmup_repetitions: command.warmup,
        deadline_ms: command.deadline_ms,
        state_policy: command.state.into(),
        seed: command.seed,
        cold_init_depth: command.cold_init_depth,
        schedule: schedule.to_owned(),
        loaded,
    };
    let participants = if comparison {
        match nps_participants(&base_launch, &command) {
            Ok(participants) => participants,
            Err(error) => return configuration_error(error),
        }
    } else {
        vec![NpsExperimentParticipant {
            arm: "A".into(),
            build: nps_build_label(&base_launch.executable, "A", 1),
            sha256: None,
            participant: RuntimeParticipant {
                id: ParticipantId::from_u128(1),
                launch: base_launch,
            },
        }]
    };
    // A layout that cannot run is refused before anything starts.
    if design.loaded.is_some()
        && let Err(error) = nps_pass_schedule(&participants, &design, false, 0)
    {
        return configuration_error(error);
    }
    let mut path_pointers = Vec::new();
    for (index, item) in participants.iter().enumerate() {
        path_pointers.push(format!(
            "/participants/{index}/participant/launch/executable"
        ));
        if item.participant.launch.working_directory.is_some() {
            path_pointers.push(format!(
                "/participants/{index}/participant/launch/working_directory"
            ));
        }
    }
    let current_directory = match std::env::current_dir() {
        Ok(directory) => directory,
        Err(error) => {
            return configuration_error(format!("cannot read current directory: {error}"));
        }
    };
    // The read's identity: what is searched and how. The cycle count is left
    // out, so a resume may extend it. The bootstrap count and the self-pair
    // tolerance only affect the report.
    let resolved = match resolve_config(
        built_in_defaults(),
        None,
        json!({
            "command": "nps",
            "participants": participants,
            "design": design,
            "positions_file": positions_file,
            "arms": ["A", "B"],
            "contrasts": [["A", "B"]],
        }),
        &[],
        &current_directory,
        &path_pointers,
    ) {
        Ok(resolved) => resolved,
        Err(error) => return configuration_error(error),
    };
    let participants: Vec<NpsExperimentParticipant> =
        serde_json::from_value(resolved.value()["participants"].clone())
            .expect("resolved NPS participants retain their schema");
    let design: NpsExperimentDesign = serde_json::from_value(resolved.value()["design"].clone())
        .expect("resolved NPS design retains its schema");
    if dry_run {
        let invocations = participants
            .iter()
            .map(|item| &item.participant.launch)
            .collect();
        print_output(
            &MachineOutput::DryRun {
                command: "nps",
                config_sha256: resolved.sha256(),
                resolved_configuration: resolved.value(),
                invocations,
                wave_shape: None,
                overlap_shape: None,
                rail_warnings: None,
                thread_warnings: &[],
                engine_options: None,
                run_directory: command.run_directory.as_deref().filter(|_| comparison).map(
                    |root| {
                        crate::nps_driver::preview_durable(
                            root,
                            &resolved,
                            command.restart,
                            command.cycles,
                        )
                    },
                ),
            },
            machine,
        );
        return ExitCode::SUCCESS;
    }
    if design.positions == ["startpos"] {
        eprintln!(
            "nps warning: startpos alone is a weak workload; use representative positions for decisions"
        );
    }
    if !comparison {
        let request = NpsRequest {
            nodes: design.nodes,
            position: design.positions[0].clone(),
            moves: command.moves,
            deadline_ms: design.deadline_ms,
        };
        return print_nps_result(
            MeasureNps::execute(
                &AffinityUciSessionFactory::new(apply_nps_affinity),
                &participants[0].participant,
                request,
            )
            .await,
            machine,
        );
    }
    if let Some(root) = command.run_directory {
        return Box::pin(crate::nps_driver::run_durable(
            crate::nps_driver::DurableRead {
                root,
                restart: command.restart,
                resolved,
                participants,
                design,
                cycles: command.cycles,
                bootstrap_samples: command.bootstrap_samples,
                self_tolerance_percent: command.self_tolerance_percent,
                idle_window: command.host_load.window(),
                positions_file: command.positions_file,
                machine,
                cancellation,
            },
        ))
        .await;
    }
    if let Some(load) = &design.loaded {
        leave_measured_cores(load);
    }
    match CompareNps::execute(
        &AffinityUciSessionFactory::new(apply_nps_affinity),
        &participants,
        design,
        command.cycles,
        command.bootstrap_samples,
    )
    .await
    {
        Ok(report) => {
            self_pair_notes(&report, command.self_tolerance_percent);
            if machine {
                print_json(&MachineOutput::NpsComparison { report });
            } else {
                for line in report_lines(&report) {
                    println!("{line}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("nps measurement failed: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The engines' cores of a loaded read, or why it cannot run here.
fn nps_load(
    engines: u32,
    counted_positions: usize,
    cpus: &CpuAllocation,
    host: &ReadHost,
) -> Result<NpsLoad, String> {
    host.cpu_time
        .as_ref()
        .map_err(|reason| format!("--loaded: {reason}"))?;
    let cores = match (cpus, host.pinning_unavailable()) {
        (CpuAllocation::Enforced(_), Some(reason)) => return Err(cannot_pin(reason)),
        (CpuAllocation::Enforced(cpus), None) => {
            let topology = host
                .topology
                .as_ref()
                .map_err(|error| format!("--loaded needs the CPU topology: {error}"))?;
            loaded_cores(engines, cpus, topology)?
        }
        (_, None) => return Err("--loaded needs --cores".into()),
        (_, Some(_)) => {
            let fast = host
                .fast_cores()
                .map_err(|reason| format!("--loaded: {reason}"))?;
            if engines as usize > fast.physical_cores {
                return Err(format!(
                    "--loaded {engines}: engines that cannot be pinned need a fast core each, and this host has {} ({})",
                    fast.physical_cores, fast.name
                ));
            }
            vec![Vec::new(); engines as usize]
        }
    };
    Ok(NpsLoad {
        pinned: cores.iter().all(|cpus| !cpus.is_empty()),
        cores,
        counted_positions,
    })
}

fn cannot_pin(reason: &str) -> String {
    format!("--cores cannot be enforced here: {reason}; without it the engines run unpinned")
}

/// The listed CPUs by physical core, in the list's order. Two engines on one
/// core would slow each other down, so each engine needs a core of its own.
fn loaded_cores(
    engines: u32,
    cpus: &[LogicalCpuId],
    topology: &CpuTopology,
) -> Result<Vec<Vec<LogicalCpuId>>, String> {
    let known = topology
        .cores()
        .ok_or("--loaded needs to know which logical CPUs share a core")?;
    let mut cores = Vec::<(usize, Vec<LogicalCpuId>)>::new();
    for cpu in cpus {
        let core = known
            .iter()
            .position(|core| core.logical_cpus.contains(cpu))
            .ok_or_else(|| format!("--cores: this host has no CPU {}:{}", cpu.group, cpu.number))?;
        match cores.iter_mut().find(|(index, _)| *index == core) {
            Some((_, listed)) => listed.push(*cpu),
            None => cores.push((core, vec![*cpu])),
        }
    }
    if cores.len() != engines as usize {
        return Err(format!(
            "--loaded {engines} needs {engines} physical cores, one for each engine; --cores lists CPUs of {}",
            cores.len()
        ));
    }
    Ok(cores.into_iter().map(|(_, cpus)| cpus).collect())
}

/// Where the CLI itself may run during a loaded read: the cores without an
/// engine, or else the idle siblings of the engines' CPUs.
fn unmeasured_cpus(
    load: &NpsLoad,
    cores: &[PhysicalCore],
    allowed: &[LogicalCpuId],
) -> Vec<LogicalCpuId> {
    let measured = load.cores.iter().flatten().collect::<BTreeSet<_>>();
    let allowed_free = |core: &PhysicalCore| {
        core.logical_cpus
            .iter()
            .filter(|cpu| allowed.contains(cpu) && !measured.contains(cpu))
            .copied()
            .collect::<Vec<_>>()
    };
    let whole = cores
        .iter()
        .filter(|core| !core.logical_cpus.iter().any(|cpu| measured.contains(cpu)))
        .flat_map(allowed_free)
        .collect::<Vec<_>>();
    if whole.is_empty() {
        cores.iter().flat_map(allowed_free).collect()
    } else {
        whole
    }
}

/// Moves this process off the engines' cores, and says so when it cannot. An
/// engine is pinned before it starts, so it does not inherit this.
pub(crate) fn leave_measured_cores(load: &NpsLoad) {
    if !load.pinned {
        return;
    }
    let moved = detect_cpu_topology()
        .map_err(|error| error.to_string())
        .and_then(|topology| {
            let allowed = detect_allowed_cpu_set(&topology).map_err(|error| error.to_string())?;
            let (Some(cores), Some(allowed)) = (topology.cores(), allowed.cpus()) else {
                return Err("the host's CPUs are not known".into());
            };
            let free = unmeasured_cpus(load, cores, allowed);
            if free.is_empty() {
                return Err("the engines hold every CPU".into());
            }
            apply_nps_affinity(std::process::id(), &CpuAllocation::Enforced(free))
        });
    if let Err(reason) = moved {
        eprintln!("nps note: the CLI itself shares the measured cores: {reason}");
    }
}

/// Notes on the self pair, which measures harness noise: none was recorded, or
/// its difference passed the given tolerance.
pub(crate) fn self_pair_notes(report: &NpsExperimentReport, tolerance: Option<f64>) {
    let Some(contrast) = report.contrasts.first() else {
        return;
    };
    match contrast.self_pair_median_difference_percent {
        None => eprintln!(
            "nps note: no self pair was recorded; run --self-pair under matching conditions to measure harness noise"
        ),
        Some(difference) => {
            if let Some(tolerance) = tolerance
                && difference.abs() > tolerance
            {
                eprintln!(
                    "nps warning: self-pair median difference {difference:+.3}% exceeds the given tolerance +/-{tolerance:.3}%"
                );
            }
        }
    }
}

fn interval_text(interval: &colosseum_application::NpsInterval) -> String {
    format!(
        "{:+.2}%..{:+.2}% (df {:.1})",
        interval.low_percent, interval.high_percent, interval.degrees_of_freedom
    )
}

fn signed_thousands(value: f64) -> String {
    if value >= 0.0 {
        format!("+{}", thousands(value))
    } else {
        thousands(value)
    }
}

/// What a report says of engines that were not pinned: how much of their CPU
/// time efficiency cores gave, or that the system does not tell.
fn unpinned_text(shares: &[Option<f64>]) -> String {
    let told = shares.iter().copied().collect::<Option<Vec<_>>>();
    match told.filter(|shares| !shares.is_empty()) {
        Some(shares) => format!(
            "share of CPU time on efficiency cores: mean {:.2}%, highest {:.2}%",
            100.0 * shares.iter().sum::<f64>() / shares.len() as f64,
            100.0 * shares.iter().copied().fold(0.0, f64::max)
        ),
        None => "this system does not tell how much ran on efficiency cores".into(),
    }
}

/// One arm's engines in a loaded read. A low CPU-over-wall ratio marks an engine
/// that was kept off its core.
fn engine_line(arm: &str, engines: &[NpsEngineFigures]) -> Option<String> {
    let mut ratios = Vec::new();
    let mut wall_rates = Vec::new();
    for engine in engines.iter().filter(|engine| engine.engine.arm == arm) {
        ratios.push(engine.cpu_over_wall);
        wall_rates.push(engine.span_wall_rate_nps);
    }
    ratios.sort_by(f64::total_cmp);
    wall_rates.sort_by(f64::total_cmp);
    let middle = |sorted: &[f64]| (sorted[(sorted.len() - 1) / 2] + sorted[sorted.len() / 2]) / 2.0;
    let lowest = ratios.first()?;
    Some(format!(
        "  CPU time over wall time: median {:.4}, lowest {lowest:.4} over {} engine cycles; wall rate with the gaps between searches: median {} NPS",
        middle(&ratios),
        ratios.len(),
        thousands(middle(&wall_rates))
    ))
}

pub(crate) fn report_lines(report: &NpsExperimentReport) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(load) = &report.design.loaded {
        lines.push(format!(
            "loaded read: {} engines at once, {} positions counted; every rate is over the engines' CPU time unless it says wall",
            load.cores.len(),
            load.counted_positions
        ));
        if !load.pinned {
            let shares = report
                .engines
                .iter()
                .map(|engine| engine.efficiency_core_share)
                .collect::<Vec<_>>();
            lines.push(format!(
                "not pinned: the system chose the cores of every engine; {}",
                unpinned_text(&shares)
            ));
        }
    }
    for arm in &report.arms {
        lines.push(format!(
            "arm {}: level {} NPS over {} build(s); median {:.3} NPS (95% bootstrap CI {:.3}..{:.3}); best build {:.3}",
            arm.arm,
            thousands(arm.level_nps),
            arm.builds.len(),
            arm.median_nps,
            arm.median_ci95[0],
            arm.median_ci95[1],
            arm.best_of_nps
        ));
        for build in &arm.builds {
            lines.push(format!(
                "  {}: cycle median {} NPS; median {:.3} over {} samples",
                build.build,
                thousands(build.cycle_median_nps),
                build.median_nps,
                build.samples
            ));
        }
        lines.extend(engine_line(&arm.arm, &report.engines));
    }
    for contrast in &report.contrasts {
        let estimate = &contrast.estimate;
        let mut line = format!(
            "{} against {}: {:+.2}% ({} NPS)",
            contrast.second,
            contrast.first,
            estimate.difference_percent,
            signed_thousands(estimate.difference_nps)
        );
        if let Some(pooled) = &estimate.pooled {
            line.push_str(&format!("; 95% t pooled {}", interval_text(pooled)));
        }
        if let Some(welch) = &estimate.welch {
            line.push_str(&format!(", Welch {}", interval_text(welch)));
        }
        if let Some(paired) = &estimate.paired {
            line.push_str(&format!(", paired {}", interval_text(paired)));
        }
        if let Some(reason) = &estimate.interval_unavailable {
            line.push_str(&format!("; no t-interval: {reason}"));
        }
        lines.push(line);
        // The engines of a loaded read search at once, so it has no pairs.
        if report.design.loaded.is_none() {
            lines.push(format!(
                "per-round ratio SD: {}",
                contrast.per_round_ratio_sd.map_or_else(
                    || "unavailable (need at least two rounds)".into(),
                    |value| format!("{value:.6} over {} pairs", contrast.ratio_pairs)
                )
            ));
        }
        if let Some(difference) = contrast.self_pair_median_difference_percent {
            lines.push(format!("self pair: median difference {difference:+.3}%"));
        }
    }
    let nodes = &report.node_reports;
    if nodes.unconfirmed() > 0 {
        let ratios = report
            .arms
            .iter()
            .filter_map(|arm| {
                Some(format!(
                    "{} {:.3}",
                    arm.arm, arm.node_reports.reported_over_requested?
                ))
            })
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "node reports: {} of {} searches reported fewer nodes than the budget and {} none{}; the rate is the requested nodes over the {} time, whatever the engine reported",
            nodes.short,
            nodes.reached + nodes.short + nodes.missing,
            nodes.missing,
            if ratios.is_empty() {
                String::new()
            } else {
                format!("; reported/requested {ratios}")
            },
            if report.design.loaded.is_some() {
                "CPU"
            } else {
                "harness"
            }
        ));
    }
    let divergence = report
        .divergence
        .arms
        .iter()
        .map(|arm| {
            format!(
                "{} {} searches on {} positions",
                arm.arm, arm.repeats_differing, arm.positions_differing
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let between = report
        .contrasts
        .first()
        .map_or(0, |contrast| contrast.positions_differing);
    lines.push(format!(
        "trees: {divergence} differ from their arm's first search; the arms differ on {between} positions{}",
        if report.divergence.tree_check {
            ""
        } else {
            " (not a tree check: a build sets more than one thread)"
        }
    ));
    lines
}

pub(crate) fn apply_nps_affinity(
    process_id: u32,
    allocation: &colosseum_application::CpuAllocation,
) -> Result<(), String> {
    colosseum_engine::apply_process_affinity(process_id, allocation)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

pub(crate) async fn run_nps_scaling(
    command: NpsCommand,
    base_launch: EngineLaunchSpec,
    host: &ReadHost,
    machine: bool,
    dry_run: bool,
) -> ExitCode {
    if command.against.is_some()
        || command.self_pair
        || !command.a_builds.is_empty()
        || !command.b_builds.is_empty()
        || !command.a_options.is_empty()
        || !command.b_options.is_empty()
        || !command.moves.is_empty()
        || command.run_directory.is_some()
        || command.positions_file.is_some()
    {
        eprintln!(
            "configuration error: scaling sweep cannot be combined with A/B builds, per-arm options, --move, --dir or --positions-file"
        );
        return ExitCode::from(2);
    }
    let threads = match parse_scaling_threads(command.scale_threads.as_deref().unwrap_or_default())
    {
        Ok(threads) => threads,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    let Some(threads_option) = command.threads_option.as_deref() else {
        eprintln!("configuration error: --threads-option is required for a scaling sweep");
        return ExitCode::from(2);
    };
    let pool = match scaling_pool(host, &base_launch.allocated_cpus, command.headroom_cores) {
        Ok(pool) => pool,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    if threads.last().copied().unwrap_or(0) as usize > pool.size() {
        eprintln!(
            "configuration error: requested {} threads but only {} {} available after --headroom-cores {}",
            threads.last().copied().unwrap_or(0),
            pool.size(),
            pool.describe(),
            command.headroom_cores
        );
        return ExitCode::from(2);
    }
    let positions = if command.positions.is_empty() {
        vec!["startpos".into()]
    } else {
        command.positions.clone()
    };
    if positions == ["startpos"] {
        eprintln!(
            "nps warning: startpos alone is a weak workload; use representative positions for decisions"
        );
    }
    let hash_policy: NpsHashPolicy = command.hash_policy.into();
    let mut jobs = Vec::new();
    for (job_index, thread_count) in threads.iter().copied().enumerate() {
        let cpus = match &pool {
            ScalingPool::Pinned { cores, .. } => scaling_point_cpus(cores, thread_count),
            ScalingPool::Unpinned { .. } => Vec::new(),
        };
        let point_hash = match scaling_hash_mb(hash_policy, command.hash_mb, thread_count) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("configuration error: {error}");
                return ExitCode::from(2);
            }
        };
        let mut launch = base_launch.clone();
        launch.options.insert(
            threads_option.to_owned(),
            UciOptionValue::String(thread_count.to_string()),
        );
        launch.options.insert(
            command.hash_option.clone(),
            UciOptionValue::String(point_hash.to_string()),
        );
        launch.allocated_cpus = match &pool {
            ScalingPool::Pinned { .. } => CpuAllocation::Enforced(cpus.clone()),
            ScalingPool::Unpinned { .. } => CpuAllocation::Unrestricted,
        };
        let participants = ["A", "B"]
            .into_iter()
            .enumerate()
            .map(|(side, arm)| NpsExperimentParticipant {
                arm: arm.into(),
                build: format!("{}t", thread_count),
                sha256: None,
                participant: RuntimeParticipant {
                    id: ParticipantId::from_u128((job_index * 2 + side + 1) as u128),
                    launch: launch.clone(),
                },
            })
            .collect();
        let selected_characteristics = pool
            .characteristics()
            .iter()
            .filter(|item| item.logical_cpus.iter().any(|cpu| cpus.contains(cpu)))
            .collect::<Vec<_>>();
        let mut core_classes = selected_characteristics
            .iter()
            .map(|item| format!("{:?}", item.core_class))
            .collect::<Vec<_>>();
        core_classes.sort();
        core_classes.dedup();
        let mut numa_nodes = selected_characteristics
            .iter()
            .filter_map(|item| item.numa_node)
            .map(|node| format!("{}:{}", node.group, node.number))
            .collect::<Vec<_>>();
        numa_nodes.sort();
        numa_nodes.dedup();
        jobs.push(NpsScalingJob {
            threads: thread_count,
            hash_mb: point_hash,
            cpus,
            core_classes,
            numa_nodes,
            participants,
            design: NpsExperimentDesign {
                nodes: command.nodes,
                positions: positions.clone(),
                warmup_repetitions: command.warmup,
                deadline_ms: command.deadline_ms,
                state_policy: command.state.into(),
                seed: command.seed,
                cold_init_depth: command.cold_init_depth,
                schedule: NPS_SCHEDULE_VERSION.to_owned(),
                loaded: None,
            },
            cycles: command.cycles,
            bootstrap_samples: command.bootstrap_samples,
        });
    }
    let current_directory = match std::env::current_dir() {
        Ok(value) => value,
        Err(error) => {
            eprintln!("configuration error: cannot read current directory: {error}");
            return ExitCode::from(2);
        }
    };
    let mut path_pointers = Vec::new();
    for (job, scaling_job) in jobs.iter().enumerate() {
        for (participant, side) in scaling_job.participants.iter().enumerate().take(2) {
            path_pointers.push(format!(
                "/jobs/{job}/participants/{participant}/participant/launch/executable"
            ));
            if side.participant.launch.working_directory.is_some() {
                path_pointers.push(format!(
                    "/jobs/{job}/participants/{participant}/participant/launch/working_directory"
                ));
            }
        }
    }
    let mut configuration = json!({
        "command": "nps-scaling",
        "hash_policy": hash_policy,
        "threads_option": threads_option,
        "hash_option": command.hash_option,
        "headroom_cores": command.headroom_cores,
        "jobs": jobs,
        "topology": host.topology.as_ref().ok(),
    });
    match &pool {
        ScalingPool::Pinned {
            characteristics, ..
        } => configuration["characteristics"] = json!(characteristics),
        ScalingPool::Unpinned { .. } => {
            configuration["pinned"] = json!(false);
            configuration["core_types"] = json!(host.core_types.as_ref().ok());
        }
    }
    let resolved = match resolve_config(
        built_in_defaults(),
        None,
        configuration,
        &[],
        &current_directory,
        &path_pointers,
    ) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    let jobs: Vec<NpsScalingJob> = serde_json::from_value(resolved.value()["jobs"].clone())
        .expect("resolved scaling jobs retain their schema");
    if dry_run {
        let invocations = jobs
            .iter()
            .flat_map(|job| job.participants.iter().map(|item| &item.participant.launch))
            .collect();
        print_output(
            &MachineOutput::DryRun {
                command: "nps-scaling",
                config_sha256: resolved.sha256(),
                resolved_configuration: resolved.value(),
                invocations,
                wave_shape: None,
                overlap_shape: None,
                rail_warnings: None,
                thread_warnings: &[],
                engine_options: None,
                run_directory: None,
            },
            machine,
        );
        return ExitCode::SUCCESS;
    }
    let pinned = matches!(pool, ScalingPool::Pinned { .. });
    let factory = AffinityUciSessionFactory::new(apply_nps_affinity);
    let mut inputs = Vec::new();
    for job in jobs {
        let comparison = match CompareNps::execute(
            &factory,
            &job.participants,
            job.design,
            job.cycles,
            job.bootstrap_samples,
        )
        .await
        {
            Ok(value) => value,
            Err(error) => {
                eprintln!("nps scaling failed at {} threads: {error}", job.threads);
                return ExitCode::FAILURE;
            }
        };
        let mut values = comparison
            .samples
            .iter()
            .map(|sample| sample.measurement.authoritative_nps)
            .collect::<Vec<_>>();
        values.sort_by(f64::total_cmp);
        let median_nps = if values.len().is_multiple_of(2) {
            (values[values.len() / 2 - 1] + values[values.len() / 2]) / 2.0
        } else {
            values[values.len() / 2]
        };
        inputs.push(NpsScalingInput {
            threads: job.threads,
            pinned_physical_cores: if pinned { job.threads } else { 0 },
            hash_mb: job.hash_mb,
            median_nps,
            core_classes: job.core_classes,
            numa_nodes: job.numa_nodes,
            pinned,
            efficiency_core_share: efficiency_core_share(
                comparison
                    .samples
                    .iter()
                    .map(|sample| sample.measurement.cpu_time),
            ),
        });
    }
    let report = match summarize_nps_scaling(hash_policy, inputs) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("nps scaling failed: {error}");
            return ExitCode::FAILURE;
        }
    };
    if machine {
        print_json(&MachineOutput::NpsScaling { report });
    } else {
        if !pinned {
            println!(
                "not pinned: the system chose the cores of every thread; {}",
                unpinned_text(
                    &report
                        .points
                        .iter()
                        .map(|point| point.input.efficiency_core_share)
                        .collect::<Vec<_>>()
                )
            );
        }
        for point in &report.points {
            println!(
                "{} threads / {} / {} MiB Hash: {:.3} NPS, {:.3}x speedup, {:.2}% efficiency",
                point.input.threads,
                if pinned {
                    format!("{} cores", point.input.pinned_physical_cores)
                } else {
                    "not pinned".into()
                },
                point.input.hash_mb,
                point.input.median_nps,
                point.speedup,
                point.parallel_efficiency * 100.0
            );
        }
    }
    ExitCode::SUCCESS
}

/// The cores a scaling sweep may use.
#[derive(Debug)]
enum ScalingPool {
    Pinned {
        cores: Vec<PhysicalCore>,
        characteristics: CpuCharacteristics,
    },
    /// This many fast cores, wherever the system puts the threads.
    Unpinned { fast_cores: usize },
}

impl ScalingPool {
    fn size(&self) -> usize {
        match self {
            Self::Pinned { cores, .. } => cores.len(),
            Self::Unpinned { fast_cores } => *fast_cores,
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::Pinned { .. } => "allowed physical cores are",
            Self::Unpinned { .. } => "fast cores are",
        }
    }

    fn characteristics(&self) -> &[PhysicalCoreCharacteristics] {
        match self {
            Self::Pinned {
                characteristics, ..
            } => &characteristics.cores,
            Self::Unpinned { .. } => &[],
        }
    }
}

fn scaling_pool(
    host: &ReadHost,
    cpus: &CpuAllocation,
    headroom: usize,
) -> Result<ScalingPool, String> {
    let topology = host
        .topology
        .as_ref()
        .map_err(|error| format!("scaling requires exact CPU topology: {error}"))?;
    if let Some(reason) = host.pinning_unavailable() {
        if *cpus != CpuAllocation::Unrestricted {
            return Err(cannot_pin(reason));
        }
        let fast = host
            .fast_cores()
            .map_err(|reason| format!("scaling without pinning: {reason}"))?;
        return Ok(ScalingPool::Unpinned {
            fast_cores: fast.physical_cores.saturating_sub(headroom),
        });
    }
    let allowed = detect_allowed_cpu_set(topology)
        .map_err(|error| format!("scaling requires the allowed CPU set: {error}"))?;
    let characteristics = detect_cpu_characteristics(topology)
        .map_err(|error| format!("scaling requires CPU class/NUMA evidence: {error}"))?;
    let policy = match cpus {
        CpuAllocation::Enforced(cpus) => CpuPlacementPolicy::Explicit { cpus: cpus.clone() },
        _ => scaling_placement_policy(headroom),
    };
    let placement = plan_cpu_placement(
        topology,
        &allowed,
        &characteristics,
        &host.core_types,
        &policy,
    )
    .map_err(|error| {
        format!("cannot allocate scaling cores: {error}; or list them with --cores")
    })?;
    let cores = match placement {
        CpuPlacementPlan::WholePhysicalCores { cores, .. } => cores,
        CpuPlacementPlan::ExplicitLogicalCpus { physical_cores, .. } => {
            // Two threads on one core would hide the engine's own scaling.
            if let Some(core) = physical_cores
                .iter()
                .find(|core| core.logical_cpus.len() > 1)
            {
                return Err(format!(
                    "--cores: a sweep takes one CPU of each core, and {} share one",
                    cpu_list_text(&core.logical_cpus)
                ));
            }
            physical_cores
        }
        CpuPlacementPlan::Unrestricted => {
            return Err("scaling requires whole physical-core placement".into());
        }
    };
    Ok(ScalingPool::Pinned {
        cores,
        characteristics,
    })
}

/// CPU pool of a pinned scaling sweep: one logical CPU per physical core, because SMT
/// siblings share one core's work and would hide the engine's own scaling.
/// `headroom` keeps the lowest-numbered cores free, and with them CPU 0, which
/// services most interrupts.
pub(crate) fn scaling_placement_policy(headroom: usize) -> CpuPlacementPolicy {
    CpuPlacementPolicy::auto(headroom).for_multi_threaded_engines()
}

/// The CPUs of one point: the first `threads` cores of the pool, so larger
/// points extend smaller ones.
pub(crate) fn scaling_point_cpus(
    cores: &[colosseum_engine::PhysicalCore],
    threads: u32,
) -> Vec<colosseum_application::LogicalCpuId> {
    cores[..threads as usize]
        .iter()
        .flat_map(|core| core.logical_cpus.iter().copied())
        .collect()
}

pub(crate) fn parse_scaling_threads(value: &str) -> Result<Vec<u32>, String> {
    let mut threads = value
        .split(',')
        .map(|item| {
            item.parse::<u32>()
                .map_err(|_| format!("invalid scaling thread count {item:?}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    threads.sort_unstable();
    if threads.first().copied() != Some(1)
        || threads.contains(&0)
        || threads.windows(2).any(|pair| pair[0] == pair[1])
    {
        return Err("scaling thread counts must be unique, positive, and include 1".into());
    }
    Ok(threads)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct NpsScalingJob {
    pub(crate) threads: u32,
    pub(crate) hash_mb: u64,
    pub(crate) cpus: Vec<colosseum_application::LogicalCpuId>,
    pub(crate) core_classes: Vec<String>,
    pub(crate) numa_nodes: Vec<String>,
    pub(crate) participants: Vec<NpsExperimentParticipant>,
    pub(crate) design: NpsExperimentDesign,
    pub(crate) cycles: u32,
    pub(crate) bootstrap_samples: u32,
}

pub(crate) fn print_nps_result(
    result: Result<NpsReport, colosseum_application::ApplicationError>,
    machine: bool,
) -> ExitCode {
    match result {
        Ok(report) => {
            if machine {
                print_json(&MachineOutput::Nps { report });
            } else {
                println!("authoritative NPS: {:.3}", report.authoritative_nps);
                println!(
                    "fixed work: {} requested, {} reported{}; harness wall time: {:.3} ms",
                    report.requested_nodes,
                    report
                        .reported_nodes
                        .map_or_else(|| "none".into(), |nodes| nodes.to_string()),
                    match report.node_report() {
                        NodeReport::Reached => "",
                        NodeReport::Short =>
                            " (short of the budget: the engine did not confirm the work)",
                        NodeReport::Missing => " (the engine did not confirm the work)",
                    },
                    report.harness_elapsed_ns as f64 / 1_000_000.0
                );
                println!(
                    "engine diagnostics: time={} ms, nps={}",
                    report
                        .engine_reported_time_ms
                        .map_or_else(|| "unavailable".into(), |value| value.to_string()),
                    report
                        .engine_reported_nps
                        .map_or_else(|| "unavailable".into(), |value| value.to_string())
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("nps measurement failed: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Each arm's builds: the primary executable and `--a-build`s in arm A,
/// `--against` (the primary again for a self pair) and `--b-build`s in arm B.
/// Two identical builds in one arm are refused, because they would fake the
/// spread between builds.
pub(crate) fn nps_participants(
    base: &EngineLaunchSpec,
    command: &NpsCommand,
) -> Result<Vec<NpsExperimentParticipant>, String> {
    let mut paths_a = vec![base.executable.clone()];
    paths_a.extend(command.a_builds.clone());
    let mut paths_b = vec![
        command
            .against
            .clone()
            .unwrap_or_else(|| base.executable.clone()),
    ];
    paths_b.extend(command.b_builds.clone());
    let options_a = arm_options(&command.a_options, "--a-option")?;
    let options_b = arm_options(&command.b_options, "--b-option")?;
    let mut participants = Vec::new();
    for (arm, paths, options) in [("A", paths_a, &options_a), ("B", paths_b, &options_b)] {
        let mut seen = std::collections::BTreeMap::new();
        for (index, executable) in paths.into_iter().enumerate() {
            let sha256 = executable_sha256(&executable)?;
            if let Some(earlier) = seen.insert(sha256.clone(), executable.clone()) {
                return Err(format!(
                    "arm {arm} holds the same bytes twice ({} and {}): one build cannot stand for two",
                    earlier.display(),
                    executable.display()
                ));
            }
            let mut launch = base.clone();
            launch.executable = executable.clone();
            launch.label = Some(nps_build_label(&executable, arm, index + 1));
            for (name, value) in options {
                launch
                    .options
                    .insert(name.clone(), UciOptionValue::String(value.clone()));
            }
            participants.push(NpsExperimentParticipant {
                arm: arm.into(),
                build: launch.label.clone().expect("label assigned"),
                sha256: Some(sha256),
                participant: RuntimeParticipant {
                    id: ParticipantId::from_u128(participants.len() as u128 + 1),
                    launch,
                },
            });
        }
    }
    Ok(participants)
}

fn arm_options(values: &[String], flag: &str) -> Result<Vec<(String, String)>, String> {
    values
        .iter()
        .map(|value| {
            value
                .split_once('=')
                .filter(|(name, _)| !name.trim().is_empty())
                .map(|(name, value)| (name.trim().to_owned(), value.to_owned()))
                .ok_or_else(|| format!("{flag} must use NAME=VALUE syntax: {value}"))
        })
        .collect()
}

pub(crate) fn nps_build_label(path: &Path, arm: &str, ordinal: usize) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map_or_else(|| format!("{arm}-{ordinal}"), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use colosseum_engine::{
        AllowedCpuSet, AllowedCpuSource, CpuCharacteristics, SiblingMapping, TopologySource,
    };

    /// Eight cores; core `i` owns CPUs `i` and `i + 8`.
    fn eight_cores() -> CpuTopology {
        CpuTopology {
            source: TopologySource::LinuxThreadSiblingsList,
            physical_core_count: 8,
            logical_cpu_count: 16,
            sibling_mapping: SiblingMapping::Known {
                cores: (0..8)
                    .map(|cpu| PhysicalCore {
                        logical_cpus: vec![cpu.into(), (cpu + 8).into()],
                    })
                    .collect(),
            },
        }
    }

    /// Without a CPU clock a loaded read is refused for that reason, whatever
    /// else the host offers.
    #[test]
    fn a_loaded_read_is_refused_without_a_cpu_clock() {
        let mut host = ReadHost::detect().without_pinning();
        host.cpu_time = Err("no CPU clock".into());
        let refused = nps_load(2, 1, &CpuAllocation::Unrestricted, &host);
        assert_eq!(refused.unwrap_err(), "--loaded: no CPU clock");
    }

    #[test]
    fn a_loaded_read_gives_each_engine_a_core_and_the_cli_the_others() {
        let topology = eight_cores();
        let cpus = |list: &[u32]| list.iter().map(|&cpu| cpu.into()).collect::<Vec<_>>();
        // CPU 11 is core 3's second CPU, so it goes to that core's engine.
        let cores = loaded_cores(3, &cpus(&[5, 3, 2, 11]), &topology).unwrap();
        assert_eq!(cores, [cpus(&[5]), cpus(&[3, 11]), cpus(&[2])]);
        let shared = loaded_cores(2, &cpus(&[3, 11]), &topology).unwrap_err();
        assert!(shared.contains("CPUs of 1"), "{shared}");
        assert!(loaded_cores(1, &cpus(&[16]), &topology).is_err());

        let all = (0..16).map(Into::into).collect::<Vec<_>>();
        let load = |list: &[u32]| NpsLoad {
            cores: list.iter().map(|&cpu| vec![cpu.into()]).collect(),
            pinned: true,
            counted_positions: 1,
        };
        let known = topology.cores().unwrap();
        // The sibling of a measured CPU is not free: it slows its core down.
        assert_eq!(
            unmeasured_cpus(&load(&[2, 3, 4, 5, 6, 7]), known, &all),
            cpus(&[0, 8, 1, 9])
        );
        assert_eq!(
            unmeasured_cpus(&load(&[2, 3, 4, 5, 6, 7]), known, &cpus(&[1, 2, 9])),
            cpus(&[1, 9])
        );
        // With an engine on every core only the siblings are left.
        assert_eq!(
            unmeasured_cpus(&load(&[0, 1, 2, 3, 4, 5, 6, 7]), known, &all),
            cpus(&[8, 9, 10, 11, 12, 13, 14, 15])
        );
    }

    #[test]
    fn a_scaling_point_holds_one_logical_cpu_per_core_off_the_headroom() {
        let topology = eight_cores();
        let allowed = AllowedCpuSet::Known {
            source: AllowedCpuSource::LinuxSchedulerAffinity,
            cpus: (0..16).map(Into::into).collect(),
        };
        let characteristics = CpuCharacteristics::unknown(&topology).unwrap();
        let unknown = Err(colosseum_engine::UnknownCoreTypes::unknown("not reported"));
        let CpuPlacementPlan::WholePhysicalCores { cores, .. } = plan_cpu_placement(
            &topology,
            &allowed,
            &characteristics,
            &unknown,
            &scaling_placement_policy(1),
        )
        .unwrap() else {
            panic!("a sweep plans whole physical cores");
        };
        let numbers = |threads| {
            scaling_point_cpus(&cores, threads)
                .iter()
                .map(|cpu| cpu.number)
                .collect::<Vec<_>>()
        };
        // Core 0 (CPUs 0 and 8) is the headroom.
        assert_eq!(cores.len(), 7);
        assert_eq!(numbers(1), vec![1]);
        assert_eq!(numbers(4), vec![1, 2, 3, 4]);
        assert_eq!(numbers(7), (1..8).collect::<Vec<_>>());

        // Without headroom the sweep also measures core 0.
        let CpuPlacementPlan::WholePhysicalCores { cores, .. } = plan_cpu_placement(
            &topology,
            &allowed,
            &characteristics,
            &unknown,
            &scaling_placement_policy(0),
        )
        .unwrap() else {
            panic!("a sweep plans whole physical cores");
        };
        assert_eq!(
            scaling_point_cpus(&cores, 8)
                .iter()
                .map(|cpu| cpu.number)
                .collect::<Vec<_>>(),
            (0..8).collect::<Vec<_>>()
        );
    }
}
