//! A stop request on a boundary keeps the run's outcome: a match whose last
//! game is done is completed, and a repeated staged stop plays nothing more.
//! The statuses are unit-tested in `sprt_runner`, `match_runner` and
//! `tournament_driver`.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// Exit status of a run stopped cleanly on request.
const CANCELLED: i32 = 6;

fn cli() -> Command {
    crate::cli_command()
}

fn engine() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-cli"))
}

/// An engine with a `Hash` option. A tune with synthetic games only probes and
/// hashes it.
fn probed_engine() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

fn json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn stub_pair(command: &mut Command) {
    command.args([
        "--a-engine-arg=__uci-stub",
        "--b-engine-arg=__uci-stub",
        "--a-movetime-ms",
        "5000",
        "--b-movetime-ms",
        "5000",
        "--max-moves",
        "2",
        "--seed",
        "11",
        "--max-engine-faults",
        "999",
        "--max-time-losses",
        "999",
    ]);
}

/// The stop arrives when the last requested game is done.
#[test]
fn a_match_whose_last_game_was_scored_reports_completed_not_cancelled() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    let mut command = cli();
    command
        .args(["--json", "--__stop-after-units", "2"])
        .arg("match")
        .arg(engine())
        .arg(engine());
    stub_pair(&mut command);
    let output = command
        .args(["--games", "2", "--dir"])
        .arg(&run)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "a match that played every game must not exit as cancelled: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value = json(&output);
    assert_eq!(value["report"]["status"], "completed");
    assert_eq!(value["report"]["games_attempted"], 2);
    let record: Value =
        serde_json::from_slice(&std::fs::read(run.join("run-record.json")).unwrap()).unwrap();
    assert_eq!(record["status"], "completed");
}

#[test]
fn a_tournament_whose_last_game_was_scored_reports_completed_not_cancelled() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    let output = cli()
        .args(["--json", "--__stop-after-units", "2", "tournament", "run"])
        .arg("--engine")
        .arg(engine())
        .arg("--engine")
        .arg(engine())
        .args(["--label", "a", "--label", "b"])
        .args(["--engine-arg=__uci-stub", "--movetime-ms", "5000"])
        .args(["--max-moves", "2", "--games-per-pair", "2", "--seed", "5"])
        .args(["--max-engine-faults", "999", "--dir"])
        .arg(&run)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "a tournament that played every game must not exit as cancelled: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value = json(&output);
    assert_eq!(value["report"]["status"], "completed");
    assert_eq!(value["report"]["games"].as_array().unwrap().len(), 2);
    let record: Value =
        serde_json::from_slice(&std::fs::read(run.join("run-record.json")).unwrap()).unwrap();
    assert_eq!(record["status"], "completed");
}

/// The limit counts the iterations committed by all invocations, so repeating
/// the command at the limit plays nothing.
#[test]
fn stop_after_iteration_is_cumulative_across_resumes() {
    let root = tempfile::tempdir().unwrap();
    let tune = root.path().join("tune.toml");
    std::fs::write(
        &tune,
        "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 1024\nc_end = 1.0\n",
    )
    .unwrap();
    let run = root.path().join("run");

    let invoke = || {
        let mut command = cli();
        command
            .arg("--json")
            .arg("spsa")
            .arg(probed_engine())
            .arg("--tune")
            .arg(&tune)
            .args([
                "--r-end",
                "0.002",
                "--iterations",
                "2",
                "--games-per-iteration",
                "2",
                "--depth",
                "1",
                "--max-moves",
                "2",
                "--seed",
                "7",
                "--stop-after-iteration",
                "1",
                // Instant synthetic games: only the driver is tested.
                "--__synthetic-games",
                "--dir",
            ])
            .arg(&run);
        command.output().unwrap()
    };

    let first = invoke();
    assert_eq!(first.status.code(), Some(CANCELLED));
    let first = json(&first);
    assert_eq!(
        first["report"]["driver"]["completed_iterations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let again = invoke();
    assert_eq!(again.status.code(), Some(CANCELLED));
    let again = json(&again);
    assert_eq!(
        again["report"]["driver"]["completed_iterations"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "repeating --stop-after-iteration 1 played a further iteration"
    );
    assert_eq!(
        again["report"]["driver"]["final_centers"],
        first["report"]["driver"]["final_centers"]
    );
}
