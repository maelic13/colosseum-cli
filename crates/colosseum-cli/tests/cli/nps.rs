use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use sha2::{Digest, Sha256};

fn cli() -> Command {
    crate::cli_command()
}

fn fixture() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

/// A copy of the fixture with `tag` appended: the same engine, other bytes,
/// as a second build of one source is. Copied first, so the copy keeps the
/// fixture's permission to run.
fn build_copy(directory: &Path, tag: &str) -> PathBuf {
    use std::io::Write;
    let name = format!("{tag}{}", std::env::consts::EXE_SUFFIX);
    let path = directory.join(name);
    std::fs::copy(fixture(), &path).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(tag.as_bytes())
        .unwrap();
    path
}

const FENS: [&str; 3] = [
    "r1bq1rk1/pppn1pbp/3p1np1/8/3BP3/2N2N2/PPPQ1PPP/2KR1B1R w - - 1 2",
    "R7/3bkppp/8/p3PP2/8/5B2/3r2PP/6K1 w - - 11 33",
    "8/8/8/8/8/8/K6k/8 w - - 0 1",
];

fn positions_file(directory: &Path, count: usize) -> PathBuf {
    let path = directory.join("cohort.jsonl");
    let lines = FENS[..count]
        .iter()
        .enumerate()
        .map(|(index, fen)| format!("{{\"game\": {index}, \"fen\": \"{fen}\", \"n\": 1}}\n"))
        .collect::<String>();
    std::fs::write(&path, lines).unwrap();
    path
}

fn json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn cold_restarts_each_sample_while_warm_reuses_one_session_per_arm() {
    let root = tempfile::tempdir().unwrap();
    let run = |state: &str, pid_file: &Path| {
        let output = cli()
            .arg("nps")
            .arg(fixture())
            .args([
                "--nodes",
                "1",
                "--self-pair",
                "--repetitions",
                "2",
                "--warmup",
                "0",
                "--state",
                state,
                "--bootstrap-samples",
                "10",
                "--engine-arg=--legal-sequence",
                "--engine-arg=--append-pid-file",
            ])
            .arg(format!("--engine-arg=--pid-file={}", pid_file.display()))
            .arg("--json")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let warm = root.path().join("warm.pids");
    let cold = root.path().join("cold.pids");
    run("warm", &warm);
    run("cold", &cold);
    let pid_count = |path: &Path| std::fs::read_to_string(path).unwrap().lines().count();
    assert_eq!(pid_count(&warm), 2, "warm keeps one session per A/B arm");
    assert_eq!(
        pid_count(&cold),
        4,
        "cold opens one session per measured sample"
    );
}

/// A positions file's digest and count are in the read's identity, its path
/// is not; per-arm options and each build's SHA-256 are in it, and the cycle
/// count is not.
#[test]
fn a_positions_files_digest_and_count_are_in_the_resolved_configuration() {
    let root = tempfile::tempdir().unwrap();
    let file = positions_file(root.path(), 2);
    let dry_run = |cycles: &str, file: &Path| {
        json(
            &cli()
                .arg("--json")
                .arg("--dry-run")
                .arg("nps")
                .arg(fixture())
                .args(["--nodes", "1", "--self-pair", "--cycles", cycles])
                .arg("--positions-file")
                .arg(file)
                .args(["--b-option", "Hash=32"])
                .output()
                .unwrap(),
        )
    };
    let planned = dry_run("2", &file);
    let config = &planned["resolved_configuration"];
    let bytes = std::fs::read(&file).unwrap();
    assert_eq!(
        config["positions_file"]["sha256"],
        hex(&Sha256::digest(&bytes))
    );
    assert_eq!(config["positions_file"]["count"], 2);
    assert_eq!(config["positions_file"]["format"], "jsonl");
    assert_eq!(config["design"]["positions"][1], FENS[1]);
    assert_eq!(config["arms"], serde_json::json!(["A", "B"]));
    let participants = config["participants"].as_array().unwrap();
    assert_eq!(participants[0]["sha256"], participants[1]["sha256"]);
    assert!(participants[0]["participant"]["launch"]["options"]["Hash"].is_null());
    assert_eq!(
        participants[1]["participant"]["launch"]["options"]["Hash"]["value"],
        "32"
    );

    // The same read with more cycles, its file elsewhere: the same identity.
    let moved = root.path().join("moved");
    std::fs::create_dir(&moved).unwrap();
    let copy = moved.join("cohort.jsonl");
    std::fs::copy(&file, &copy).unwrap();
    assert_eq!(
        dry_run("6", &copy)["config_sha256"],
        planned["config_sha256"]
    );
}

#[test]
fn the_same_bytes_twice_in_one_arm_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let copy = root
        .path()
        .join(format!("copy{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(fixture(), &copy).unwrap();
    let output = cli()
        .arg("--dry-run")
        .arg("nps")
        .arg(fixture())
        .args(["--nodes", "1", "--self-pair"])
        .arg("--a-build")
        .arg(&copy)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("arm A holds the same bytes twice"));
}

/// A durable read of two builds an arm, at one position and two cycles.
fn durable_read(directory: &Path, builds: &[PathBuf], positions: &Path) -> Command {
    let mut command = cli();
    command
        .arg("--json")
        .arg("nps")
        .arg(&builds[0])
        .args(["--nodes", "1", "--warmup", "0", "--state", "warm"])
        .args(["--bootstrap-samples", "10", "--engine-arg=--legal-sequence"])
        .arg("--against")
        .arg(&builds[2])
        .arg("--a-build")
        .arg(&builds[1])
        .arg("--b-build")
        .arg(&builds[3])
        .arg("--positions-file")
        .arg(positions)
        .arg("--dir")
        .arg(directory);
    command
}

fn builds(directory: &Path) -> Vec<PathBuf> {
    ["a1", "a2", "b1", "b2"]
        .iter()
        .map(|tag| build_copy(directory, tag))
        .collect()
}

/// The schedule's key of each search: what was searched, by whom, when.
fn keys(samples: &Value) -> Vec<(u64, u64, u64, u64)> {
    samples
        .as_array()
        .unwrap()
        .iter()
        .map(|sample| {
            let entry = &sample["schedule"];
            (
                entry["cycle"].as_u64().unwrap(),
                entry["order"].as_u64().unwrap(),
                entry["participant_index"].as_u64().unwrap(),
                entry["position_index"].as_u64().unwrap(),
            )
        })
        .collect()
}

/// A read stopped mid-cycle keeps its searches in the journal, counts none
/// of them, and runs that cycle again whole when resumed.
#[test]
fn a_read_stopped_mid_cycle_replays_that_cycle_whole_on_resume() {
    let root = tempfile::tempdir().unwrap();
    let builds = builds(root.path());
    let positions = positions_file(root.path(), 3);
    let directory = root.path().join("read");
    let stopped = durable_read(&directory, &builds, &positions)
        .args(["--cycles", "2", "--__stop-after-units", "5"])
        .output()
        .unwrap();
    assert_eq!(
        stopped.status.code(),
        Some(6),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let stopped: Value = serde_json::from_slice(&stopped.stdout).unwrap();
    assert_eq!(stopped["report"]["cycles"], 0);
    assert_eq!(stopped["abandoned_searches"], 5);
    let journal = std::fs::read_to_string(directory.join("searches.jsonl")).unwrap();
    assert_eq!(journal.lines().count(), 5);

    let resumed = json(
        &durable_read(&directory, &builds, &positions)
            .args(["--cycles", "2"])
            .output()
            .unwrap(),
    );
    assert_eq!(resumed["report"]["cycles"], 2);
    assert_eq!(resumed["abandoned_searches"], 5);
    // 2 cycles × 3 positions × 4 builds, each build once a position.
    assert_eq!(resumed["report"]["samples"].as_array().unwrap().len(), 24);
    let sessions = resumed["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    assert!(
        resumed["cycles"]
            .as_array()
            .unwrap()
            .iter()
            .all(|cycle| cycle["session"] == 2)
    );
    // Cycle 1 replayed whole is cycle 1 as the first session began it.
    let first = journal
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .map(|line| line["sample"].clone())
        .collect::<Vec<_>>();
    let replayed = keys(&resumed["report"]["samples"]);
    assert_eq!(keys(&Value::Array(first)), replayed[..5].to_vec());
}

/// A completed read given more cycles runs only the new ones; the same
/// count again runs nothing, and fewer are refused. `status` computes the
/// same figures from the run directory.
#[test]
fn a_completed_read_extends_without_repeating_a_cycle() {
    let root = tempfile::tempdir().unwrap();
    let builds = builds(root.path());
    let positions = positions_file(root.path(), 2);
    let directory = root.path().join("read");
    let two = json(
        &durable_read(&directory, &builds, &positions)
            .args(["--cycles", "2"])
            .output()
            .unwrap(),
    );
    assert_eq!(two["report"]["cycles"], 2);
    let estimate = &two["report"]["contrasts"][0]["estimate"];
    assert!(estimate["pooled"]["degrees_of_freedom"].as_f64() == Some(2.0));
    assert!(estimate["welch"].is_object());

    let six = json(
        &durable_read(&directory, &builds, &positions)
            .args(["--cycles", "6"])
            .output()
            .unwrap(),
    );
    assert_eq!(six["report"]["cycles"], 6);
    assert_eq!(six["cycles_target"], 6);
    let first_two = two["report"]["samples"].as_array().unwrap();
    let all = six["report"]["samples"].as_array().unwrap();
    assert_eq!(all.len(), 6 * 2 * 4);
    assert_eq!(&all[..first_two.len()], first_two.as_slice());
    assert_eq!(six["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(six["cycles"][1]["session"], 1);
    assert_eq!(six["cycles"][2]["session"], 2);

    let again = json(
        &durable_read(&directory, &builds, &positions)
            .args(["--cycles", "6"])
            .output()
            .unwrap(),
    );
    assert_eq!(again["report"]["samples"], six["report"]["samples"]);
    let fewer = durable_read(&directory, &builds, &positions)
        .args(["--cycles", "5"])
        .output()
        .unwrap();
    assert_eq!(fewer.status.code(), Some(2));

    let status = json(
        &cli()
            .args(["--json", "status"])
            .arg(&directory)
            .output()
            .unwrap(),
    );
    assert_eq!(status["nps"]["report"]["cycles"], 6);
    assert_eq!(
        status["nps"]["report"]["contrasts"],
        again["report"]["contrasts"]
    );
}

/// A search that changes its move or count on one position shows in the
/// divergence counts; a count short of the budget is a figure, never a
/// refusal.
#[test]
fn varying_searches_and_short_counts_are_figures() {
    let root = tempfile::tempdir().unwrap();
    let positions = positions_file(root.path(), 3);
    let read = |engine_args: &[&str]| {
        let mut command = cli();
        command
            .arg("--json")
            .arg("nps")
            .arg(fixture())
            .args([
                "--nodes",
                "5",
                "--self-pair",
                "--cycles",
                "3",
                "--warmup",
                "0",
            ])
            .args(["--bootstrap-samples", "10", "--engine-arg=--legal-sequence"])
            .arg("--positions-file")
            .arg(&positions);
        for argument in engine_args {
            command.arg(format!("--engine-arg={argument}"));
        }
        json(&command.output().unwrap())
    };
    let short = read(&["--reported-nodes=1"]);
    let nodes = &short["report"]["node_reports"];
    assert_eq!(nodes["short"], 18);
    assert_eq!(nodes["reached"], 0);
    assert_eq!(nodes["reported_over_requested"], 0.2);

    let missing = read(&["--no-info"]);
    assert_eq!(missing["report"]["node_reports"]["missing"], 18);

    let varying = read(&["--reported-nodes=5", "--vary-on=R7/3bkppp"]);
    let report = &varying["report"];
    for arm in report["divergence"]["arms"].as_array().unwrap() {
        assert_eq!(arm["positions_differing"], 1, "{arm}");
        assert_eq!(arm["repeats_differing"], 2, "{arm}");
    }
    assert_eq!(report["divergence"]["tree_check"], true);
    assert_eq!(report["node_reports"]["short"], 0);
}

/// Each process's commands, in order, from the fixture's log.
fn commands_by_process(log: &Path) -> BTreeMap<u32, Vec<String>> {
    let mut processes = BTreeMap::<u32, Vec<String>>::new();
    for line in std::fs::read_to_string(log).unwrap().lines() {
        let (pid, command) = line.split_once(' ').unwrap();
        processes
            .entry(pid.parse().unwrap())
            .or_default()
            .push(command.to_owned());
    }
    processes
}

/// A cold start warms its tables with `go depth D` before the charged
/// search and never inside it; a session sends `ucinewgame` once and keeps
/// the file's order.
#[test]
fn cold_init_and_session_states_send_their_commands_in_order() {
    let root = tempfile::tempdir().unwrap();
    let positions = positions_file(root.path(), 3);
    let read = |state: &str, extra: &[&str], log: &Path| {
        let mut command = cli();
        command
            .arg("nps")
            .arg(fixture())
            .args([
                "--nodes",
                "1",
                "--self-pair",
                "--cycles",
                "1",
                "--warmup",
                "0",
            ])
            .args(["--bootstrap-samples", "10", "--engine-arg=--legal-sequence"])
            .args(["--state", state])
            .args(extra)
            .arg(format!("--engine-arg=--log-commands={}", log.display()))
            .arg("--positions-file")
            .arg(&positions);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };

    let cold_log = root.path().join("cold.log");
    read("cold", &["--cold-init-depth", "2"], &cold_log);
    let cold = commands_by_process(&cold_log);
    assert_eq!(cold.len(), 6, "one process per search");
    for commands in cold.values() {
        let at = |text: &str| {
            commands
                .iter()
                .position(|command| command.starts_with(text))
        };
        let init = at("go depth 2").expect("the warming search");
        let charged = at("go nodes 1").expect("the charged search");
        assert!(init < charged);
        let new_games = commands
            .iter()
            .enumerate()
            .filter(|(_, command)| *command == "ucinewgame")
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        assert_eq!(new_games.len(), 2);
        assert!(new_games[0] < init && init < new_games[1] && new_games[1] < charged);
        assert_eq!(
            commands
                .iter()
                .filter(|command| command.starts_with("go "))
                .count(),
            2
        );
    }

    let session_log = root.path().join("session.log");
    read("session", &[], &session_log);
    let session = commands_by_process(&session_log);
    assert_eq!(session.len(), 2, "one process per build for the cycle");
    for commands in session.values() {
        assert_eq!(
            commands
                .iter()
                .filter(|command| *command == "ucinewgame")
                .count(),
            1
        );
        let searched = commands
            .iter()
            .filter(|command| command.starts_with("position fen "))
            .map(|command| command.trim_start_matches("position fen ").to_owned())
            .collect::<Vec<_>>();
        assert_eq!(searched, FENS.map(str::to_owned).to_vec());
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
