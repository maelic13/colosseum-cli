//! Shared game slots: both engines of a game on one core set by default.
//!
//! Without pondering only one engine of a game searches at any moment and the
//! other waits on a pipe, so pinning them separately leaves half the pool
//! idle. These cases pin the contract that made a one-thread gate at
//! concurrency 14 fit on a 16-core host instead of being refused.
//!
//! Only the command-line contract is asserted here, on every host alike: the
//! core sets a mode hands out, and the pool arithmetic it refuses with, depend
//! on the host's CPUs and are unit-tested against synthetic topologies in
//! `match_runner`.

use std::process::Command;

use serde_json::Value;

fn cli() -> Command {
    crate::cli_command()
}

fn dry_run(arguments: &[&str]) -> Value {
    let output = cli()
        .args(arguments)
        .args(["--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refusal(arguments: &[&str]) -> String {
    let output = cli()
        .args(arguments)
        .args(["--dry-run", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{arguments:?} was accepted");
    assert!(output.stdout.is_empty(), "{arguments:?} wrote to stdout");
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn the_default_allocation_shares_one_core_set_between_both_engines() {
    let value = dry_run(&["match", "--games", "2", "a", "b"]);
    let execution = &value["resolved_configuration"]["execution"];
    assert_eq!(execution["allocation"]["mode"], "shared");
    assert_eq!(execution["allocation"]["cores_per_game"], 1);
}

#[test]
fn cores_per_engine_selects_the_disjoint_allocation() {
    let value = dry_run(&["match", "--games", "2", "a", "b", "--cores-per-engine", "2"]);
    let execution = &value["resolved_configuration"]["execution"];
    assert_eq!(execution["allocation"]["mode"], "per-engine");
    assert_eq!(execution["allocation"]["cores_per_engine"], 2);

    let value = dry_run(&["match", "--games", "2", "a", "b", "--cores-per-game", "3"]);
    assert_eq!(
        value["resolved_configuration"]["execution"]["allocation"]["cores_per_game"],
        3
    );
}

#[test]
fn the_two_allocation_modes_are_mutually_exclusive() {
    let stderr = refusal(&[
        "match",
        "--games",
        "2",
        "a",
        "b",
        "--cores-per-game",
        "1",
        "--cores-per-engine",
        "1",
    ]);
    assert!(stderr.contains("cannot be used with"), "{stderr}");
}

/// A pondering engine searches on its opponent's time, so the two engines of a
/// game run at once and cannot share cores.
#[test]
fn ponder_requires_the_disjoint_allocation_on_every_command() {
    for arguments in [
        vec!["match", "--games", "2", "a", "b", "--ponder"],
        vec![
            "sprt",
            "a",
            "b",
            "--max-pairs",
            "2",
            "--model",
            "normalized",
            "--elo0",
            "0",
            "--elo1",
            "5",
            "--alpha",
            "0.05",
            "--beta",
            "0.05",
            "--ponder",
        ],
        vec!["calibrate", "a", "b", "--games", "2", "--ponder"],
        vec![
            "tournament",
            "run",
            "--engine",
            "a",
            "--engine",
            "b",
            "--ponder",
        ],
    ] {
        let stderr = refusal(&arguments);
        assert!(
            stderr.contains("--cores-per-engine"),
            "{arguments:?} refusal does not name the disjoint mode: {stderr}"
        );
    }
}

#[test]
fn the_run_record_carries_the_allocation_mode() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-cli"));
    let output = cli()
        .arg("match")
        .arg(binary)
        .arg(binary)
        .args([
            "--games",
            "2",
            "--a-engine-arg=__uci-stub",
            "--b-engine-arg=__uci-stub",
            "--a-movetime-ms",
            "5",
            "--b-movetime-ms",
            "5",
            "--max-moves",
            "2",
            "--max-engine-faults",
            "99",
            "--dir",
        ])
        .arg(&run)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let record: Value =
        serde_json::from_slice(&std::fs::read(run.join("run-record.json")).unwrap()).unwrap();
    let execution = &record["workflow"]["execution"];
    assert_eq!(execution["allocation"]["mode"], "shared");
    assert_eq!(execution["allocation"]["cores_per_game"], 1);
}

/// `auto` on one physical core, which every host with a sibling map has:
/// macOS reports none, and there the unit tests of `match_runner` stand in.
#[cfg(not(target_os = "macos"))]
const AUTO_ON_ONE_CORE: [&str; 4] = ["--placement", "auto", "--headroom-cores", "0"];

#[cfg(not(target_os = "macos"))]
const TWO_THREADS_ON_ONE_CPU: &str = "two has 2 threads but its game slot gives it 1 logical CPU; --cores-per-game or --cores-per-engine gives it more";

/// Every command that places games warns in its dry run, on standard error
/// and in the JSON value, and is not refused.
#[test]
#[cfg(not(target_os = "macos"))]
fn a_dry_run_warns_of_more_threads_than_the_slot_has_cpus() {
    let root = tempfile::tempdir().unwrap();
    let tune = root.path().join("tune.toml");
    std::fs::write(
        &tune,
        "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 1024\nc_end = 1.0\n",
    )
    .unwrap();
    let tune = tune.to_str().unwrap();
    let binary = env!("CARGO_BIN_EXE_colosseum-cli");
    let paired = ["--b-label", "two", "--b-option", "Threads=2"];
    let commands: [(&[&str], &[&str]); 5] = [
        (&["match", "a", "b", "--games", "2"], &paired),
        (&["calibrate", binary, binary, "--games", "2"], &paired),
        (
            &[
                "sprt",
                "a",
                "b",
                "--max-pairs",
                "2",
                "--model",
                "normalized",
                "--elo0",
                "0",
                "--elo1",
                "5",
                "--alpha",
                "0.05",
                "--beta",
                "0.05",
            ],
            &paired,
        ),
        (
            &["spsa", "a", "--tune", tune, "--r-end", "0.05"],
            &[
                "--iterations",
                "2",
                "--label",
                "two",
                "--option",
                "Threads=2",
            ],
        ),
        (
            &["tournament", "run", "--engine", "a", "--engine", "b"],
            &["--engine", "two", "--engine-option", "3:Threads=2"],
        ),
    ];
    for (command, threads) in commands {
        let output = cli()
            .args(command)
            .args(threads)
            .args(AUTO_ON_ONE_CORE)
            .args(["--dry-run", "--json"])
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{command:?}: {stderr}");
        assert_eq!(
            stderr.matches(TWO_THREADS_ON_ONE_CPU).count(),
            1,
            "{command:?}: {stderr}"
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            value["thread_warnings"],
            serde_json::json!([{"engine": "two", "threads": 2, "logical_cpus": 1}]),
            "{command:?}"
        );
    }
}

/// The run says it on standard error and keeps it in its record; the same
/// run with one thread, or with placement `off`, does neither.
#[test]
#[cfg(not(target_os = "macos"))]
fn a_run_warns_of_more_threads_than_the_slot_has_cpus_and_records_it() {
    let root = tempfile::tempdir().unwrap();
    let binary = env!("CARGO_BIN_EXE_colosseum-cli");
    let play = |name: &str, threads: &str, placement: &[&str]| {
        let run = root.path().join(name);
        let output = cli()
            .args(["match", binary, binary, "--games", "2"])
            .args(["--a-engine-arg=__uci-stub", "--b-engine-arg=__uci-stub"])
            .args(["--a-depth", "1", "--b-depth", "1", "--max-moves", "2"])
            .args(["--b-label", "two", "--b-option", threads])
            .args(placement)
            .args(["--json", "--dir"])
            .arg(&run)
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{name}: {stderr}");
        let record: Value =
            serde_json::from_slice(&std::fs::read(run.join("run-record.json")).unwrap()).unwrap();
        let kept = record["anomalies"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|anomaly| anomaly["code"] == "threads-over-cpus")
            .map(|anomaly| anomaly["message"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        (stderr, kept)
    };

    let (stderr, kept) = play("over", "Threads=2", &AUTO_ON_ONE_CORE);
    assert_eq!(
        stderr.matches(TWO_THREADS_ON_ONE_CPU).count(),
        1,
        "{stderr}"
    );
    assert_eq!(kept, [TWO_THREADS_ON_ONE_CPU]);

    for (name, threads, placement) in [
        ("within", "Threads=1", &AUTO_ON_ONE_CORE[..]),
        ("off", "Threads=2", &["--placement", "off"][..]),
    ] {
        let (stderr, kept) = play(name, threads, placement);
        assert!(!stderr.contains("threads but"), "{name}: {stderr}");
        assert!(kept.is_empty(), "{name}: {kept:?}");
    }
}
