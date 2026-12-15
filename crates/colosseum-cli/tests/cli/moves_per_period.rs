//! Clocks with repeating periods: what the engines are told, what the PGN and
//! a forfeit's forensic say, and that every game-playing command takes them.
//!
//! The fixture engine logs every command it receives, so `movestogo` and the
//! clocks are read from the engines' side.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

/// Twelve quiet moves a side from the standard position.
const SCRIPT: &str = "startpos | a2a3 a7a6 b2b3 b7b6 c2c3 c7c6 d2d3 d7d6 e2e3 e7e6 f2f3 f7f6 \
g2g3 g7g6 h2h3 h7h6 a3a4 a6a5 c3c4 c6c5 e3e4 e6e5 g3g4 g6g5\n";

fn fixture() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_colosseum-cli"))
}

fn succeeded(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The scripted game played `games` times on `controls`, each engine logging
/// to `a.log` or `b.log` in `root`. Returns the PGN.
fn scripted_match(root: &Path, games: &str, controls: &[&str]) -> String {
    let script = root.join("script.txt");
    std::fs::write(&script, SCRIPT).unwrap();
    let run = root.join("run");
    let mut command = cli();
    command
        .args(["match", "--games", games])
        .arg(fixture())
        .arg(fixture())
        .args(["--max-moves", "12", "--seed", "7", "--json"])
        .args(controls)
        .arg("--dir")
        .arg(&run);
    for side in ["a", "b"] {
        let log = root.join(format!("{side}.log"));
        command
            .arg(format!("--{side}-engine-arg=--script={}", script.display()))
            .arg(format!(
                "--{side}-engine-arg=--log-commands={}",
                log.display()
            ));
    }
    let report = succeeded(&command.output().unwrap());
    let faults = &report["report"]["faults"];
    assert_eq!(faults["engine_a"], 0, "{report}");
    assert_eq!(faults["engine_b"], 0, "{report}");
    std::fs::read_to_string(run.join("games.pgn")).unwrap()
}

/// The `go` commands an engine was sent.
fn searches(root: &Path, side: &str) -> Vec<String> {
    std::fs::read_to_string(root.join(format!("{side}.log")))
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, command)| command.starts_with("go "))
        .map(|(_, command)| command.to_owned())
        .collect()
}

/// The value after `name` in a `go` command, if it has one.
fn field(go: &str, name: &str) -> Option<u64> {
    let mut words = go.split_whitespace();
    words.find(|word| *word == name)?;
    words.next()?.parse().ok()
}

/// Ten moves in five seconds: both sides count ten to one and start again,
/// with the next five seconds added to what they had left.
#[test]
fn movestogo_counts_each_period_down_and_the_next_one_adds_its_time() {
    let root = tempfile::tempdir().unwrap();
    let pgn = scripted_match(
        root.path(),
        "1",
        &[
            "--a-moves-per-period=10",
            "--a-base-ms=5000",
            "--b-moves-per-period=10",
            "--b-base-ms=5000",
        ],
    );
    for (side, own_clock) in [("a", "wtime"), ("b", "btime")] {
        let searches = searches(root.path(), side);
        let to_go = searches
            .iter()
            .map(|go| field(go, "movestogo").unwrap())
            .collect::<Vec<_>>();
        assert_eq!(to_go, [10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 10, 9], "{side}");
        let clocks = searches
            .iter()
            .map(|go| field(go, own_clock).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(clocks[0], 5_000);
        assert!(clocks[..10].is_sorted_by(|a, b| a >= b), "{clocks:?}");
        assert!(
            clocks[10] > 5_000 && clocks[10] <= clocks[9] + 5_000,
            "the eleventh move has what was left and five seconds: {clocks:?}"
        );
    }
    assert!(pgn.contains("[TimeControl \"10/5\"]"), "{pgn}");
}

/// The sides' controls may differ, in kind too: only the side whose clock
/// has periods is told moves to go, whichever colour it plays.
#[test]
fn a_side_with_periods_may_play_one_without() {
    let root = tempfile::tempdir().unwrap();
    let pgn = scripted_match(
        root.path(),
        "2",
        &[
            "--a-moves-per-period=4",
            "--a-base-ms=3000",
            "--a-increment-ms=50",
            "--b-base-ms=3000",
            "--b-increment-ms=30",
        ],
    );
    let a = searches(root.path(), "a");
    assert_eq!(a.len(), 24);
    for (index, go) in a.iter().enumerate() {
        let expected = 4 - (index % 12 % 4) as u64;
        assert_eq!(field(go, "movestogo"), Some(expected), "{index}: {go}");
    }
    for go in searches(root.path(), "b") {
        assert_eq!(field(&go, "movestogo"), None, "{go}");
    }
    for (white, black) in [("4/3+0.05", "3+0.03"), ("3+0.03", "4/3+0.05")] {
        let tags = format!("[WhiteTimeControl \"{white}\"]\n[BlackTimeControl \"{black}\"]\n");
        assert!(pgn.contains(&tags), "{pgn}");
    }
    assert!(!pgn.contains("[TimeControl "), "{pgn}");
}

/// Each engine move's `t` and `c` comment fields, in movetext order, with
/// the colour that played it. The scripted game has no book moves.
fn charged_and_clock(pgn: &str) -> Vec<(char, u64, Option<u64>)> {
    let movetext = pgn
        .lines()
        .filter(|line| !line.starts_with('['))
        .collect::<Vec<_>>()
        .join(" ");
    movetext
        .split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}').map(|(body, _)| body))
        .enumerate()
        .map(|(ply, body)| {
            let value = |key: &str| {
                body.split_whitespace()
                    .find_map(|word| word.strip_prefix(key))
                    .map(|value| value.trim_end_matches("ms").parse::<u64>().unwrap())
            };
            let colour = if ply % 2 == 0 { 'w' } else { 'b' };
            (colour, value("t=").expect("every move has t"), value("c="))
        })
        .collect()
}

/// The mover's clock after each move is in its comment: what it had, less
/// the charged time, plus its increment and, when the move ended a period,
/// the next period's time. Both are whole milliseconds rounded down, so the
/// sum may be a millisecond out; the engine is told the same clock exactly.
#[test]
fn every_move_comment_carries_the_mover_clock_after_the_move() {
    let root = tempfile::tempdir().unwrap();
    let pgn = scripted_match(
        root.path(),
        "1",
        &[
            "--a-moves-per-period=4",
            "--a-base-ms=3000",
            "--a-increment-ms=50",
            "--b-base-ms=3000",
            "--b-increment-ms=30",
        ],
    );
    assert!(pgn.contains("[WhiteTimeControl \"4/3+0.05\"]"), "{pgn}");
    let moves = charged_and_clock(&pgn);
    assert_eq!(moves.len(), 24, "{pgn}");

    for (colour, side, own_clock) in [('w', "a", "wtime"), ('b', "b", "btime")] {
        let mut clock = 3_000_i64;
        let mut played = 0;
        let told = searches(root.path(), side)
            .iter()
            .map(|go| field(go, own_clock).unwrap())
            .collect::<Vec<_>>();
        for &(_, charged, after) in moves.iter().filter(|(mover, ..)| *mover == colour) {
            played += 1;
            let after = after.unwrap_or_else(|| panic!("move {played} has no clock: {pgn}"));
            let credit = match colour {
                'w' if played % 4 == 0 => 50 + 3_000,
                'w' => 50,
                _ => 30,
            };
            let expected = clock - charged as i64 + credit;
            assert!(
                (after as i64 - expected).abs() <= 1,
                "{colour} move {played}: c={after}, expected {expected}: {pgn}"
            );
            // The next search is told exactly this clock.
            if let Some(&next) = told.get(played) {
                assert_eq!(next, after, "{colour} move {played}: {pgn}");
            }
            clock = after as i64;
        }
        assert_eq!(played, 12);
    }
}

/// Off a clock there is no clock to report, so the field is absent.
#[test]
fn a_move_off_the_clock_carries_no_clock() {
    let root = tempfile::tempdir().unwrap();
    let pgn = scripted_match(root.path(), "1", &["--a-movetime-ms=500", "--b-depth=3"]);
    let moves = charged_and_clock(&pgn);
    assert_eq!(moves.len(), 24, "{pgn}");
    assert!(moves.iter().all(|(_, _, clock)| clock.is_none()), "{pgn}");
}

/// The other controls' tags, in the standard's seconds too. A search bounded
/// by depth or nodes has no time control, and its limit has its own tag.
#[test]
fn every_control_writes_the_standard_time_control_tag() {
    for (controls, tags) in [
        (&[][..], &["[TimeControl \"3+0.03\"]"][..]),
        (
            &["--a-base-ms=60000", "--b-base-ms=60000"],
            &["[TimeControl \"60\"]"],
        ),
        (
            &["--a-movetime-ms=500", "--b-movetime-ms=500"],
            &["[TimeControl \"0.5/move\"]"],
        ),
        (
            &["--a-depth=3", "--b-nodes=1000"],
            &[
                "[TimeControl \"-\"]",
                "[WhiteDepthLimit \"3\"]",
                "[BlackNodeBudget \"1000\"]",
            ],
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let pgn = scripted_match(root.path(), "1", controls);
        for tag in tags {
            assert!(pgn.contains(tag), "{tag}:\n{pgn}");
        }
        assert!(!pgn.contains("WhiteTimeControl"), "{pgn}");
    }
}

/// Two moves in a second, thinking 600 ms on each: the second completes the
/// period but overruns it, and forfeits before any time is added.
#[test]
fn overrunning_the_last_move_of_a_period_forfeits_and_the_forensic_counts_it() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    let output = cli()
        .args(["match", "--games", "1", "--json", "--seed", "7"])
        .arg(fixture())
        .arg(fixture())
        .args([
            "--a-engine-arg=--legal-sequence",
            "--b-engine-arg=--legal-sequence",
            "--a-engine-arg=--sleep-ms=600",
            "--a-moves-per-period=2",
            "--a-base-ms=1000",
            "--max-engine-faults=10",
            "--max-time-losses=10",
            "--dir",
        ])
        .arg(&run)
        .output()
        .unwrap();
    let report = succeeded(&output);
    assert_eq!(report["report"]["faults"]["time_losses_a"], 1, "{report}");

    let forensic = std::fs::read_dir(run.join("failed-games"))
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .find(|text| text.contains("termination: TimeForfeit"))
        .expect("a forfeit forensic was written");
    assert!(
        forensic.contains("time control: white 2/1000ms; black 3000ms+30ms"),
        "{forensic}"
    );
    let rows = forensic
        .lines()
        .skip_while(|line| !line.starts_with("-- white round trip"))
        .skip(1)
        .take(3)
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert!(forensic.contains("deadline movestogo"), "{forensic}");
    assert_eq!((rows[1][0], rows[1][9]), ("1", "2"), "{forensic}");
    assert_eq!((rows[2][0], rows[2][9]), ("3", "1"), "{forensic}");
}

struct Stand {
    root: tempfile::TempDir,
}

impl Stand {
    /// Files standing in for engines a dry run never starts.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for name in ["one", "two"] {
            std::fs::write(root.path().join(name), "not an engine\n").unwrap();
        }
        std::fs::write(
            root.path().join("tune.toml"),
            "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 1024\nc_end = 1.0\n",
        )
        .unwrap();
        Self { root }
    }

    fn path(&self) -> PathBuf {
        self.root.path().to_path_buf()
    }

    fn dry_run(&self, arguments: &[&str]) -> Output {
        cli()
            .args(arguments)
            .args(["--seed", "7", "--dry-run", "--json"])
            .current_dir(self.path())
            .output()
            .unwrap()
    }
}

#[test]
fn every_game_playing_command_takes_moves_per_period() {
    let stand = Stand::new();
    let sides = [
        "--a-moves-per-period=40",
        "--a-base-ms=10000",
        "--b-moves-per-period=40",
        "--b-base-ms=10000",
    ];
    let one = ["--moves-per-period=40", "--base-ms=10000"];
    let sprt = [
        "--model=normalized",
        "--elo0=0",
        "--elo1=5",
        "--alpha=0.05",
        "--beta=0.05",
        "--max-pairs=10",
    ];
    let field = ["--engine=one", "--engine=two"];
    let expected = json!({"MovesPerPeriod": {"moves": 40, "period_ms": 10_000, "inc_ms": 0}});
    let both = &["engine_a_time_control", "engine_b_time_control"][..];
    for (arguments, controls) in [
        (
            [&["match", "one", "two", "--games=2"][..], &sides].concat(),
            both,
        ),
        ([&["sprt", "one", "two"][..], &sprt, &sides].concat(), both),
        ([&["calibrate", "one", "two"][..], &sides].concat(), both),
        (
            [
                &["spsa", "one", "--tune=tune.toml", "--r-end=0.002"][..],
                &one,
            ]
            .concat(),
            &["engine_time_control"],
        ),
        (
            [&["tournament", "run"][..], &field, &one].concat(),
            &["time_control"],
        ),
        (
            [
                &["tournament", "run", "--format=gauntlet"][..],
                &field,
                &one,
            ]
            .concat(),
            &["time_control"],
        ),
    ] {
        let value = succeeded(&stand.dry_run(&arguments));
        for control in controls {
            assert_eq!(
                value["resolved_configuration"][control]["control"], expected,
                "{arguments:?}: {value}"
            );
        }
    }
}

#[test]
fn a_run_file_takes_moves_per_period_and_a_period_needs_its_time() {
    let stand = Stand::new();
    std::fs::write(
        stand.path().join("cyclic.toml"),
        "command = [\"match\"]\npositionals = [\"one\", \"two\"]\n[options]\ngames = 2\n\
         a-moves-per-period = 40\na-base-ms = 10000\na-increment-ms = 100\n",
    )
    .unwrap();
    let value = succeeded(&stand.dry_run(&["--run-file", "cyclic.toml"]));
    assert_eq!(
        value["resolved_configuration"]["engine_a_time_control"]["control"],
        json!({"MovesPerPeriod": {"moves": 40, "period_ms": 10_000, "inc_ms": 100}})
    );

    let refused = stand.dry_run(&[
        "match",
        "one",
        "two",
        "--games=2",
        "--b-moves-per-period=40",
    ]);
    assert_eq!(refused.status.code(), Some(2));
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(
        message.contains("engine B moves per period requires a base time"),
        "{message}"
    );
}
