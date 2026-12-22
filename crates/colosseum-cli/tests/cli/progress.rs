//! Progress blocks that need a real run: the final block, its copies in the log
//! and in `status`, the reporting options outside the run identity, and each
//! command's closing report. When a block is due and what it says are
//! unit-tested in `src/`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn cli() -> Command {
    crate::cli_command()
}

fn engine() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_colosseum-cli"))
}

/// Answers every search with `e2e4`, legal only in the initial position.
fn one_move_engine() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    for line in text.lines() {
        if line.starts_with("progress [") {
            blocks.push(format!("{line}\n"));
        } else if line.starts_with("  ")
            && !line.trim().is_empty()
            && let Some(block) = blocks.last_mut()
        {
            block.push_str(line);
            block.push('\n');
        }
    }
    blocks
}

fn stub_match(run: &Path, games: u32, progress: &[&str]) -> Output {
    cli()
        .arg("match")
        .arg(engine())
        .arg(engine())
        .args(["--games", &games.to_string()])
        .args([
            "--a-engine-arg=__uci-stub",
            "--b-engine-arg=__uci-stub",
            "--a-movetime-ms",
            "5000",
            "--b-movetime-ms",
            "5000",
            "--max-moves",
            "2",
            "--max-engine-faults",
            "999",
            "--max-time-losses",
            "999",
        ])
        .args(progress)
        .arg("--dir")
        .arg(run)
        .arg("--json")
        .output()
        .unwrap()
}

/// `run.log` keeps every block the run printed and `status` prints the last.
/// The run prints one block or two, depending on whether the minimum interval
/// withholds the first, and every assertion holds for both.
#[test]
fn status_prints_the_last_block_and_the_log_keeps_them_all() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    let output = stub_match(
        &run,
        2,
        &["--progress-every", "1", "--progress-min-secs", "1"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stderr(&output);
    let printed = blocks(&text);
    let last = printed.last().expect("a final block");
    assert!(
        last.starts_with("progress [match]: 2/2 games (100%),"),
        "{last}"
    );
    for field in [
        "players",
        "score",
        "W/D/L",
        "Elo",
        "faults",
        "rate",
        "time remaining",
    ] {
        assert!(last.contains(field), "{field} missing from:\n{last}");
    }
    assert!(last.contains("time remaining  0s"), "{last}");
    // One rule after each block.
    assert_eq!(
        text.lines()
            .filter(|line| !line.is_empty() && line.chars().all(|c| c == '-'))
            .count(),
        printed.len(),
        "{text}"
    );

    let log = std::fs::read_to_string(run.join("run.log")).unwrap();
    let logged = log
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["event"] == "progress")
        .count();
    assert_eq!(logged, printed.len(), "{log}");

    let status = cli().arg("status").arg(&run).output().unwrap();
    assert!(status.status.success());
    let shown = String::from_utf8_lossy(&status.stdout).into_owned();
    assert!(
        shown.contains(last.trim_end()),
        "status did not print the last block:\n{shown}"
    );

    let machine = cli()
        .arg("status")
        .arg(&run)
        .arg("--json")
        .output()
        .unwrap();
    let record: Value = serde_json::from_slice(&machine.stdout).unwrap();
    let block = &record["record"]["progress"];
    assert_eq!(block["command"], "match", "{record}");
    assert_eq!(block["unit"], "games");
    assert_eq!(block["done"], 2);
    assert_eq!(block["total"], 2);
    // `status` needs the recorded schedule to say when the first block is due.
    assert_eq!(
        record["record"]["workflow"]["progress"],
        serde_json::json!({"every": 1, "unit": "games", "min_secs": 1}),
        "{record}"
    );
}

/// Reporting options are not part of the run identity, so a resume may change
/// them.
#[test]
fn neither_progress_flag_enters_the_hashed_configuration() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    let stopped = stub_match(
        &run,
        2,
        &["--progress-every", "4", "--__stop-after-units", "1"],
    );
    assert_eq!(stopped.status.code(), Some(6), "{}", stderr(&stopped));

    let resolved = std::fs::read_to_string(run.join("resolved-config.json")).unwrap();
    assert!(
        !resolved.contains("progress"),
        "a reporting option reached the hashed configuration: {resolved}"
    );

    let resumed = stub_match(
        &run,
        2,
        &["--progress-every", "1", "--progress-min-secs", "2"],
    );
    assert!(
        resumed.status.success(),
        "the run did not resume with different reporting options: {}",
        stderr(&resumed)
    );
}

/// The closing report names the hypotheses, the conclusion and the duration.
#[test]
fn a_capped_sprt_reports_its_hypotheses_verdict_and_duration() {
    let root = tempfile::tempdir().unwrap();
    let book = root.path().join("openings.epd");
    std::fs::write(
        &book,
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1\n\
         rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1\n",
    )
    .unwrap();
    let run = root.path().join("run");
    let output = cli()
        .arg("sprt")
        .arg(engine())
        .arg(one_move_engine())
        .args([
            "--max-pairs",
            "2",
            "--model",
            "normalized",
            "--elo0",
            "0",
            "--elo1",
            "10",
            "--alpha",
            "0.05",
            "--beta",
            "0.05",
            "--a-engine-arg=__uci-stub",
            "--a-movetime-ms",
            "5000",
            "--b-movetime-ms",
            "5000",
            "--max-engine-faults",
            "99999",
            "--max-time-losses",
            "99999",
            "--book-wrap",
            "--book",
        ])
        .arg(&book)
        .arg("--dir")
        .arg(&run)
        // Without `--json`, since the test reads the closing report.
        .output()
        .unwrap();
    // Two pairs without a boundary: the cap makes the result inconclusive.
    assert_eq!(output.status.code(), Some(4), "{}", stderr(&output));
    let text = stderr(&output);
    let last = blocks(&text).pop().expect("a final block");
    assert!(
        last.starts_with("progress [sprt]: 4/4 games (100%),"),
        "{last}"
    );
    assert!(
        last.contains("colosseum-cli vs. colosseum-uci-fixture"),
        "{last}"
    );

    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        report.contains("SPRT [0.00, 10.00] inconclusive - the cap of 4 games was reached"),
        "{report}"
    );
    assert!(report.contains("official sample: 4 games"), "{report}");
    // The report counts games, so it does not mention pairs.
    let counted = report
        .lines()
        .filter(|line| !line.starts_with("results: ") && !line.starts_with("artifacts: "));
    assert!(!last.contains("pair"), "{last}");
    for line in counted {
        assert!(!line.contains("pair"), "{report}");
    }
    // The report names the results file and does not print it.
    assert!(
        report
            .lines()
            .any(|line| line.starts_with("results: ") && line.ends_with("results.txt")),
        "{report}"
    );
    assert!(!report.contains("as White"), "{report}");
    let results = std::fs::read_to_string(run.join("results.txt")).unwrap();
    assert!(results.contains("colosseum-cli: as White "), "{results}");
    assert!(report.contains("Finished match"), "{report}");
    assert!(report.contains("Total Time: "), "{report}");
}

/// The per-iteration trajectory is recorded and not printed.
#[test]
fn a_tune_block_reports_progress_and_records_its_trajectory() {
    let root = tempfile::tempdir().unwrap();
    let tune = root.path().join("tune.toml");
    std::fs::write(
        &tune,
        "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 1024\nc_end = 1.0\n",
    )
    .unwrap();
    let run = root.path().join("run");
    let output = cli()
        .arg("spsa")
        .arg(engine())
        .arg("--engine-arg=__uci-stub")
        .arg("--tune")
        .arg(&tune)
        .args([
            "--r-end",
            "0.002",
            "--iterations",
            "1",
            "--games-per-iteration",
            "2",
            "--depth",
            "1",
            "--max-moves",
            "2",
            "--seed",
            "7",
            "--progress-every",
            "1",
            "--progress-min-secs",
            "1",
            "--dir",
        ])
        .arg(&run)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stderr(&output);
    let last = blocks(&text).pop().expect("a final block");
    assert!(
        last.starts_with("progress [spsa]: 1/1 iterations (100%),"),
        "{last}"
    );
    for field in ["games", "faults", "time remaining"] {
        assert!(last.contains(field), "{field} missing from:\n{last}");
    }
    assert!(
        last.trim_end()
            .lines()
            .last()
            .unwrap()
            .contains("time remaining"),
        "time remaining is the last line of:\n{last}"
    );
    // The console has no trajectory, and a rail line only when a centre is at a
    // rail.
    for absent in [
        "last mini-match",
        "perturbation scale",
        "schedule",
        "moved most since start",
    ] {
        assert!(!last.contains(absent), "{absent} was printed:\n{last}");
    }

    // `run.log` has the trajectory in the block's detail.
    let log = std::fs::read_to_string(run.join("run.log")).unwrap();
    let recorded = log
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .rfind(|event| event["event"] == "progress")
        .expect("a recorded block");
    let detail = recorded["progress"]["detail"].as_array().unwrap();
    let labels = detail
        .iter()
        .map(|field| field["label"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(
        labels,
        [
            "last mini-match",
            "schedule",
            "moved most",
            "moved most since start"
        ],
        "{recorded}"
    );
    assert!(
        detail[1]["value"]
            .as_str()
            .unwrap_or_default()
            .contains("perturbation scale c"),
        "{recorded}"
    );

    // `spsa status` prints it.
    let status = cli().args(["spsa", "status"]).arg(&run).output().unwrap();
    assert!(status.status.success(), "{}", stderr(&status));
    let shown = String::from_utf8_lossy(&status.stdout).into_owned();
    for line in ["last mini-match:", "schedule:", "moved most:"] {
        assert!(shown.contains(line), "{line} missing from:\n{shown}");
    }

    // The final report is one table and a footer.
    let report = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        report.contains("SPSA finished: 1 of 1 iterations"),
        "{report}"
    );
    // Column widths follow the values, so compare the header's words.
    assert!(
        report
            .lines()
            .any(|line| line.split_whitespace().collect::<Vec<_>>()
                == ["parameter", "start", "tuned", "exact", "change", "range"]),
        "{report}"
    );
    assert!(
        report.contains("the values the tune ended on, rounded to whole numbers"),
        "{report}"
    );
    assert!(report.contains("  at a rail  "), "{report}");
    assert!(report.contains("tuned-options.txt"), "{report}");
    assert!(!report.contains("setoption name"), "{report}");
}

/// The report has both Elo estimates and counts the games that ended abnormally
/// without listing them.
#[test]
fn a_match_report_carries_both_estimates_and_counts_its_abnormal_games() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    // The stub runs out of moves and forfeits, so every game is abnormal.
    let output = cli()
        .arg("match")
        .arg(engine())
        .arg(engine())
        .args([
            "--games",
            "2",
            "--a-engine-arg=__uci-stub",
            "--b-engine-arg=__uci-stub",
            "--a-movetime-ms",
            "5000",
            "--b-movetime-ms",
            "5000",
            "--max-engine-faults",
            "99",
            "--max-time-losses",
            "99",
            "--dir",
        ])
        .arg(&run)
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&output.stdout).into_owned();
    // Fixed-match games are paired, so the report also has a pentanomial.
    assert!(report.contains("nElo"), "{report}");
    assert!(report.contains("Ptnml: "), "{report}");
    assert!(
        report.contains("abnormal games: illegal move 2"),
        "{report}"
    );
    assert!(!report.contains("game 1:"), "{report}");
    // The PGN has every result.
    let pgn = std::fs::read_to_string(run.join("games.pgn")).unwrap();
    assert_eq!(pgn.matches("[Result ").count(), 2, "{pgn}");
}

/// With a stop point the block, its `run.log` line and `spsa status` report the
/// time to that stop beside the time to the end. A resume may name another stop
/// or none.
#[test]
fn a_tune_with_a_stop_point_reports_the_time_to_it() {
    let root = tempfile::tempdir().unwrap();
    let tune = root.path().join("tune.toml");
    std::fs::write(
        &tune,
        "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 1024\nc_end = 1.0\n",
    )
    .unwrap();
    let run = root.path().join("run");
    let tune_until = |stop: Option<u32>| {
        let mut command = cli();
        command
            .arg("spsa")
            .arg(one_move_engine())
            .arg("--tune")
            .arg(&tune)
            .args([
                "--r-end",
                "0.002",
                "--iterations",
                "4",
                "--games-per-iteration",
                "2",
                "--depth",
                "1",
                "--max-moves",
                "2",
                "--seed",
                "7",
                "--progress-every",
                "1",
                "--progress-min-secs",
                "1",
                // Instant synthetic games: only the driver is tested.
                "--__synthetic-games",
                "--dir",
            ])
            .arg(&run);
        if let Some(stop) = stop {
            command.args(["--stop-after-iteration", &stop.to_string()]);
        }
        command.output().unwrap()
    };
    let field = |block: &str, label: &str| {
        block.lines().find_map(|line| {
            line.trim()
                .strip_prefix(label)
                .map(str::trim)
                .map(str::to_owned)
        })
    };
    let logged = || {
        let log = std::fs::read_to_string(run.join("run.log")).unwrap();
        let block = log
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .rfind(|event| event["event"] == "progress")
            .expect("a recorded block");
        block["progress"]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| {
                (
                    field["label"].as_str().unwrap().to_owned(),
                    field["value"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    let status = || {
        let output = cli()
            .args(["spsa", "status"])
            .arg(&run)
            .arg("--json")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        value["report"]["diagnostics"]["eta"].clone()
    };
    let status_text = || {
        let output = cli().args(["spsa", "status"]).arg(&run).output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    for stop in [1, 3] {
        let output = tune_until(Some(stop));
        assert_eq!(output.status.code(), Some(6), "{}", stderr(&output));
        let last = blocks(&stderr(&output)).pop().expect("a final block");
        assert!(
            last.starts_with(&format!("progress [spsa]: {stop}/4 iterations")),
            "{last}"
        );
        assert_eq!(
            field(&last, "time to stop").as_deref(),
            Some(format!("0s, at iteration {stop}").as_str()),
            "{last}"
        );
        assert!(field(&last, "time remaining").is_some(), "{last}");
        assert!(
            last.trim_end()
                .lines()
                .last()
                .unwrap()
                .contains("time remaining"),
            "time remaining is the last line of:\n{last}"
        );

        let fields = logged();
        let label = |name: &str| fields.iter().position(|(label, _)| label == name);
        let stop_at = label("time to stop").expect("the stop in run.log");
        assert_eq!(fields[stop_at].1, format!("0s, at iteration {stop}"));
        assert_eq!(label("time remaining"), Some(stop_at + 1));

        let eta = status();
        assert_eq!(eta["stop_point"]["iteration"], stop);
        assert_eq!(eta["stop_point"]["remaining_seconds"], 0.0);
        assert!(
            status_text().contains(&format!("ETA to the stop at iteration {stop}: 0.0 seconds")),
            "{}",
            status_text()
        );
    }

    // Without a stop only the time to the end is reported.
    let output = tune_until(None);
    assert!(output.status.success(), "{}", stderr(&output));
    let last = blocks(&stderr(&output)).pop().expect("a final block");
    assert!(field(&last, "time to stop").is_none(), "{last}");
    assert_eq!(
        field(&last, "time remaining").as_deref(),
        Some("0s"),
        "{last}"
    );
    assert!(logged().iter().all(|(label, _)| label != "time to stop"));
    assert!(status().get("stop_point").is_none());
    assert!(!status_text().contains("ETA to the stop"));
}
