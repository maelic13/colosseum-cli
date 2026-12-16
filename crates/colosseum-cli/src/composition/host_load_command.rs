//! The `host-load` command: each logical CPU's busy share over a window,
//! and, given a run's command line, the share of each of its slots' CPUs, as
//! the run would read them before its first game. It reads and launches
//! nothing else, so a client can look before it starts a run.

use std::ffi::OsString;
use std::process::ExitCode;
use std::time::Duration;

use clap::Args;
use colosseum_engine::host_load::{
    LoadGroup, OsCounters, SAMPLE_INTERVAL, measurable_cpus, measure_window,
};
use colosseum_engine::{LogicalCpuId, detect_allowed_cpu_set, detect_cpu_topology};
use serde::Serialize;
use serde_json::Value;

use crate::composition::shared::{MachineOutput, print_json};
use crate::host_load::{CpuShare, cpu_list, load_groups, parse_window, ranges};

#[derive(Debug, Args)]
pub(crate) struct HostLoadCommand {
    /// Seconds to read over, in 500 ms intervals.
    #[arg(long, value_name = "SECONDS", default_value_t = 3.0, value_parser = parse_query_window)]
    window: f64,

    /// Read only these logical CPUs (for example `0-3,8`); every CPU this
    /// process may use by default.
    #[arg(long, value_name = "LIST")]
    cpus: Option<String>,

    /// A run's command line after `--`, as it would be given (`-- match
    /// A B --concurrency 4`): its slots are resolved as its dry run resolves
    /// them, and each is read over its CPUs and their free SMT siblings.
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<OsString>,
}

fn parse_query_window(text: &str) -> Result<f64, String> {
    let seconds = parse_window(text)?;
    if seconds == 0.0 {
        return Err("must be more than 0 seconds".into());
    }
    Ok(seconds)
}

/// One slot group's share of its CPUs outside the run over the window: with
/// no run yet, the CPUs' busy share.
#[derive(Debug, Serialize)]
pub(crate) struct QueryGroup {
    slots: Vec<usize>,
    covered_cpus: Vec<LogicalCpuId>,
    mean: Option<colosseum_engine::host_load::LoadShare>,
    max: Option<colosseum_engine::host_load::LoadShare>,
}

#[derive(Debug, Serialize)]
pub(crate) struct HostLoadQuery {
    window_secs: f64,
    interval_ms: u64,
    cpus: Vec<CpuShare>,
    /// The slots of the command line given, absent without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    groups: Option<Vec<QueryGroup>>,
}

pub(crate) async fn run_host_load(command: HostLoadCommand, machine: bool) -> ExitCode {
    let requested = match command.cpus.as_deref().map(crate::parse_cpu_list) {
        Some(Ok(cpus)) => Some(cpus),
        Some(Err(error)) => {
            eprintln!("configuration error: --cpus: {error}");
            return ExitCode::from(2);
        }
        None => None,
    };
    let slots = if command.command.is_empty() {
        None
    } else {
        match command_slots(&command.command).await {
            Ok(slots) => Some(slots),
            Err(error) => {
                eprintln!("configuration error: {error}");
                return ExitCode::from(2);
            }
        }
    };
    let window = Duration::from_secs_f64(command.window);
    let measured = tokio::task::spawn_blocking(move || read_host(requested, slots, window))
        .await
        .map_err(|error| error.to_string())
        .and_then(|measured| measured);
    let query = match measured {
        Ok(query) => query,
        Err(error) => {
            eprintln!("host-load failed: {error}");
            return ExitCode::from(3);
        }
    };
    if machine {
        print_json(&MachineOutput::HostLoad { report: query });
    } else {
        print_query(&query);
    }
    ExitCode::SUCCESS
}

fn read_host(
    requested: Option<Vec<LogicalCpuId>>,
    slots: Option<Vec<Option<Vec<LogicalCpuId>>>>,
    window: Duration,
) -> Result<HostLoadQuery, String> {
    let topology = detect_cpu_topology().map_err(|error| error.to_string())?;
    let allowed = detect_allowed_cpu_set(&topology).map_err(|error| error.to_string())?;
    let host = measurable_cpus(&topology, &allowed);
    let groups: Option<Vec<LoadGroup>> = slots
        .as_ref()
        .map(|slots| load_groups(slots, &topology, &host));
    let mut cpus = requested.unwrap_or_else(|| host.clone());
    for group in groups.iter().flatten() {
        cpus.extend(group.covered_cpus.iter().copied());
    }
    cpus.sort_unstable();
    cpus.dedup();
    let mut source = OsCounters::new().map_err(|error| error.to_string())?;
    let reading = measure_window(
        &mut source,
        &cpus,
        groups.as_deref().unwrap_or_default(),
        window,
        SAMPLE_INTERVAL,
    )
    .map_err(|error| error.to_string())?;
    Ok(HostLoadQuery {
        window_secs: window.as_secs_f64(),
        interval_ms: SAMPLE_INTERVAL.as_millis() as u64,
        cpus: reading
            .cpus
            .iter()
            .map(|(cpu, figures)| CpuShare {
                cpu: *cpu,
                mean: figures.mean(),
                max: figures.highest(),
            })
            .collect(),
        groups: groups.map(|groups| {
            groups
                .into_iter()
                .zip(&reading.groups)
                .map(|(group, figures)| QueryGroup {
                    slots: group.slots,
                    covered_cpus: group.covered_cpus,
                    mean: figures.mean(),
                    max: figures.highest(),
                })
                .collect()
        }),
    })
}

/// The slots a command line's dry run resolves: each slot's CPUs, `None`
/// for a slot whose engines are not confined.
async fn command_slots(command: &[OsString]) -> Result<Vec<Option<Vec<LogicalCpuId>>>, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let output = tokio::process::Command::new(executable)
        .args(["--json", "--dry-run"])
        .args(command)
        .output()
        .await
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "the command's dry run failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let value: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("the command's dry run printed no JSON: {error}"))?;
    let slots = find_slots(&value)
        .ok_or("the command places no games on slots, so it has no game CPUs to read")?;
    Ok(slots
        .iter()
        .map(|slot| {
            let mut cpus = Vec::new();
            for side in ["engine_a", "engine_b"] {
                let allocation = &slot[side]["allocation"];
                if allocation["mode"] != "enforced" {
                    return None;
                }
                for cpu in allocation["cpus"].as_array()? {
                    cpus.push(serde_json::from_value::<LogicalCpuId>(cpu.clone()).ok()?);
                }
            }
            cpus.sort_unstable();
            cpus.dedup();
            Some(cpus)
        })
        .collect())
}

/// The first array of slot allocations in a dry run's output.
fn find_slots(value: &Value) -> Option<&Vec<Value>> {
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(slots)) = map.get("slots")
                && slots.first().is_some_and(|slot| {
                    slot.get("slot_index").is_some() && slot.get("engine_a").is_some()
                })
            {
                return Some(slots);
            }
            map.values().find_map(find_slots)
        }
        Value::Array(items) => items.iter().find_map(find_slots),
        _ => None,
    }
}

fn print_query(query: &HostLoadQuery) {
    let percent = |share: Option<colosseum_engine::host_load::LoadShare>| {
        share.map_or_else(
            || "-".to_owned(),
            |share| format!("{:.1}%", 100.0 * share.fraction()),
        )
    };
    println!(
        "host load over {:.1} s in {} ms intervals: each logical CPU's busy share, mean and highest interval",
        query.window_secs, query.interval_ms
    );
    for cpu in &query.cpus {
        let name = if cpu.cpu.group == 0 {
            format!("CPU {}", cpu.cpu.number)
        } else {
            format!("CPU {}:{}", cpu.cpu.group, cpu.cpu.number)
        };
        println!(
            "  {name:<9} {:>6} {:>6}",
            percent(cpu.mean),
            percent(cpu.max)
        );
    }
    if let Some(groups) = &query.groups {
        println!("the command's slots, each over its CPUs and their free SMT siblings:");
        for group in groups {
            println!(
                "  {} on CPUs {}: mean {}, highest {}",
                slot_names(&group.slots),
                cpu_list(&group.covered_cpus),
                percent(group.mean),
                percent(group.max)
            );
        }
    }
}

fn slot_names(slots: &[usize]) -> String {
    match slots {
        [slot] => format!("slot {slot}"),
        _ => format!("slots {}", ranges(slots.iter().map(|slot| *slot as u64))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_dry_runs_slots_are_found_wherever_they_sit() {
        let value = json!({"resolved_configuration": {"execution": {"slots": [
            {"slot_index": 0, "engine_a": {"allocation": {"mode": "enforced", "cpus": [{"group": 0, "number": 2}]}}}
        ]}}});
        assert_eq!(find_slots(&value).unwrap().len(), 1);
        assert!(find_slots(&json!({"slots": [1, 2]})).is_none());
    }
}
