//! Host load: the reading at a run's start, the figure per game and per slot
//! group in the run record, the `--json` output and `status`, and the
//! `host-load` query. The figures depend on what else the host runs, so they
//! are checked for range only, and the query against a planted load. What a
//! slot's figure counts is unit-tested in `colosseum_engine::host_load`.

use std::path::Path;
use std::process::{Child, Output};
use std::time::Duration;

use serde_json::Value;

fn fixture() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

fn json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn share(value: &Value) -> f64 {
    let share = value
        .as_f64()
        .unwrap_or_else(|| panic!("not a share: {value}"));
    assert!((0.0..=1.0).contains(&share), "{share}");
    share
}

/// A match of fixtures that burn CPU on every search, so that a game lasts more
/// than two 500 ms sampling intervals.
fn busy_match(directory: &Path, extra: &[&str]) -> Output {
    let fixture = fixture().to_string_lossy().into_owned();
    crate::cli_command()
        .args(["--json", "match", &fixture, &fixture, "--games", "4"])
        .args([
            "--a-engine-arg=--legal-sequence",
            "--a-engine-arg=--busy-ms=210",
            "--b-engine-arg=--legal-sequence",
            "--b-engine-arg=--busy-ms=210",
        ])
        .args(["--max-moves", "8", "--concurrency", "2"])
        .args(["--placement", "off"])
        .arg("--dir")
        .arg(directory)
        .args(extra)
        .output()
        .unwrap()
}

/// One run stopped after two games and resumed.
#[test]
fn a_resumed_run_keeps_its_readings_and_the_figures_of_all_its_games() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    let first = busy_match(&run, &["--idle-window", "0.5", "--__stop-after-units", "2"]);
    assert_eq!(
        first.status.code(),
        Some(6),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let record: Value =
        serde_json::from_slice(&std::fs::read(run.join("run-record.json")).unwrap()).unwrap();
    let before = &record["host_load"];
    assert_eq!(before["interval_ms"], 500);

    // The start reading: each covered CPU's busy share over the window.
    assert_eq!(before["starts"].as_array().unwrap().len(), 1);
    assert_eq!(before["starts"][0]["window_secs"], 0.5);
    let cpus = before["starts"][0]["cpus"].as_array().unwrap();
    assert!(!cpus.is_empty());
    for cpu in cpus {
        share(&cpu["mean"]);
        share(&cpu["max"]);
    }
    let intervals = before["groups"][0]["intervals"].as_u64().unwrap();
    assert!(intervals > 0, "{before}");

    // The resume skips its own reading and keeps the first one.
    let output = json(&busy_match(&run, &[]));
    let host_load = &output["host_load"];
    assert_eq!(host_load["starts"][0], before["starts"][0]);
    assert_eq!(host_load["starts"][1]["window_secs"], 0.0);
    assert!(
        host_load["starts"][1]["cpus"]
            .as_array()
            .unwrap()
            .iter()
            .all(|cpu| cpu["mean"].is_null())
    );

    // Unconfined engines form one group of every CPU and both slots, over the
    // intervals of all four games.
    let groups = host_load["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{host_load}");
    assert_eq!(groups[0]["slots"], serde_json::json!([0, 1]));
    assert_eq!(
        groups[0]["covered_cpus"].as_array().unwrap().len(),
        cpus.len()
    );
    assert!(
        groups[0]["intervals"].as_u64().unwrap() > intervals,
        "{host_load}"
    );
    let (mean, p95, max) = (
        share(&groups[0]["mean"]),
        share(&groups[0]["p95"]),
        share(&groups[0]["max"]),
    );
    assert!(mean <= max && p95 <= max, "{host_load}");

    // Each game longer than two intervals has its slot's highest share.
    let journal = std::fs::read_to_string(run.join("games.jsonl")).unwrap();
    let mut measured = 0;
    for line in journal.lines() {
        let record: Value = serde_json::from_str(line).unwrap();
        let slot = &record["game"]["slot"];
        let span_us =
            slot["ended_unix_us"].as_u64().unwrap() - slot["started_unix_us"].as_u64().unwrap();
        if span_us > 1_200_000 {
            share(&slot["outside_share_max"]);
            measured += 1;
        }
    }
    assert!(measured > 0, "no game lasted two intervals: {journal}");

    let status = |format: &[&str]| {
        let output = crate::cli_command()
            .args(format)
            .arg("status")
            .arg(&run)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let stored: Value = serde_json::from_str(&status(&["--json"])).unwrap();
    assert_eq!(stored["record"]["host_load"], *host_load);
    let text = status(&[]);
    assert!(text.contains("host load outside the run"), "{text}");
    assert!(text.contains("host load before the first game"), "{text}");
    assert!(text.contains("not read (--idle-window 0)"), "{text}");
}

/// A process spinning on one CPU until killed. macOS cannot pin it.
fn spinner(cpu: u64) -> Child {
    std::process::Command::new(fixture())
        .args(["--spin-ms=20000", &format!("--spin-cpu={cpu}")])
        .spawn()
        .unwrap()
}

#[test]
fn the_query_reads_a_planted_busy_cpu() {
    let cpus = json(
        &crate::cli_command()
            .args(["--json", "host-load", "--window", "0.1"])
            .output()
            .unwrap(),
    );
    let cpus = cpus["report"]["cpus"].as_array().unwrap().clone();
    assert!(cpus.iter().all(|cpu| cpu["mean"].is_number()));
    let target = cpus.last().unwrap()["cpu"]["number"].as_u64().unwrap();

    let mut planted = spinner(target);
    std::thread::sleep(Duration::from_millis(300));
    let mut query = crate::cli_command();
    query.args(["--json", "host-load", "--window", "0.6"]);
    if !cfg!(target_os = "macos") {
        query.args(["--cpus", &target.to_string()]);
    }
    let output = query.output().unwrap();
    planted.kill().unwrap();
    planted.wait().unwrap();
    let report = json(&output)["report"].clone();
    let busy = report["cpus"]
        .as_array()
        .unwrap()
        .iter()
        .map(|cpu| share(&cpu["mean"]))
        .sum::<f64>();
    // One CPU's worth: on the planted CPU, or over the whole host on macOS.
    assert!(busy >= 0.8, "the planted CPU read {busy}: {report}");
    assert!(report.get("groups").is_none());
}

#[test]
fn the_query_reads_the_slots_of_a_command_line_or_run_file() {
    let fixture = fixture().to_string_lossy().into_owned();
    let query = |command: &[&str]| {
        json(
            &crate::cli_command()
                .args(["--json", "host-load", "--window", "0.1", "--"])
                .args(command)
                .output()
                .unwrap(),
        )["report"]
            .clone()
    };
    let report = query(&[
        "match",
        &fixture,
        &fixture,
        "--games",
        "2",
        "--concurrency",
        "2",
        "--placement",
        "off",
    ]);
    let groups = report["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["slots"], serde_json::json!([0, 1]));
    share(&groups[0]["mean"]);

    // A run file after `--` belongs to the queried command.
    let root = tempfile::tempdir().unwrap();
    let run_file = root.path().join("run.toml");
    std::fs::write(
        &run_file,
        format!(
            "command = [\"match\"]\npositionals = [{fixture:?}, {fixture:?}]\n[options]\ngames = 2\nconcurrency = 3\nplacement = \"off\"\n"
        ),
    )
    .unwrap();
    let report = query(&["--run-file", run_file.to_str().unwrap()]);
    assert_eq!(report["groups"][0]["slots"], serde_json::json!([0, 1, 2]));

    // A command that places no games has no slots to read.
    let refused = crate::cli_command()
        .args(["host-load", "--window", "0.1", "--", "capabilities"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2));
}
