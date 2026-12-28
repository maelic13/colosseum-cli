//! CPU slots shared by both engines of a game: without pondering only one of
//! them searches at a time. Only the command-line contract is tested here. The
//! core sets depend on the host's CPUs and are unit-tested on synthetic
//! topologies in `match_runner`.

use std::process::Command;

fn cli() -> Command {
    crate::cli_command()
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
/// game cannot share cores.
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

/// One physical core. macOS reports no SMT siblings, so `auto` is tested there
/// only by the unit tests of `match_runner`.
#[cfg(not(target_os = "macos"))]
const AUTO_ON_ONE_CORE: [&str; 4] = ["--placement", "auto", "--headroom-cores", "0"];

#[cfg(not(target_os = "macos"))]
const TWO_THREADS_ON_ONE_CPU: &str = "two has 2 threads but its game slot gives it 1 logical CPU; --cores-per-game or --cores-per-engine gives it more";

/// Whether the CPUs this process may use are of several core types, where
/// `auto` is refused.
#[cfg(not(target_os = "macos"))]
fn several_core_types() -> bool {
    let topology = colosseum_engine::detect_cpu_topology().unwrap();
    let characteristics = colosseum_engine::detect_cpu_characteristics(&topology).ok();
    let allowed = colosseum_engine::detect_allowed_cpu_set(&topology).unwrap();
    let allowed = allowed.cpus().unwrap();
    match colosseum_engine::detect_core_types(&topology, characteristics.as_ref()) {
        Ok(found) => {
            let usable = found.types.iter().filter(|kind| {
                let cpus = kind.logical_cpus.as_ref().unwrap();
                cpus.iter().any(|cpu| allowed.contains(cpu))
            });
            usable.count() > 1
        }
        Err(unknown) => unknown.mixed,
    }
}

/// The warning is on standard error and in the JSON value. Every command
/// refuses `auto` on several core types.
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
    // An engine given an option is started to be asked for its options.
    let paired = [
        "--b-engine-arg=__uci-stub",
        "--b-label",
        "two",
        "--b-option",
        "Threads=2",
    ];
    let commands: [(&[&str], &[&str]); 5] = [
        (&["match", "a", binary, "--games", "2"], &paired),
        (&["calibrate", binary, binary, "--games", "2"], &paired),
        (
            &[
                "sprt",
                "a",
                binary,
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
            &["spsa", binary, "--tune", tune, "--r-end", "0.05"],
            &[
                "--iterations",
                "2",
                "--engine-arg=__uci-stub",
                "--label",
                "two",
                "--option",
                "Threads=2",
            ],
        ),
        (
            &["tournament", "run", "--engine", "a", "--engine", "b"],
            &[
                "--engine",
                binary,
                "--label",
                "a",
                "--label",
                "b",
                "--label",
                "two",
                "--engine-arg=__uci-stub",
                "--engine-option",
                "3:Threads=2",
            ],
        ),
    ];
    let several_core_types = several_core_types();
    for (command, threads) in commands {
        let output = cli()
            .args(command)
            .args(threads)
            .args(AUTO_ON_ONE_CORE)
            .args(["--dry-run", "--json"])
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        if several_core_types {
            assert_eq!(output.status.code(), Some(2), "{command:?}: {stderr}");
            assert!(
                stderr.contains("does not choose between core types"),
                "{command:?}: {stderr}"
            );
            continue;
        }
        assert!(output.status.success(), "{command:?}: {stderr}");
        assert_eq!(
            stderr.matches(TWO_THREADS_ON_ONE_CPU).count(),
            1,
            "{command:?}: {stderr}"
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            value["thread_warnings"],
            serde_json::json!([{"engine": "two", "threads": 2, "logical_cpus": 1}]),
            "{command:?}"
        );
    }
}

/// The warning is on standard error and in the run record. On several core
/// types, where `auto` is refused, only `off` is played.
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
        let record: serde_json::Value =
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

    let warns_of_nothing = |name: &str, threads: &str, placement: &[&str]| {
        let (stderr, kept) = play(name, threads, placement);
        assert!(!stderr.contains("threads but"), "{name}: {stderr}");
        assert!(kept.is_empty(), "{name}: {kept:?}");
    };
    warns_of_nothing("off", "Threads=2", &["--placement", "off"]);
    if several_core_types() {
        return;
    }
    warns_of_nothing("within", "Threads=1", &AUTO_ON_ONE_CORE);

    let (stderr, kept) = play("over", "Threads=2", &AUTO_ON_ONE_CORE);
    assert_eq!(
        stderr.matches(TWO_THREADS_ON_ONE_CPU).count(),
        1,
        "{stderr}"
    );
    assert_eq!(kept, [TWO_THREADS_ON_ONE_CPU]);
}

/// macOS cannot pin a process, and says so instead of naming what it lacks.
#[test]
#[cfg(target_os = "macos")]
fn auto_placement_on_macos_is_refused_with_the_reason() {
    let engine = env!("CARGO_BIN_EXE_colosseum-uci-fixture");
    let output = crate::cli_command()
        .args(["match", engine, engine, "--games", "2", "--dry-run"])
        .args(["--placement", "auto"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot pin a process to a CPU"), "{stderr}");
    assert!(stderr.contains("--placement off"), "{stderr}");
}
