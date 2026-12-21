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

/// The fixture with `tag` appended: the same engine with other bytes, as a
/// second build of one source. A copy keeps the permission to execute.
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

/// The identity of a read covers the digest and count of its positions file,
/// each arm's options and each build's SHA-256, but neither the file's path nor
/// the cycle count.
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

    // More cycles and another path give the same identity.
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

/// A durable read of two builds per arm.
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

/// The schedule key of each search: cycle, order, build and position.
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

/// The searches of the unfinished cycle stay in the journal but do not count,
/// and the resume runs the whole cycle again.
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
    // 2 cycles × 3 positions × 4 builds.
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
    // The replayed cycle 1 has the schedule of the first session's.
    let first = journal
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .map(|line| line["sample"].clone())
        .collect::<Vec<_>>();
    let replayed = keys(&resumed["report"]["samples"]);
    assert_eq!(keys(&Value::Array(first)), replayed[..5].to_vec());
}

/// A higher cycle count runs only the new cycles, the same count runs nothing
/// and a lower one is refused. `status` computes the same figures from the run
/// directory.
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

/// A search whose move or node count varies on one position shows in the
/// divergence counts. A count short of the budget is reported, and the read
/// goes on.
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

/// A cold start fills the engine's tables with `go depth D` before the charged
/// search. A session sends `ucinewgame` once and keeps the file's order.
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

#[cfg(any(windows, target_os = "linux"))]
mod loaded {
    use serde_json::json;

    use super::*;

    /// One logical CPU of each of the host's first two physical cores.
    fn two_cores() -> [u32; 2] {
        let topology = colosseum_engine::detect_cpu_topology().unwrap();
        let cores = topology.cores().unwrap();
        [
            cores[0].logical_cpus[0].number,
            cores[1].logical_cpus[0].number,
        ]
    }

    /// Two engines that spin for 5 ms a search, one an arm, with
    /// two of three positions counted.
    fn loaded_read(directory: &Path, builds: &[PathBuf], positions: &Path) -> Command {
        let [first, second] = two_cores();
        let mut command = cli();
        command
            .arg("--json")
            .arg("nps")
            .arg(&builds[0])
            .arg("--against")
            .arg(&builds[2])
            .args(["--nodes", "1000", "--warmup", "0", "--state", "session"])
            .args(["--bootstrap-samples", "10", "--cycles", "2"])
            .args(["--engine-arg=--legal-sequence", "--engine-arg=--busy-ms=5"])
            .args(["--loaded", "2", "--count-positions", "2"])
            .arg("--cores")
            .arg(format!("{first},{second}"))
            .arg("--positions-file")
            .arg(positions)
            .arg("--dir")
            .arg(directory);
        command
    }

    /// A stopped cycle is run again whole, and every figure can be computed
    /// from the engines' CPU and wall times in the checkpoint.
    #[test]
    fn a_stopped_loaded_read_resumes_and_its_figures_follow_from_its_times() {
        let root = tempfile::tempdir().unwrap();
        let builds = builds(root.path());
        let positions = positions_file(root.path(), 3);
        let directory = root.path().join("read");
        let stopped = loaded_read(&directory, &builds, &positions)
            .args(["--__stop-after-units", "1"])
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
        assert!(stopped["report"].get("engines").is_none());

        let read = json(
            &loaded_read(&directory, &builds, &positions)
                .output()
                .unwrap(),
        );
        let report = &read["report"];
        assert_eq!(report["cycles"], 2);
        assert_eq!(read["abandoned_searches"], stopped["abandoned_searches"]);
        assert_eq!(report["samples"].as_array().unwrap().len(), 2 * 2 * 2);

        // The arms exchange the two cores.
        let [first, second] = two_cores();
        let seats = report["engines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|engine| json!([engine["cycle"], engine["arm"], engine["cpus"][0]["number"]]))
            .collect::<Value>();
        assert_eq!(
            seats,
            json!([
                [0, "A", first],
                [0, "B", second],
                [1, "B", first],
                [1, "A", second]
            ])
        );

        let checkpoint: Value =
            serde_json::from_slice(&std::fs::read(directory.join("checkpoint.json")).unwrap())
                .unwrap();
        let mut rates = BTreeMap::<String, Vec<f64>>::new();
        let mut shown = report["engines"].as_array().unwrap().iter();
        for cycle in checkpoint["payload"]["cycles"].as_array().unwrap() {
            assert_eq!(cycle["session"], 2);
            for engine in cycle["engines"].as_array().unwrap() {
                let number = |field: &str| engine[field].as_f64().unwrap();
                let (cpu, wall) = (number("cpu_ns"), number("wall_ns"));
                assert_eq!((number("searches"), number("nodes")), (2.0, 2_000.0));
                // How much of the wall time it ran depends on the host's load.
                // A virtual machine may slow its wall clock to correct it.
                let slack = if cfg!(windows) { 1.001 } else { 1.5 };
                assert!(cpu > 1e5 && cpu <= wall * slack, "{engine}");
                let figures = shown.next().unwrap();
                let close = |field: &str, expected: f64| {
                    let found = figures[field].as_f64().unwrap();
                    assert!((found / expected - 1.0).abs() < 1e-9, "{field}: {figures}");
                };
                close("cpu_rate_nps", 2e12 / cpu);
                close("span_wall_rate_nps", 2e12 / wall);
                close("cpu_over_wall", cpu / wall);
                let arm = engine["arm"].as_str().unwrap().to_owned();
                rates.entry(arm).or_default().push(2e12 / cpu);
            }
        }
        for (arm, name) in report["arms"].as_array().unwrap().iter().zip(["A", "B"]) {
            let level = rates[name].iter().sum::<f64>() / 2.0;
            let found = arm["level_nps"].as_f64().unwrap();
            assert!((found / level - 1.0).abs() < 1e-9, "{name}");
        }

        let status = json(
            &cli()
                .args(["--json", "status"])
                .arg(&directory)
                .output()
                .unwrap(),
        );
        assert_eq!(status["nps"]["report"]["engines"], report["engines"]);
        assert_eq!(status["nps"]["report"]["arms"], report["arms"]);
    }

    #[test]
    fn a_loaded_read_that_cannot_be_timed_or_placed_is_refused() {
        let [first, second] = two_cores();
        let both = format!("{first},{second}");
        let one = first.to_string();
        for (arguments, reason) in [
            (
                vec!["--state", "session", "--cores", &one],
                "2 physical cores",
            ),
            (vec!["--state", "session"], "--loaded needs --cores"),
            (vec!["--state", "warm", "--cores", &both], "--state session"),
            (
                vec![
                    "--state",
                    "session",
                    "--cores",
                    &both,
                    "--option",
                    "Threads=2",
                ],
                "more than one thread",
            ),
            (
                vec![
                    "--state",
                    "session",
                    "--cores",
                    &both,
                    "--count-positions",
                    "2",
                ],
                "at most all 1 positions",
            ),
        ] {
            let output = cli()
                .arg("nps")
                .arg(fixture())
                .args(["--nodes", "1", "--self-pair", "--loaded", "2", "--dry-run"])
                .args(&arguments)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(2), "{arguments:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(reason), "{arguments:?}: {stderr}");
        }
    }

    /// The engine writes its process identifier first thing, so while the
    /// caller's step runs, there is no file yet.
    #[cfg(windows)]
    #[test]
    fn an_engine_has_not_run_when_it_is_pinned() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("pid");
        let mut options = colosseum_uci::SpawnOptions::new(fixture());
        options.args = vec![format!("--pid-file={}", file.display())];
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let cpus = colosseum_application::CpuAllocation::Unrestricted;
            let engine = colosseum_uci::EngineProcess::spawn_with(options, &cpus, |_| {
                std::thread::sleep(std::time::Duration::from_millis(100));
                assert!(!file.exists());
                Ok(())
            })
            .await;
            let mut engine = engine.ok().unwrap();
            let deadline = std::time::Duration::from_secs(10);
            engine.handshake(deadline).await.unwrap();
            assert!(file.exists());
            let _ = engine.quit(deadline).await;
        });
    }
}

/// Reads on a host that cannot pin a process, as macOS cannot.
mod unpinned {
    use serde_json::json;

    use super::*;

    fn read(arguments: &[&str]) -> Output {
        cli()
            .arg("nps")
            .arg(fixture())
            .args(["--nodes", "1000", "--warmup", "0", "--cycles", "2"])
            .args(["--bootstrap-samples", "10", "--positions", FENS[0]])
            .args(["--engine-arg=--legal-sequence", "--engine-arg=--busy-ms=2"])
            .arg("--__without-pinning")
            .args(arguments)
            .output()
            .unwrap()
    }

    fn text(output: &Output) -> String {
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout.clone()).unwrap()
    }

    /// The efficiency cores' share is given where the system tells it.
    fn share(report: &str) -> bool {
        if colosseum_uci::cpu_time_support().is_ok_and(|source| source.tells_efficiency_cores()) {
            report.contains("share of CPU time on efficiency cores: mean ")
        } else {
            report.contains("does not tell how much ran on efficiency cores")
        }
    }

    #[test]
    fn a_loaded_read_says_that_nothing_was_pinned() {
        if colosseum_uci::cpu_time_support().is_err() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("read");
        let directory = directory.to_str().unwrap();
        let loaded = ["--self-pair", "--state", "session", "--loaded", "2"];
        let with = |more: &[&'static str]| [&loaded[..], more].concat();

        let shown = text(&read(&[&loaded[..], &["--dir", directory]].concat()));
        assert!(shown.contains("not pinned: the system chose"), "{shown}");
        assert!(share(&shown), "{shown}");
        let report: Value =
            serde_json::from_slice(&std::fs::read(format!("{directory}/result.json")).unwrap())
                .unwrap();
        assert_eq!(report["design"]["loaded"]["pinned"], false);
        assert_eq!(report["design"]["loaded"]["cores"], json!([[], []]));
        for engine in report["engines"].as_array().unwrap() {
            assert_eq!(engine["cpus"], json!([]));
            assert!(engine["cpu_ns"].as_u64().unwrap() > 0);
        }

        for (arguments, reason) in [
            (with(&["--cores", "0,1"]), "--cores cannot be enforced here"),
            (
                [&loaded[..4], &["100000"]].concat(),
                "need a fast core each",
            ),
        ] {
            let refused = read(&arguments);
            assert_eq!(refused.status.code(), Some(2), "{refused:?}");
            let stderr = String::from_utf8_lossy(&refused.stderr);
            assert!(stderr.contains(reason), "{stderr}");
        }
    }

    /// The fixture's only option stands for both the threads and the hash.
    #[test]
    fn a_scaling_sweep_says_that_nothing_was_pinned() {
        let sweep = ["--scale-threads", "1", "--headroom-cores", "0"];
        let sweep = [&sweep[..], &["--threads-option", "Hash"]].concat();
        let with = |more: &[&'static str]| [&sweep[..], more].concat();
        let shown = text(&read(&sweep));
        assert!(shown.contains("1 threads / not pinned / "), "{shown}");
        assert!(shown.contains("not pinned: the system chose"), "{shown}");
        assert!(share(&shown), "{shown}");

        let point = &json(&read(&with(&["--json"])))["report"]["points"][0];
        assert_eq!(point["pinned"], false, "{point}");
        assert_eq!(point["pinned_physical_cores"], 0);
        let dry = json(&read(&with(&["--json", "--dry-run"])));
        let resolved = &dry["resolved_configuration"];
        assert_eq!(resolved["pinned"], false, "{resolved}");
        let launch = &resolved["jobs"][0]["participants"][0]["participant"]["launch"];
        assert_eq!(launch["allocated_cpus"]["mode"], "unrestricted");

        for (arguments, reason) in [
            (with(&["--cores", "0"]), "--cores cannot be enforced here"),
            (
                [&["--scale-threads", "1,100000"], &sweep[2..]].concat(),
                "fast cores are available",
            ),
        ] {
            let refused = read(&arguments);
            assert_eq!(refused.status.code(), Some(2), "{refused:?}");
            let stderr = String::from_utf8_lossy(&refused.stderr);
            assert!(stderr.contains(reason), "{stderr}");
        }
    }
}

/// A sweep on CPUs of the user's choice: one of each core, in the host's
/// order of cores; two of one core are refused.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_scaling_sweep_runs_on_the_cores_listed() {
    let topology = colosseum_engine::detect_cpu_topology().unwrap();
    let cores = topology.cores().unwrap();
    if cores.len() < 2 {
        return;
    }
    let sweep = |cores: &str| {
        cli()
            .args(["--json", "--dry-run", "nps"])
            .arg(fixture())
            .args(["--nodes", "1000", "--scale-threads", "1,2"])
            .args(["--threads-option", "Hash", "--cores", cores])
            .output()
            .unwrap()
    };
    let [first, second] = [&cores[0], &cores[1]].map(|core| core.logical_cpus[0].number);
    let dry = json(&sweep(&format!("{second},{first}")));
    let cpus = |job: usize| {
        dry["resolved_configuration"]["jobs"][job]["cpus"]
            .as_array()
            .unwrap()
            .iter()
            .map(|cpu| cpu["number"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(cpus(0), [u64::from(first)]);
    assert_eq!(cpus(1), [u64::from(first), u64::from(second)]);
    if let [one, two, ..] = cores[0].logical_cpus[..] {
        let refused = sweep(&format!("{},{}", one.number, two.number));
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains("one CPU of each core"), "{stderr}");
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
