//! What a run with `--ponder` records about its ponder searches: a `bestmove`
//! sent before `ponderhit` or `stop`, what the flag makes of it, and how soon
//! each `ponderhit` followed its `go ponder`.

use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};

/// Six half-moves for both engines.
const SCRIPT: &str = "startpos | e2e4 e7e5 g1f3 b8c6 f1b5 a7a6\n";
/// The replies the engines predict. Engine A, White, is right about the first,
/// wrong about the second and right about the third; engine B is always right.
const HINTS: &str = "startpos | - e7e5 g1f3 d7d6 f1b5 a7a6\n";

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// One game of `Early`, which answers `go ponder` at once, against `Waits`,
/// which ponders until told to stop and moves only after the early answer.
fn play(root: &Path, name: &str, hints: &str, extra: &[&str]) -> (PathBuf, Output) {
    let file = |kind: &str| root.join(format!("{name}-{kind}"));
    std::fs::write(file("script"), SCRIPT).unwrap();
    std::fs::write(file("hints"), hints).unwrap();
    let engine = env!("CARGO_BIN_EXE_colosseum-uci-fixture");
    let mut command = crate::cli_command();
    command
        .args(["match", engine, engine, "--games", "1", "--json"])
        .args(["--a-label", "Early", "--b-label", "Waits"])
        .args(["--ponder", "--cores-per-engine", "1"]);
    for (side, mode) in [("a", "early-bestmove"), ("b", "after-early-bestmove")] {
        for (option, kind) in [("script", "script"), ("hints", "hints"), (mode, "signal")] {
            command.arg(format!(
                "--{side}-engine-arg=--{option}={}",
                file(kind).display()
            ));
        }
    }
    let run = file("run");
    let output = command.args(extra).arg("--dir").arg(&run).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (run, output)
}

fn journalled(run: &Path) -> Value {
    let journal = std::fs::read_to_string(run.join("games.jsonl")).unwrap();
    serde_json::from_str::<Value>(journal.lines().next().unwrap()).unwrap()["game"].clone()
}

/// Engine A answers early three times: on a ponderhit, on a miss and while the
/// game ends. The engines are stopped at the end when kept, and quit otherwise.
#[test]
fn early_bestmoves_are_counted_on_a_hit_on_a_miss_and_at_the_end_of_the_game() {
    let root = tempfile::tempdir().unwrap();
    for processes in ["per-slot", "per-game"] {
        let (run, output) = play(
            root.path(),
            processes,
            HINTS,
            &["--max-moves", "3", "--engine-processes", processes],
        );
        let game = journalled(&run);
        assert_eq!(game["clock"]["white_ponder"]["early_bestmoves"], 3);
        assert_eq!(game["clock"]["black_ponder"]["early_bestmoves"], 0);
        assert_eq!(game["termination"], "MaxMoves");
        assert_eq!(game.get("fault"), None);

        // An early answer gets no `ponderhit`; engine B was hit twice.
        let engines = json!([[3, 1, 0], [0, 1, 2]]);
        let replay = crate::cli_command()
            .args(["stats", "--json"])
            .arg(&run)
            .output()
            .unwrap();
        for figures in [
            &serde_json::from_slice::<Value>(&output.stdout).unwrap()["results"]["pondering"],
            &serde_json::from_slice::<Value>(&replay.stdout).unwrap()["report"]["pondering"],
            &read_json(&run.join("result.json"))["pondering"],
        ] {
            let found = figures
                .as_array()
                .unwrap()
                .iter()
                .map(|engine| {
                    json!([
                        engine["early_bestmoves"],
                        engine["games"],
                        engine["ponderhits"]
                    ])
                })
                .collect::<Value>();
            assert_eq!(found, engines, "{figures}");
        }
        let results = std::fs::read_to_string(run.join("results.txt")).unwrap();
        assert!(
            results.contains(
                "pondering:\n  Early: 3 early bestmoves in 1 game; 0 ponderhits\n  Waits: 0 "
            ),
            "{results}"
        );
        let log = std::fs::read_to_string(run.join("run.log")).unwrap();
        let event = log
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|event| event["event"] == "early-bestmove")
            .unwrap();
        assert_eq!(
            (&event["game"], &event["white_early_bestmoves"]),
            (&json!(1), &json!(3))
        );
    }
}

/// The first early `bestmove` loses the game, whichever way its ponder search
/// ends.
#[test]
fn the_flag_makes_an_early_bestmove_a_protocol_fault() {
    let root = tempfile::tempdir().unwrap();
    let miss = HINTS.replacen("e7e5", "d7d5", 1);
    for (name, hints, max_moves) in [
        ("hit", HINTS, "3"),
        ("miss", &miss, "3"),
        ("end", HINTS, "1"),
    ] {
        let (run, _) = play(
            root.path(),
            name,
            hints,
            &["--max-moves", max_moves, "--fault-early-bestmove"],
        );
        let game = journalled(&run);
        assert_eq!(game["result"], "BlackWin", "{name}");
        assert_eq!(game["scorable"], true, "{name}");
        assert_eq!(game["fault"]["cause"], "engine", "{name}");
        assert_eq!(game["fault"]["side"], "white", "{name}");
        assert_eq!(game["fault"]["kind"], "protocol", "{name}");
        assert_eq!(game["clock"]["white_ponder"]["early_bestmoves"], 1);
        let forensics = std::fs::read_dir(run.join("failed-games"))
            .unwrap()
            .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(forensics.len(), 1, "{name}");
        assert!(
            forensics[0].contains("detail:      bestmove sent while pondering")
                && forensics[0].contains("< bestmove g1f3"),
            "{name}: {}",
            forensics[0]
        );
        assert_eq!(
            read_json(&run.join("resolved-config.json"))["fault_early_bestmove"],
            true
        );
    }
}

/// Two games in which both engines answer at once. Each predicts every reply
/// right, and each side is hit twice in a game.
#[test]
fn the_gaps_of_a_run_are_summed_up_as_its_journal_gives_them() {
    let root = tempfile::tempdir().unwrap();
    let (script, hints) = (root.path().join("script"), root.path().join("hints"));
    std::fs::write(&script, SCRIPT).unwrap();
    std::fs::write(&hints, SCRIPT).unwrap();
    let engine = env!("CARGO_BIN_EXE_colosseum-uci-fixture");
    let run = root.path().join("run");
    let mut command = crate::cli_command();
    command
        .args(["match", engine, engine, "--games", "2", "--max-moves", "3"])
        .args(["--a-label", "Alpha", "--b-label", "Beta", "--json"])
        .args(["--ponder", "--cores-per-engine", "1"]);
    for side in ["a", "b"] {
        for (option, path) in [("script", &script), ("hints", &hints)] {
            command.arg(format!("--{side}-engine-arg=--{option}={}", path.display()));
        }
    }
    let output = command.arg("--dir").arg(&run).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut gaps = [Vec::new(), Vec::new()];
    for line in std::fs::read_to_string(run.join("games.jsonl"))
        .unwrap()
        .lines()
    {
        let game = &serde_json::from_str::<Value>(line).unwrap()["game"];
        for colour in ["white", "black"] {
            let engine = usize::from(game[colour] == "b");
            let side = game["clock"][format!("{colour}_ponder")]["ponderhit_gaps_ns"]
                .as_array()
                .unwrap();
            assert_eq!(side.len(), 2, "{line}");
            gaps[engine].extend(side.iter().map(|gap| gap.as_u64().unwrap()));
        }
    }
    let replay = crate::cli_command()
        .args(["stats", "--json"])
        .arg(&run)
        .output()
        .unwrap();
    let result = read_json(&run.join("result.json"));
    let results = std::fs::read_to_string(run.join("results.txt")).unwrap();
    for (index, (name, gaps)) in ["Alpha", "Beta"].into_iter().zip(&mut gaps).enumerate() {
        gaps.sort_unstable();
        let (smallest, median) = (gaps[0], (gaps[1] + gaps[2]) / 2);
        assert!(median > 0);
        for figures in [
            &serde_json::from_slice::<Value>(&output.stdout).unwrap()["results"]["pondering"],
            &serde_json::from_slice::<Value>(&replay.stdout).unwrap()["report"]["pondering"],
            &result["pondering"],
        ] {
            assert_eq!(
                figures[index],
                json!({
                    "engine": name,
                    "games": 2,
                    "early_bestmoves": 0,
                    "ponderhits": 4,
                    "ponderhit_gap_min_ns": smallest,
                    "ponderhit_gap_median_ns": median,
                })
            );
        }
        let line = format!(
            "  {name}: 0 early bestmoves in 2 games; 4 ponderhits, gap from go ponder \
             {:.3} ms smallest, {:.3} ms median\n",
            smallest as f64 / 1e6,
            median as f64 / 1e6
        );
        assert!(results.contains(&line), "{line}{results}");
    }
}
