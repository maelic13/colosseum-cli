//! `spsa --overlap L`: iteration `k` starts from the centre after
//! `max(0, k − L)` updates, without waiting for the `L` iterations before it.
//! Tests what a run records, how it resumes, what the read commands report and
//! how it fills the slots.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn cli() -> Command {
    crate::cli_command()
}

fn write_tune(root: &Path) -> PathBuf {
    let path = root.join("tune.toml");
    std::fs::write(
        &path,
        "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 1024\nc_end = 1.0\n",
    )
    .unwrap();
    path
}

/// A tune of instant synthetic games.
fn synthetic(tune: &Path, run: &Path, extra: &[&str]) -> Output {
    cli()
        .arg("--json")
        .arg("spsa")
        .arg(env!("CARGO_BIN_EXE_colosseum-cli"))
        .arg("--engine-arg=__uci-stub")
        .arg("--tune")
        .arg(tune)
        .args([
            "--r-end",
            "0.05",
            "--iterations",
            "6",
            "--games-per-iteration",
            "2",
            "--concurrency",
            "3",
            "--depth",
            "1",
            "--seed",
            "7",
            "--__synthetic-games",
        ])
        .args(extra)
        .arg("--dir")
        .arg(run)
        .output()
        .unwrap()
}

fn succeeded(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn journal(run: &Path) -> Vec<Value> {
    std::fs::read_to_string(run.join("games.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["game"].clone())
        .collect()
}

/// Every file of a run directory as text, by relative path.
fn files(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
                found.insert(path.strip_prefix(root).unwrap().to_path_buf(), text);
            }
        }
    }
    found
}

fn dry_run_hash(tune: &Path, extra: &[&str]) -> String {
    let output = cli()
        .args(["spsa", "candidate", "--tune"])
        .arg(tune)
        .args(["--r-end", "0.05", "--seed", "7", "--dry-run", "--json"])
        .args(extra)
        .output()
        .unwrap();
    succeeded(&output);
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    value["config_sha256"].as_str().unwrap().to_owned()
}

/// The default overlap is the smallest whose iterations hold twice the slots.
/// It resolves to the configuration and hash of the same number given
/// explicitly.
#[test]
fn a_new_tune_takes_the_smallest_overlap_that_keeps_its_slots_full() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    // 32 games an iteration on one slot: overlap 1 is enough.
    assert_eq!(
        dry_run_hash(&tune, &[]),
        dry_run_hash(&tune, &["--overlap", "1"])
    );
    assert_ne!(
        dry_run_hash(&tune, &[]),
        dry_run_hash(&tune, &["--overlap", "0"])
    );
    // 8 games an iteration on 15 slots: overlap 4 holds 32 games, overlap 3
    // only 24.
    let small = ["--games-per-iteration", "8", "--concurrency", "15"];
    assert_eq!(
        dry_run_hash(&tune, &small),
        dry_run_hash(&tune, &[&small[..], &["--overlap", "4"]].concat())
    );
    assert_ne!(
        dry_run_hash(&tune, &small),
        dry_run_hash(&tune, &[&small[..], &["--overlap", "3"]].concat())
    );
    // 2 games an iteration on 3 slots: the default is overlap 3.
    let default = root.path().join("default");
    succeeded(&synthetic(&tune, &default, &[]));
    let explicit = root.path().join("explicit");
    succeeded(&synthetic(&tune, &explicit, &["--overlap", "3"]));
    assert_eq!(
        json(&default.join("resolved-config.json")),
        json(&explicit.join("resolved-config.json"))
    );
    assert_eq!(
        json(&default.join("resolved-config.json"))["settings"]["overlap"],
        3
    );
    assert!(journal(&default).iter().all(
        |game| game["center_updates"] == game["iteration"].as_u64().unwrap().saturating_sub(3)
    ));
}

/// A run started synchronous resumes synchronous and refuses the default
/// overlap given explicitly. None of its files mentions an overlap.
#[test]
fn a_synchronous_run_resumes_synchronous_under_the_overlapped_default() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    let whole = root.path().join("whole");
    succeeded(&synthetic(&tune, &whole, &["--overlap", "0"]));

    let run = root.path().join("run");
    let stopped = synthetic(
        &tune,
        &run,
        &["--overlap", "0", "--stop-after-iteration", "3"],
    );
    assert_eq!(stopped.status.code(), Some(6));
    let refused = synthetic(&tune, &run, &["--overlap", "1"]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("started with --overlap 0"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    let resumed = synthetic(&tune, &run, &[]);
    succeeded(&resumed);
    assert!(!String::from_utf8_lossy(&resumed.stderr).contains("overlap"));
    assert_eq!(
        json(&run.join("result.json"))["driver"],
        json(&whole.join("result.json"))["driver"]
    );
    assert!(
        journal(&run)
            .iter()
            .all(|game| game.get("center_updates").is_none())
    );
    for (path, text) in files(&run) {
        assert!(
            !text.contains("overlap"),
            "{} mentions overlap",
            path.display()
        );
    }
}

/// The overlap is in the configuration, the run record and the results, and
/// each game's centre, `max(0, k − L)`, in its journal line and PGN tags.
#[test]
fn an_overlapped_tune_records_its_overlap_and_each_games_centre() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    let run = root.path().join("run");
    let output = synthetic(&tune, &run, &["--overlap", "2"]);
    succeeded(&output);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["report"]["driver"]["status"], "completed");
    assert_eq!(report["report"]["driver"]["settings"]["overlap"], 2);

    assert_eq!(
        json(&run.join("resolved-config.json"))["settings"]["overlap"],
        2
    );
    assert_eq!(
        json(&run.join("run-record.json"))["workflow"]["settings"]["overlap"],
        2
    );
    assert_eq!(
        json(&run.join("result.json"))["driver"]["settings"]["overlap"],
        2
    );
    assert_eq!(
        json(&run.join("tuned-options.json"))["settings"]["overlap"],
        2
    );

    let games = journal(&run);
    assert_eq!(games.len(), 12);
    for game in &games {
        let iteration = game["iteration"].as_u64().unwrap();
        assert_eq!(
            game["center_updates"].as_u64(),
            Some(iteration.saturating_sub(2)),
            "{game}"
        );
    }
    let pgn = std::fs::read_to_string(run.join("games.pgn")).unwrap();
    for game in pgn.split("[Event ").skip(1) {
        let tag = |name: &str| {
            game.lines()
                .find_map(|line| line.strip_prefix(&format!("[{name} \"")))
                .and_then(|rest| rest.strip_suffix("\"]"))
                .unwrap_or_else(|| panic!("no {name} tag in {game}"))
                .parse::<u64>()
                .unwrap()
        };
        assert_eq!(
            tag("ColosseumSpsaCenterUpdates"),
            tag("ColosseumSpsaIteration").saturating_sub(2)
        );
    }
}

/// The refusal names both overlaps, whether the other one comes from the
/// command line or from a run file.
#[test]
fn a_resume_keeps_the_overlap_and_refuses_another() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    let run = root.path().join("run");
    let stopped = synthetic(
        &tune,
        &run,
        &["--overlap", "1", "--stop-after-iteration", "2"],
    );
    assert_eq!(
        stopped.status.code(),
        Some(6),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );

    for other in ["2", "0"] {
        let refused = synthetic(&tune, &run, &["--overlap", other]);
        assert_eq!(refused.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("started with --overlap 1")
                && stderr.contains(&format!("--overlap {other}")),
            "{stderr}"
        );
    }
    // The same through a run file.
    let run_file = root.path().join("tune-run.toml");
    std::fs::write(&run_file, "command = [\"spsa\"]\n[options]\noverlap = 3\n").unwrap();
    let refused = cli()
        .arg("--run-file")
        .arg(&run_file)
        .arg("--json")
        .arg(env!("CARGO_BIN_EXE_colosseum-cli"))
        .arg("--engine-arg=__uci-stub")
        .arg("--tune")
        .arg(&tune)
        .args([
            "--r-end",
            "0.05",
            "--depth",
            "1",
            "--seed",
            "7",
            "--__synthetic-games",
            "--dir",
        ])
        .arg(&run)
        .output()
        .unwrap();
    assert_eq!(
        refused.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--overlap 3"));

    // Without `--overlap` it resumes at the run's own.
    let resumed = synthetic(&tune, &run, &[]);
    succeeded(&resumed);
    let stderr = String::from_utf8_lossy(&resumed.stderr);
    assert!(stderr.contains(", overlap 1"), "{stderr}");
    let report: Value = serde_json::from_slice(&resumed.stdout).unwrap();
    assert_eq!(report["report"]["driver"]["status"], "completed");
    assert_eq!(report["report"]["driver"]["settings"]["overlap"], 1);

    // It ends as an uninterrupted run at overlap 1 does.
    let whole = root.path().join("whole");
    succeeded(&synthetic(&tune, &whole, &["--overlap", "1"]));
    assert_eq!(
        json(&run.join("result.json"))["driver"]["completed_iterations"],
        json(&whole.join("result.json"))["driver"]["completed_iterations"]
    );
}

/// `--__stop-after-units` stands in for an interrupt.
#[test]
fn an_interrupted_overlapped_tune_resumes_to_the_same_tune() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    let whole = root.path().join("whole");
    succeeded(&synthetic(&tune, &whole, &["--overlap", "2"]));

    let run = root.path().join("run");
    let stopped = cli()
        .args(["--__stop-after-units", "2"])
        .arg("--json")
        .arg("spsa")
        .arg(env!("CARGO_BIN_EXE_colosseum-cli"))
        .arg("--engine-arg=__uci-stub")
        .arg("--tune")
        .arg(&tune)
        .args([
            "--r-end",
            "0.05",
            "--iterations",
            "6",
            "--games-per-iteration",
            "2",
            "--concurrency",
            "3",
            "--depth",
            "1",
            "--seed",
            "7",
            "--__synthetic-games",
            "--overlap",
            "2",
            "--dir",
        ])
        .arg(&run)
        .output()
        .unwrap();
    assert_eq!(
        stopped.status.code(),
        Some(6),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let committed = journal(&run).len() / 2;
    assert!(
        (2..6).contains(&committed),
        "{committed} iterations committed"
    );

    succeeded(&synthetic(&tune, &run, &[]));
    assert_eq!(
        json(&run.join("result.json"))["driver"]["completed_iterations"],
        json(&whole.join("result.json"))["driver"]["completed_iterations"]
    );
    assert_eq!(
        json(&run.join("tuned-options.json"))["parameters"],
        json(&whole.join("tuned-options.json"))["parameters"]
    );
}

fn read_command(run: &Path, args: &[&str]) -> Output {
    let output = cli().args(["spsa"]).args(args).arg(run).output().unwrap();
    succeeded(&output);
    output
}

/// For a synchronous tune the reads mention no overlap, and the CSV never does.
#[test]
fn the_reads_state_the_overlap() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    let overlapped = root.path().join("overlapped");
    succeeded(&synthetic(&tune, &overlapped, &["--overlap", "2"]));
    let synchronous = root.path().join("synchronous");
    succeeded(&synthetic(&tune, &synchronous, &["--overlap", "0"]));

    let stdout = |output: Output| String::from_utf8(output.stdout).unwrap();
    let as_json = |output: Output| serde_json::from_slice::<Value>(&output.stdout).unwrap();

    let status = as_json(read_command(&overlapped, &["--json", "status"]));
    assert_eq!(
        status["report"]["diagnostics"]["settings"]["overlap"], 2,
        "{status}"
    );
    assert!(stdout(read_command(&overlapped, &["status"])).contains("overlap 2"));
    let history = as_json(read_command(&overlapped, &["--json", "history"]));
    assert_eq!(history["report"]["overlap"], 2, "{history}");
    assert!(stdout(read_command(&overlapped, &["history"])).contains("overlap 2"));
    let csv = stdout(read_command(&overlapped, &["history", "--csv"]));
    assert!(csv.starts_with("iteration,Hash\n0,16\n"), "{csv}");
    assert!(!csv.contains("overlap"));
    let read = as_json(read_command(
        &overlapped,
        &["--json", "read", "--gain-segment", "2"],
    ));
    assert_eq!(read["report"]["overlap"], 2, "{read}");
    assert!(
        stdout(read_command(&overlapped, &["read", "--gain-segment", "2"])).contains("overlap 2")
    );

    for args in [
        &["--json", "status"][..],
        &["status"][..],
        &["--json", "history"][..],
        &["history"][..],
        &["--json", "read", "--gain-segment", "2"][..],
        &["read", "--gain-segment", "2"][..],
    ] {
        let text = stdout(read_command(&synchronous, args));
        assert!(!text.contains("overlap"), "{args:?}: {text}");
    }
}

#[derive(Debug, Clone, Copy)]
struct Span {
    game: u64,
    iteration: u64,
    slot: u64,
    started: u64,
    ended: u64,
}

fn spans(run: &Path) -> Vec<Span> {
    journal(run)
        .into_iter()
        .map(|game| Span {
            game: game["number"].as_u64().unwrap(),
            iteration: game["iteration"].as_u64().unwrap(),
            slot: game["slot"]["index"].as_u64().unwrap(),
            started: game["slot"]["started_unix_us"].as_u64().unwrap(),
            ended: game["slot"]["ended_unix_us"].as_u64().unwrap(),
        })
        .collect()
}

/// A tune of real games against the stub engine, every search 25 ms long.
fn fixture_tune(tune: &Path, run: &Path, overlap: &str) -> Value {
    let output = cli()
        .arg("--json")
        .arg("spsa")
        .arg(env!("CARGO_BIN_EXE_colosseum-cli"))
        .arg("--engine-arg=__uci-stub")
        .arg("--engine-arg=--sleep-ms=25")
        .arg("--tune")
        .arg(tune)
        .args([
            "--r-end",
            "0.002",
            "--iterations",
            "4",
            "--games-per-iteration",
            "6",
            "--concurrency",
            "4",
            "--depth",
            "1",
            "--max-moves",
            "2",
            "--seed",
            "7",
            "--overlap",
            overlap,
            "--dir",
        ])
        .arg(run)
        .output()
        .unwrap();
    succeeded(&output);
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Share of the slots' time that games fill: the sum of their spans over slots
/// times wall time.
fn slot_fill(spans: &[Span], slots: u64) -> f64 {
    let start = spans.iter().map(|span| span.started).min().unwrap();
    let end = spans.iter().map(|span| span.ended).max().unwrap();
    let busy = spans
        .iter()
        .map(|span| span.ended - span.started)
        .sum::<u64>();
    busy as f64 / (slots as f64 * (end - start) as f64)
}

/// At overlap 0 six games on four slots leave two idle in every second wave. At
/// overlap 1 the next iteration's games take them. All games are equally long,
/// so the gain comes from the schedule.
#[test]
fn an_overlapped_tune_starts_the_next_iterations_games_early_and_fills_more_slots() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    let mut fills = Vec::new();
    let runs = ["0", "1"].map(|overlap| (overlap, root.path().join(overlap)));
    let reports = std::thread::scope(|scope| {
        let started = runs
            .each_ref()
            .map(|(overlap, run)| scope.spawn(|| fixture_tune(&tune, run, overlap)));
        started.map(|tune| tune.join().unwrap())
    });
    for ((overlap, run), report) in runs.into_iter().zip(reports) {
        assert_eq!(
            report["report"]["driver"]["status"], "completed",
            "{report}"
        );
        let spans = spans(&run);
        assert_eq!(spans.len(), 24);

        let mut by_slot = BTreeMap::<u64, Vec<Span>>::new();
        for span in &spans {
            assert!(span.slot < 4);
            by_slot.entry(span.slot).or_default().push(*span);
        }
        for (slot, mut held) in by_slot {
            held.sort_by_key(|span| span.started);
            for pair in held.windows(2) {
                assert!(
                    pair[1].started >= pair[0].ended,
                    "slot {slot} held by game {} while game {} ran",
                    pair[1].game,
                    pair[0].game
                );
            }
        }

        let last_end = |iteration: u64| {
            spans
                .iter()
                .filter(|span| span.iteration == iteration)
                .map(|span| span.ended)
                .max()
                .unwrap()
        };
        let first_start = |iteration: u64| {
            spans
                .iter()
                .filter(|span| span.iteration == iteration)
                .map(|span| span.started)
                .min()
                .unwrap()
        };
        let early = (0..3)
            .filter(|&iteration| first_start(iteration + 1) < last_end(iteration))
            .count();
        if overlap == "0" {
            assert_eq!(
                early, 0,
                "a synchronous iteration began before the last ended"
            );
        } else {
            assert!(
                early > 0,
                "no iteration began before the one before it ended"
            );
        }
        fills.push(slot_fill(&spans, 4));
    }
    assert!(
        fills[1] > fills[0],
        "overlap 1 filled {:.3} of the slots, overlap 0 {:.3}",
        fills[1],
        fills[0]
    );
}

/// With an overlap both report the iterations and games in flight and the
/// smallest overlap that holds twice the slots. The plan's wall time is games
/// times seconds over slots.
#[test]
fn the_plan_and_the_dry_run_size_an_overlap() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    let plan = |extra: &[&str], json: bool| {
        let mut command = cli();
        if json {
            command.arg("--json");
        }
        let output = command
            .args(["spsa", "plan", "--tune"])
            .arg(&tune)
            .args([
                "--r-end",
                "0.002",
                "--total-games",
                "510",
                "--games-per-iteration",
                "30",
                "--concurrency",
                "15",
                "--seconds-per-game-low",
                "20",
                "--seconds-per-game-high",
                "35",
            ])
            .args(extra)
            .output()
            .unwrap();
        succeeded(&output);
        output.stdout
    };
    let value: Value = serde_json::from_slice(&plan(&["--overlap", "1"], true)).unwrap();
    let report = &value["report"];
    assert!(report.get("wave_shape").is_none(), "{report}");
    assert!(report["wall_time"].is_null(), "{report}");
    let shape = &report["overlap_shape"];
    assert_eq!(shape["iterations_in_flight"], 2);
    assert_eq!(shape["games_in_flight"], 60);
    assert_eq!(shape["games_ahead"], 30);
    assert_eq!(shape["smallest_overlap_for_twice_the_slots"], 1);
    assert_eq!(shape["reaches_twice_the_slots"], true);
    assert_eq!(shape["wall_time"]["lower_seconds"], 680.0);
    assert_eq!(shape["wall_time"]["upper_seconds"], 1_190.0);
    let text = String::from_utf8(plan(&["--overlap", "1"], false)).unwrap();
    assert!(
        text.contains("overlap: 1; up to 2 iterations in flight, 30 games ahead of the oldest, at least twice the 15 slots")
            && text.contains("estimated wall time: 0.2..0.3 hours (680..1190 seconds; 510 games on 15 slots kept full)")
            && !text.contains("waves:"),
        "{text}"
    );
    // A synchronous plan has a wave shape instead.
    let synchronous: Value = serde_json::from_slice(&plan(&["--overlap", "0"], true)).unwrap();
    assert!(synchronous["report"]["wave_shape"].is_object());
    assert!(synchronous["report"].get("overlap_shape").is_none());
    // The default at 30 games an iteration on 15 slots is overlap 1.
    assert_eq!(plan(&[], true), plan(&["--overlap", "1"], true));

    let dry_run = |extra: &[&str]| -> Value {
        let output = cli()
            .args(["spsa", "candidate", "--tune"])
            .arg(&tune)
            .args([
                "--r-end",
                "0.002",
                "--games-per-iteration",
                "8",
                "--concurrency",
                "15",
                "--seed",
                "7",
                "--dry-run",
                "--json",
            ])
            .args(extra)
            .output()
            .unwrap();
        succeeded(&output);
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let overlapped = dry_run(&["--overlap", "2"]);
    assert!(overlapped.get("wave_shape").is_none(), "{overlapped}");
    assert_eq!(
        overlapped["resolved_configuration"]["settings"]["overlap"],
        2
    );
    let shape = &overlapped["overlap_shape"];
    assert_eq!(shape["games_in_flight"], 24);
    assert_eq!(shape["games_ahead"], 16);
    assert_eq!(shape["reaches_twice_the_slots"], false);
    assert_eq!(shape["smallest_overlap_for_twice_the_slots"], 4);
    let synchronous = dry_run(&["--overlap", "0"]);
    assert!(synchronous["wave_shape"].is_object());
    assert!(synchronous.get("overlap_shape").is_none());
    // The default holds twice the 15 slots at 8 games an iteration.
    let default = dry_run(&[]);
    assert_eq!(default["resolved_configuration"]["settings"]["overlap"], 4);
    assert_eq!(default["overlap_shape"]["overlap"], 4);
    assert_eq!(default["overlap_shape"]["reaches_twice_the_slots"], true);
    assert!(default.get("wave_shape").is_none());
}
